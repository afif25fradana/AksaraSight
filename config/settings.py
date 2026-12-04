"""Runtime configuration loader for local OCR inference."""

from dataclasses import dataclass
import logging
import os
from pathlib import Path
import sys
from typing import Any, Optional, Set, overload
from urllib.parse import urlsplit
from dotenv import load_dotenv

logger = logging.getLogger(__name__)

VALID_BACKENDS: Set[str] = {"llama-cpp", "ollama", "vllm"}
VALID_RUNTIME_MODES: Set[str] = {"managed", "custom"}
VALID_MANAGED_BACKENDS: Set[str] = {"auto", "cuda", "vulkan", "cpu"}
LOOPBACK_HOSTS: Set[str] = {"localhost", "127.0.0.1", "::1"}
DEFAULT_MODEL_REPO: str = "PaddlePaddle/PaddleOCR-VL-1.6-GGUF"
_LEGACY_PINNED_MODEL_REPOS: frozenset[str] = frozenset({"ggml-org/glm-ocr-gguf", "glm-ocr-gguf"})


def _resolve_default_env_path() -> Path:
    """Resolve the default .env path based on whether running frozen or from source.

    If AKSARA_ENV_FILE is set and non-empty, returns Path(AKSARA_ENV_FILE).
    If frozen (PyInstaller executable), defaults to '.env' adjacent to the executable,
    or falls back to XDG config path on POSIX if the executable directory is read-only.
    If running from source, defaults to '.env' in the current working directory.
    """
    env_override = os.environ.get("AKSARA_ENV_FILE")
    if env_override:
        return Path(env_override)
    if getattr(sys, "frozen", False):
        exe_env = Path(sys.executable).parent / ".env"
        if sys.platform != "win32" and exe_env.parent.exists() and not os.access(exe_env.parent, os.W_OK):
            xdg_cfg = os.environ.get("XDG_CONFIG_HOME")
            config_home = Path(xdg_cfg) if xdg_cfg and xdg_cfg.strip() else (Path.home() / ".config")
            return config_home / "aksarasight" / "settings.env"
        return exe_env

    return Path(".env")


def _to_bool(val: Any) -> bool:
    """Normalize boolean or string representation to a boolean."""
    return val.strip().lower() in ("1", "true", "yes", "on") if isinstance(val, str) else bool(val)


@overload
def _get_env_with_fallback(canonical_key: str, legacy_key: str, default: str) -> str: ...


@overload
def _get_env_with_fallback(canonical_key: str, legacy_key: str, default: None = None) -> Optional[str]: ...


def _get_env_with_fallback(canonical_key: str, legacy_key: str, default: Optional[str] = None) -> Optional[str]:
    """Retrieve environment variable, logging deprecation warning if legacy key is used."""
    val = os.getenv(canonical_key)
    if val is not None and val != "":
        return val
    legacy_val = os.getenv(legacy_key)
    if legacy_val is not None and legacy_val != "":
        logger.warning(
            "Legacy environment variable '%s' is deprecated; please use '%s'",
            legacy_key,
            canonical_key,
        )
        return legacy_val
    return default


