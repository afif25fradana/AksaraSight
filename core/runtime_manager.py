"""Runtime management and verified download subsystem for llama.cpp binaries.

Provides automated asset resolution, streaming download with SHA-256 integrity
verification, zip-slip immune extraction, staging isolation, post-install binary
validation, and persistent manifest caching.
"""

from dataclasses import dataclass
from datetime import datetime, timezone
import hashlib
import json
import logging
import os
from pathlib import Path
import posixpath
import shutil
import subprocess
import sys
import tarfile
import threading
from typing import Any, Callable, Dict, List, Optional
import uuid
import zipfile

import requests

from core.hardware import PINNED_LLAMA_BUILD

logger = logging.getLogger(__name__)

_ERROR_MODE_LOCK = threading.Lock()
_ENSURE_RUNTIME_LOCK = threading.Lock()

# Official GitHub repository for prebuilt llama.cpp binaries
GITHUB_REPO_OWNER = "ggerganov"
GITHUB_REPO_NAME = "llama.cpp"
GITHUB_API_BASE = f"https://api.github.com/repos/{GITHUB_REPO_OWNER}/{GITHUB_REPO_NAME}"

# Defense-in-depth: Authoritative known-good SHA-256 digests for PINNED_LLAMA_BUILD (b11361)
KNOWN_PINNED_HASHES: Dict[str, str] = {
    "cudart-llama-bin-win-cuda-12.4-x64.zip": "8c79a9b226de4b3cacfd1f83d24f962d0773be79f1e7b75c6af4ded7e32ae1d6",
    "llama-b11361-bin-win-cuda-12.4-x64.zip": "e9b6a0eb9506dcabcc3dbe9b561c50e85ff06517753ab56a3fe4104c7631787f",
    "llama-b11361-bin-win-vulkan-x64.zip": "5a0825d7d8f0e27aaf9b1afb0712dc41c384876f36a45b81dc222c90b1b41994",
    "llama-b11361-bin-win-cpu-x64.zip": "0e0a61a1da9832724a292ce371361ba53bfea03c19fa72ddcfd22a4d846fc596",
    "llama-b11361-bin-ubuntu-x64.tar.gz": "1b22cc0a6de07ff2f8a5b8cdebc75ba9cf157bab872b99f56e3ba15de6f2c469",
    "llama-b11361-bin-ubuntu-vulkan-x64.tar.gz": "0d2ef1ccef53e878d94e921eee4b0554ffc58452d1a9c628f3c221cb48c15eff",
}

def _get_exe_name() -> str:
    return "llama-server.exe" if sys.platform == "win32" else "llama-server"


class RuntimeManagerError(Exception):
    """Base exception for all runtime manager operations."""
    pass


class RuntimeDownloadError(RuntimeManagerError):
    """Raised when release asset resolution or download fails."""
    pass


class RuntimeIntegrityError(RuntimeManagerError):
    """Raised when cryptographic digest validation fails."""
    pass


class ZipSlipSecurityError(RuntimeManagerError):
    """Raised when an archive member attempts directory traversal during extraction."""
    pass


class RuntimeValidationError(RuntimeManagerError):
    """Raised when an extracted binary fails post-install sanity execution."""
    pass


@dataclass(frozen=True)
class ReleaseAssetInfo:
    """Metadata describing a downloadable release asset."""
    name: str
    download_url: str
    size: int
    digest: Optional[str] = None  # e.g., 'sha256:<hex>' or '<hex>'


def get_runtime_base_dir() -> Path:
    """Return the root base directory for all managed local runtimes.

    Windows: %LOCALAPPDATA%\\AksaraSight\\runtimes\\llama-cpp\\
    POSIX:   ~/.local/share/aksarasight/runtimes/llama-cpp/
    """
    if sys.platform == "win32":
        local_app_data = os.environ.get("LOCALAPPDATA")
        if local_app_data:
            base = Path(local_app_data) / "AksaraSight" / "runtimes" / "llama-cpp"
        else:
            base = Path.home() / "AppData" / "Local" / "AksaraSight" / "runtimes" / "llama-cpp"
        return base.resolve()

    xdg_data = os.environ.get("XDG_DATA_HOME")
    base = Path(xdg_data) if xdg_data and xdg_data.strip() else Path.home() / ".local" / "share"
    return (base / "aksarasight" / "runtimes" / "llama-cpp").resolve()


