"""FastAPI web application factory for AksaraSight."""

import asyncio
from contextlib import asynccontextmanager, nullcontext
import dataclasses
from datetime import datetime
import json
import logging
import mimetypes
import os
from pathlib import Path
import queue
import re
import subprocess
import sys
import tempfile
import threading
from typing import Any, Callable, Dict, List, Literal, Optional, Tuple, Union
from urllib.parse import quote
import uuid

from fastapi import FastAPI, File, HTTPException, Query, Request, Response, UploadFile, status
from fastapi.responses import JSONResponse
from fastapi.sse import EventSourceResponse, ServerSentEvent
from fastapi.staticfiles import StaticFiles
from pydantic import BaseModel

from config.settings import Settings
from core.client import ServerOfflineError
from core.constants import SUPPORTED_EXTENSIONS, __version__
from core.diagnostics import run_diagnostics
from core.docx_export import export_to_docx_bytes
from core.engine import OCREngine
from core.formatter import (
    format_output,
    sanitize_export_error,
    sanitize_filename_stem,
)
from core.hardware import (
    PINNED_LLAMA_BUILD,
    get_cached_hardware_profile,
    probe_nvml_vram,
    start_hardware_prewarm,
)
from core.model_manager import (
    LayoutModelCorruptError,
    PINNED_LAYOUT_MODEL,
    PINNED_LAYOUT_REPO,
    PINNED_LAYOUT_REVISION,
    PINNED_MODEL_REPO,
    PINNED_MODEL_REVISION,
    TOTAL_MODEL_BYTES,
    get_layout_model_downloader,
    get_local_layout_model_path,
    get_local_model_paths,
    get_model_downloader,
)
from core.models import OutputFormat, PROMPT_PRESETS, VALID_LAYOUT_MODES
from core.pipeline import EncryptedDocumentError, FilePreflightError, OversizedImageError, get_page_count, rasterize_page
from core.runtime_manager import (
    _get_exe_name,
    ensure_runtime,
    get_installed_runtime_path,
    get_runtime_dir,
)
from core.server_manager import (
    ServerManager,
    ServerOwnership,
    ServerStatus,
    probe_server_health,
)
from web.orchestrator import JobState, JobStatus, WebOrchestrator
from web.security import LoopbackSecurityMiddleware

logger = logging.getLogger(__name__)

# Register explicit MIME types at module load to prevent Windows registry overrides
mimetypes.add_type("image/svg+xml", ".svg")
mimetypes.add_type("image/x-icon", ".ico")


class SSEShutdownSupervisor:
    """Supervises active SSE clients and coordinates graceful server shutdown on window close."""

    def __init__(
        self,
        server: Any,
        orchestrator: WebOrchestrator,
        debounce_seconds: float = 10.0,
    ) -> None:
        self.server = server
        self.orchestrator = orchestrator
        self.debounce_seconds = debounce_seconds
        self.active_clients: int = 0
        self.has_connected: bool = False
        self._debounce_task: Optional[asyncio.Task] = None
        self._evacuating: bool = False

    def on_client_connected(self) -> None:
        """Register a newly connected SSE client and cancel any pending debounce shutdown."""
        self.active_clients += 1
        self.has_connected = True
        self._evacuating = False
        if self._debounce_task and not self._debounce_task.done():
            self._debounce_task.cancel()
            self._debounce_task = None

    def on_client_disconnected(self) -> None:
        """Register client disconnect; schedule debounce shutdown when active clients drop to 0."""
        self.active_clients = max(0, self.active_clients - 1)
        if self.has_connected and self.active_clients == 0:
            if not self._debounce_task or self._debounce_task.done():
                self._debounce_task = asyncio.create_task(self._debounce_shutdown())

    async def _debounce_shutdown(self) -> None:
        """Wait for debounce period and trigger server exit, waiting if orchestrator is busy."""
        try:
            await asyncio.sleep(self.debounce_seconds)
            if self.active_clients > 0:
                return
            if self.orchestrator.is_busy():
                self._evacuating = True
                while self.orchestrator.is_busy() and self.active_clients == 0:
                    await asyncio.sleep(0.5)
            if self.active_clients == 0:
                if hasattr(self.server, "should_exit"):
                    self.server.should_exit = True
        except asyncio.CancelledError:
            pass


ALLOWED_OUTPUT_EXTS: frozenset[str] = frozenset({".docx", ".md", ".json"})


async def _reject_client_download_inputs(request: Request) -> None:
    """Reject any client-supplied query parameters or non-empty body on pinned download endpoints."""
    if request.query_params:
        raise HTTPException(
            status_code=status.HTTP_400_BAD_REQUEST,
            detail="Client-controlled download targets are strictly prohibited",
        )

    body_bytes = await request.body()
    if body_bytes and body_bytes.strip():
        try:
            payload = json.loads(body_bytes.decode("utf-8"))
        except Exception as exc:
            raise HTTPException(
                status_code=status.HTTP_400_BAD_REQUEST,
                detail="Invalid JSON body",
            ) from exc

        if payload != {}:
            raise HTTPException(
                status_code=status.HTTP_400_BAD_REQUEST,
                detail="Client-controlled download targets are strictly prohibited",
            )


_JOB_ID_REGEX = re.compile(r"^[0-9a-fA-F]{32}$")
_dialog_lock = asyncio.Lock()

_MAGIC_SIGNATURES: Dict[str, Callable[[bytes], bool]] = {
    ".pdf": lambda b: b"%PDF" in b[:1024],
    ".png": lambda b: b.startswith(b"\x89PNG\r\n\x1a\n"),
    ".jpg": lambda b: b.startswith(b"\xff\xd8\xff"),
    ".jpeg": lambda b: b.startswith(b"\xff\xd8\xff"),
    ".tiff": lambda b: b.startswith(b"II*\x00") or b.startswith(b"MM\x00*"),
    ".tif": lambda b: b.startswith(b"II*\x00") or b.startswith(b"MM\x00*"),
    ".bmp": lambda b: b.startswith(b"BM"),
    ".webp": lambda b: b.startswith(b"RIFF") and len(b) >= 12 and b[8:12] == b"WEBP",
}


def validate_magic_bytes(ext: str, header: bytes) -> bool:
    """Validate that file header begins with expected magic bytes for the extension."""
    checker = _MAGIC_SIGNATURES.get(ext)
    return checker(header) if checker else False


def enforce_loopback_host(host: str) -> None:
    """Validate that bind host is strictly loopback.

    Raises:
        ValueError: If host is not '127.0.0.1' or 'localhost'.
    """
    if host not in ("127.0.0.1", "localhost"):
        raise ValueError(
            f"Binding to '{host}' is prohibited. AksaraSight Web UI strictly requires loopback "
            "binding ('127.0.0.1' or 'localhost') to enforce local-only access."
        )


