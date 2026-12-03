"""Unit and functional tests for the runtime manager and verified downloader."""

import hashlib
import io
import json
from pathlib import Path
import subprocess
import sys
from typing import Any
from unittest.mock import MagicMock, patch
import zipfile

import pytest
import requests

from core.runtime_manager import (
    ReleaseAssetInfo,
    RuntimeDownloadError,
    RuntimeIntegrityError,
    RuntimeValidationError,
    ZipSlipSecurityError,
    download_and_verify_asset,
    ensure_runtime,
    fetch_release_assets_metadata,
    get_installed_runtime_path,
    get_runtime_dir,
    is_runtime_installed,
    resolve_asset_names,
    safe_extract_zip,
    validate_runtime_binary,
)

def _create_test_zip(files: dict[str, bytes]) -> bytes:
    """Helper to create an in-memory zip archive."""
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", zipfile.ZIP_DEFLATED) as zf:
        for name, data in files.items():
            zf.writestr(name, data)
    return buf.getvalue()


# Asset Resolution Tests

def test_resolve_asset_names_windows(monkeypatch: pytest.MonkeyPatch) -> None:
    """Verify correct archive mapping per backend on Windows."""
    monkeypatch.setattr(sys, "platform", "win32")
    # CUDA requires companion cudart
    cuda_assets = resolve_asset_names("cuda", "b11361")
    assert len(cuda_assets) == 2
    assert "llama-b11361-bin-win-cuda-12.4-x64.zip" in cuda_assets
    assert "cudart-llama-bin-win-cuda-12.4-x64.zip" in cuda_assets

    # Vulkan is self-contained
    vulkan_assets = resolve_asset_names("vulkan", "b11361")
    assert vulkan_assets == ["llama-b11361-bin-win-vulkan-x64.zip"]

    # CPU is self-contained
    cpu_assets = resolve_asset_names("cpu", "b11361")
    assert cpu_assets == ["llama-b11361-bin-win-cpu-x64.zip"]

    with pytest.raises(ValueError, match="Unsupported runtime backend"):
        resolve_asset_names("metal", "b11361")






# Release Metadata Fetching Tests

def test_fetch_release_assets_metadata_success() -> None:
    """Verify release metadata parsing and digest resolution."""
    mock_payload = {
        "tag_name": "b11361",
        "assets": [
            {
                "name": "llama-b11361-bin-win-vulkan-x64.zip",
                "browser_download_url": "https://github.com/mock/download/vulkan.zip",
                "size": 31675441,
                "digest": "sha256:5a0825d7d8f0e27aaf9b1afb0712dc41c384876f36a45b81dc222c90b1b41994",
            },
            {
                "name": "llama-b11361-bin-win-cpu-x64.zip",
                "browser_download_url": "https://github.com/mock/download/cpu.zip",
                "size": 18429489,
                # Intentionally missing digest to test fallback to KNOWN_PINNED_HASHES
            },
        ],
    }

    mock_resp = MagicMock()
    mock_resp.status_code = 200
    mock_resp.json.return_value = mock_payload

    mock_session = MagicMock(spec=requests.Session)
    mock_session.get.return_value = mock_resp

    assets = fetch_release_assets_metadata(tag="b11361", session=mock_session)
    assert len(assets) == 2

    vulkan_asset = assets["llama-b11361-bin-win-vulkan-x64.zip"]
    assert vulkan_asset.size == 31675441
    assert "5a0825d7" in (vulkan_asset.digest or "")

    cpu_asset = assets["llama-b11361-bin-win-cpu-x64.zip"]
    # Fallback to known hash
    assert "0e0a61a1" in (cpu_asset.digest or "")


def test_fetch_release_assets_metadata_errors() -> None:
    """Verify HTTP errors raise RuntimeDownloadError."""
    mock_session = MagicMock(spec=requests.Session)

    # 404 Not Found
    resp_404 = MagicMock()
    resp_404.status_code = 404
    mock_session.get.return_value = resp_404
    with pytest.raises(RuntimeDownloadError, match="not found"):
        fetch_release_assets_metadata("nonexistent-tag", session=mock_session)

    # 403 Rate Limit
    resp_403 = MagicMock()
    resp_403.status_code = 403
    mock_session.get.return_value = resp_403
    with pytest.raises(RuntimeDownloadError, match="rate limit"):
        fetch_release_assets_metadata("b11361", session=mock_session)


# Download & Integrity Verification Tests

def test_download_and_verify_asset_success(tmp_path: Path) -> None:
    """Verify streaming download with matching SHA-256 succeeds."""
    content = b"Mock valid archive data 12345"
    digest = hashlib.sha256(content).hexdigest()

    asset = ReleaseAssetInfo(
        name="test-asset.zip",
        download_url="https://example.com/test-asset.zip",
        size=len(content),
        digest=f"sha256:{digest}",
    )

    mock_resp = MagicMock()
    mock_resp.status_code = 200
    mock_resp.headers = {"Content-Length": str(len(content))}
    mock_resp.iter_content.return_value = [content[:10], content[10:]]
    mock_resp.__enter__.return_value = mock_resp

    mock_session = MagicMock(spec=requests.Session)
    mock_session.get.return_value = mock_resp

    progress_events = []
    def on_progress(done: int, total: int) -> None:
        progress_events.append((done, total))

    out_file = download_and_verify_asset(
        asset=asset,
        dest_dir=tmp_path,
        session=mock_session,
        progress_callback=on_progress,
    )

    assert out_file.is_file()
    assert out_file.read_bytes() == content
    assert not (tmp_path / "test-asset.zip.part").exists()
    assert len(progress_events) == 2


def test_download_and_verify_asset_corrupted_payload_refuses_extraction(tmp_path: Path) -> None:
    """Corrupted download payload raises RuntimeIntegrityError and cleans up .part file."""
    real_content = b"Legitimate content"
    real_digest = hashlib.sha256(real_content).hexdigest()

    corrupted_content = b"Tampered or truncated content!"

    asset = ReleaseAssetInfo(
        name="corrupted-asset.zip",
        download_url="https://example.com/corrupted.zip",
        size=len(corrupted_content),
        digest=f"sha256:{real_digest}",  # Expects real digest, gets corrupted
    )

    mock_resp = MagicMock()
    mock_resp.status_code = 200
    mock_resp.headers = {"Content-Length": str(len(corrupted_content))}
    mock_resp.iter_content.return_value = [corrupted_content]
    mock_resp.__enter__.return_value = mock_resp

    mock_session = MagicMock(spec=requests.Session)
    mock_session.get.return_value = mock_resp

    with pytest.raises(RuntimeIntegrityError, match="integrity verification FAILED"):
        download_and_verify_asset(asset=asset, dest_dir=tmp_path, session=mock_session)

    # Invariant: Neither final archive nor .part file should remain on disk
    assert not (tmp_path / "corrupted-asset.zip").exists()
    assert not (tmp_path / "corrupted-asset.zip.part").exists()