@dataclass(frozen=True)
class Settings:
    """Application runtime configuration for local model inference.

    Attributes:
        backend: Inference engine backend identifier ('llama-cpp', 'ollama', 'vllm').
        local_endpoint: Base URL endpoint for the OpenAI-compatible vision API.
        timeout: Network request timeout in seconds.
        max_retries: Maximum number of retry attempts upon transient network failure.
        allow_remote: Explicit opt-in flag to permit non-loopback / remote endpoints.
        runtime_mode: Binary management mode ('managed' for auto-download, 'custom' for manual path).
        managed_backend_override: Acceleration backend override for managed runtime ('auto', 'cuda', 'vulkan', 'cpu').
        auto_start_server: Whether to automatically launch the managed server on application startup.
            Note: startup-only configuration; updating it at runtime persists to .env but does not start or stop a server.
    """

    backend: str = "llama-cpp"
    local_endpoint: str = "http://localhost:8080/v1"
    timeout: float = 60.0
    max_retries: int = 2
    allow_remote: bool = False
    runtime_mode: str = "managed"
    managed_backend_override: str = "auto"
    llama_server_path: Optional[str] = None
    model_repo: str = DEFAULT_MODEL_REPO
    auto_start_server: bool = False
    dpi: int = 100
    max_pages: Optional[int] = None
    max_image_dimension: int = 2048
    max_tokens: int = 4096
    layout_mode: str = "auto"

    def __post_init__(self) -> None:
        """Validate and normalize configuration attributes across all construction paths."""
        object.__setattr__(self, "allow_remote", _to_bool(self.allow_remote))

        if not isinstance(self.runtime_mode, str):
            raise ValueError(f"RUNTIME_MODE must be a string, got: '{self.runtime_mode}'")
        clean_runtime_mode = self.runtime_mode.strip().lower()
        if clean_runtime_mode not in VALID_RUNTIME_MODES:
            valid_modes = ", ".join(sorted(VALID_RUNTIME_MODES))
            raise ValueError(f"Invalid RUNTIME_MODE: '{self.runtime_mode}'. Must be one of: {valid_modes}")
        object.__setattr__(self, "runtime_mode", clean_runtime_mode)

        if not isinstance(self.managed_backend_override, str):
            raise ValueError(f"MANAGED_BACKEND_OVERRIDE must be a string, got: '{self.managed_backend_override}'")
        clean_backend_override = self.managed_backend_override.strip().lower()
        if clean_backend_override not in VALID_MANAGED_BACKENDS:
            valid_backends = ", ".join(sorted(VALID_MANAGED_BACKENDS))
            raise ValueError(
                f"Invalid MANAGED_BACKEND_OVERRIDE: '{self.managed_backend_override}'. Must be one of: {valid_backends}"
            )
        object.__setattr__(self, "managed_backend_override", clean_backend_override)

        if not isinstance(self.backend, str):
            raise ValueError(f"BACKEND must be a string, got: '{self.backend}'")
        clean_backend = self.backend.strip().lower()
        if clean_backend not in VALID_BACKENDS:
            valid_list = ", ".join(sorted(VALID_BACKENDS))
            raise ValueError(f"Invalid BACKEND: '{self.backend}'. Supported backends: {valid_list}")
        object.__setattr__(self, "backend", clean_backend)

        if not isinstance(self.local_endpoint, str):
            raise ValueError(f"LOCAL_ENDPOINT must be a string, got: '{self.local_endpoint}'")
        clean_endpoint = self.local_endpoint.strip().replace("\r", "").replace("\n", "").rstrip("/")
        if not (clean_endpoint.startswith("http://") or clean_endpoint.startswith("https://")):
            raise ValueError(f"Invalid LOCAL_ENDPOINT: '{self.local_endpoint}'. Must start with 'http://' or 'https://'")

        parsed = urlsplit(clean_endpoint)
        hostname = (parsed.hostname or "").lower()
        if not hostname:
            raise ValueError(f"Invalid LOCAL_ENDPOINT: '{self.local_endpoint}'. Missing hostname.")

        try:
            port = parsed.port
            if port is not None and not (1 <= port <= 65535):
                raise ValueError
        except ValueError as exc:
            raise ValueError(
                f"Invalid LOCAL_ENDPOINT port: '{clean_endpoint}'. Port must be between 1 and 65535."
            ) from exc

        if not self.allow_remote and hostname not in LOOPBACK_HOSTS:
            raise ValueError(
                f"Security violation: Non-loopback endpoint '{clean_endpoint}' is not permitted by default "
                "to prevent data exfiltration. Configure a local backend (localhost/127.0.0.1) or explicitly "
                "allow remote endpoints via allow_remote=True (or OCR_ALLOW_REMOTE=1 / --allow-remote)."
            )

        object.__setattr__(self, "local_endpoint", clean_endpoint)

        try:
            val_timeout = float(self.timeout)
            if val_timeout <= 0:
                raise ValueError
        except (ValueError, TypeError) as exc:
            raise ValueError(f"TIMEOUT must be a positive number, got: '{self.timeout}'") from exc
        object.__setattr__(self, "timeout", val_timeout)

        try:
            val_retries = int(self.max_retries)
            if val_retries < 0:
                raise ValueError
        except (ValueError, TypeError) as exc:
            raise ValueError(f"MAX_RETRIES must be a non-negative integer, got: '{self.max_retries}'") from exc
        object.__setattr__(self, "max_retries", val_retries)

        if self.llama_server_path is not None:
            clean_path = str(self.llama_server_path).strip().replace("\r", "").replace("\n", "")
            object.__setattr__(self, "llama_server_path", clean_path if clean_path else None)

        if not isinstance(self.model_repo, str) or not self.model_repo.strip():
            raise ValueError(f"MODEL_REPO must be a non-empty string, got: '{self.model_repo}'")
        clean_repo = self.model_repo.strip().replace("\r", "").replace("\n", "")
        if not clean_repo:
            raise ValueError(f"MODEL_REPO must not be empty, got: '{self.model_repo}'")
        if clean_repo.startswith("-"):
            raise ValueError(
                f"Invalid model_repo '{clean_repo}': cannot start with '-' (CLI flag injection guard)"
            )
        if "\x00" in clean_repo:
            raise ValueError("Invalid model_repo: null byte is not permitted")
        object.__setattr__(self, "model_repo", clean_repo)

        object.__setattr__(self, "auto_start_server", _to_bool(self.auto_start_server))

        try:
            val_dpi = int(self.dpi)
            if val_dpi <= 0:
                raise ValueError
        except (ValueError, TypeError) as exc:
            raise ValueError(f"DPI must be a positive integer, got: '{self.dpi}'") from exc
        object.__setattr__(self, "dpi", val_dpi)

        if self.max_pages is not None:
            try:
                val_max_pages = int(self.max_pages)
                if val_max_pages <= 0:
                    raise ValueError
            except (ValueError, TypeError) as exc:
                raise ValueError(f"MAX_PAGES must be a positive integer or None, got: '{self.max_pages}'") from exc
            object.__setattr__(self, "max_pages", val_max_pages)

        try:
            val_dim = int(self.max_image_dimension)
            if not (512 <= val_dim <= 8192):
                raise ValueError
        except (ValueError, TypeError) as exc:
            raise ValueError(
                f"MAX_IMAGE_DIMENSION must be an integer between 512 and 8192, got: '{self.max_image_dimension}'"
            ) from exc
        object.__setattr__(self, "max_image_dimension", val_dim)

        try:
            val_max_tokens = int(self.max_tokens)
            if val_max_tokens <= 0:
                raise ValueError
        except (ValueError, TypeError) as exc:
            raise ValueError(f"MAX_TOKENS must be a positive integer, got: '{self.max_tokens}'") from exc
        object.__setattr__(self, "max_tokens", val_max_tokens)

        from core.models import VALID_LAYOUT_MODES

        if not isinstance(self.layout_mode, str):
            raise ValueError(f"LAYOUT_MODE must be a string, got: '{self.layout_mode}'")
        clean_layout_mode = self.layout_mode.strip().lower()
        if clean_layout_mode not in VALID_LAYOUT_MODES:
            valid_layout_modes = ", ".join(VALID_LAYOUT_MODES)
            raise ValueError(
                f"Invalid LAYOUT_MODE: '{self.layout_mode}'. Must be one of: {valid_layout_modes}"
            )
        object.__setattr__(self, "layout_mode", clean_layout_mode)

    @property
    def is_loopback(self) -> bool:
        """Determine whether the configured endpoint targets a local loopback address."""
        parsed = urlsplit(self.local_endpoint)
        return (parsed.hostname or "").lower() in LOOPBACK_HOSTS

    @property
    def effective_llama_server_path(self) -> Optional[str]:
        """Resolve the effective llama-server binary path based on runtime_mode.

        Retained for backward compatibility; delegates to core.runtime_manager.resolve_effective_server_path.
        """
        from core.runtime_manager import resolve_effective_server_path

        return resolve_effective_server_path(self)

    @classmethod
    def from_env(cls, env_path: Optional[str | Path] = None) -> "Settings":
        """Load and validate settings from environment variables and .env file.

        Prioritizes 'OCR_'-prefixed environment variables, with fallback to
        standard names (e.g., OCR_BACKEND -> BACKEND).

        Args:
            env_path: Optional file path to a specific .env file.

        Returns:
            Settings: An immutable, validated configuration instance.

        Raises:
            ValueError: If any setting fails validation or has an invalid type/range.
        """
        if env_path is not None:
            load_dotenv(dotenv_path=env_path)
        else:
            default_env = _resolve_default_env_path()
            if default_env.is_file():
                load_dotenv(dotenv_path=default_env)
            else:
                load_dotenv()

        backend = _get_env_with_fallback("OCR_BACKEND", "BACKEND", "llama-cpp")
        endpoint = _get_env_with_fallback("OCR_ENDPOINT", "LOCAL_ENDPOINT", "http://localhost:8080/v1")
        raw_timeout = _get_env_with_fallback("OCR_TIMEOUT", "TIMEOUT", "60.0")
        raw_retries = _get_env_with_fallback("OCR_MAX_RETRIES", "MAX_RETRIES", "2")
        allow_remote = _to_bool(_get_env_with_fallback("OCR_ALLOW_REMOTE", "ALLOW_REMOTE", "false"))

        raw_llama_path = _get_env_with_fallback("OCR_LLAMA_SERVER_PATH", "LLAMA_SERVER_PATH")
        raw_runtime_mode = _get_env_with_fallback("OCR_RUNTIME_MODE", "RUNTIME_MODE")
        if raw_runtime_mode is not None and raw_runtime_mode.strip():
            runtime_mode = raw_runtime_mode.strip().lower()
        else:
            # Backward compatibility rule: if a custom path is already configured in env, default to custom.
            # New installs without a configured path default to managed.
            runtime_mode = "custom" if (raw_llama_path and raw_llama_path.strip()) else "managed"

        raw_backend_override = _get_env_with_fallback("OCR_MANAGED_BACKEND_OVERRIDE", "MANAGED_BACKEND_OVERRIDE", "auto")
        managed_backend_override = raw_backend_override.strip().lower() if raw_backend_override else "auto"

        model_repo = _get_env_with_fallback("OCR_MODEL_REPO", "MODEL_REPO", DEFAULT_MODEL_REPO)
        if isinstance(model_repo, str) and model_repo.strip().lower() in _LEGACY_PINNED_MODEL_REPOS:
            logger.warning(
                "Legacy model_repo '%s' is deprecated; migrating to '%s'.",
                model_repo.strip(),
                DEFAULT_MODEL_REPO,
            )
            model_repo = DEFAULT_MODEL_REPO
        auto_start = _to_bool(_get_env_with_fallback("OCR_AUTO_START_SERVER", "AUTO_START_SERVER", "false"))

        raw_dpi = _get_env_with_fallback("OCR_DPI", "DPI", "100")
        raw_max_pages = _get_env_with_fallback("OCR_MAX_PAGES", "MAX_PAGES")
        max_pages = raw_max_pages.strip() if raw_max_pages and str(raw_max_pages).strip() else None

        raw_max_dim = _get_env_with_fallback("OCR_MAX_IMAGE_DIMENSION", "MAX_IMAGE_DIMENSION", "2048")
        raw_max_tokens = _get_env_with_fallback("OCR_MAX_TOKENS", "MAX_TOKENS", "4096")
        layout_mode = _get_env_with_fallback("OCR_LAYOUT_MODE", "LAYOUT_MODE", "auto")

        return cls(
            backend=backend,
            local_endpoint=endpoint,
            timeout=raw_timeout,  # type: ignore[arg-type]  # string from env validated and cast to float in __post_init__
            max_retries=raw_retries,  # type: ignore[arg-type]  # string from env validated and cast to int in __post_init__
            allow_remote=allow_remote,
            runtime_mode=runtime_mode,
            managed_backend_override=managed_backend_override,
            llama_server_path=raw_llama_path,
            model_repo=model_repo,
            auto_start_server=auto_start,
            dpi=raw_dpi,  # type: ignore[arg-type]  # string from env validated and cast to int in __post_init__
            max_pages=max_pages,  # type: ignore[arg-type]  # string from env validated and cast to int in __post_init__
            max_image_dimension=raw_max_dim,  # type: ignore[arg-type]  # string from env validated and cast to int in __post_init__
            max_tokens=raw_max_tokens,  # type: ignore[arg-type]  # string from env validated and cast to int in __post_init__
            layout_mode=layout_mode,
        )

    def save_to_env(self, env_path: Optional[str | Path] = None) -> Path:
        """Persist current settings to a .env file, preserving comments and formatting.

        Args:
            env_path: Target .env file path. Defaults to '.env' in the current working directory.

        Returns:
            Path: The resolved path of the updated .env file.
        """
        if env_path is not None:
            target = Path(env_path).resolve()
        else:
            target = _resolve_default_env_path().resolve()

        # Key mapping of managed settings
        managed: dict[str, str] = {
            "OCR_BACKEND": self.backend,
            "OCR_ENDPOINT": self.local_endpoint,
            "OCR_TIMEOUT": str(self.timeout),
            "OCR_MAX_RETRIES": str(self.max_retries),
            "OCR_ALLOW_REMOTE": "true" if self.allow_remote else "false",
            "OCR_RUNTIME_MODE": self.runtime_mode,
            "OCR_MANAGED_BACKEND_OVERRIDE": self.managed_backend_override,
            "OCR_DPI": str(self.dpi),
            "OCR_MAX_PAGES": str(self.max_pages) if self.max_pages is not None else "",
            "OCR_MAX_IMAGE_DIMENSION": str(self.max_image_dimension),
            "OCR_MAX_TOKENS": str(self.max_tokens),
            "OCR_LLAMA_SERVER_PATH": self.llama_server_path or "",
            "OCR_MODEL_REPO": self.model_repo,
            "OCR_AUTO_START_SERVER": "true" if self.auto_start_server else "false",
            "OCR_LAYOUT_MODE": self.layout_mode,
        }

        # Also track legacy/unprefixed alias mappings
        aliases: dict[str, str] = {k.removeprefix("OCR_"): k for k in managed} | {"LOCAL_ENDPOINT": "OCR_ENDPOINT"}

        def _quote_val(v: str) -> str:
            # If value contains single quotes/apostrophes, use double quotes with escaped backslashes
            # and double quotes so python-dotenv round-trips correctly without leaving backslash escapes.
            if "'" in v:
                escaped = v.replace("\\", "\\\\").replace('"', '\\"')
                return f'"{escaped}"'
            # Single-quote strings to preserve whitespace, '#' symbols, and special characters
            # without triggering backslash escape expansion on Windows paths.
            return f"'{v}'"

        written_keys: Set[str] = set()
        new_lines: list[str] = []

        if target.is_file():
            content = target.read_text(encoding="utf-8")
            for line in content.splitlines():
                stripped = line.strip()
                if not stripped or stripped.startswith("#"):
                    new_lines.append(line)
                    continue

                if "=" in line:
                    key_part, _ = line.split("=", 1)
                    key = key_part.strip()
                    canonical_key = aliases.get(key, key)
                    if canonical_key in managed:
                        new_lines.append(f"{key}={_quote_val(managed[canonical_key])}")
                        written_keys.add(canonical_key)
                        continue

                new_lines.append(line)

        # Append any managed keys that were not present in the existing file
        unwritten = [k for k in managed if k not in written_keys]
        if unwritten:
            if new_lines and new_lines[-1].strip():
                new_lines.append("")
            for k in unwritten:
                new_lines.append(f"{k}={_quote_val(managed[k])}")

        # Atomic write
        target.parent.mkdir(parents=True, exist_ok=True)
        temp_file = target.with_name(f"{target.name}.tmp")
        try:
            temp_file.write_text("\n".join(new_lines) + "\n", encoding="utf-8")
            if os.name == "posix":
                os.chmod(temp_file, 0o600)
            temp_file.replace(target)
        except Exception:
            temp_file.unlink(missing_ok=True)
            raise

        # Synchronize os.environ so in-process environment readers see new values
        for k, v in managed.items():
            os.environ[k] = v

        return target