def get_runtime_dir(tag: str = PINNED_LLAMA_BUILD, backend: str = "cuda") -> Path:
    """Return the versioned target directory for a specific build tag and backend."""
    clean_tag = tag.strip()
    clean_backend = backend.strip().lower()
    return get_runtime_base_dir() / f"{clean_tag}-{clean_backend}"


def resolve_asset_names(backend: str, tag: str = PINNED_LLAMA_BUILD) -> List[str]:
    """Resolve the required archive filenames for a given backend and build tag.

    Args:
        backend: Runtime backend ('cuda', 'vulkan', 'cpu').
        tag: Pinned GitHub release tag (e.g. 'b11361').

    Returns:
        List[str]: Ordered list of target asset archive names.

    Raises:
        ValueError: If the backend is unsupported.
    """
    clean_backend = backend.strip().lower()
    clean_tag = tag.strip()

    if sys.platform != "win32":
        if clean_backend == "vulkan":
            return [f"llama-{clean_tag}-bin-ubuntu-vulkan-x64.tar.gz"]
        elif clean_backend == "cpu":
            return [f"llama-{clean_tag}-bin-ubuntu-x64.tar.gz"]
        elif clean_backend == "cuda":
            raise ValueError(
                f"Managed CUDA runtime is not supported on Linux for build '{clean_tag}'. "
                "Use 'vulkan' or 'cpu', or configure a custom binary path."
            )
        else:
            raise ValueError(f"Unsupported runtime backend: '{backend}'. Supported: 'cuda', 'vulkan', 'cpu'")

    if clean_backend == "cuda":
        # Critical: Windows CUDA builds require both primary runtime and companion cudart DLLs
        return [
            f"llama-{clean_tag}-bin-win-cuda-12.4-x64.zip",
            "cudart-llama-bin-win-cuda-12.4-x64.zip",
        ]
    elif clean_backend == "vulkan":
        return [f"llama-{clean_tag}-bin-win-vulkan-x64.zip"]
    elif clean_backend == "cpu":
        return [f"llama-{clean_tag}-bin-win-cpu-x64.zip"]
    else:
        raise ValueError(f"Unsupported runtime backend: '{backend}'. Supported: 'cuda', 'vulkan', 'cpu'")


def fetch_release_assets_metadata(
    tag: str = PINNED_LLAMA_BUILD,
    session: Optional[requests.Session] = None,
) -> Dict[str, ReleaseAssetInfo]:
    """Query GitHub Releases API for a specific tagged release and index available assets.

    IMPORTANT: Queries specifically for the pinned tag URL, NEVER 'latest', to prevent
    fetching unreviewed or breaking upstream commits.

    Args:
        tag: Specific release tag (e.g. 'b11361').
        session: Optional HTTP session.

    Returns:
        Dict[str, ReleaseAssetInfo]: Mapping of asset filename to metadata.

    Raises:
        RuntimeDownloadError: If the release cannot be fetched or response is malformed.
    """
    url = f"{GITHUB_API_BASE}/releases/tags/{tag.strip()}"
    owns_session = session is None
    if session is None:
        http_client = requests.Session()
        http_client.trust_env = False
    else:
        http_client = session

    headers = {
        "User-Agent": "AksaraSight-Local-Desktop",
        "Accept": "application/vnd.github.v3+json",
    }

    try:
        resp = http_client.get(url, headers=headers, timeout=15.0)
        if resp.status_code == 404:
            raise RuntimeDownloadError(f"Target release tag '{tag}' not found on {GITHUB_REPO_OWNER}/{GITHUB_REPO_NAME}")
        if resp.status_code == 403:
            raise RuntimeDownloadError(
                "GitHub API rate limit exceeded. Please wait before checking updates or configure custom path."
            )
        resp.raise_for_status()

        data = resp.json()
        raw_assets = data.get("assets", [])
        if not raw_assets:
            raise RuntimeDownloadError(f"No release assets found in release tag '{tag}'")

        assets: Dict[str, ReleaseAssetInfo] = {}
        for item in raw_assets:
            name = item.get("name")
            download_url = item.get("browser_download_url")
            size = item.get("size", 0)
            digest = item.get("digest")

            if name and download_url:
                # Fallback to known pinned hash if GitHub API did not supply digest
                if not digest and name in KNOWN_PINNED_HASHES and tag == PINNED_LLAMA_BUILD:
                    digest = f"sha256:{KNOWN_PINNED_HASHES[name]}"

                assets[name] = ReleaseAssetInfo(
                    name=name,
                    download_url=download_url,
                    size=size,
                    digest=digest,
                )

        return assets

    except requests.exceptions.RequestException as req_err:
        logger.warning("Failed to fetch release assets for %s: %s", tag, req_err)
        raise RuntimeDownloadError(f"Network error querying GitHub releases: {req_err}") from req_err
    except Exception as exc:
        raise RuntimeDownloadError(f"Unexpected error resolving release assets: {exc}") from exc
    finally:
        if owns_session:
            http_client.close()