def test_download_and_verify_asset_github_digest_missing_hardcoded_present(tmp_path: Path) -> None:
    """If GitHub API digest is missing, verification succeeds using KNOWN_PINNED_HASHES alone."""
    content = b"Mock archive bytes with hardcoded hash only"
    digest = hashlib.sha256(content).hexdigest()

    asset = ReleaseAssetInfo(
        name="llama-b11361-bin-win-test-x64.zip",
        download_url="https://example.com/asset.zip",
        size=len(content),
        digest=None,  # GitHub API did not provide a digest!
    )

    mock_resp = MagicMock()
    mock_resp.status_code = 200
    mock_resp.headers = {"Content-Length": str(len(content))}
    mock_resp.iter_content.return_value = [content]
    mock_resp.__enter__.return_value = mock_resp

    mock_session = MagicMock(spec=requests.Session)
    mock_session.get.return_value = mock_resp

    with patch.dict("core.runtime_manager.KNOWN_PINNED_HASHES", {asset.name: digest}):
        out_file = download_and_verify_asset(asset=asset, dest_dir=tmp_path, session=mock_session)
        assert out_file.is_file()
        assert out_file.read_bytes() == content


def test_download_and_verify_asset_both_missing_refuses(tmp_path: Path) -> None:
    """If BOTH GitHub API digest and hardcoded hash are missing, verification fails closed."""
    content = b"Untrusted archive bytes with no hash anywhere"

    asset = ReleaseAssetInfo(
        name="untrusted-unhashed-asset.zip",
        download_url="https://example.com/untrusted.zip",
        size=len(content),
        digest=None,  # Neither GitHub API...
    )

    mock_resp = MagicMock()
    mock_resp.status_code = 200
    mock_resp.headers = {"Content-Length": str(len(content))}
    mock_resp.iter_content.return_value = [content]
    mock_resp.__enter__.return_value = mock_resp

    mock_session = MagicMock(spec=requests.Session)
    mock_session.get.return_value = mock_resp

    # Ensure asset.name is NOT in KNOWN_PINNED_HASHES
    with pytest.raises(RuntimeIntegrityError, match="Security violation: No authoritative SHA-256 digest available"):
        download_and_verify_asset(asset=asset, dest_dir=tmp_path, session=mock_session)

    # Invariant: Must fail closed - refuse to keep archive or partial file
    assert not (tmp_path / "untrusted-unhashed-asset.zip").exists()
    assert not (tmp_path / "untrusted-unhashed-asset.zip.part").exists()


def test_download_and_verify_asset_cross_verify_mismatch_refuses(tmp_path: Path) -> None:
    """If GitHub API digest and authoritative pinned hash contradict each other, refuse extraction."""
    content = b"Archive bytes"
    github_hash = "aaaa" * 16
    pinned_hash = "bbbb" * 16

    asset = ReleaseAssetInfo(
        name="mismatch-asset.zip",
        download_url="https://example.com/mismatch.zip",
        size=len(content),
        digest=f"sha256:{github_hash}",
    )

    mock_resp = MagicMock()
    mock_resp.status_code = 200
    mock_resp.headers = {"Content-Length": str(len(content))}
    mock_resp.iter_content.return_value = [content]
    mock_resp.__enter__.return_value = mock_resp

    mock_session = MagicMock(spec=requests.Session)
    mock_session.get.return_value = mock_resp

    with patch.dict("core.runtime_manager.KNOWN_PINNED_HASHES", {asset.name: pinned_hash}):
        with pytest.raises(RuntimeIntegrityError, match="Digest mismatch between GitHub API digest"):
            download_and_verify_asset(asset=asset, dest_dir=tmp_path, session=mock_session)

    assert not (tmp_path / "mismatch-asset.zip").exists()
    assert not (tmp_path / "mismatch-asset.zip.part").exists()


def test_download_and_verify_asset_pinned_hash_mandatory(tmp_path: Path) -> None:
    """Verify that if an asset is in KNOWN_PINNED_HASHES, verification MUST match that hash."""
    content = b"Attacker tampered archive"
    tampered_digest = hashlib.sha256(content).hexdigest()
    legit_pinned_hash = "cccc" * 16

    # Scenario: GitHub API is compromised or spoofed to return tampered_digest matching content,
    # but KNOWN_PINNED_HASHES contains legit_pinned_hash.
    asset = ReleaseAssetInfo(
        name="llama-b11361-bin-win-test-x64.zip",
        download_url="https://example.com/asset.zip",
        size=len(content),
        digest=f"sha256:{tampered_digest}",
    )

    mock_resp = MagicMock()
    mock_resp.status_code = 200
    mock_resp.headers = {"Content-Length": str(len(content))}
    mock_resp.iter_content.return_value = [content]
    mock_resp.__enter__.return_value = mock_resp

    mock_session = MagicMock(spec=requests.Session)
    mock_session.get.return_value = mock_resp

    with patch.dict("core.runtime_manager.KNOWN_PINNED_HASHES", {asset.name: legit_pinned_hash}):
        # Cross-verification MUST abort due to mismatch between GitHub digest and pinned hash
        with pytest.raises(RuntimeIntegrityError, match="Digest mismatch between GitHub API digest"):
            download_and_verify_asset(asset=asset, dest_dir=tmp_path, session=mock_session)

        # Even if GitHub API omitted digest entirely, verification MUST match pinned hash, not tampered content
        asset_no_gh_digest = ReleaseAssetInfo(
            name="llama-b11361-bin-win-test-x64.zip",
            download_url="https://example.com/asset.zip",
            size=len(content),
            digest=None,
        )
        with pytest.raises(RuntimeIntegrityError, match="SHA-256 integrity verification FAILED"):
            download_and_verify_asset(asset=asset_no_gh_digest, dest_dir=tmp_path, session=mock_session)





# Safe Extraction & Zip-Slip Protection Tests