def _acquire_instance_lock(upload_dir: Path) -> Any:
    """Acquire a non-blocking instance lock on upload_dir / '.instance.lock'.

    Returns:
        The open file handle holding the lock.

    Raises:
        BlockingIOError, OSError: If another instance currently holds the lock.
    """
    upload_dir.mkdir(parents=True, exist_ok=True)
    lock_file = open(upload_dir / ".instance.lock", "a+b")
    try:
        lock_file.seek(0)
        if os.name == "nt":
            import msvcrt

            msvcrt.locking(lock_file.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            import fcntl

            fcntl.flock(lock_file.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        return lock_file
    except (BlockingIOError, OSError):
        lock_file.close()
        raise


def _release_instance_lock(lock_file: Any) -> None:
    """Release and close the instance lock file."""
    if lock_file is None:
        return
    try:
        if hasattr(lock_file, "seek") and hasattr(lock_file, "fileno"):
            try:
                lock_file.seek(0)
                if os.name == "nt":
                    import msvcrt

                    msvcrt.locking(lock_file.fileno(), msvcrt.LK_UNLCK, 1)
                else:
                    import fcntl

                    fcntl.flock(lock_file.fileno(), fcntl.LOCK_UN)
            except OSError:
                pass
    finally:
        try:
            lock_file.close()
        except OSError:
            pass


MUTABLE_SETTINGS = {
    "dpi",
    "max_image_dimension",
    "max_tokens",
    "timeout",
    "max_retries",
    "auto_start_server",
    "backend",
    "runtime_mode",
    "managed_backend_override",
    "llama_server_path",
    "local_endpoint",
    "allow_remote",
    "model_repo",
    "layout_mode",
}


def get_safe_settings_dict(settings: Settings) -> Dict[str, Any]:
    """Extract a safe dictionary representation of application settings."""
    return {
        "backend": settings.backend,
        "local_endpoint": settings.local_endpoint,
        "runtime_mode": settings.runtime_mode,
        "managed_backend_override": settings.managed_backend_override,
        "llama_server_path": settings.llama_server_path,
        "allow_remote": settings.allow_remote,
        "dpi": settings.dpi,
        "max_image_dimension": settings.max_image_dimension,
        "max_tokens": settings.max_tokens,
        "timeout": settings.timeout,
        "max_retries": settings.max_retries,
        "auto_start_server": settings.auto_start_server,
        "model_repo": settings.model_repo,
        "layout_mode": settings.layout_mode,
    }


def _pick_executable_file() -> Optional[str]:
    """Spawn a native OS dialog to pick an executable file."""
    if sys.platform == "win32":
        system_root = os.environ.get("SystemRoot", "C:\\Windows")
        pwsh_candidate = Path(system_root) / "System32" / "WindowsPowerShell" / "v1.0" / "powershell.exe"
        pwsh_exe = str(pwsh_candidate) if pwsh_candidate.is_file() else "powershell.exe"
        cmd = [
            pwsh_exe,
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            (
                "Add-Type -AssemblyName System.Windows.Forms; "
                "$f = New-Object System.Windows.Forms.OpenFileDialog; "
                "$f.Filter = 'Executables (*.exe)|*.exe|All files (*.*)|*.*'; "
                "$f.Title = 'Select llama-server Executable'; "
                "if ($f.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { Write-Output $f.FileName }"
            ),
        ]
        try:
            result = subprocess.run(cmd, capture_output=True, text=True, timeout=120)
            if result.returncode == 0:
                out = result.stdout.strip()
                return out or None
            return None
        except Exception as exc:
            logger.warning("Native file dialog failed or cancelled: %s", exc)
            return None
    elif sys.platform == "darwin":
        cmd = ["osascript", "-e", 'POSIX path of (choose file with prompt "Select llama-server Executable")']
        try:
            result = subprocess.run(cmd, capture_output=True, text=True, timeout=120)
            if result.returncode == 0:
                out = result.stdout.strip()
                return out or None
            return None
        except Exception as exc:
            logger.warning("Native file dialog failed or cancelled: %s", exc)
            return None
    else:
        # Linux: try zenity, then fallback to kdialog
        try:
            result = subprocess.run(
                ["zenity", "--file-selection", "--title=Select llama-server Executable"],
                capture_output=True,
                text=True,
                timeout=120,
            )
            if result.returncode == 0:
                out = result.stdout.strip()
                return out or None
            return None
        except FileNotFoundError:
            try:
                result = subprocess.run(
                    ["kdialog", "--getopenfilename", ".", "--title", "Select llama-server Executable"],
                    capture_output=True,
                    text=True,
                    timeout=120,
                )
                if result.returncode == 0:
                    out = result.stdout.strip()
                    return out or None
                return None
            except Exception as exc:
                logger.warning("Native file dialog (kdialog) failed or cancelled: %s", exc)
                return None
        except Exception as exc:
            logger.warning("Native file dialog (zenity) failed or cancelled: %s", exc)
            return None


def _launch_os_shell(target: Path) -> Tuple[bool, Path]:
    """Launch OS native file manager to reveal target file or open directory."""
    if sys.platform == "win32":
        if target.is_file():
            subprocess.run(f'explorer.exe /select,"{target}"', check=False, timeout=10)
            return True, target
        os.startfile(target)
        return True, target
    if sys.platform == "darwin":
        cmd = ["open", "-R", str(target)] if target.is_file() else ["open", str(target)]
        subprocess.run(cmd, check=False, timeout=10)
        return True, target
    open_target = target.parent if target.is_file() else target
    res = subprocess.run(["xdg-open", str(open_target)], check=False, timeout=10)
    success = (res.returncode == 0) if isinstance(getattr(res, "returncode", None), int) else True
    return success, target



class ExtractRequest(BaseModel):
    prompt_mode: Optional[str] = "text"
    dpi: Optional[int] = None
    layout_mode: Optional[str] = None


class OutputOpenRequest(BaseModel):
    path: Optional[str] = None


def get_output_dir(app: FastAPI) -> Path:
    """Resolve and ensure the local output directory for export artifacts."""
    target: Optional[Path] = getattr(app.state, "output_dir", None)
    if target is not None:
        p = Path(target).resolve()
    else:
        env_dir = os.getenv("OCR_OUTPUT_DIR")
        if env_dir and env_dir.strip():
            p = Path(env_dir.strip()).expanduser().resolve()
        else:
            docs_dir = Path.home() / "Documents"
            if docs_dir.exists():
                p = (docs_dir / "AksaraSight" / "output").resolve()
            else:
                p = (Path.home() / "AksaraSight" / "output").resolve()
    p.mkdir(parents=True, exist_ok=True)
    return p


def _format_file_size(size_bytes: int) -> str:
    """Format file size in human-readable bytes, KB, or MB."""
    if size_bytes < 1024:
        return f"{size_bytes} B"
    elif size_bytes < 1024 * 1024:
        return f"{size_bytes / 1024:.1f} KB"
    else:
        return f"{size_bytes / (1024 * 1024):.1f} MB"


def create_app(
    settings: Optional[Settings] = None,
    engine: Optional[OCREngine] = None,
    orchestrator: Optional[WebOrchestrator] = None,
    server_manager: Optional[ServerManager] = None,
    upload_dir: Optional[Union[str, Path]] = None,
    max_upload_size: int = 104857600,
    static_dir: Optional[Union[str, Path]] = None,
    allowed_port: Optional[int] = None,
    dev_mode: bool = False,
    env_path: Optional[Union[str, Path]] = None,
    model_downloader: Optional[Any] = None,
    max_queue_size: Optional[int] = None,
    output_dir: Optional[Union[str, Path]] = None,
    layout_model_downloader: Optional[Any] = None,
) -> FastAPI:
    env_path = env_path or os.environ.get("AKSARA_ENV_FILE")
    app_settings = settings or Settings.from_env(env_path=env_path)
    app_engine = engine or OCREngine(settings=app_settings)
    app_orchestrator = orchestrator or WebOrchestrator(
        engine=app_engine, max_queue_size=max_queue_size
    )
    app_server_manager = server_manager or ServerManager(settings=app_settings)
    app_model_downloader = model_downloader or get_model_downloader()
    app_layout_downloader = layout_model_downloader or get_layout_model_downloader()
    if hasattr(app_server_manager, "on_lifecycle_change") and hasattr(app_engine, "invalidate_backend_verification"):
        app_server_manager.on_lifecycle_change = app_engine.invalidate_backend_verification

    dev_mode = dev_mode or os.environ.get("AKSARA_WEB_DEV_MODE", "").lower() in ("1", "true")

    target_port = allowed_port
    if target_port is None and "AKSARA_WEB_PORT" in os.environ:
        try:
            target_port = int(os.environ["AKSARA_WEB_PORT"])
        except ValueError:
            pass

    if upload_dir is not None:
        target_upload_dir = Path(upload_dir).resolve()
    elif sys.platform == "win32":
        if os.environ.get("LOCALAPPDATA"):
            target_upload_dir = (Path(os.environ["LOCALAPPDATA"]) / "AksaraSight" / "web_uploads").resolve()
        else:
            target_upload_dir = (Path(tempfile.gettempdir()) / "aksarasight_web_uploads").resolve()
    else:
        xdg_data = os.environ.get("XDG_DATA_HOME")
        base_dir = Path(xdg_data) if xdg_data and xdg_data.strip() else (Path.home() / ".local" / "share")
        target_upload_dir = (base_dir / "aksarasight" / "web_uploads").resolve()

    target_upload_dir.mkdir(parents=True, exist_ok=True)

    if not sys.platform.startswith("win32"):
        try:
            os.chmod(target_upload_dir, 0o700)
        except OSError:
            pass

    @asynccontextmanager
    async def lifespan(app_instance: FastAPI):
        if app_settings.is_loopback:
            start_hardware_prewarm()
        # Server startup check & auto-start
        if app_settings.auto_start_server:
            cur_status, _ = await asyncio.to_thread(probe_server_health, app_settings.local_endpoint)
            if cur_status == ServerStatus.OFFLINE:
                try:
                    await asyncio.to_thread(app_server_manager.start)
                    if app_server_manager.ownership == ServerOwnership.MANAGED:
                        app_instance.state.server_managed = True
                        logger.info("Managed llama-server started and owned by web application.")
                except Exception as exc:
                    logger.warning("Failed to auto-start managed server on web startup: %s", exc)
            else:
                info = await asyncio.to_thread(app_server_manager.poll_status)
                app_instance.state.server_managed = False
                if info.ownership == ServerOwnership.EXTERNAL:
                    logger.info("Existing server detected on %s; adopted as external.", app_settings.local_endpoint)
                elif info.status == ServerStatus.ERROR:
                    logger.warning(
                        "Existing server check on %s returned error (%s); not adopted.",
                        app_settings.local_endpoint,
                        info.message,
                    )
                else:
                    logger.info(
                        "Server probe on %s was non-offline during startup, but current status is %s; not adopted.",
                        app_settings.local_endpoint,
                        info.status.value,
                    )
        else:
            await asyncio.to_thread(app_server_manager.poll_status)
            app_instance.state.server_managed = False

        # Startup sweep: unlink stale upload files left from previous sessions/crashes
        active_upload_dir = getattr(app_instance.state, "upload_dir", None)
        lock_file = None
        if active_upload_dir:
            upload_path = Path(active_upload_dir)
            try:
                lock_file = _acquire_instance_lock(upload_path)
                app_instance.state.instance_lock = lock_file
            except (BlockingIOError, OSError):
                logger.warning(
                    "Concurrent web server instance detected; skipping upload directory startup sweep to protect active session files."
                )
                app_instance.state.instance_lock = None

            if app_instance.state.instance_lock is not None and upload_path.exists():
                for f in upload_path.glob("*"):
                    if f.is_file() and f.name != ".instance.lock":
                        try:
                            f.unlink()
                        except OSError as e:
                            logger.warning("Failed to clean up stale upload file %s on startup: %s", f, e)
        else:
            app_instance.state.instance_lock = None

        yield

        # Server shutdown cleanup: stop worker thread and unlink session upload files
        supervisor = getattr(app_instance.state, "shutdown_supervisor", None)
        if supervisor and supervisor._debounce_task and not supervisor._debounce_task.done():
            supervisor._debounce_task.cancel()
        orch = getattr(app_instance.state, "orchestrator", None)
        if orch:
            await asyncio.to_thread(orch.shutdown)

        if getattr(app_instance.state, "server_managed", False):
            logger.info("Web application shutting down; stopping owned managed server.")
            await asyncio.to_thread(app_server_manager.shutdown)
        else:
            logger.info("Web application shutting down; external server left untouched.")

        app_eng = getattr(app_instance.state, "engine", None)
        if app_eng and hasattr(app_eng, "close"):
            await asyncio.to_thread(app_eng.close)

        if orch:
            with orch._lock:
                tracked_jobs = list(orch.jobs.values())
            for job in tracked_jobs:
                if job.file_path and job.file_path.exists():
                    try:
                        job.file_path.unlink()
                    except OSError as e:
                        logger.warning("Failed to cleanup upload file for job %s: %s", job.job_id, e)

        held_lock = getattr(app_instance.state, "instance_lock", None)
        if held_lock is not None:
            _release_instance_lock(held_lock)
            app_instance.state.instance_lock = None

    app = FastAPI(
        title="AksaraSight Web API",
        version=__version__,
        docs_url=None,
        redoc_url=None,
        lifespan=lifespan,
    )

    # Attach loopback-only security middleware with port pinning
    app.add_middleware(
        LoopbackSecurityMiddleware,
        allowed_port=target_port,
        dev_mode=dev_mode,
    )

    # Store references on app state
    app.state.settings = app_settings
    app.state.engine = app_engine
    app.state.orchestrator = app_orchestrator
    app.state.server_manager = app_server_manager
    app.state.model_downloader = app_model_downloader
    app.state.layout_model_downloader = app_layout_downloader
    app.state.server_managed = False
    app.state.upload_dir = target_upload_dir
    app.state.max_upload_size = max_upload_size
    app.state.allowed_port = target_port
    app.state.dev_mode = dev_mode
    app.state.instance_lock = None
    app.state.last_doctor_report = None
    app.state.last_model_download_status = None
    app.state.last_layout_model_download_status = None
    app.state.is_runtime_downloading = False
    app.state.last_runtime_download_status = None
    app.state._runtime_download_lock = threading.Lock()
    app.state.env_path = Path(env_path).resolve() if env_path is not None else None
    app.state.output_dir = Path(output_dir).resolve() if output_dir else None
    app.state.shutdown_supervisor = None

    @app.get("/health")
    async def get_health() -> Dict[str, Any]:
        """Probe local inference backend availability and return server status."""
        health_status = "running"
        err_msg: Optional[str] = None
        try:
            await asyncio.to_thread(app_engine.verify_backend, force=True)
        except ServerOfflineError as e:
            health_status = "offline"
            err_msg = str(e)
        except Exception as e:
            health_status = "offline"
            err_msg = str(e)

        current_settings = getattr(app.state, "settings", app_settings)
        runtime_src = getattr(current_settings, "runtime_mode", "managed")
        target_bk = getattr(current_settings, "managed_backend_override", "auto")
        return {
            "status": health_status,
            "backend": getattr(current_settings, "backend", "llama-cpp"),
            "runtime_source": runtime_src,
            "target_backend": target_bk,
            "runtime_mode": runtime_src,
            "managed_backend_override": target_bk,
            "active_backend": f"{runtime_src}:{target_bk}",
            "endpoint": getattr(current_settings, "local_endpoint", "http://127.0.0.1:8080/v1"),
            "error": err_msg,
        }

    @app.post("/api/doctor")
    async def post_doctor() -> Dict[str, Any]:
        """Trigger diagnostic health checks and return structured report."""
        current_settings = getattr(app.state, "settings", app_settings)
        report = await asyncio.to_thread(
            run_diagnostics,
            settings=current_settings,
            allow_remote=current_settings.allow_remote,
        )

        status_str = (
            getattr(report, "summary", None)
            or ("HEALTHY" if getattr(report, "failed_checks", 0) == 0 else "UNHEALTHY")
        )
        total_checks_count = (
            getattr(report, "total_checks", None)
            or len(getattr(report, "checks", []))
        )
        report_data = {
            "status": status_str,
            "exit_code": report.exit_code,
            "total_checks": total_checks_count,
            "failed_checks": report.failed_checks,
            "checks": [
                {
                    "category": getattr(c, "category", None) or getattr(c, "name", ""),
                    "title": getattr(c, "title", None) or getattr(c, "name", ""),
                    "status": c.status.value if hasattr(c.status, "value") else str(c.status),
                    "details": c.details if getattr(c, "details", None) is not None else getattr(c, "message", None),
                    "remediation": getattr(c, "remediation", None),
                }
                for c in report.checks
            ],
            "remediations": getattr(report, "remediations", []),
            "text": report.format_text() if hasattr(report, "format_text") else "",
        }
        app.state.last_doctor_report = report_data
        return report_data

    @app.get("/api/doctor")
    async def get_doctor() -> Any:
        """Return the latest cached diagnostic health check report."""
        report = getattr(app.state, "last_doctor_report", None)
        if report is None:
            return JSONResponse(status_code=404, content={"report": None})
        return report

    @app.get("/api/server/status")
    async def get_server_status() -> Dict[str, Any]:
        """Return execution and ownership status of backend inference server."""
        info = await asyncio.to_thread(app_server_manager.poll_status)
        if info.ownership != ServerOwnership.MANAGED:
            app.state.server_managed = False
        return {
            "status": info.status.value,
            "ownership": info.ownership.value,
            "managed_by_web": bool(getattr(app.state, "server_managed", False)),
            "message": info.message,
            "endpoint": info.endpoint,
            "pid": getattr(info, "pid", None),
            "recent_logs": info.recent_logs[-15:],
        }

    @app.post("/api/server/start")
    async def post_server_start() -> Dict[str, Any]:
        """Start managed backend server if offline or stopped."""
        info = await asyncio.to_thread(app_server_manager.poll_status)
        if info.ownership != ServerOwnership.MANAGED:
            app.state.server_managed = False
        if info.status in (ServerStatus.READY, ServerStatus.STARTING):
            return {
                "started": False,
                "message": f"Server is already running ({info.ownership.value})",
                "status": info.status.value,
                "ownership": info.ownership.value,
            }
        if app_orchestrator.is_processing():
            raise HTTPException(
                status_code=409,
                detail="Cannot start server while extraction job is in progress",
            )
        try:
            await asyncio.to_thread(app_server_manager.start)
            if app_server_manager.ownership == ServerOwnership.MANAGED:
                app.state.server_managed = True
        except Exception as exc:
            raise HTTPException(status_code=500, detail=f"Failed to start server: {exc}") from exc
        new_info = app_server_manager.get_status_info()
        return {
            "started": True,
            "status": new_info.status.value,
            "ownership": new_info.ownership.value,
            "message": new_info.message,
        }

    @app.post("/api/server/stop")
    async def post_server_stop() -> Dict[str, Any]:
        """Stop managed backend server if running and managed."""
        info = await asyncio.to_thread(app_server_manager.poll_status)
        if info.ownership != ServerOwnership.MANAGED:
            app.state.server_managed = False
        if info.ownership == ServerOwnership.EXTERNAL:
            raise HTTPException(
                status_code=400,
                detail="Cannot stop external server; server is not managed by this application.",
            )
        if not getattr(app.state, "server_managed", False) and info.ownership != ServerOwnership.MANAGED:
            return {
                "stopped": False,
                "message": "Server is not running or not managed",
                "status": ServerStatus.OFFLINE.value,
            }
        if app_orchestrator.is_processing():
            raise HTTPException(
                status_code=409,
                detail="Cannot stop backend server while an extraction job is currently in progress.",
            )
        await asyncio.to_thread(app_server_manager.stop)
        app.state.server_managed = False
        return {
            "stopped": True,
            "status": ServerStatus.OFFLINE.value,
            "ownership": ServerOwnership.NONE.value,
            "message": "Managed server stopped successfully",
        }

    @app.get("/api/server/logs/stream", response_class=EventSourceResponse)
    async def stream_server_logs(request: Request):
        """Stream historical and real-time backend inference logs via Server-Sent Events."""
        loop = asyncio.get_running_loop()
        queue: asyncio.Queue[str] = asyncio.Queue(maxsize=200)

        def listener_callback(line: str) -> None:
            def _put() -> None:
                try:
                    queue.put_nowait(line)
                except asyncio.QueueFull:
                    pass

            try:
                loop.call_soon_threadsafe(_put)
            except RuntimeError as loop_exc:
                logger.debug("Event loop unavailable for log listener: %s", loop_exc)

        app_server_manager.add_log_listener(listener_callback)

        try:
            # Replay initial recent logs
            for line in app_server_manager.get_recent_logs(50):
                if await request.is_disconnected():
                    return
                yield ServerSentEvent(
                    event="log",
                    data={"line": line, "historical": True},
                )

            # Stream live log lines with keepalive ping
            while True:
                if await request.is_disconnected() or app_orchestrator._stop_event.is_set():
                    break
                try:
                    line = await asyncio.wait_for(queue.get(), timeout=15.0)
                    yield ServerSentEvent(
                        event="log",
                        data={"line": line, "historical": False},
                    )
                except (asyncio.TimeoutError, TimeoutError):
                    if app_orchestrator._stop_event.is_set():
                        break
                    yield ServerSentEvent(comment="ping")
        finally:
            app_server_manager.remove_log_listener(listener_callback)

    @app.post("/api/dialog/file")
    async def dialog_pick_file() -> Dict[str, Any]:
        """Open a native Windows file dialog to pick an executable file."""
        if _dialog_lock.locked():
            raise HTTPException(status_code=status.HTTP_409_CONFLICT, detail="A file dialog is already open")
        async with _dialog_lock:
            picked = await asyncio.to_thread(_pick_executable_file)
        return {"path": picked}

    @app.get("/api/settings")
    async def get_settings() -> Dict[str, Any]:
        """Return current application settings."""
        current_settings = getattr(app.state, "settings", app_settings)
        return get_safe_settings_dict(current_settings)

    @app.patch("/api/settings")
    async def patch_settings(request: Request) -> Dict[str, Any]:
        """Validate and apply mutable settings updates, persisting to .env.

        Note: 'auto_start_server' is a startup-only configuration evaluated during
        application lifespan startup; patching it updates memory and persists to .env,
        but never starts or stops a server at runtime.
        """
        try:
            body = await request.json()
        except Exception as exc:
            raise HTTPException(status_code=400, detail="Invalid JSON body") from exc

        if not isinstance(body, dict) or not body:
            raise HTTPException(status_code=400, detail="Request body must be a non-empty JSON object")

        for key in body.keys():
            if key not in MUTABLE_SETTINGS:
                raise HTTPException(
                    status_code=400,
                    detail=f"Unknown or non-mutable setting '{key}'.",
                )

        updates: Dict[str, Any] = {}
        for key, val in body.items():
            if key == "dpi":
                if isinstance(val, bool) or not isinstance(val, int) or not (50 <= val <= 600):
                    raise HTTPException(status_code=400, detail=f"Invalid value for setting '{key}'.")
                updates[key] = int(val)
            elif key == "max_image_dimension":
                if isinstance(val, bool) or not isinstance(val, int) or not (512 <= val <= 8192):
                    raise HTTPException(status_code=400, detail=f"Invalid value for setting '{key}'.")
                updates[key] = int(val)
            elif key == "max_tokens":
                if isinstance(val, bool) or not isinstance(val, int) or not (128 <= val <= 16384):
                    raise HTTPException(status_code=400, detail=f"Invalid value for setting '{key}'.")
                updates[key] = int(val)
            elif key == "timeout":
                if isinstance(val, bool) or not isinstance(val, (int, float)) or not (1.0 <= float(val) <= 600.0):
                    raise HTTPException(status_code=400, detail=f"Invalid value for setting '{key}'.")
                updates[key] = float(val)
            elif key == "max_retries":
                if isinstance(val, bool) or not isinstance(val, int) or not (0 <= val <= 10):
                    raise HTTPException(status_code=400, detail=f"Invalid value for setting '{key}'.")
                updates[key] = int(val)
            elif key == "auto_start_server":
                if not isinstance(val, bool):
                    raise HTTPException(status_code=400, detail=f"Invalid value for setting '{key}'.")
                updates[key] = bool(val)
            elif key == "backend":
                if not isinstance(val, str) or not val.strip():
                    raise HTTPException(status_code=400, detail=f"Invalid value for setting '{key}'.")
                updates[key] = val.strip()
            elif key == "runtime_mode":
                if not isinstance(val, str) or not val.strip():
                    raise HTTPException(status_code=400, detail=f"Invalid value for setting '{key}'.")
                updates[key] = val.strip()
            elif key == "managed_backend_override":
                if not isinstance(val, str) or not val.strip():
                    raise HTTPException(status_code=400, detail=f"Invalid value for setting '{key}'.")
                updates[key] = val.strip()
            elif key == "llama_server_path":
                if val is None:
                    updates[key] = None
                elif isinstance(val, str):
                    stripped = val.strip()
                    if stripped:
                        base_name = Path(stripped.replace("\\", "/")).name.lower()
                        if base_name not in ("llama-server.exe", "llama-server"):
                            raise HTTPException(
                                status_code=400,
                                detail="Server binary must be named llama-server or llama-server.exe",
                            )
                    updates[key] = stripped if stripped else None
                else:
                    raise HTTPException(status_code=400, detail=f"Invalid value for setting '{key}'.")
            elif key == "model_repo":
                if not isinstance(val, str) or not val.strip():
                    raise HTTPException(status_code=400, detail=f"Invalid value for setting '{key}'.")
                updates[key] = val.strip()
            elif key == "local_endpoint":
                if not isinstance(val, str) or not val.strip():
                    raise HTTPException(status_code=400, detail=f"Invalid value for setting '{key}'.")
                updates[key] = val.strip()
            elif key == "allow_remote":
                if not isinstance(val, bool):
                    raise HTTPException(status_code=400, detail=f"Invalid value for setting '{key}'.")
                updates[key] = bool(val)
            elif key == "layout_mode":
                if not isinstance(val, str) or not val.strip():
                    raise HTTPException(status_code=400, detail=f"Invalid value for setting '{key}'.")
                clean_lm = val.strip().lower()
                if clean_lm not in VALID_LAYOUT_MODES:
                    raise HTTPException(status_code=400, detail=f"Invalid value for setting '{key}'.")
                updates[key] = clean_lm

        current_settings = getattr(app.state, "settings", app_settings)
        try:
            new_settings = dataclasses.replace(current_settings, **updates)
        except Exception as e:
            clean_err = sanitize_export_error(str(e)) or str(e)
            raise HTTPException(status_code=400, detail=f"Failed to update settings: {clean_err}") from e

        server_keys = {
            "backend",
            "runtime_mode",
            "managed_backend_override",
            "llama_server_path",
            "model_repo",
            "local_endpoint",
        }
        server_config_changed = any(
            getattr(new_settings, k) != getattr(current_settings, k) for k in server_keys
        )
        if server_config_changed and app_orchestrator.is_processing():
            raise HTTPException(
                status_code=409,
                detail="Cannot modify backend server configuration while document processing is actively in progress.",
            )

        try:
            await asyncio.to_thread(new_settings.save_to_env, env_path=getattr(app.state, "env_path", None))
        except Exception as e:
            logger.error("Failed to save settings to .env: %s", e)
            clean_err = sanitize_export_error(str(e)) or str(e)
            raise HTTPException(
                status_code=500, detail=f"Failed to persist settings to disk: {clean_err}"
            ) from e

        app.state.settings = new_settings
        if hasattr(app.state, "engine") and app.state.engine:
            if hasattr(app.state.engine, "reconfigure"):
                app.state.engine.reconfigure(new_settings)
            else:
                app.state.engine.settings = new_settings

        server_stopped = False
        if hasattr(app.state, "server_manager") and app.state.server_manager:
            app.state.server_manager.settings = new_settings
            if server_config_changed:
                info = await asyncio.to_thread(app.state.server_manager.poll_status)
                if info.ownership != ServerOwnership.MANAGED:
                    app.state.server_managed = False
                is_running_managed = (
                    info.ownership == ServerOwnership.MANAGED
                    and info.status in (ServerStatus.READY, ServerStatus.STARTING)
                )
                if is_running_managed:
                    await asyncio.to_thread(app.state.server_manager.stop)
                    app.state.server_managed = False
                    server_stopped = True

        return {
            "updated": True,
            "settings": get_safe_settings_dict(new_settings),
            "server_stopped": server_stopped,
        }

    @app.get("/api/documents")
    async def list_documents() -> List[Dict[str, Any]]:
        """Return in-memory snapshot of all active documents in orchestrator."""
        return app_orchestrator.get_jobs_snapshot()

    @app.post("/api/documents")
    async def upload_document(file: UploadFile = File(...)) -> Dict[str, Any]:
        """Stream upload a document, validate size limit and path safety, and return job metadata."""
        if not file.filename:
            raise HTTPException(status_code=400, detail="Missing filename")

        ext = Path(file.filename).suffix.lower()
        if ext not in SUPPORTED_EXTENSIONS:
            raise HTTPException(
                status_code=400,
                detail=f"Unsupported file extension '{ext}'. Supported: {', '.join(sorted(SUPPORTED_EXTENSIONS))}",
            )

        raw_name = Path(file.filename).name
        safe_name = re.sub(r"[^\w\.\-]", "_", raw_name)
        job_id = uuid.uuid4().hex
        target_filename = f"{job_id}_{safe_name}"
        target_path = (target_upload_dir / target_filename).resolve()

        if not target_path.is_relative_to(target_upload_dir):
            raise HTTPException(status_code=400, detail="Invalid file destination path")

        first_chunk = await file.read(64 * 1024)
        if not first_chunk:
            raise HTTPException(status_code=400, detail="Uploaded file is empty")
        if not validate_magic_bytes(ext, first_chunk):
            raise HTTPException(
                status_code=400,
                detail=f"File signature does not match expected format '{ext}'",
            )
        if len(first_chunk) > max_upload_size:
            raise HTTPException(status_code=413, detail="File exceeds upload limit")

        total_bytes = len(first_chunk)
        try:
            with open(target_path, "wb") as out_f:
                out_f.write(first_chunk)
                while True:
                    chunk = await file.read(64 * 1024)
                    if not chunk:
                        break
                    total_bytes += len(chunk)
                    if total_bytes > max_upload_size:
                        out_f.close()
                        if target_path.exists():
                            target_path.unlink()
                        raise HTTPException(status_code=413, detail="File exceeds upload limit")
                    out_f.write(chunk)
        except HTTPException:
            raise
        except Exception as e:
            if target_path.exists():
                target_path.unlink()
            clean_err = sanitize_export_error(str(e), file_path=target_path, base_dir=target_upload_dir) or str(e)
            raise HTTPException(status_code=500, detail=f"Upload write failed: {clean_err}") from e

        try:
            pages = await asyncio.to_thread(get_page_count, target_path)
        except EncryptedDocumentError as e:
            if target_path.exists():
                target_path.unlink()
            logger.warning("Rejected encrypted document for job %s: %s", job_id, e)
            raise HTTPException(
                status_code=400,
                detail="Document is password-protected or encrypted",
            ) from e
        except Exception as e:
            if target_path.exists():
                target_path.unlink()
            logger.warning("Failed to inspect document pages for job %s: %s", job_id, e)
            raise HTTPException(
                status_code=400,
                detail="Failed to inspect document pages. The file may be corrupt or unreadable.",
            ) from e

        job = JobState(
            job_id=job_id,
            filename=file.filename,
            file_path=target_path,
            status=JobStatus.UPLOADED,
            page_count=pages,
        )
        app_orchestrator.register_job(job)

        return {
            "id": job_id,
            "job_id": job_id,
            "filename": file.filename,
            "pages": pages,
            "total_pages": pages,
            "preview_url": f"/api/documents/{job_id}/pages/1/preview",
        }

    @app.get("/api/documents/{job_id}/pages/{page}/preview")
    async def get_page_preview(job_id: str, page: int) -> Response:
        """Rasterize and return a single document page as PNG bytes."""
        job = app_orchestrator.get_job(job_id)
        if not job:
            raise HTTPException(status_code=404, detail="Document job not found")

        page_idx = page - 1
        if page_idx < 0 or (job.page_count > 0 and page_idx >= job.page_count):
            raise HTTPException(status_code=404, detail="Page index out of bounds")

        try:
            png_bytes = await asyncio.to_thread(rasterize_page, job.file_path, page_idx=page_idx)
            return Response(content=png_bytes, media_type="image/png")
        except (FileNotFoundError, FilePreflightError) as exc:
            raise HTTPException(status_code=404, detail="Document file not found") from exc
        except OversizedImageError as exc:
            clean_err = sanitize_export_error(str(exc), file_path=job.file_path, base_dir=target_upload_dir) or str(exc)
            raise HTTPException(status_code=422, detail=f"Page dimensions exceed preview limit: {clean_err}") from exc
        except Exception as e:
            logger.exception("Failed to rasterize preview for job %s page %s", job_id, page)
            clean_err = sanitize_export_error(str(e), file_path=job.file_path, base_dir=target_upload_dir) or str(e)
            raise HTTPException(status_code=500, detail=f"Failed to rasterize page preview: {clean_err}") from e

    @app.post("/api/documents/{job_id}/extract", status_code=status.HTTP_202_ACCEPTED)
    async def extract_document(
        job_id: str,
        payload: Optional[ExtractRequest] = None,
    ) -> Dict[str, Any]:
        """Enqueue document extraction in the orchestrator worker."""
        job = app_orchestrator.get_job(job_id)
        if not job:
            raise HTTPException(status_code=404, detail="Document job not found")

        if payload and payload.dpi is not None:
            if not (50 <= payload.dpi <= 600):
                raise HTTPException(
                    status_code=400,
                    detail="Invalid dpi: must be between 50 and 600",
                )

        mode = (payload.prompt_mode if payload and payload.prompt_mode else "text").strip().lower()
        if mode not in PROMPT_PRESETS:
            raise HTTPException(
                status_code=400,
                detail=f"Invalid prompt_mode: '{mode}'. Valid modes: {list(PROMPT_PRESETS.keys())}",
            )

        dpi = payload.dpi if payload else None
        layout_mode: Optional[str] = None
        if payload and payload.layout_mode is not None:
            clean_lm = payload.layout_mode.strip().lower()
            if clean_lm not in VALID_LAYOUT_MODES:
                raise HTTPException(
                    status_code=400,
                    detail=f"Invalid layout_mode: '{payload.layout_mode}'. Valid modes: {list(VALID_LAYOUT_MODES)}",
                )
            layout_mode = clean_lm

        try:
            app_orchestrator.enqueue(job_id, prompt_mode=mode, dpi=dpi, layout_mode=layout_mode)
        except KeyError as exc:
            raise HTTPException(status_code=404, detail="Document job not found") from exc
        except RuntimeError as e:
            raise HTTPException(status_code=status.HTTP_409_CONFLICT, detail=str(e)) from e
        except queue.Full as exc:
            raise HTTPException(
                status_code=503,
                detail="Processing queue is full. Please try again later.",
                headers={"Retry-After": "5"},
            ) from exc

        return {"message": "Extraction queued", "job_id": job_id, "prompt_mode": mode}

    @app.post("/api/documents/{job_id}/cancel")
    async def cancel_document(job_id: str, delete_file: bool = False) -> Dict[str, Any]:
        """Cancel an in-progress or queued document extraction."""
        job = app_orchestrator.get_job(job_id)
        if not job:
            raise HTTPException(status_code=404, detail="Document job not found")

        cancelled = app_orchestrator.cancel(job_id)
        if not cancelled:
            raise HTTPException(status_code=404, detail="Document job not found")

        if delete_file and job.file_path:
            app_orchestrator.defer_or_unlink(job.file_path, job_id=job_id)

        return {"message": "Extraction cancelled", "job_id": job_id}

    @app.delete("/api/documents/{job_id:path}")
    async def delete_document(job_id: str) -> Dict[str, Any]:
        """Delete an uploaded document, remove from orchestrator, and delete file on disk."""
        if not _JOB_ID_REGEX.match(job_id):
            raise HTTPException(status_code=400, detail="Invalid job ID format")

        job = app_orchestrator.remove_job(job_id)

        file_deleted = False
        if job and job.file_path:
            file_deleted = app_orchestrator.defer_or_unlink(job.file_path, job_id=job_id) or job.file_path.exists()

        for f in target_upload_dir.glob(f"{job_id}_*"):
            try:
                if f.resolve().is_relative_to(target_upload_dir):
                    f.unlink()
                    file_deleted = True
            except OSError as e:
                logger.warning("Failed to unlink file %s: %s", f, e)

        if not job and not file_deleted:
            raise HTTPException(status_code=404, detail="Document job not found")

        return {"deleted": True, "job_id": job_id}

    @app.get("/api/documents/{job_id}/export")
    async def export_document(
        job_id: str,
        format: Literal["docx", "md", "json"] = "md",
    ) -> Response:
        """Export extracted document content as DOCX, Markdown, or JSON."""
        job = app_orchestrator.get_job(job_id)
        if not job:
            raise HTTPException(status_code=404, detail="Document job not found")

        if not job.result and not job.pages_data:
            raise HTTPException(
                status_code=400,
                detail="No extraction result available to export",
            )

        out_dir = get_output_dir(app)
        raw_stem = Path(job.filename).stem if job.filename else "extracted_document"
        stem = sanitize_filename_stem(raw_stem)
        clean_job_err = (
            sanitize_export_error(job.error, file_path=job.file_path, base_dir=target_upload_dir)
            if job.error
            else None
        )
        notice = (
            f"Incomplete extraction: {clean_job_err or 'Processing failed'}"
            if job.status == JobStatus.FAILED
            else None
        )

        if format == "docx":
            if not job.result:
                raise HTTPException(status_code=400, detail="Complete extraction result required for DOCX")
            content_bytes = await asyncio.to_thread(
                export_to_docx_bytes,
                job.result,
                notice=notice if job.status == JobStatus.FAILED else None,
            )
            media_type = "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
            filename = f"{stem}.docx"
        elif format == "md":
            if job.result:
                text = job.result.markdown
            else:
                pages = sorted(job.pages_data.keys())
                text = "\n\n---\n\n".join(job.pages_data[p].get("text", "") for p in pages)
            if job.status == JobStatus.FAILED:
                text = f"*[Notice: {notice}]*\n\n---\n\n" + text
            content_bytes = text.encode("utf-8")
            media_type = "text/markdown; charset=utf-8"
            filename = f"{stem}.md"
        elif format == "json":
            if job.result:
                json_str = format_output(job.result, OutputFormat.JSON, sanitize_path=True, base_dir=target_upload_dir)["json"]
            else:
                json_str = json.dumps(job.pages_data, indent=2)
            content_bytes = json_str.encode("utf-8")
            media_type = "application/json; charset=utf-8"
            filename = f"{stem}.json"
        else:
            raise HTTPException(status_code=400, detail=f"Unsupported export format '{format}'")
        saved_to_output = True
        output_write_error: Optional[str] = None
        out_file = out_dir / Path(filename).name

        def _atomic_write(dest: Path, data: bytes) -> None:
            tmp = dest.with_name(f"{dest.name}.{uuid.uuid4().hex[:8]}.tmp")
            try:
                tmp.write_bytes(data)
                os.replace(tmp, dest)
            except Exception:
                if tmp.exists():
                    try:
                        tmp.unlink()
                    except OSError:
                        pass
                raise

        try:
            await asyncio.to_thread(_atomic_write, out_file, content_bytes)
        except Exception as exc:
            saved_to_output = False
            clean_persist_err = (
                sanitize_export_error(str(exc), file_path=out_file, base_dir=out_dir)
                or getattr(exc, "strerror", None)
                or "Failed to write file to output directory"
            )
            output_write_error = clean_persist_err.replace("\r", " ").replace("\n", " ").strip()
            logger.warning("Failed to persist export artifact to %s: %s", out_dir / filename, exc)

        content_disposition_filename = quote(filename)
        if content_disposition_filename != filename:
            content_disposition = f"attachment; filename*=utf-8''{content_disposition_filename}"
        else:
            safe_ascii = filename.replace('"', '\\"')
            content_disposition = f'attachment; filename="{safe_ascii}"'

        headers = {"Content-Disposition": content_disposition}
        if not saved_to_output and output_write_error:
            headers["X-Output-Persist-Error"] = output_write_error

        return Response(
            content=content_bytes,
            media_type=media_type,
            headers=headers,
        )

    def _scan_output_artifacts(out_dir: Path) -> List[Dict[str, Any]]:
        files: List[Dict[str, Any]] = []
        candidates: List[Path] = []
        try:
            for item in out_dir.iterdir():
                if item.is_file() and item.suffix.lower() in (".docx", ".md", ".json"):
                    candidates.append(item)
        except OSError as exc:
            logger.warning("Failed to read output directory %s: %s", out_dir, exc)

        def _safe_mtime(p: Path) -> float:
            try:
                return p.stat().st_mtime
            except OSError:
                return 0.0

        candidates.sort(key=_safe_mtime, reverse=True)

        for file in candidates:
            try:
                st = file.stat()
                suffix = file.suffix.lower()
                ftype = "docx" if suffix == ".docx" else ("json" if suffix == ".json" else "md")
                ts_str = datetime.fromtimestamp(st.st_mtime).strftime("%Y-%m-%d %H:%M")
                size_str = _format_file_size(st.st_size)
                if ftype == "docx":
                    content = "Microsoft Word OpenXML (.docx) binary package on disk."
                else:
                    try:
                        raw = file.read_bytes()[:65536]
                        content = raw.decode("utf-8", errors="replace")
                    except Exception:
                        content = ""

                try:
                    rel_local_path = str(file.relative_to(out_dir)).replace("\\", "/")
                except (ValueError, RuntimeError):
                    rel_local_path = file.name

                files.append({
                    "id": f"out-{st.st_mtime_ns}-{file.name}",
                    "filename": file.name,
                    "type": ftype,
                    "timestamp": ts_str,
                    "size": size_str,
                    "localPath": rel_local_path,
                    "content": content,
                })
            except OSError as exc:
                logger.warning("Failed to stat or read output file %s: %s", file, exc)

        return files

    @app.get("/api/output")
    async def list_output_files() -> Dict[str, Any]:
        """Scan output directory for exported artifacts (.docx, .md, .json) and return metadata."""
        out_dir = get_output_dir(app)
        files = await asyncio.to_thread(_scan_output_artifacts, out_dir)
        return {"path": str(out_dir), "files": files}

    @app.post("/api/output/open")
    async def open_output_target(body: Optional[OutputOpenRequest] = None) -> Dict[str, Any]:
        """Open output directory or reveal specific export artifact in OS file manager."""
        out_dir = get_output_dir(app).resolve()
        raw_path = body.path.strip() if body and body.path else None
        if raw_path:
            p = Path(raw_path)
            raw_target = p if p.is_absolute() else (out_dir / p)
            if raw_target.is_symlink():
                raise HTTPException(status_code=400, detail="Symlinks are not permitted.")
            try:
                candidate = raw_target.resolve()
                if candidate.is_symlink():
                    raise HTTPException(status_code=400, detail="Symlinks are not permitted.")
                if not candidate.is_relative_to(out_dir) or not candidate.exists() or not candidate.is_file():
                    raise HTTPException(
                        status_code=400,
                        detail="Invalid target path or target is not a valid output file.",
                    )
            except (ValueError, RuntimeError) as exc:
                raise HTTPException(status_code=400, detail="Invalid target path.") from exc

            if candidate.suffix.lower() not in ALLOWED_OUTPUT_EXTS:
                raise HTTPException(
                    status_code=400,
                    detail=f"Target file extension '{candidate.suffix}' is not permitted.",
                )
            target = candidate
        else:
            if not out_dir.exists() or not out_dir.is_dir():
                raise HTTPException(status_code=400, detail="Output directory does not exist or is not a directory.")
            target = out_dir

        opened = False
        try:
            opened, _ = await asyncio.to_thread(_launch_os_shell, target)
        except Exception as exc:
            logger.warning("Failed to open path %s: %s", target, exc)

        return {"opened": opened, "target": str(target)}

    @app.delete("/api/output/{filename}")
    async def delete_output_file(filename: str) -> Dict[str, Any]:
        """Delete an exported artifact from the output directory."""
        out_dir = get_output_dir(app).resolve()
        raw_target = out_dir / filename
        if raw_target.is_symlink():
            raise HTTPException(status_code=400, detail="Symlinks are not permitted.")
        try:
            target = raw_target.resolve()
            if target.is_symlink():
                raise HTTPException(status_code=400, detail="Symlinks are not permitted.")
            if not target.is_relative_to(out_dir) or not target.exists() or not target.is_file():
                raise HTTPException(status_code=400, detail="Invalid filename or file not found.")
        except (ValueError, RuntimeError) as exc:
            raise HTTPException(status_code=400, detail="Invalid filename.") from exc

        if target.suffix.lower() not in ALLOWED_OUTPUT_EXTS:
            raise HTTPException(
                status_code=400,
                detail=f"Target file extension '{target.suffix}' is not permitted.",
            )

        try:
            target.unlink()
        except OSError as exc:
            logger.warning("Failed to delete output file %s: %s", target, exc)
            clean_err = sanitize_export_error(str(exc), file_path=target, base_dir=out_dir) or str(exc)
            raise HTTPException(status_code=500, detail=f"Failed to delete file: {clean_err}") from exc

        return {"deleted": True, "filename": filename}

    @app.get("/api/model/status")
    async def get_model_status() -> Dict[str, Any]:
        """Return pinned model weights status and active download progress."""
        downloader = getattr(app.state, "model_downloader", None) or get_model_downloader()
        local_paths = await asyncio.to_thread(get_local_model_paths)
        status_info = downloader.get_status() if hasattr(downloader, "get_status") else {}

        layout_downloader = getattr(app.state, "layout_model_downloader", None) or get_layout_model_downloader()
        layout_err: Optional[str] = None
        layout_path: Optional[Path] = None
        try:
            layout_path = await asyncio.to_thread(get_local_layout_model_path, verify_hash=False)
        except LayoutModelCorruptError as exc:
            layout_err = str(exc)
        layout_status = layout_downloader.get_status() if hasattr(layout_downloader, "get_status") else {}
        layout_total = int(PINNED_LAYOUT_MODEL["size_bytes"])

        return {
            "repo": PINNED_MODEL_REPO,
            "revision": PINNED_MODEL_REVISION,
            "downloaded": local_paths is not None,
            "model_path": str(local_paths[0]) if local_paths else None,
            "mmproj_path": str(local_paths[1]) if local_paths else None,
            "total_bytes": TOTAL_MODEL_BYTES,
            "is_downloading": status_info.get("is_downloading", False),
            "bytes_downloaded": status_info.get("bytes_downloaded", 0),
            "percent": status_info.get("percent", 0.0),
            "active_file": status_info.get("active_file") or status_info.get("current_file"),
            "error": status_info.get("error_message"),
            "layout_model": {
                "repo": PINNED_LAYOUT_REPO,
                "revision": PINNED_LAYOUT_REVISION,
                "downloaded": layout_path is not None,
                "path": str(layout_path) if layout_path else None,
                "total_bytes": layout_total,
                "is_downloading": layout_status.get("is_downloading", False),
                "bytes_downloaded": layout_status.get("bytes_downloaded", 0),
                "percent": layout_status.get("percent", 0.0),
                "active_file": layout_status.get("active_file") or layout_status.get("current_file"),
                "error": layout_err or layout_status.get("error_message"),
            },
        }

    def _try_claim_download(dl: Any) -> bool:
        if hasattr(dl, "try_start_download"):
            return bool(dl.try_start_download())
        state_lock = getattr(dl, "_state_lock", None) or nullcontext()
        with state_lock:
            if getattr(dl, "is_downloading", False):
                return False
            if hasattr(dl, "is_downloading"):
                dl.is_downloading = True
            cancel_ev = getattr(dl, "cancel_event", None)
            if cancel_ev is not None:
                cancel_ev.clear()
            if hasattr(dl, "error_message"):
                dl.error_message = None
            return True

    def _release_download(dl: Any) -> None:
        if hasattr(dl, "reset_download_state"):
            dl.reset_download_state()
        elif hasattr(dl, "is_downloading"):
            state_lock = getattr(dl, "_state_lock", None) or nullcontext()
            with state_lock:
                dl.is_downloading = False

    @app.post("/api/layout-model/download", status_code=status.HTTP_202_ACCEPTED)
    async def post_layout_model_download(request: Request) -> Dict[str, Any]:
        """Initiate background download of the pinned PP-DocLayoutV3 ONNX model."""
        await _reject_client_download_inputs(request)

        layout_downloader = getattr(app.state, "layout_model_downloader", None) or get_layout_model_downloader()
        if not _try_claim_download(layout_downloader):
            raise HTTPException(
                status_code=409,
                detail="Layout model download is already in progress",
            )

        layout_total = int(PINNED_LAYOUT_MODEL["size_bytes"])

        def on_layout_progress(s: Dict[str, Any]) -> None:
            if not isinstance(s, dict):
                return
            payload = {
                "bytes_downloaded": s.get("bytes_downloaded", 0),
                "total_bytes": s.get("total_bytes", layout_total),
                "percent": s.get("percent", 0.0),
                "active_file": s.get("active_file") or s.get("current_file", ""),
                "is_downloading": s.get("is_downloading", False),
                "error": s.get("error_message") or s.get("error"),
            }
            app.state.last_layout_model_download_status = payload
            app_orchestrator.broadcast("layout_model_download_progress", payload)

        def _bg_layout_download() -> None:
            try:
                try:
                    success = layout_downloader.download()
                    if success:
                        lp = None
                        try:
                            lp = get_local_layout_model_path(verify_hash=False)
                        except LayoutModelCorruptError:
                            pass
                        done_payload = {
                            "status": "completed",
                            "repo": PINNED_LAYOUT_REPO,
                            "revision": PINNED_LAYOUT_REVISION,
                            "downloaded": lp is not None,
                            "path": str(lp) if lp else None,
                            "total_bytes": layout_total,
                            "is_downloading": False,
                            "bytes_downloaded": layout_total,
                            "percent": 100.0,
                            "active_file": None,
                            "error": None,
                        }
                        app.state.last_layout_model_download_status = done_payload
                        app_orchestrator.broadcast("layout_model_download_progress", done_payload)
                    else:
                        cancel_payload = {
                            "status": "cancelled",
                            "downloaded": False,
                            "is_downloading": False,
                            "bytes_downloaded": getattr(layout_downloader, "bytes_downloaded", 0),
                            "total_bytes": layout_total,
                            "error": "Download cancelled",
                        }
                        app.state.last_layout_model_download_status = cancel_payload
                        app_orchestrator.broadcast("layout_model_download_progress", cancel_payload)
                except Exception as exc:
                    logger.exception("Background layout model download failed: %s", exc)
                    err_payload = {
                        "status": "error",
                        "downloaded": False,
                        "is_downloading": False,
                        "bytes_downloaded": 0,
                        "total_bytes": layout_total,
                        "percent": 0.0,
                        "error": str(exc),
                    }
                    app.state.last_layout_model_download_status = err_payload
                    app_orchestrator.broadcast("layout_model_download_progress", err_payload)
            finally:
                _release_download(layout_downloader)

        try:
            layout_downloader.progress_callback = on_layout_progress
            thread = threading.Thread(
                target=_bg_layout_download,
                daemon=True,
                name="AksaraSight-LayoutModelDownloadWorker",
            )
            thread.start()
        except BaseException:
            _release_download(layout_downloader)
            raise
        return {"started": True, "message": "Layout model download initiated"}

    @app.post("/api/model/download", status_code=status.HTTP_202_ACCEPTED)
    async def post_model_download(request: Request) -> Dict[str, Any]:
        """Initiate background download of pinned model weights with SSE progress reporting."""
        await _reject_client_download_inputs(request)

        server_mgr = getattr(app.state, "server_manager", None) or getattr(request.app.state, "server_manager", None) or app_server_manager
        if server_mgr is not None:
            server_info = await asyncio.to_thread(server_mgr.poll_status)
            if server_info.status in (ServerStatus.STARTING, ServerStatus.READY):
                raise HTTPException(
                    status_code=status.HTTP_409_CONFLICT,
                    detail="Cannot download model weights while local inference server is running. Stop the server first.",
                )

        downloader = getattr(app.state, "model_downloader", None) or get_model_downloader()
        if not _try_claim_download(downloader):
            raise HTTPException(
                status_code=409,
                detail="Model download is already in progress",
            )

        def on_download_progress(*args: Any, **kwargs: Any) -> None:
            if len(args) == 1 and isinstance(args[0], dict):
                s = args[0]
                dl = s.get("bytes_downloaded", s.get("downloaded", 0))
                tot = s.get("total_bytes", s.get("total", TOTAL_MODEL_BYTES))
                pct = s.get("percent", 0.0)
                af = s.get("active_file") or s.get("current_file", "")
                spd = s.get("speed", 0.0)
                is_dl = s.get("is_downloading", False)
                err = s.get("error_message") or s.get("error")
            elif len(args) >= 5:
                dl, tot, pct, af, spd = args[:5]
                is_dl = kwargs.get("is_downloading", True)
                err = kwargs.get("error")
            else:
                s = kwargs
                dl = s.get("bytes_downloaded", s.get("downloaded", 0))
                tot = s.get("total_bytes", s.get("total", TOTAL_MODEL_BYTES))
                pct = s.get("percent", 0.0)
                af = s.get("active_file") or s.get("current_file", "")
                spd = s.get("speed", 0.0)
                is_dl = s.get("is_downloading", True)
                err = s.get("error_message") or s.get("error")

            progress_payload = {
                "downloaded": dl,
                "total": tot,
                "percent": pct,
                "active_file": af,
                "speed": spd,
                "bytes_downloaded": dl,
                "total_bytes": tot,
                "is_downloading": is_dl,
                "error": err,
            }
            app.state.last_model_download_status = progress_payload
            app_orchestrator.broadcast("model_download_progress", progress_payload)

        def _bg_download() -> None:
            try:
                try:
                    success = downloader.download()
                    if success:
                        local_paths = get_local_model_paths()
                        completed_payload = {
                            "status": "completed",
                            "repo": PINNED_MODEL_REPO,
                            "revision": PINNED_MODEL_REVISION,
                            "downloaded": True,
                            "model_path": str(local_paths[0]) if local_paths else None,
                            "mmproj_path": str(local_paths[1]) if local_paths else None,
                            "total_bytes": TOTAL_MODEL_BYTES,
                            "is_downloading": False,
                            "bytes_downloaded": TOTAL_MODEL_BYTES,
                            "percent": 100.0,
                            "active_file": None,
                            "error": None,
                        }
                        app.state.last_model_download_status = completed_payload
                        app_orchestrator.broadcast("model_download_progress", completed_payload)
                    else:
                        cancelled_payload = {
                            "status": "cancelled",
                            "repo": PINNED_MODEL_REPO,
                            "revision": PINNED_MODEL_REVISION,
                            "downloaded": False,
                            "is_downloading": False,
                            "bytes_downloaded": getattr(downloader, "bytes_downloaded", 0),
                            "total_bytes": TOTAL_MODEL_BYTES,
                            "percent": getattr(downloader, "get_status", lambda: {})().get("percent", 0.0),
                            "error": "Download cancelled",
                        }
                        app.state.last_model_download_status = cancelled_payload
                        app_orchestrator.broadcast("model_download_progress", cancelled_payload)
                except Exception as exc:
                    logger.exception("Background model download encountered an error: %s", exc)
                    err_payload = {
                        "status": "error",
                        "progress": 0.0,
                        "percent": 0.0,
                        "speed": 0.0,
                        "bytes_downloaded": 0,
                        "total_bytes": 0,
                        "is_downloading": False,
                        "error": str(exc),
                    }
                    app.state.last_model_download_status = err_payload
                    app_orchestrator.broadcast("model_download_progress", err_payload)
            finally:
                _release_download(downloader)

        try:
            downloader.progress_callback = on_download_progress
            thread = threading.Thread(
                target=_bg_download,
                daemon=True,
                name="AksaraSight-ModelDownloadWorker",
            )
            thread.start()
        except BaseException:
            _release_download(downloader)
            raise

        return {"started": True, "message": "Model download initiated"}

    @app.post("/api/model/download/cancel")
    async def post_model_download_cancel() -> Dict[str, Any]:
        """Signal cooperative cancellation of active model download."""
        downloader = getattr(app.state, "model_downloader", None) or get_model_downloader()
        state_lock = getattr(downloader, "_state_lock", None) or nullcontext()
        with state_lock:
            is_downloading = getattr(downloader, "is_downloading", False)
        if not is_downloading:
            return {"cancelled": False, "message": "No active download to cancel"}

        if hasattr(downloader, "cancel"):
            downloader.cancel()

        return {"cancelled": True, "message": "Download cancellation requested"}

    @app.get("/api/hardware/vram")
    async def get_hardware_vram(
        device_index: Optional[int] = Query(None, ge=0, description="Optional target GPU index")
    ) -> Dict[str, Any]:
        return await asyncio.to_thread(probe_nvml_vram, device_index=device_index)

    @app.get("/api/runtime/status")
    async def get_runtime_status() -> Dict[str, Any]:
        """Return pinned llama.cpp runtime installation status and active download progress."""
        settings: Settings = getattr(app.state, "settings", app_settings)
        target_backend = getattr(settings, "managed_backend_override", "auto")
        if target_backend == "auto":
            profile = await asyncio.to_thread(get_cached_hardware_profile, blocking=True)
            target_backend = profile.recommended_backend if profile else "cpu"
        target_backend = str(target_backend).lower()

        installed_path = get_installed_runtime_path(PINNED_LLAMA_BUILD, target_backend)
        expected_path = get_runtime_dir(PINNED_LLAMA_BUILD, target_backend) / _get_exe_name()
        with app.state._runtime_download_lock:
            is_dl = getattr(app.state, "is_runtime_downloading", False)
            raw_last_status = getattr(app.state, "last_runtime_download_status", None)
            last_status: Optional[Dict[str, Any]] = (
                dict(raw_last_status) if isinstance(raw_last_status, dict) else None
            )

        if is_dl and last_status:
            return {
                "installed": False,
                "is_downloading": True,
                "tag": PINNED_LLAMA_BUILD,
                "backend": target_backend,
                "executable_path": None,
                "expected_path": str(expected_path),
                "message": last_status.get("message", "Downloading runtime..."),
                "bytes_downloaded": last_status.get("bytes_downloaded", 0),
                "total_bytes": last_status.get("total_bytes", 0),
                "percent": last_status.get("percent", 0.0),
                "part": last_status.get("part"),
                "total_parts": last_status.get("total_parts"),
                "error": None,
            }

        installed = installed_path is not None
        default_message = (
            "Installed (Verified Local Binary)"
            if installed
            else "Runtime is not installed"
        )
        msg = default_message
        if last_status:
            if last_status.get("error"):
                msg = last_status.get("message", "Download failed")
            elif installed:
                msg = last_status.get("message", default_message)

        return {
            "installed": installed,
            "is_downloading": is_dl,
            "tag": PINNED_LLAMA_BUILD,
            "backend": target_backend,
            "executable_path": str(installed_path) if installed else None,
            "expected_path": str(expected_path),
            "message": msg,
            "bytes_downloaded": last_status.get("bytes_downloaded", 0) if last_status else 0,
            "total_bytes": last_status.get("total_bytes", 0) if last_status else 0,
            "percent": 100.0 if installed else (last_status.get("percent", 0.0) if last_status else 0.0),
            "part": last_status.get("part") if last_status else None,
            "total_parts": last_status.get("total_parts") if last_status else None,
            "error": last_status.get("error") if last_status else None,
        }

    @app.post("/api/runtime/download", status_code=status.HTTP_202_ACCEPTED)
    async def post_runtime_download(request: Request) -> Dict[str, Any]:
        """Initiate background download and verification of pinned llama.cpp runtime binary."""
        await _reject_client_download_inputs(request)

        settings: Settings = getattr(app.state, "settings", app_settings)
        initial_backend = str(getattr(settings, "managed_backend_override", "auto")).lower()

        with app.state._runtime_download_lock:
            if getattr(app.state, "is_runtime_downloading", False):
                raise HTTPException(
                    status_code=409,
                    detail="Runtime download is already in progress",
                )
            prev_status = getattr(app.state, "last_runtime_download_status", None)
            app.state.is_runtime_downloading = True
            app.state.last_runtime_download_status = {
                "installed": False,
                "is_downloading": True,
                "tag": PINNED_LLAMA_BUILD,
                "backend": initial_backend,
                "executable_path": None,
                "expected_path": None,
                "message": "Starting runtime download...",
                "bytes_downloaded": 0,
                "total_bytes": 0,
                "percent": 0.0,
                "part": None,
                "total_parts": None,
                "error": None,
            }

        try:
            target_backend = getattr(settings, "managed_backend_override", "auto")
            if target_backend == "auto":
                profile = await asyncio.to_thread(get_cached_hardware_profile, blocking=True)
                target_backend = profile.recommended_backend if profile else "cpu"
            target_backend = str(target_backend).lower()

            expected_path = get_runtime_dir(PINNED_LLAMA_BUILD, target_backend) / _get_exe_name()

            def on_progress(
                stage_msg: str,
                bytes_done: int,
                total_bytes: int,
                part: Optional[int] = None,
                total_parts: Optional[int] = None,
            ) -> None:
                if part is None and total_parts is None:
                    match = re.search(r"\[(\d+)/(\d+)\]", stage_msg)
                    if match:
                        part = int(match.group(1))
                        total_parts = int(match.group(2))

                pct = round((bytes_done / total_bytes) * 100.0, 1) if total_bytes > 0 else 0.0
                progress_payload = {
                    "installed": False,
                    "is_downloading": True,
                    "tag": PINNED_LLAMA_BUILD,
                    "backend": target_backend,
                    "executable_path": None,
                    "expected_path": str(expected_path),
                    "message": stage_msg,
                    "bytes_downloaded": bytes_done,
                    "total_bytes": total_bytes,
                    "percent": pct,
                    "part": part,
                    "total_parts": total_parts,
                    "error": None,
                }
                with app.state._runtime_download_lock:
                    app.state.last_runtime_download_status = progress_payload
                app_orchestrator.broadcast("runtime_download_progress", progress_payload)

            on_progress("Starting runtime download...", 0, 0)

            def _bg_runtime_download() -> None:
                try:
                    installed = ensure_runtime(
                        backend=target_backend,
                        tag=PINNED_LLAMA_BUILD,
                        progress_callback=on_progress,
                    )
                    success_payload = {
                        "installed": True,
                        "is_downloading": False,
                        "tag": PINNED_LLAMA_BUILD,
                        "backend": target_backend,
                        "executable_path": str(installed),
                        "expected_path": str(expected_path),
                        "message": "Runtime downloaded and verified successfully.",
                        "bytes_downloaded": 0,
                        "total_bytes": 0,
                        "percent": 100.0,
                        "part": None,
                        "total_parts": None,
                        "error": None,
                    }
                    with app.state._runtime_download_lock:
                        app.state.is_runtime_downloading = False
                        app.state.last_runtime_download_status = success_payload
                    app_orchestrator.broadcast("runtime_download_progress", success_payload)
                except Exception as exc:
                    logger.exception("Background runtime download encountered an error: %s", exc)
                    err_payload = {
                        "installed": False,
                        "is_downloading": False,
                        "tag": PINNED_LLAMA_BUILD,
                        "backend": target_backend,
                        "executable_path": None,
                        "expected_path": str(expected_path),
                        "message": f"Download failed: {exc}",
                        "bytes_downloaded": 0,
                        "total_bytes": 0,
                        "percent": 0.0,
                        "part": None,
                        "total_parts": None,
                        "error": str(exc),
                    }
                    with app.state._runtime_download_lock:
                        app.state.is_runtime_downloading = False
                        app.state.last_runtime_download_status = err_payload
                    app_orchestrator.broadcast("runtime_download_progress", err_payload)
                finally:
                    with app.state._runtime_download_lock:
                        app.state.is_runtime_downloading = False

            thread = threading.Thread(
                target=_bg_runtime_download,
                daemon=True,
                name="AksaraSight-RuntimeDownloadWorker",
            )
            thread.start()
        except BaseException:
            with app.state._runtime_download_lock:
                app.state.is_runtime_downloading = False
                app.state.last_runtime_download_status = prev_status
            raise

        return {"started": True, "message": "Runtime download initiated"}

    @app.post("/api/runtime/download/cancel")
    async def post_runtime_download_cancel() -> Dict[str, Any]:
        """Signal cooperative cancellation of runtime download."""
        return {
            "cancelled": False,
            "message": "Runtime download does not support mid-flight cancellation",
        }

    @app.get("/api/events", response_class=EventSourceResponse)
    async def sse_events(request: Request):
        """Stream real-time orchestrator queue events over Server-Sent Events."""
        supervisor = getattr(request.app.state, "shutdown_supervisor", None)
        if supervisor:
            supervisor.on_client_connected()
        try:
            async for msg in app_orchestrator.subscribe():
                event = msg.get("event", "message")
                if event == "_ping":
                    yield ServerSentEvent(comment="ping")
                    continue
                data = msg.get("data")
                if isinstance(data, str):
                    yield ServerSentEvent(event=event, raw_data=data)
                else:
                    yield ServerSentEvent(event=event, data=data)
        finally:
            if supervisor:
                supervisor.on_client_disconnected()

    if static_dir:
        target_static_dir = Path(static_dir)
    elif getattr(sys, "frozen", False) and hasattr(sys, "_MEIPASS"):
        target_static_dir = Path(sys._MEIPASS) / "web" / "static"
    else:
        target_static_dir = Path(__file__).parent / "static"
    if target_static_dir.is_dir():
        app.mount("/", StaticFiles(directory=str(target_static_dir), html=True), name="static")

    return app