def download_and_verify_asset(
    asset: ReleaseAssetInfo,
    dest_dir: Path,
    session: Optional[requests.Session] = None,
    progress_callback: Optional[Callable[[int, int], None]] = None,
) -> Path:
    """Stream download an asset archive, incrementally verify SHA-256, and finalize.

    Strict Order:
    1. Stream chunks to a temporary file (`<name>.part`) in dest_dir.
    2. Incrementally update hashlib.sha256().
    3. Compare computed digest against expected digest BEFORE any extraction.
    4. On mismatch: immediately delete .part file and raise RuntimeIntegrityError.
    5. On match: rename .part to final archive path.

    Args:
        asset: Metadata of asset to download.
        dest_dir: Destination directory.
        session: Optional HTTP session.
        progress_callback: Optional callback receiving (bytes_downloaded, total_bytes).

    Returns:
        Path: Final verified archive file path.

    Raises:
        RuntimeIntegrityError: If SHA-256 does not match expected digest.
        RuntimeDownloadError: On network or disk I/O failure.
    """
    dest_dir.mkdir(parents=True, exist_ok=True)
    part_path = dest_dir / f"{asset.name}.part"
    final_path = dest_dir / asset.name

    if part_path.exists():
        part_path.unlink()

    owns_session = session is None
    if session is None:
        http_client = requests.Session()
        http_client.trust_env = False
    else:
        http_client = session
    headers = {"User-Agent": "AksaraSight-Local-Desktop"}
    hasher = hashlib.sha256()

    logger.info("Starting download of %s (%s bytes)...", asset.name, asset.size)

    try:
        with http_client.get(asset.download_url, headers=headers, stream=True, timeout=30.0) as resp:
            resp.raise_for_status()
            total_bytes = int(resp.headers.get("Content-Length", asset.size))
            bytes_downloaded = 0

            with open(part_path, "wb") as f_out:
                for chunk in resp.iter_content(chunk_size=65536):
                    if chunk:
                        f_out.write(chunk)
                        hasher.update(chunk)
                        bytes_downloaded += len(chunk)
                        if progress_callback:
                            try:
                                progress_callback(bytes_downloaded, total_bytes)
                            except Exception as cb_exc:
                                logger.debug("Download progress callback failed: %s", cb_exc)

    except Exception as down_exc:
        if part_path.exists():
            part_path.unlink()
        logger.warning("Download failed for %s: %s", asset.name, down_exc)
        raise RuntimeDownloadError(f"Failed to download {asset.name}: {down_exc}") from down_exc
    finally:
        if owns_session:
            http_client.close()

    # Cryptographic Integrity Verification
    computed_hex = hasher.hexdigest().lower()
    github_hex = asset.digest.split(":")[-1].strip().lower() if asset.digest else None
    pinned_hex = KNOWN_PINNED_HASHES.get(asset.name, "").lower() or None

    # Cross-verify: if both GitHub API digest and pinned hash are available, they MUST match
    if github_hex and pinned_hex and github_hex != pinned_hex:
        if part_path.exists():
            part_path.unlink()
        err_msg = (
            f"Security violation: Digest mismatch between GitHub API digest ({github_hex}) "
            f"and authoritative pinned hash ({pinned_hex}) for '{asset.name}'. Aborting."
        )
        logger.error(err_msg)
        raise RuntimeIntegrityError(err_msg)

    # Pinned hash takes precedence if available
    if pinned_hex:
        expected_hex = pinned_hex
    elif github_hex:
        expected_hex = github_hex
    else:
        expected_hex = None

    # FAIL-CLOSED: Refuse unverified extraction if no authoritative hash exists from any source
    if not expected_hex:
        if part_path.exists():
            part_path.unlink()
        err_msg = (
            f"Security violation: No authoritative SHA-256 digest available for '{asset.name}' "
            "(neither GitHub API digest nor hardcoded hash). Refusing unverified extraction."
        )
        logger.error(err_msg)
        raise RuntimeIntegrityError(err_msg)

    if computed_hex != expected_hex:
        if part_path.exists():
            part_path.unlink()
        err_msg = (
            f"SHA-256 integrity verification FAILED for '{asset.name}'. "
            f"Expected: {expected_hex}, Computed: {computed_hex}. Partial download removed."
        )
        logger.error(err_msg)
        raise RuntimeIntegrityError(err_msg)

    logger.info("SHA-256 integrity verified for %s (%s)", asset.name, computed_hex[:12])

    # Finalize download
    if final_path.exists():
        final_path.unlink()
    part_path.rename(final_path)
    return final_path