def test_safe_extract_zip_valid(tmp_path: Path) -> None:
    """Safe extraction unpacks clean members without error."""
    zip_bytes = _create_test_zip({
        "llama-server.exe": b"fake-exe",
        "nested/dependency.dll": b"fake-dll",
    })
    zip_path = tmp_path / "test.zip"
    zip_path.write_bytes(zip_bytes)

    dest_dir = tmp_path / "extracted"
    safe_extract_zip(zip_path, dest_dir)

    assert (dest_dir / "llama-server.exe").read_bytes() == b"fake-exe"
    assert (dest_dir / "nested" / "dependency.dll").read_bytes() == b"fake-dll"


def test_safe_extract_zip_slip_rejection(tmp_path: Path) -> None:
    """Zip-slip malicious member path raises ZipSlipSecurityError and extracts nothing."""
    dest_dir = tmp_path / "safe_dir"
    dest_dir.mkdir()

    # Craft an archive with directory traversal member
    zip_path = tmp_path / "evil.zip"
    with zipfile.ZipFile(zip_path, "w") as zf:
        zf.writestr("../../evil_payload.exe", b"malicious data")

    with pytest.raises(ZipSlipSecurityError, match="Zip-slip path traversal"):
        safe_extract_zip(zip_path, dest_dir)

    # Invariant: Escaped target file must NOT be written
    assert not (tmp_path / "evil_payload.exe").exists()





# Post-Install Binary Validation Tests