def safe_extract_zip(zip_path: Path, target_dir: Path) -> None:
    """Extract a ZIP archive strictly verifying that no member escapes target_dir.

    Args:
        zip_path: Source ZIP file path.
        target_dir: Destination directory.

    Raises:
        ZipSlipSecurityError: If any archive member path attempts directory traversal.
    """
    target_dir_resolved = target_dir.resolve()
    target_dir_resolved.mkdir(parents=True, exist_ok=True)

    with zipfile.ZipFile(zip_path, "r") as zf:
        # Pre-flight validation: check ALL members before writing any file
        for member in zf.infolist():
            member_target = (target_dir_resolved / member.filename).resolve()
            try:
                member_target.relative_to(target_dir_resolved)
            except ValueError as exc:
                raise ZipSlipSecurityError(
                    f"Security violation: Zip-slip path traversal attempt in '{zip_path.name}'. "
                    f"Archive member '{member.filename}' escapes target directory."
                ) from exc

        # Extraction
        zf.extractall(target_dir_resolved)
        logger.info("Successfully extracted %s into %s", zip_path.name, target_dir_resolved)


def safe_extract_tar(tar_path: Path, target_dir: Path) -> None:
    """Extract a tar.gz archive strictly verifying that no member escapes target_dir."""
    target_dir_resolved = target_dir.resolve()
    target_dir_resolved.mkdir(parents=True, exist_ok=True)
    with tarfile.open(tar_path, "r:*") as tf:
        members = tf.getmembers()
        if not members:
            return

        # 1. Detect single top-level directory wrapper (e.g. 'llama-b11361/')
        prefix = ""
        first_parts = {m.name.replace("\\", "/").strip("/").split("/")[0] for m in members if m.name.strip("./")}
        has_dirs_or_subpaths = any(m.isdir() or "/" in m.name.replace("\\", "/").strip("./") for m in members)
        if has_dirs_or_subpaths and len(first_parts) == 1:
            p = next(iter(first_parts))
            if p and p not in (".", ".."):
                prefix = p + "/"

        # 2. Pre-flight security validation
        validated: List[tuple[tarfile.TarInfo, Path, str]] = []
        for m in members:
            name = m.name.replace("\\", "/").strip("/")
            if prefix and name.startswith(prefix):
                rel = name[len(prefix):].strip("/")
            elif prefix and name == prefix.rstrip("/"):
                continue
            else:
                rel = name.strip("/")

            if not rel:
                continue

            if m.isdev() or m.ischr() or m.isblk() or m.isfifo() or m.islnk():
                raise ZipSlipSecurityError(f"Security violation: Invalid or hardlink member '{m.name}'.")

            raw_dest = Path(os.path.normpath(str(target_dir_resolved / rel)))
            try:
                raw_dest.relative_to(target_dir_resolved)
            except ValueError as exc:
                raise ZipSlipSecurityError(f"Tar-slip path traversal attempt in '{tar_path.name}': '{m.name}'") from exc

            dest = raw_dest.parent.resolve() / raw_dest.name
            try:
                dest.relative_to(target_dir_resolved)
            except ValueError as exc:
                raise ZipSlipSecurityError(f"Tar-slip path traversal attempt in '{tar_path.name}': '{m.name}'") from exc

            if m.issym():
                if os.path.isabs(m.linkname) or m.linkname.startswith(("/", "\\")):
                    raise ZipSlipSecurityError(f"Absolute symlink target in '{tar_path.name}': '{m.linkname}'")
                link_dest = (dest.parent / m.linkname).resolve()
                try:
                    link_dest.relative_to(target_dir_resolved)
                except ValueError as exc:
                    raise ZipSlipSecurityError(f"Symlink escapes target directory: '{m.name}' -> '{m.linkname}'") from exc

            validated.append((m, dest, rel))

        # 3. Pass 1: Extract directories and regular files
        for m, dest, _ in validated:
            if m.isdir():
                if dest.is_symlink():
                    try:
                        dest.unlink()
                    except OSError:
                        pass
                dest.mkdir(parents=True, exist_ok=True)
            elif m.isreg():
                dest.parent.mkdir(parents=True, exist_ok=True)
                if dest.is_symlink():
                    try:
                        dest.unlink()
                    except OSError:
                        pass
                f_in = tf.extractfile(m)
                if f_in is not None:
                    with f_in, open(dest, "wb") as f_out:
                        shutil.copyfileobj(f_in, f_out)
                is_executable = (
                    dest.name == "llama-server"
                    or dest.name.startswith("llama-")
                    or dest.name.endswith(".so")
                    or ".so." in dest.name
                    or bool(m.mode & 0o111)
                )
                mode = 0o755 if is_executable else 0o644
                try:
                    os.chmod(dest, mode)
                except OSError:
                    pass


        # 4. Pass 2: Extract symlinks last
        for m, dest, _ in validated:
            if m.issym():
                dest.parent.mkdir(parents=True, exist_ok=True)
                if dest.is_symlink() or dest.exists():
                    try:
                        dest.unlink()
                    except OSError:
                        pass
                try:
                    os.symlink(m.linkname, dest)
                except OSError:
                    # Windows fallback for non-elevated symlinks
                    src = (dest.parent / m.linkname).resolve()
                    if src.is_file():
                        shutil.copyfile(src, dest)