def test_validate_runtime_binary(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Verify validation check executes minimal invocation."""
    monkeypatch.setattr(sys, "platform", "win32")
    monkeypatch.setattr(subprocess, "CREATE_NO_WINDOW", 0, raising=False)
    exe = tmp_path / "fake-server.exe"
    exe.write_bytes(b"MZ...")

    # Success case: returns 0
    with patch("subprocess.run") as mock_run:
        mock_run.return_value = MagicMock(returncode=0)
        assert validate_runtime_binary(exe) is True
        expected_flags = subprocess.CREATE_NO_WINDOW if sys.platform == "win32" else 0
        mock_run.assert_called_with(
            [str(exe), "--version"],
            stdout=-1,
            stderr=-1,
            timeout=5.0,
            creationflags=expected_flags,
            cwd=str(exe.parent),
        )

    # Failure case: returns non-zero on both --version and -h
    with patch("subprocess.run") as mock_run:
        mock_run.return_value = MagicMock(returncode=1)
        assert validate_runtime_binary(exe) is False

    # Missing file
    assert validate_runtime_binary(tmp_path / "missing.exe") is False

    # Missing VC++ DLL case: returns -1073741515 (0xC0000135 / STATUS_DLL_NOT_FOUND)
    with patch("subprocess.run") as mock_run:
        mock_run.return_value = MagicMock(returncode=-1073741515)
        with pytest.raises(RuntimeValidationError, match="Microsoft Visual C\\+\\+ 2015–2022 Redistributable \\(x64\\)"):
            validate_runtime_binary(exe)





def test_validate_runtime_binary_timeout_hang(tmp_path: Path) -> None:
    """Verify that a hanging binary triggers the 5s timeout, aborts cleanly, and returns False."""
    exe = tmp_path / "hanging-server.exe"
    exe.write_bytes(b"MZ...")

    with patch("subprocess.run", side_effect=subprocess.TimeoutExpired(cmd=[str(exe), "--version"], timeout=5.0)) as mock_run:
        assert validate_runtime_binary(exe) is False
        # Invariant: On timeout, must abort immediately without trying second flag (-h)
        assert mock_run.call_count == 1


def test_validate_runtime_binary_restores_error_mode(tmp_path: Path) -> None:
    """Verify validate_runtime_binary restores original Win32 error mode on success, failure, and timeout."""
    if sys.platform != "win32":
        pytest.skip("Win32 SetErrorMode is Windows-only")

    exe = tmp_path / "test-server.exe"
    exe.write_bytes(b"MZ...")

    import ctypes
    initial_mode = ctypes.windll.kernel32.GetErrorMode()

    # 1. Success path
    with patch("subprocess.run", return_value=MagicMock(returncode=0)):
        res = validate_runtime_binary(exe)
        assert res is True
        assert ctypes.windll.kernel32.GetErrorMode() == initial_mode

    # 2. Failure path (non-zero return code)
    with patch("subprocess.run", return_value=MagicMock(returncode=1)):
        res = validate_runtime_binary(exe)
        assert res is False
        assert ctypes.windll.kernel32.GetErrorMode() == initial_mode

    # 3. Timeout / Hang path
    with patch("subprocess.run", side_effect=subprocess.TimeoutExpired(cmd=[str(exe), "--version"], timeout=5.0)):
        res = validate_runtime_binary(exe)
        assert res is False
        assert ctypes.windll.kernel32.GetErrorMode() == initial_mode

    # 4. Unexpected exception path
    with patch("subprocess.run", side_effect=OSError("Process spawn failure")):
        res = validate_runtime_binary(exe)
        assert res is False
        assert ctypes.windll.kernel32.GetErrorMode() == initial_mode


# Idempotency & Cache Verification Tests

def test_is_runtime_installed_and_path(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Verify detection of cached installed runtimes."""
    monkeypatch.setattr(sys, "platform", "win32")
    with patch("core.runtime_manager.get_runtime_base_dir", return_value=tmp_path):
        target_dir = tmp_path / "b11361-cuda"
        target_dir.mkdir(parents=True)

        exe_name = "llama-server.exe"
        exe = target_dir / exe_name
        exe.write_bytes(b"bin")

        manifest = target_dir / "manifest.json"
        manifest.write_text(json.dumps({"tag": "b11361", "backend": "cuda"}), encoding="utf-8")

        assert is_runtime_installed("b11361", "cuda") is True
        installed_path = get_installed_runtime_path("b11361", "cuda")
        assert installed_path == exe

        # Different backend or missing manifest returns False
        assert is_runtime_installed("b11361", "vulkan") is False
        assert get_installed_runtime_path("b11361", "vulkan") is None


# End-to-End Orchestration & Failure Recovery Tests

def test_ensure_runtime_end_to_end_mocked(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Verify complete download, verification, extraction, and manifest creation flow."""
    monkeypatch.setattr(sys, "platform", "win32")
    with patch("core.runtime_manager.get_runtime_base_dir", return_value=tmp_path):
        exe_name = "llama-server.exe"
        zip_bytes = _create_test_zip({exe_name: b"mock binary", "lib.dll": b"lib"})
        zip_digest = hashlib.sha256(zip_bytes).hexdigest()

        mock_meta = {
            "llama-b11361-bin-win-cpu-x64.zip": ReleaseAssetInfo(
                name="llama-b11361-bin-win-cpu-x64.zip",
                download_url="https://mock/cpu.zip",
                size=len(zip_bytes),
                digest=f"sha256:{zip_digest}",
            )
        }

        mock_resp = MagicMock()
        mock_resp.status_code = 200
        mock_resp.headers = {"Content-Length": str(len(zip_bytes))}
        mock_resp.iter_content.return_value = [zip_bytes]
        mock_resp.__enter__.return_value = mock_resp

        mock_session = MagicMock(spec=requests.Session)
        mock_session.get.return_value = mock_resp

        with (
            patch("core.runtime_manager.fetch_release_assets_metadata", return_value=mock_meta),
            patch("core.runtime_manager.validate_runtime_binary", return_value=True),
            patch.dict("core.runtime_manager.KNOWN_PINNED_HASHES", {"llama-b11361-bin-win-cpu-x64.zip": zip_digest}),
        ):
            final_exe = ensure_runtime(backend="cpu", tag="b11361", session=mock_session)

            assert final_exe.is_file()
            assert final_exe.name == exe_name
            runtime_dir = get_runtime_dir("b11361", "cpu")
            assert (runtime_dir / "manifest.json").is_file()
            # Verify downloaded archive was cleaned up from downloads folder (Priority 3 hygiene)
            assert not (tmp_path / "downloads" / "llama-b11361-bin-win-cpu-x64.zip").exists()

            # Calling a second time without force must hit cache and do zero network calls
            mock_session.get.reset_mock()
            cached_exe = ensure_runtime(backend="cpu", tag="b11361", session=mock_session)
            assert cached_exe == final_exe
            mock_session.get.assert_not_called()

            # Calling a third time with force=True MUST bypass cache and re-download
            mock_session.get.reset_mock()
            forced_exe = ensure_runtime(backend="cpu", tag="b11361", session=mock_session, force=True)
            assert forced_exe == final_exe
            mock_session.get.assert_called_once()


def test_ensure_runtime_insufficient_disk_space_raises(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Pre-flight disk space assertion raises OSError before downloading."""
    monkeypatch.setattr(sys, "platform", "win32")
    with patch("core.runtime_manager.get_runtime_base_dir", return_value=tmp_path):
        mock_meta = {
            "llama-b11361-bin-win-cpu-x64.zip": ReleaseAssetInfo(
                name="llama-b11361-bin-win-cpu-x64.zip",
                download_url="https://mock/cpu.zip",
                size=1024,
                digest="sha256:abc",
            )
        }
        mock_session = MagicMock(spec=requests.Session)
        mock_usage = MagicMock(free=1024)
        with (
            patch("core.runtime_manager.fetch_release_assets_metadata", return_value=mock_meta),
            patch("shutil.disk_usage", return_value=mock_usage),
            pytest.raises(OSError, match="Insufficient disk space"),
        ):
            ensure_runtime(backend="cpu", tag="b11361", session=mock_session)


def test_ensure_runtime_force_reinstall_bypasses_cache(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Verify force=True triggers a complete re-download and overwrites existing installation."""
    monkeypatch.setattr(sys, "platform", "win32")
    with patch("core.runtime_manager.get_runtime_base_dir", return_value=tmp_path):
        exe_name = "llama-server.exe"
        zip_bytes = _create_test_zip({exe_name: b"binary v2", "version.txt": b"2.0"})
        zip_digest = hashlib.sha256(zip_bytes).hexdigest()

        # Seed an existing installation
        runtime_dir = get_runtime_dir("b11361", "cpu")
        runtime_dir.mkdir(parents=True, exist_ok=True)
        (runtime_dir / exe_name).write_bytes(b"binary v1")
        (runtime_dir / "manifest.json").write_text(json.dumps({"tag": "b11361", "backend": "cpu"}), encoding="utf-8")

        mock_meta = {
            "llama-b11361-bin-win-cpu-x64.zip": ReleaseAssetInfo(
                name="llama-b11361-bin-win-cpu-x64.zip",
                download_url="https://mock/cpu.zip",
                size=len(zip_bytes),
                digest=f"sha256:{zip_digest}",
            )
        }

        mock_resp = MagicMock()
        mock_resp.status_code = 200
        mock_resp.headers = {"Content-Length": str(len(zip_bytes))}
        mock_resp.iter_content.return_value = [zip_bytes]
        mock_resp.__enter__.return_value = mock_resp

        mock_session = MagicMock(spec=requests.Session)
        mock_session.get.return_value = mock_resp

        with (
            patch("core.runtime_manager.fetch_release_assets_metadata", return_value=mock_meta),
            patch("core.runtime_manager.validate_runtime_binary", return_value=True),
            patch.dict("core.runtime_manager.KNOWN_PINNED_HASHES", {"llama-b11361-bin-win-cpu-x64.zip": zip_digest}),
        ):
            # force=False returns existing without network calls
            p_cached = ensure_runtime(backend="cpu", tag="b11361", session=mock_session, force=False)
            assert p_cached.read_bytes() == b"binary v1"
            mock_session.get.assert_not_called()

            # force=True re-downloads and updates binary to v2
            p_forced = ensure_runtime(backend="cpu", tag="b11361", session=mock_session, force=True)
            assert p_forced.read_bytes() == b"binary v2"
            mock_session.get.assert_called_once()
            assert (runtime_dir / "version.txt").read_bytes() == b"2.0"


def test_ensure_runtime_validates_existing_binary_and_redownloads_on_failure(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Verify ensure_runtime(force=False) validates existing binary and triggers re-download if validation fails."""
    monkeypatch.setattr(sys, "platform", "win32")
    with patch("core.runtime_manager.get_runtime_base_dir", return_value=tmp_path):
        exe_name = "llama-server.exe"
        zip_bytes = _create_test_zip({exe_name: b"binary fixed", "version.txt": b"1.1"})
        zip_digest = hashlib.sha256(zip_bytes).hexdigest()

        # Seed an existing installation with broken binary
        runtime_dir = get_runtime_dir("b11361", "cpu")
        runtime_dir.mkdir(parents=True, exist_ok=True)
        (runtime_dir / exe_name).write_bytes(b"corrupt binary")
        (runtime_dir / "manifest.json").write_text(json.dumps({"tag": "b11361", "backend": "cpu"}), encoding="utf-8")

        mock_meta = {
            "llama-b11361-bin-win-cpu-x64.zip": ReleaseAssetInfo(
                name="llama-b11361-bin-win-cpu-x64.zip",
                download_url="https://mock/cpu.zip",
                size=len(zip_bytes),
                digest=f"sha256:{zip_digest}",
            )
        }
        mock_resp = MagicMock()
        mock_resp.status_code = 200
        mock_resp.headers = {"Content-Length": str(len(zip_bytes))}
        mock_resp.iter_content.return_value = [zip_bytes]
        mock_resp.__enter__.return_value = mock_resp

        mock_session = MagicMock(spec=requests.Session)
        mock_session.get.return_value = mock_resp

        validation_calls = []

        def mock_validate(p: Path) -> bool:
            validation_calls.append(p)
            if "staging" in str(p):
                return True
            return False

        with (
            patch("core.runtime_manager.fetch_release_assets_metadata", return_value=mock_meta),
            patch("core.runtime_manager.validate_runtime_binary", side_effect=mock_validate),
            patch.dict("core.runtime_manager.KNOWN_PINNED_HASHES", {"llama-b11361-bin-win-cpu-x64.zip": zip_digest}),
        ):
            p_result = ensure_runtime(backend="cpu", tag="b11361", session=mock_session, force=False)
            assert p_result.read_bytes() == b"binary fixed"
            assert mock_session.get.call_count == 1


def test_ensure_runtime_cleanup_on_validation_failure(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Verify that if binary validation fails, staging directory is wiped and error is raised."""
    monkeypatch.setattr(sys, "platform", "win32")
    with patch("core.runtime_manager.get_runtime_base_dir", return_value=tmp_path):
        exe_name = "llama-server.exe"
        zip_bytes = _create_test_zip({exe_name: b"crashed binary"})
        zip_digest = hashlib.sha256(zip_bytes).hexdigest()

        mock_meta = {
            "llama-b11361-bin-win-cpu-x64.zip": ReleaseAssetInfo(
                name="llama-b11361-bin-win-cpu-x64.zip",
                download_url="https://mock/cpu.zip",
                size=len(zip_bytes),
                digest=f"sha256:{zip_digest}",
            )
        }

        mock_resp = MagicMock()
        mock_resp.status_code = 200
        mock_resp.headers = {"Content-Length": str(len(zip_bytes))}
        mock_resp.iter_content.return_value = [zip_bytes]
        mock_resp.__enter__.return_value = mock_resp

        mock_session = MagicMock(spec=requests.Session)
        mock_session.get.return_value = mock_resp

        with (
            patch("core.runtime_manager.fetch_release_assets_metadata", return_value=mock_meta),
            patch("core.runtime_manager.validate_runtime_binary", return_value=False),  # Validation fails!
            patch.dict("core.runtime_manager.KNOWN_PINNED_HASHES", {"llama-b11361-bin-win-cpu-x64.zip": zip_digest}),
        ):
            with pytest.raises(RuntimeValidationError, match="failed to execute"):
                ensure_runtime(backend="cpu", tag="b11361", session=mock_session)

            # Invariant: final runtime directory must NOT have been created
            assert not get_runtime_dir("b11361", "cpu").exists()
            # Staging directories must be wiped
            staging_dirs = list(tmp_path.glob("staging_*"))
            assert len(staging_dirs) == 0
            # Temporary downloaded archives in downloads_dir must be wiped
            downloaded_zips = list((tmp_path / "downloads").glob("*.zip"))
            assert len(downloaded_zips) == 0


def test_ensure_runtime_missing_vc_redistributable_raises(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Verify that a missing VC++ redistributable status code raises actionable RuntimeValidationError."""
    monkeypatch.setattr(sys, "platform", "win32")
    with patch("core.runtime_manager.get_runtime_base_dir", return_value=tmp_path):
        exe_name = "llama-server.exe"
        zip_bytes = _create_test_zip({exe_name: b"valid binary"})
        zip_digest = hashlib.sha256(zip_bytes).hexdigest()

        mock_meta = {
            "llama-b11361-bin-win-cpu-x64.zip": ReleaseAssetInfo(
                name="llama-b11361-bin-win-cpu-x64.zip",
                download_url="https://example.com/cpu.zip",
                size=len(zip_bytes),
                digest=f"sha256:{zip_digest}",
            )
        }

        mock_resp = MagicMock()
        mock_resp.status_code = 200
        mock_resp.headers = {"Content-Length": str(len(zip_bytes))}
        mock_resp.iter_content.return_value = [zip_bytes]
        mock_resp.__enter__.return_value = mock_resp

        mock_session = MagicMock(spec=requests.Session)
        mock_session.get.return_value = mock_resp

        with (
            patch("core.runtime_manager.fetch_release_assets_metadata", return_value=mock_meta),
            patch("subprocess.run", return_value=MagicMock(returncode=-1073741515)),
            patch.dict("core.runtime_manager.KNOWN_PINNED_HASHES", {"llama-b11361-bin-win-cpu-x64.zip": zip_digest}),
        ):
            with pytest.raises(RuntimeValidationError, match="Microsoft Visual C\\+\\+ 2015–2022 Redistributable \\(x64\\)"):
                ensure_runtime(backend="cpu", tag="b11361", session=mock_session)

            assert not get_runtime_dir("b11361", "cpu").exists()
            assert len(list(tmp_path.glob("staging_*"))) == 0


def test_ensure_runtime_cleanup_on_extraction_failure(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Verify that if extraction fails, downloaded archives are cleaned up and error is raised."""
    monkeypatch.setattr(sys, "platform", "win32")
    with patch("core.runtime_manager.get_runtime_base_dir", return_value=tmp_path):
        exe_name = "llama-server.exe"
        zip_bytes = _create_test_zip({exe_name: b"valid binary"})
        zip_digest = hashlib.sha256(zip_bytes).hexdigest()

        mock_meta = {
            "llama-b11361-bin-win-cpu-x64.zip": ReleaseAssetInfo(
                name="llama-b11361-bin-win-cpu-x64.zip",
                download_url="https://mock/cpu.zip",
                size=len(zip_bytes),
                digest=f"sha256:{zip_digest}",
            )
        }

        mock_resp = MagicMock()
        mock_resp.status_code = 200
        mock_resp.headers = {"Content-Length": str(len(zip_bytes))}
        mock_resp.iter_content.return_value = [zip_bytes]
        mock_resp.__enter__.return_value = mock_resp

        mock_session = MagicMock(spec=requests.Session)
        mock_session.get.return_value = mock_resp

        with (
            patch("core.runtime_manager.fetch_release_assets_metadata", return_value=mock_meta),
            patch("core.runtime_manager.safe_extract_zip", side_effect=RuntimeValidationError("Corrupt zip header")),
            patch.dict("core.runtime_manager.KNOWN_PINNED_HASHES", {"llama-b11361-bin-win-cpu-x64.zip": zip_digest}),
        ):
            with pytest.raises(RuntimeValidationError, match="Corrupt zip header"):
                ensure_runtime(backend="cpu", tag="b11361", session=mock_session)

            # Invariant: final runtime directory must NOT have been created
            assert not get_runtime_dir("b11361", "cpu").exists()
            # Staging directories must be wiped
            staging_dirs = list(tmp_path.glob("staging_*"))
            assert len(staging_dirs) == 0
            # Downloaded archives must be wiped
            downloaded_zips = list((tmp_path / "downloads").glob("*.zip"))
            assert len(downloaded_zips) == 0


def test_ensure_runtime_cuda_cudart_failure_discards_staging(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Multi-archive CUDA staging: if companion cudart download fails after primary succeeds,
    staging is completely wiped, manifest.json is never written, and install is invalid.
    """
    monkeypatch.setattr(sys, "platform", "win32")
    with patch("core.runtime_manager.get_runtime_base_dir", return_value=tmp_path):
        exe_name = "llama-server.exe"
        primary_zip = _create_test_zip({exe_name: b"primary binary"})
        primary_digest = hashlib.sha256(primary_zip).hexdigest()

        primary_name = "llama-b11361-bin-win-cuda-12.4-x64.zip"
        cudart_name = "cudart-llama-bin-win-cuda-12.4-x64.zip"

        mock_meta = {
            primary_name: ReleaseAssetInfo(
                name=primary_name,
                download_url="https://mock/primary.zip",
                size=len(primary_zip),
                digest=f"sha256:{primary_digest}",
            ),
            cudart_name: ReleaseAssetInfo(
                name=cudart_name,
                download_url="https://mock/cudart.zip",
                size=12345,
                digest="sha256:1111222233334444555566667777888899990000aaaabbbbccccddddeeeeffff",
            ),
        }

        # Mock download_and_verify_asset: primary succeeds, cudart fails
        def mock_download_and_verify(asset, dest_dir, session=None, progress_callback=None):
            if asset.name == primary_name:
                dest_file = dest_dir / primary_name
                dest_file.parent.mkdir(parents=True, exist_ok=True)
                dest_file.write_bytes(primary_zip)
                return dest_file
            raise RuntimeDownloadError("Network error: CUDART download interrupted")

        mock_session = MagicMock(spec=requests.Session)

        with (
            patch("core.runtime_manager.fetch_release_assets_metadata", return_value=mock_meta),
            patch("core.runtime_manager.download_and_verify_asset", side_effect=mock_download_and_verify),
            patch.dict("core.runtime_manager.KNOWN_PINNED_HASHES", {primary_name: primary_digest}),
        ):
            with pytest.raises(RuntimeDownloadError, match="CUDART download interrupted"):
                ensure_runtime(backend="cuda", tag="b11361", session=mock_session)

            # Invariant: final runtime directory must NOT exist
            assert not get_runtime_dir("b11361", "cuda").exists()
            assert is_runtime_installed("b11361", "cuda") is False
            assert get_installed_runtime_path("b11361", "cuda") is None

            # Invariant: manifest.json was never written
            manifest_files = list(tmp_path.glob("**/manifest.json"))
            assert len(manifest_files) == 0

            # Invariant: all staging_* folders must be wiped
            staging_dirs = list(tmp_path.glob("staging_*"))
            assert len(staging_dirs) == 0


def test_ensure_runtime_rollback_on_atomic_rename_failure(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Verify that if staging_dir.rename(runtime_dir) fails, the backup is restored atomically."""
    monkeypatch.setattr(sys, "platform", "win32")
    with patch("core.runtime_manager.get_runtime_base_dir", return_value=tmp_path):
        tag = "b11361"
        backend = "cpu"
        runtime_dir = get_runtime_dir(tag, backend)
        runtime_dir.mkdir(parents=True, exist_ok=True)
        exe_name = "llama-server.exe"
        (runtime_dir / exe_name).write_bytes(b"original v1 binary")
        (runtime_dir / "canary.txt").write_text("v1-canary-preserved", encoding="utf-8")
        manifest = {"tag": tag, "backend": backend, "executable": exe_name, "installed_at": "2026-01-01T00:00:00Z", "assets": []}
        (runtime_dir / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")

        new_zip = _create_test_zip({exe_name: b"new v2 binary"})
        new_digest = hashlib.sha256(new_zip).hexdigest()
        asset_name = "llama-b11361-bin-win-cpu-x64.zip"

        mock_meta = {
            asset_name: ReleaseAssetInfo(
                name=asset_name,
                download_url="https://mock/cpu.zip",
                size=len(new_zip),
                digest=f"sha256:{new_digest}",
            )
        }

        mock_resp = MagicMock()
        mock_resp.status_code = 200
        mock_resp.headers = {"Content-Length": str(len(new_zip))}
        mock_resp.iter_content.return_value = [new_zip]
        mock_resp.__enter__.return_value = mock_resp

        mock_session = MagicMock(spec=requests.Session)
        mock_session.get.return_value = mock_resp

        real_rename = Path.rename

        def failing_rename(self, target, *args, **kwargs):
            if "staging_" in str(self) and str(target) == str(runtime_dir):
                raise OSError("Simulated Windows directory lock failure during rename")
            return real_rename(self, target, *args, **kwargs)

        with (
            patch("core.runtime_manager.fetch_release_assets_metadata", return_value=mock_meta),
            patch("core.runtime_manager.validate_runtime_binary", return_value=True),
            patch.dict("core.runtime_manager.KNOWN_PINNED_HASHES", {asset_name: new_digest}),
            patch.object(Path, "rename", side_effect=failing_rename, autospec=True),
        ):
            with pytest.raises(OSError, match="directory lock failure"):
                ensure_runtime(backend="cpu", tag=tag, session=mock_session, force=True)

            # Invariant: original runtime_dir was restored by the rollback branch
            assert runtime_dir.exists()
            assert (runtime_dir / "canary.txt").read_text(encoding="utf-8") == "v1-canary-preserved"
            assert (runtime_dir / exe_name).read_bytes() == b"original v1 binary"

            # Invariant: staging_* folders and temporary backups must not linger
            backups = list(tmp_path.glob("*_old_*"))
            assert len(backups) == 0
            stagings = list(tmp_path.glob("staging_*"))
            assert len(stagings) == 0


def test_ensure_runtime_multipart_progress_callback(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Verify ensure_runtime formats multi-part progress messages and passes part/total_parts kwargs."""
    monkeypatch.setattr(sys, "platform", "win32")
    with patch("core.runtime_manager.get_runtime_base_dir", return_value=tmp_path):
        exe_name = "llama-server.exe"
        zip_bytes1 = _create_test_zip({exe_name: b"mock cuda bin"})
        zip_bytes2 = _create_test_zip({"cudart64_12.dll": b"mock dll"})
        digest1 = hashlib.sha256(zip_bytes1).hexdigest()
        digest2 = hashlib.sha256(zip_bytes2).hexdigest()

        mock_meta = {
            "llama-b11361-bin-win-cuda-12.4-x64.zip": ReleaseAssetInfo(
                name="llama-b11361-bin-win-cuda-12.4-x64.zip",
                download_url="https://mock/cuda.zip",
                size=len(zip_bytes1),
                digest=f"sha256:{digest1}",
            ),
            "cudart-llama-bin-win-cuda-12.4-x64.zip": ReleaseAssetInfo(
                name="cudart-llama-bin-win-cuda-12.4-x64.zip",
                download_url="https://mock/cudart.zip",
                size=len(zip_bytes2),
                digest=f"sha256:{digest2}",
            ),
        }

        def mock_download(asset: ReleaseAssetInfo, dest_dir: Path, session: Any = None, progress_callback: Any = None) -> Path:
            if progress_callback:
                progress_callback(asset.size, asset.size)
            archive = dest_dir / asset.name
            archive.write_bytes(zip_bytes1 if "llama-b11361" in asset.name else zip_bytes2)
            return archive

        received_calls = []

        def callback(msg: str, done: int, total: int, **kwargs: Any) -> None:
            received_calls.append((msg, done, total, kwargs))

        with (
            patch("core.runtime_manager.fetch_release_assets_metadata", return_value=mock_meta),
            patch("core.runtime_manager.download_and_verify_asset", side_effect=mock_download),
            patch("core.runtime_manager.validate_runtime_binary", return_value=True),
        ):
            ensure_runtime(backend="cuda", tag="b11361", progress_callback=callback, force=True)

        download_calls = [c for c in received_calls if c[0].startswith("Downloading [")]
        extract_calls = [c for c in received_calls if c[0].startswith("Extracting [")]

        assert len(download_calls) == 2
        assert "Downloading [1/2]" in download_calls[0][0]
        assert download_calls[0][3] == {"part": 1, "total_parts": 2}
        assert "Downloading [2/2]" in download_calls[1][0]
        assert download_calls[1][3] == {"part": 2, "total_parts": 2}

        assert len(extract_calls) == 2
        assert "Extracting [1/2]" in extract_calls[0][0]
        assert extract_calls[0][3] == {"part": 1, "total_parts": 2}
        assert "Extracting [2/2]" in extract_calls[1][0]
        assert extract_calls[1][3] == {"part": 2, "total_parts": 2}


def test_ensure_runtime_legacy_progress_callback_positional_only(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Verify ensure_runtime supports legacy 3-argument progress callbacks without raising TypeError."""
    monkeypatch.setattr(sys, "platform", "win32")
    with patch("core.runtime_manager.get_runtime_base_dir", return_value=tmp_path):
        exe_name = "llama-server.exe"
        zip_bytes = _create_test_zip({exe_name: b"mock cpu bin"})
        digest = hashlib.sha256(zip_bytes).hexdigest()

        mock_meta = {
            "llama-b11361-bin-win-cpu-x64.zip": ReleaseAssetInfo(
                name="llama-b11361-bin-win-cpu-x64.zip",
                download_url="https://mock/cpu.zip",
                size=len(zip_bytes),
                digest=f"sha256:{digest}",
            ),
        }

        def mock_download(asset: ReleaseAssetInfo, dest_dir: Path, session: Any = None, progress_callback: Any = None) -> Path:
            if progress_callback:
                progress_callback(asset.size, asset.size)
            archive = dest_dir / asset.name
            archive.write_bytes(zip_bytes)
            return archive

        messages = []

        def legacy_cb(msg: str, done: int, total: int) -> None:
            messages.append(msg)

        with (
            patch("core.runtime_manager.fetch_release_assets_metadata", return_value=mock_meta),
            patch("core.runtime_manager.download_and_verify_asset", side_effect=mock_download),
            patch("core.runtime_manager.validate_runtime_binary", return_value=True),
        ):
            ensure_runtime(backend="cpu", tag="b11361", progress_callback=legacy_cb, force=True)

        assert any("Downloading llama-b11361-bin-win-cpu-x64.zip..." in m for m in messages)
        assert any("Extracting llama-b11361-bin-win-cpu-x64.zip..." in m for m in messages)


def test_fetch_release_assets_metadata_ephemeral_session_closed() -> None:
    """Verify ephemeral requests.Session has trust_env=False and is closed in finally."""
    with patch("requests.Session") as mock_session_cls:
        mock_instance = MagicMock()
        mock_resp = MagicMock()
        mock_resp.status_code = 200
        mock_resp.json.return_value = {
            "assets": [
                {
                    "name": "llama-b11361-bin-win-vulkan-x64.zip",
                    "browser_download_url": "https://github.com/mock/vulkan.zip",
                    "size": 1234,
                }
            ]
        }
        mock_instance.get.return_value = mock_resp
        mock_session_cls.return_value = mock_instance

        assets = fetch_release_assets_metadata("b11361", session=None)
        assert len(assets) == 1
        assert mock_instance.trust_env is False
        mock_instance.close.assert_called_once()


def test_download_and_verify_asset_ephemeral_session_closed(tmp_path: Path) -> None:
    """Verify ephemeral requests.Session in download_and_verify_asset is closed in finally."""
    asset = ReleaseAssetInfo(
        name="llama-b11361-bin-win-cpu-x64.zip",
        download_url="https://github.com/mock/cpu.zip",
        size=10,
        digest="sha256:" + "0" * 64,
    )
    with patch("requests.Session") as mock_session_cls:
        mock_instance = MagicMock()
        mock_resp = MagicMock()
        mock_resp.status_code = 200
        mock_resp.headers = {"Content-Length": "0"}
        mock_resp.iter_content.return_value = []
        mock_resp.__enter__.return_value = mock_resp
        mock_resp.__exit__.return_value = None
        mock_instance.get.return_value = mock_resp
        mock_session_cls.return_value = mock_instance

        with pytest.raises(RuntimeIntegrityError):
            download_and_verify_asset(asset, tmp_path, session=None)
        assert mock_instance.trust_env is False
        mock_instance.close.assert_called_once()


def test_validate_runtime_binary_serializes_error_mode_across_threads(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Verify concurrent validate_runtime_binary calls serialize SetErrorMode mutation/restoration."""
    import ctypes
    import threading
    import types

    monkeypatch.setattr(sys, "platform", "win32")
    monkeypatch.setattr(subprocess, "CREATE_NO_WINDOW", 0, raising=False)
    exe = tmp_path / "llama-server.exe"
    exe.write_bytes(b"MZ...")

    mode_state = {"val": 0}
    in_flight = {"cur": 0, "max": 0}
    t1_entered = threading.Event()
    observed_initial_modes = []

    class FakeKernel32:
        def GetErrorMode(self):
            return mode_state["val"]

        def SetErrorMode(self, new_mode):
            old = mode_state["val"]
            mode_state["val"] = new_mode
            return old

    monkeypatch.setattr(ctypes, "windll", types.SimpleNamespace(kernel32=FakeKernel32()), raising=False)

    def fake_run(*args, **kwargs):
        observed_initial_modes.append(mode_state["val"])
        in_flight["cur"] += 1
        in_flight["max"] = max(in_flight["max"], in_flight["cur"])
        if not t1_entered.is_set():
            t1_entered.set()
            import time
            time.sleep(0.08)
        in_flight["cur"] -= 1
        return MagicMock(returncode=0)

    results = []
    with patch("subprocess.run", side_effect=fake_run):
        t1 = threading.Thread(target=lambda: results.append(validate_runtime_binary(exe)))
        t2 = threading.Thread(target=lambda: (t1_entered.wait(timeout=2.0), results.append(validate_runtime_binary(exe))))
        t1.start()
        t2.start()
        t1.join(timeout=5.0)
        t2.join(timeout=5.0)

    assert results == [True, True]
    assert in_flight["max"] == 1
    assert mode_state["val"] == 0


def test_ensure_runtime_serializes_concurrent_downloads(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Verify concurrent ensure_runtime calls serialize and reuse the installed runtime on re-check."""
    import threading

    monkeypatch.setattr(sys, "platform", "win32")
    exe_name = "llama-server.exe"
    zip_bytes = _create_test_zip({exe_name: b"mock cpu bin"})
    digest = hashlib.sha256(zip_bytes).hexdigest()
    asset_name = "llama-b11361-bin-win-cpu-x64.zip"
    mock_meta = {
        asset_name: ReleaseAssetInfo(
            name=asset_name,
            download_url="https://mock/cpu.zip",
            size=len(zip_bytes),
            digest=f"sha256:{digest}",
        )
    }

    t1_entered = threading.Event()
    download_calls = []

    def fake_download(asset, dest_dir, session=None, progress_callback=None):
        download_calls.append(asset.name)
        t1_entered.set()
        import time
        time.sleep(0.08)
        archive = dest_dir / asset.name
        archive.write_bytes(zip_bytes)
        return archive

    results = []
    with (
        patch("core.runtime_manager.get_runtime_base_dir", return_value=tmp_path),
        patch("core.runtime_manager.fetch_release_assets_metadata", return_value=mock_meta),
        patch("core.runtime_manager.download_and_verify_asset", side_effect=fake_download),
        patch("core.runtime_manager.validate_runtime_binary", return_value=True),
    ):
        t1 = threading.Thread(target=lambda: results.append(ensure_runtime(backend="cpu", tag="b11361")))
        t2 = threading.Thread(
            target=lambda: (t1_entered.wait(timeout=2.0), results.append(ensure_runtime(backend="cpu", tag="b11361")))
        )
        t1.start()
        t2.start()
        t1.join(timeout=5.0)
        t2.join(timeout=5.0)

    assert len(results) == 2
    assert len(download_calls) == 1


def test_is_runtime_installed_strips_whitespace_and_logs_errors(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, caplog: pytest.LogCaptureFixture
) -> None:
    """Verify tag/backend whitespace stripping and debug logging on corrupt manifest or callback errors."""
    import logging

    monkeypatch.setattr(sys, "platform", "win32")
    with patch("core.runtime_manager.get_runtime_base_dir", return_value=tmp_path):
        runtime_dir = get_runtime_dir("b11361", "cpu")
        runtime_dir.mkdir(parents=True)
        (runtime_dir / "llama-server.exe").write_bytes(b"bin")
        (runtime_dir / "manifest.json").write_text(
            json.dumps({"tag": "b11361", "backend": "cpu"}), encoding="utf-8"
        )

        assert is_runtime_installed(tag=" b11361 ", backend=" cpu ") is True
        assert get_installed_runtime_path(tag=" b11361 ", backend=" cpu ") == runtime_dir / "llama-server.exe"

        (runtime_dir / "manifest.json").write_text("{corrupt", encoding="utf-8")
        caplog.clear()
        with caplog.at_level(logging.DEBUG):
            assert is_runtime_installed(tag="b11361", backend="cpu") is False
        assert len(caplog.records) >= 1

    # download_and_verify_asset logs progress callback failure at debug level
    payload = b"hello runtime"
    digest = hashlib.sha256(payload).hexdigest()
    asset = ReleaseAssetInfo(
        name="llama-b11361-bin-win-cpu-x64.zip",
        download_url="https://mock/cpu.zip",
        size=len(payload),
        digest=f"sha256:{digest}",
    )
    mock_resp = MagicMock()
    mock_resp.status_code = 200
    mock_resp.headers = {"Content-Length": str(len(payload))}
    mock_resp.iter_content.return_value = [payload]
    mock_resp.__enter__.return_value = mock_resp
    mock_session = MagicMock(spec=requests.Session)
    mock_session.get.return_value = mock_resp

    def bad_cb(done, total):
        raise RuntimeError("callback boom")

    caplog.clear()
    with (
        caplog.at_level(logging.DEBUG),
        patch.dict("core.runtime_manager.KNOWN_PINNED_HASHES", {asset.name: digest}),
    ):
        out = download_and_verify_asset(asset, tmp_path / "dl", session=mock_session, progress_callback=bad_cb)
    assert out.is_file()
    assert any("callback boom" in r.message for r in caplog.records)