def safe_extract_archive(archive_path: Path, target_dir: Path) -> None:
    """Extract an archive (.zip or .tar.gz / .tgz) with Zip-Slip / Tar-Slip protection.

    Args:
        archive_path: Path to the archive.
        target_dir: Target extraction directory.

    Raises:
        ValueError: If archive format is unsupported.
        ZipSlipSecurityError: If an archive member attempts directory traversal.
    """
    name_lower = archive_path.name.lower()
    if name_lower.endswith(".zip"):
        safe_extract_zip(archive_path, target_dir)
    elif name_lower.endswith((".tar.gz", ".tgz")):
        safe_extract_tar(archive_path, target_dir)
    else:
        raise ValueError(
            f"Unsupported archive format: '{archive_path.name}'. Supported formats: .zip, .tar.gz, .tgz"
        )


def validate_runtime_binary(exe_path: Path) -> bool:
    """Execute minimal sanity check to confirm the binary can initialize on this machine.

    Tests that dynamic libraries (e.g. CUDA runtime / Vulkan loaders) resolve properly
    without a fatal DLL loader crash or missing dependency error. Suppresses Windows
    crash-report modal dialogs (WerFault) and enforces a strict 5.0s execution timeout.

    Args:
        exe_path: Path to llama-server executable.

    Returns:
        bool: True if execution succeeded cleanly.
    """
    if not exe_path.is_file():
        return False

    run_kwargs: Dict[str, Any] = {
        "stdout": subprocess.PIPE,
        "stderr": subprocess.PIPE,
        "timeout": 5.0,
        "cwd": str(exe_path.parent),
    }
    if sys.platform == "win32":
        run_kwargs["creationflags"] = getattr(subprocess, "CREATE_NO_WINDOW", 0)
    else:
        sub_env = os.environ.copy()
        runtime_dir_str = str(exe_path.parent)
        valid_paths = [runtime_dir_str] if (os.path.isabs(runtime_dir_str) or posixpath.isabs(runtime_dir_str)) else []
        existing_ld = sub_env.get("LD_LIBRARY_PATH", "")
        if existing_ld:
            for p in existing_ld.split(":"):
                p_clean = p.strip()
                if p_clean and (os.path.isabs(p_clean) or posixpath.isabs(p_clean)):
                    valid_paths.append(p_clean)
        sub_env["LD_LIBRARY_PATH"] = ":".join(valid_paths)
        run_kwargs["env"] = sub_env

    with _ERROR_MODE_LOCK:
        # Suppress Windows crash-report dialogs (SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX)
        prev_mode = None
        if sys.platform == "win32":
            try:
                import ctypes
                # Query existing mode to preserve any existing process flags (e.g. SEM_NOOPENFILEERRORBOX)
                prev_mode = ctypes.windll.kernel32.GetErrorMode()
                # 0x0001 = SEM_FAILCRITICALERRORS, 0x0002 = SEM_NOGPFAULTERRORBOX
                ctypes.windll.kernel32.SetErrorMode(prev_mode | 0x0001 | 0x0002)
            except Exception as err_exc:
                logger.debug("GetErrorMode unavailable, using SetErrorMode directly: %s", err_exc)
                try:
                    import ctypes
                    prev_mode = ctypes.windll.kernel32.SetErrorMode(0x0001 | 0x0002)
                except Exception as set_exc:
                    logger.debug("Failed to set Win32 error mode: %s", set_exc)

        try:
            # Try --version first, then -h
            for flag in ("--version", "-h"):
                try:
                    res = subprocess.run(
                        [str(exe_path), flag],
                        **run_kwargs,
                    )
                    if res.returncode == 0:
                        return True
                    # Detect missing DLL (STATUS_DLL_NOT_FOUND = 0xC0000135 on Windows)
                    if (res.returncode & 0xFFFFFFFF) == 0xC0000135:
                        raise RuntimeValidationError(
                            "Runtime failed to launch because Microsoft Visual C++ 2015–2022 Redistributable (x64) is missing. "
                            "Please install the free Microsoft Visual C++ Redistributable (x64) from Microsoft and retry."
                        )
                except subprocess.TimeoutExpired:
                    logger.warning("Runtime validation timed out after 5.0s for %s with %s", exe_path, flag)
                    # On hang/timeout, abort immediately; do not wait another 5s for -h
                    return False
                except RuntimeValidationError:
                    raise
                except Exception as exc:
                    logger.debug("Runtime validation check '%s' failed: %s", flag, exc)

            return False
        finally:
            if prev_mode is not None:
                try:
                    import ctypes
                    ctypes.windll.kernel32.SetErrorMode(prev_mode)
                except Exception as restore_exc:
                    logger.debug("Failed to restore Win32 error mode: %s", restore_exc)


def is_runtime_installed(tag: str = PINNED_LLAMA_BUILD, backend: str = "cuda") -> bool:
    """Determine whether a valid, verified runtime installation already exists on disk.

    Zero network calls. Validates manifest.json, build tag, and executable presence.

    Args:
        tag: Build tag.
        backend: Runtime backend.

    Returns:
        bool: True if fully installed and ready for immediate launch.
    """
    tag = tag.strip()
    backend = backend.strip()
    if tag.lower() in ("cuda", "vulkan", "cpu") and backend.lower() not in ("cuda", "vulkan", "cpu"):
        tag, backend = backend, tag

    runtime_dir = get_runtime_dir(tag, backend)
    manifest_path = runtime_dir / "manifest.json"
    exe_path = runtime_dir / _get_exe_name()

    if not runtime_dir.is_dir() or not manifest_path.is_file() or not exe_path.is_file():
        return False

    try:
        manifest_data = json.loads(manifest_path.read_text(encoding="utf-8"))
        if manifest_data.get("tag") == tag and manifest_data.get("backend") == backend.lower():
            return True
    except Exception as exc:
        logger.debug("Failed to read runtime manifest %s: %s", manifest_path, exc)

    return False


def get_installed_runtime_path(tag: str = PINNED_LLAMA_BUILD, backend: str = "cuda") -> Optional[Path]:
    """Return the absolute path to the installed llama-server executable, or None."""
    tag = tag.strip()
    backend = backend.strip()
    if tag.lower() in ("cuda", "vulkan", "cpu") and backend.lower() not in ("cuda", "vulkan", "cpu"):
        tag, backend = backend, tag

    if is_runtime_installed(tag, backend):
        return get_runtime_dir(tag, backend) / _get_exe_name()
    return None


def resolve_effective_server_path(settings: Optional[Any] = None) -> Optional[str]:
    """Resolve the effective llama-server binary path based on runtime_mode.

    In 'custom' mode: returns the configured manual path (llama_server_path).
    In 'managed' mode: resolves the target backend (override or cached hardware profile)
    and retrieves the verified managed binary path from disk.

    Returns:
        Optional[str]: Absolute path string to the executable, or None if unconfigured/uninstalled.
    """
    if settings is None:
        return None

    if getattr(settings, "runtime_mode", "managed") == "custom":
        return getattr(settings, "llama_server_path", None)

    backend = getattr(settings, "managed_backend_override", "auto")
    if backend == "auto":
        from core.hardware import get_cached_hardware_profile

        profile = get_cached_hardware_profile()
        backend = profile.recommended_backend if profile is not None else "cpu"

    installed_path = get_installed_runtime_path(backend=backend)
    return str(installed_path) if installed_path is not None else None


def ensure_runtime(
    backend: str,
    tag: str = PINNED_LLAMA_BUILD,
    session: Optional[requests.Session] = None,
    progress_callback: Optional[Callable[..., None]] = None,
    force: bool = False,
) -> Path:
    """Ensure the target runtime is installed and verified, downloading only if needed.

    Orchestration Flow:
    1. Check if valid runtime is already installed on disk -> return immediately if so (unless force=True).
    2. Query GitHub Releases API for the pinned tag metadata.
    3. Stream download each required archive to downloads/ with incremental SHA-256 verification.
    4. Safely extract archives into an isolated temporary staging subdirectory.
    5. Perform post-install sanity check executing `llama-server --version`.
    6. Write manifest.json recording installation metadata.
    7. Atomically rename/move staging subdirectory to final versioned path.
    8. On any failure: clean up staging directory and partial files immediately.

    Args:
        backend: Target backend ('cuda', 'vulkan', 'cpu').
        tag: Pinned release tag.
        session: Optional HTTP session.
        progress_callback: Optional callback(stage_message, bytes_done, total_bytes).
        force: If True, bypasses the idempotency check and forces a fresh download,
            verification, extraction, and installation even if already installed.

    Returns:
        Path: Path to the ready-to-execute llama-server binary.

    Raises:
        RuntimeManagerError: If resolution, download, extraction, or validation fails.
    """
    clean_backend = backend.strip().lower()
    clean_tag = tag.strip()

    if not force:
        existing = get_installed_runtime_path(clean_tag, clean_backend)
        if existing is not None:
            if validate_runtime_binary(existing):
                logger.info("Runtime %s-%s already installed and verified at %s", clean_tag, clean_backend, existing)
                return existing
            logger.warning("Installed runtime at %s failed binary validation; re-downloading...", existing)

    with _ENSURE_RUNTIME_LOCK:
        if not force:
            existing = get_installed_runtime_path(clean_tag, clean_backend)
            if existing is not None and validate_runtime_binary(existing):
                logger.info("Runtime %s-%s already installed and verified at %s", clean_tag, clean_backend, existing)
                return existing

        runtime_dir = get_runtime_dir(clean_tag, clean_backend)
        base_dir = get_runtime_base_dir()
        downloads_dir = base_dir / "downloads"
        staging_dir = base_dir / f"staging_{clean_tag}_{clean_backend}_{uuid.uuid4().hex[:8]}"
        downloaded_archives: List[Path] = []

        exe_name = _get_exe_name()

        try:
            required_names = resolve_asset_names(clean_backend, clean_tag)

            if progress_callback:
                progress_callback("Resolving release assets...", 0, 0)

            assets_metadata = fetch_release_assets_metadata(clean_tag, session=session)

            for asset_name in required_names:
                if asset_name not in assets_metadata:
                    raise RuntimeDownloadError(
                        f"Required release asset '{asset_name}' not found in GitHub release '{clean_tag}'"
                    )

            # Pre-flight disk space assertion before download and extraction
            total_download_bytes = sum(assets_metadata[name].size for name in required_names)
            required_space = max(total_download_bytes * 3, 150 * 1024 * 1024)
            downloads_dir.mkdir(parents=True, exist_ok=True)
            disk_stat = shutil.disk_usage(downloads_dir)
            if disk_stat.free < required_space:
                raise OSError(
                    f"Insufficient disk space for runtime download: {disk_stat.free} bytes available, "
                    f"{required_space} bytes required"
                )

            total_assets = len(required_names)
            for idx, asset_name in enumerate(required_names, 1):
                asset_info = assets_metadata[asset_name]

                def _asset_progress(done: int, total: int, _name: str = asset_name, _idx: int = idx) -> None:
                    if progress_callback:
                        msg = (
                            f"Downloading [{_idx}/{total_assets}] {_name}..."
                            if total_assets > 1
                            else f"Downloading {_name}..."
                        )
                        try:
                            progress_callback(msg, done, total, part=_idx, total_parts=total_assets)
                        except TypeError:
                            progress_callback(msg, done, total)

                archive_path = download_and_verify_asset(
                    asset=asset_info,
                    dest_dir=downloads_dir,
                    session=session,
                    progress_callback=_asset_progress,
                )
                downloaded_archives.append(archive_path)

            if staging_dir.exists():
                shutil.rmtree(staging_dir, ignore_errors=True)
            staging_dir.mkdir(parents=True, exist_ok=True)

            total_archives = len(downloaded_archives)
            for idx, archive in enumerate(downloaded_archives, 1):
                if progress_callback:
                    msg = (
                        f"Extracting [{idx}/{total_archives}] {archive.name}..."
                        if total_archives > 1
                        else f"Extracting {archive.name}..."
                    )
                    try:
                        progress_callback(msg, 0, 0, part=idx, total_parts=total_archives)
                    except TypeError:
                        progress_callback(msg, 0, 0)
                safe_extract_archive(archive, staging_dir)

            staging_exe = staging_dir / exe_name
            if not sys.platform.startswith("win32") and staging_exe.exists():
                try:
                    os.chmod(staging_exe, staging_exe.stat().st_mode | 0o755)
                except OSError:
                    pass
            if not staging_exe.is_file():
                raise RuntimeValidationError(
                    f"Extraction completed but executable '{exe_name}' was not found in archive."
                )

            if progress_callback:
                progress_callback("Verifying runtime binary...", 0, 0)

            if not validate_runtime_binary(staging_exe):
                raise RuntimeValidationError(
                    f"Runtime binary verification failed: '{staging_exe}' failed to execute. "
                    "Check for missing system dependencies or driver incompatibility."
                )

            manifest = {
                "tag": clean_tag,
                "backend": clean_backend,
                "executable": exe_name,
                "installed_at": datetime.now(timezone.utc).isoformat(),
                "assets": required_names,
            }
            manifest_path = staging_dir / "manifest.json"
            manifest_path.write_text(json.dumps(manifest, indent=2), encoding="utf-8")

            if runtime_dir.exists():
                backup_dir = base_dir / f"{runtime_dir.name}_old_{uuid.uuid4().hex[:6]}"
                runtime_dir.rename(backup_dir)
                try:
                    staging_dir.rename(runtime_dir)
                    shutil.rmtree(backup_dir, ignore_errors=True)
                except Exception:
                    if backup_dir.exists() and not runtime_dir.exists():
                        backup_dir.rename(runtime_dir)
                    raise
            else:
                staging_dir.rename(runtime_dir)

            final_exe = runtime_dir / exe_name
            logger.info("Managed runtime successfully installed: %s", final_exe)
            return final_exe

        except Exception as exc:
            if staging_dir.exists():
                shutil.rmtree(staging_dir, ignore_errors=True)
            logger.error("Failed to ensure runtime %s-%s: %s", clean_tag, clean_backend, exc)
            raise
        finally:
            # Clean up temporary downloaded archive files unconditionally (hygiene on success & failure)
            for archive in downloaded_archives:
                try:
                    if archive.is_file():
                        archive.unlink()
                except Exception as cleanup_err:
                    logger.debug("Failed to remove downloaded archive %s: %s", archive, cleanup_err)

