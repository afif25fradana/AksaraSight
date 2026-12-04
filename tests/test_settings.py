"""Unit tests for config/settings.py."""

from pathlib import Path
import sys
from unittest.mock import patch
import pytest
from config.settings import Settings


def test_default_settings(monkeypatch):
    """Verify default Settings values when no environment variables are present."""
    for var in [
        "OCR_BACKEND", "BACKEND",
        "OCR_ENDPOINT", "LOCAL_ENDPOINT",
        "OCR_TIMEOUT", "TIMEOUT",
        "OCR_MAX_RETRIES", "MAX_RETRIES",
    ]:
        monkeypatch.delenv(var, raising=False)

    s = Settings.from_env()
    assert s.backend == "llama-cpp"
    assert s.local_endpoint == "http://localhost:8080/v1"
    assert s.timeout == 60.0
    assert s.max_retries == 2


def test_settings_ocr_prefixed_env(monkeypatch):
    """Verify loading from OCR_-prefixed environment variables."""
    monkeypatch.setenv("OCR_BACKEND", "ollama")
    monkeypatch.setenv("OCR_ENDPOINT", "http://localhost:11434/v1/")
    monkeypatch.setenv("OCR_TIMEOUT", "120")
    monkeypatch.setenv("OCR_MAX_RETRIES", "5")

    s = Settings.from_env()
    assert s.backend == "ollama"
    assert s.local_endpoint == "http://localhost:11434/v1"  # Trailing slash stripped
    assert s.timeout == 120.0
    assert s.max_retries == 5


def test_settings_bare_names_fallback(monkeypatch, caplog):
    """Verify fallback to bare environment variable names and deprecation warning."""
    monkeypatch.delenv("OCR_BACKEND", raising=False)
    monkeypatch.delenv("OCR_ENDPOINT", raising=False)
    monkeypatch.delenv("OCR_TIMEOUT", raising=False)
    monkeypatch.delenv("OCR_MAX_RETRIES", raising=False)

    monkeypatch.setenv("BACKEND", "vllm")
    monkeypatch.setenv("LOCAL_ENDPOINT", "http://127.0.0.1:8000/v1")
    monkeypatch.setenv("TIMEOUT", "45.5")
    monkeypatch.setenv("MAX_RETRIES", "3")

    import logging
    with caplog.at_level(logging.WARNING):
        s = Settings.from_env()
    assert s.backend == "vllm"
    assert s.local_endpoint == "http://127.0.0.1:8000/v1"
    assert s.timeout == 45.5
    assert s.max_retries == 3
    assert "Legacy environment variable 'BACKEND' is deprecated" in caplog.text


def test_settings_ocr_prefix_precedence(monkeypatch):
    """Verify that OCR_-prefixed variables take precedence over bare names."""
    monkeypatch.setenv("OCR_BACKEND", "ollama")
    monkeypatch.setenv("BACKEND", "vllm")

    s = Settings.from_env()
    assert s.backend == "ollama"


def test_invalid_backend(monkeypatch):
    """Verify that unsupported backends fail-fast with ValueError."""
    monkeypatch.setenv("OCR_BACKEND", "unsupported-backend")
    with pytest.raises(ValueError, match="Invalid BACKEND"):
        Settings.from_env()


def test_invalid_endpoint(monkeypatch):
    """Verify that endpoints without http:// or https:// fail-fast."""
    monkeypatch.setenv("OCR_ENDPOINT", "ftp://localhost:8080/v1")
    with pytest.raises(ValueError, match="Invalid LOCAL_ENDPOINT"):
        Settings.from_env()


@pytest.mark.parametrize("bad_timeout", ["0", "-10", "abc"])
def test_invalid_timeout(monkeypatch, bad_timeout):
    """Verify non-positive or non-numeric timeout raises ValueError."""
    monkeypatch.setenv("OCR_TIMEOUT", bad_timeout)
    with pytest.raises(ValueError, match="TIMEOUT must be a positive number"):
        Settings.from_env()


@pytest.mark.parametrize("bad_retries", ["-1", "abc"])
def test_invalid_max_retries(monkeypatch, bad_retries):
    """Verify negative or non-integer max_retries raises ValueError."""
    monkeypatch.setenv("OCR_MAX_RETRIES", bad_retries)
    with pytest.raises(ValueError, match="MAX_RETRIES must be a non-negative integer"):
        Settings.from_env()


def test_load_from_custom_env_file(tmp_path, monkeypatch):
    """Verify Settings.from_env can load from a specific file path."""
    for var in [
        "OCR_BACKEND", "BACKEND",
        "OCR_ENDPOINT", "LOCAL_ENDPOINT",
        "OCR_TIMEOUT", "TIMEOUT",
        "OCR_MAX_RETRIES", "MAX_RETRIES",
    ]:
        monkeypatch.delenv(var, raising=False)

    env_file = tmp_path / ".env.test"
    env_file.write_text("OCR_BACKEND=ollama\nOCR_TIMEOUT=99\n", encoding="utf-8")

    s = Settings.from_env(env_path=env_file)
    assert s.backend == "ollama"
    assert s.timeout == 99.0


def test_direct_settings_constructor_validation():
    """Verify Settings(...) constructor enforces __post_init__ validation."""
    with pytest.raises(ValueError, match="Invalid BACKEND"):
        Settings(backend="invalid-backend")

    with pytest.raises(ValueError, match="Invalid LOCAL_ENDPOINT"):
        Settings(local_endpoint="not-an-http-url")

    with pytest.raises(ValueError, match="TIMEOUT must be a positive number"):
        Settings(timeout=-10)

    with pytest.raises(ValueError, match="MAX_RETRIES must be a non-negative integer"):
        Settings(max_retries=-1)

    # Valid direct construction with normalization
    s = Settings(backend="  OLLAMA  ", local_endpoint="http://127.0.0.1:11434/v1/")
    assert s.backend == "ollama"
    assert s.local_endpoint == "http://127.0.0.1:11434/v1"
    assert s.is_loopback is True
    assert s.allow_remote is False


@pytest.mark.parametrize(
    "loopback_url",
    [
        "http://localhost:8080/v1",
        "http://127.0.0.1:8080/v1",
        "http://[::1]:8080/v1",
    ],
)
def test_loopback_hosts_allowed_by_default(loopback_url):
    """Verify loopback addresses pass validation by default."""
    s = Settings(local_endpoint=loopback_url)
    assert s.is_loopback is True


@pytest.mark.parametrize(
    "remote_url",
    [
        "http://0.0.0.0:8080/v1",
        "http://api.openai.com/v1",
        "https://external-cloud.com/v1",
        "http://192.168.1.50:8080/v1",
        "http://10.0.0.1:8080/v1",
    ],
)
def test_remote_endpoint_fails_fast_by_default(remote_url):
    """Verify non-loopback endpoints raise ValueError fail-fast when allow_remote is False."""
    with pytest.raises(ValueError, match="Security violation: Non-loopback endpoint"):
        Settings(local_endpoint=remote_url)


def test_remote_endpoint_allowed_with_explicit_opt_in():
    """Verify non-loopback endpoint passes when allow_remote=True is explicitly set."""
    s = Settings(local_endpoint="http://192.168.1.50:8080/v1", allow_remote=True)
    assert s.local_endpoint == "http://192.168.1.50:8080/v1"
    assert s.allow_remote is True
    assert s.is_loopback is False


@pytest.mark.parametrize("env_val", ["1", "true", "True", "yes", "YES", "on"])
def test_remote_endpoint_allowed_via_env_var(monkeypatch, env_val):
    """Verify OCR_ALLOW_REMOTE permits non-loopback endpoints via environment variable."""
    monkeypatch.setenv("OCR_ENDPOINT", "http://192.168.1.100:8080/v1")
    monkeypatch.setenv("OCR_ALLOW_REMOTE", env_val)

    s = Settings.from_env()
    assert s.allow_remote is True
    assert s.is_loopback is False
    assert s.local_endpoint == "http://192.168.1.100:8080/v1"


def test_remote_endpoint_rejected_via_env_var_when_not_opted_in(monkeypatch):
    """Verify non-loopback endpoint in env raises ValueError when OCR_ALLOW_REMOTE is not set."""
    monkeypatch.setenv("OCR_ENDPOINT", "http://evil-server.com/v1")
    monkeypatch.delenv("OCR_ALLOW_REMOTE", raising=False)
    monkeypatch.delenv("ALLOW_REMOTE", raising=False)

    with pytest.raises(ValueError, match="Security violation: Non-loopback endpoint"):
        Settings.from_env()


def test_new_settings_fields_defaults():
    """Verify default values for settings additions."""
    s = Settings()
    assert s.llama_server_path is None
    assert s.model_repo == "PaddlePaddle/PaddleOCR-VL-1.6-GGUF"
    assert s.auto_start_server is False
    assert s.dpi == 100
    assert s.max_pages is None
    assert s.runtime_mode == "managed"


@pytest.mark.parametrize("bad_dpi", [0, -10, "abc"])
def test_dpi_validation(bad_dpi):
    """Verify DPI must be a positive integer."""
    with pytest.raises(ValueError, match="DPI must be a positive integer"):
        Settings(dpi=bad_dpi)


@pytest.mark.parametrize("valid_dpi", [72, 100, 150, "200"])
def test_dpi_valid(valid_dpi):
    """Verify valid DPI values are cast to int."""
    s = Settings(dpi=valid_dpi)
    assert s.dpi == int(valid_dpi)


@pytest.mark.parametrize("bad_pages", [0, -1, "invalid"])
def test_max_pages_validation(bad_pages):
    """Verify MAX_PAGES must be a positive integer or None."""
    with pytest.raises(ValueError, match="MAX_PAGES must be a positive integer or None"):
        Settings(max_pages=bad_pages)


def test_max_pages_valid():
    """Verify valid max_pages values are cast to int or preserved as None."""
    assert Settings(max_pages=None).max_pages is None
    assert Settings(max_pages=10).max_pages == 10
    assert Settings(max_pages="5").max_pages == 5  # type: ignore[bad-argument-type]  # intentional invalid argument type to test runtime string coercion


def test_max_pages_from_env_valid(monkeypatch):
    """Verify OCR_MAX_PAGES parses and coerces to int in Settings.from_env."""
    monkeypatch.setenv("OCR_MAX_PAGES", "5")
    s = Settings.from_env()
    assert s.max_pages == 5
    assert isinstance(s.max_pages, int)


@pytest.mark.parametrize("empty_val", [None, "", "   "])
def test_max_pages_from_env_empty_or_unset(monkeypatch, empty_val):
    """Verify unset or whitespace OCR_MAX_PAGES defaults to None."""
    if empty_val is None:
        monkeypatch.delenv("OCR_MAX_PAGES", raising=False)
        monkeypatch.delenv("MAX_PAGES", raising=False)
    else:
        monkeypatch.setenv("OCR_MAX_PAGES", empty_val)
    s = Settings.from_env()
    assert s.max_pages is None


@pytest.mark.parametrize("bad_pages", ["abc", "0", "-1"])
def test_max_pages_from_env_invalid(monkeypatch, bad_pages):
    """Verify non-positive or non-numeric OCR_MAX_PAGES raises clean ValueError via __post_init__."""
    monkeypatch.setenv("OCR_MAX_PAGES", bad_pages)
    with pytest.raises(ValueError, match="MAX_PAGES must be a positive integer or None"):
        Settings.from_env()


@pytest.mark.parametrize("bad_repo", ["", "   ", None])
def test_model_repo_validation(bad_repo):
    """Verify model_repo must be a non-empty string."""
    with pytest.raises(ValueError, match="MODEL_REPO must be a non-empty string"):
        Settings(model_repo=bad_repo)


@pytest.mark.parametrize("val, expected", [
    (True, True),
    (False, False),
    ("1", True),
    ("true", True),
    ("yes", True),
    ("on", True),
    ("0", False),
    ("false", False),
    ("no", False),
])
def test_auto_start_server_coercion(val, expected):
    """Verify auto_start_server string values are properly coerced."""
    s = Settings(auto_start_server=val)
    assert s.auto_start_server is expected


def test_save_to_env_creates_and_roundtrips(tmp_path, monkeypatch):
    """Verify save_to_env creates a valid .env and Settings.from_env loads it accurately."""
    env_file = tmp_path / "test.env"

    settings = Settings(
        backend="ollama",
        local_endpoint="http://localhost:11434/v1",
        timeout=45.0,
        max_retries=3,
        allow_remote=False,
        llama_server_path=r"C:\custom\llama-server.exe",
        model_repo="custom/ocr-model",
        auto_start_server=True,
        dpi=150,
        max_pages=25,
    )

    saved_path = settings.save_to_env(env_file)
    assert saved_path.is_file()

    # Clear environment variables to force loading directly from the file
    for k in [
        "OCR_BACKEND", "BACKEND", "OCR_ENDPOINT", "LOCAL_ENDPOINT",
        "OCR_TIMEOUT", "TIMEOUT", "OCR_MAX_RETRIES", "MAX_RETRIES",
        "OCR_ALLOW_REMOTE", "ALLOW_REMOTE", "OCR_LLAMA_SERVER_PATH",
        "LLAMA_SERVER_PATH", "OCR_MODEL_REPO", "MODEL_REPO",
        "OCR_AUTO_START_SERVER", "AUTO_START_SERVER", "OCR_DPI", "DPI",
        "OCR_MAX_PAGES", "MAX_PAGES",
    ]:
        monkeypatch.delenv(k, raising=False)

    loaded = Settings.from_env(env_path=env_file)
    assert loaded.backend == "ollama"
    assert loaded.local_endpoint == "http://localhost:11434/v1"
    assert loaded.timeout == 45.0
    assert loaded.max_retries == 3
    assert loaded.allow_remote is False
    assert loaded.llama_server_path == r"C:\custom\llama-server.exe"
    assert loaded.model_repo == "custom/ocr-model"
    assert loaded.auto_start_server is True
    assert loaded.dpi == 150
    assert loaded.max_pages == 25


def test_save_to_env_preserves_comments_and_unrelated_vars(tmp_path):
    """Verify save_to_env updates existing keys in place without wiping comments or other keys."""
    env_file = tmp_path / "existing.env"
    initial_content = (
        "# Custom Application Configuration\n"
        "MY_CUSTOM_VAR=keep_me\n"
        "\n"
        "# Local backend endpoint\n"
        "OCR_ENDPOINT=http://localhost:8080/v1\n"
        "OCR_TIMEOUT=30\n"
    )
    env_file.write_text(initial_content, encoding="utf-8")

    settings = Settings(
        local_endpoint="http://localhost:9000/v1",
        timeout=90.0,
        dpi=120,
    )
    settings.save_to_env(env_file)

    result_content = env_file.read_text(encoding="utf-8")
    assert "# Custom Application Configuration" in result_content
    assert "MY_CUSTOM_VAR=keep_me" in result_content
    assert "OCR_ENDPOINT='http://localhost:9000/v1'" in result_content
    assert "OCR_TIMEOUT='90.0'" in result_content
    assert "OCR_DPI='120'" in result_content


def test_save_to_env_preserves_path_with_hash_and_spaces(tmp_path):
    """Verify paths containing '#' and spaces are quoted and reload accurately without truncation."""
    env_file = tmp_path / "quoted.env"
    path_with_hash = r"C:\tools\build#1 with spaces\llama-server.exe"

    s1 = Settings(llama_server_path=path_with_hash, model_repo="custom/ocr-model")
    s1.save_to_env(env_file)

    content = env_file.read_text(encoding="utf-8")
    assert f"OCR_LLAMA_SERVER_PATH='{path_with_hash}'" in content

    # Reload from env in a fresh load
    s2 = Settings.from_env(env_file)
    assert s2.llama_server_path == path_with_hash


def test_save_to_env_preserves_path_with_single_quotes(tmp_path):
    """Verify paths containing literal single quotes (e.g. D'Angelo) are escaped and round-trip accurately."""
    env_file = tmp_path / "quote.env"
    path_with_quote = r"C:\Users\D'Angelo\llama-server.exe"

    s1 = Settings(llama_server_path=path_with_quote, model_repo="custom/ocr-model")
    s1.save_to_env(env_file)

    content = env_file.read_text(encoding="utf-8")
    assert 'OCR_LLAMA_SERVER_PATH="C:\\\\Users\\\\D\'Angelo\\\\llama-server.exe"' in content

    # Reload from env in a fresh load
    s2 = Settings.from_env(env_file)
    assert s2.llama_server_path == path_with_quote


@pytest.mark.parametrize("bad_port_url", [
    "http://localhost:0/v1",
    "http://localhost:65536/v1",
    "http://localhost:99999/v1",
    "http://localhost:-1/v1",
])
def test_endpoint_port_validation(bad_port_url):
    """Verify endpoints with invalid port numbers raise ValueError."""
    with pytest.raises(ValueError, match="Invalid LOCAL_ENDPOINT port"):
        Settings(local_endpoint=bad_port_url)


def test_settings_newline_sanitization():
    """Verify newlines are stripped from endpoint, path, and model_repo inputs."""
    s = Settings(
        local_endpoint="http://localhost:8080/v1\r\n",
        llama_server_path="C:\\tools\\llama-server.exe\n",
        model_repo="PaddlePaddle/PaddleOCR-VL-1.6-GGUF\r\n",
    )
    assert s.local_endpoint == "http://localhost:8080/v1"
    assert s.llama_server_path == "C:\\tools\\llama-server.exe"
    assert s.model_repo == "PaddlePaddle/PaddleOCR-VL-1.6-GGUF"


@pytest.mark.parametrize("bad_dim", [0, -10, 511, 8193, "abc"])
def test_max_image_dimension_validation(bad_dim):
    """Verify MAX_IMAGE_DIMENSION must be an integer between 512 and 8192."""
    with pytest.raises(ValueError, match="MAX_IMAGE_DIMENSION must be an integer between 512 and 8192"):
        Settings(max_image_dimension=bad_dim)


@pytest.mark.parametrize("valid_dim", [512, 1024, 2048, 4096, 8192, "4096"])
def test_max_image_dimension_valid(valid_dim):
    """Verify valid dimension values are cast to int."""
    s = Settings(max_image_dimension=valid_dim)
    assert s.max_image_dimension == int(valid_dim)


def test_max_image_dimension_env_round_trip(tmp_path, monkeypatch):
    """Verify max_image_dimension loads from env and saves to .env file."""
    env_file = tmp_path / "dim.env"
    s = Settings(max_image_dimension=3072)
    s.save_to_env(env_file)

    content = env_file.read_text(encoding="utf-8")
    assert "OCR_MAX_IMAGE_DIMENSION='3072'" in content

    for k in ["OCR_MAX_IMAGE_DIMENSION", "MAX_IMAGE_DIMENSION"]:
        monkeypatch.delenv(k, raising=False)

    loaded = Settings.from_env(env_file)
    assert loaded.max_image_dimension == 3072


def test_runtime_mode_defaults_and_backward_compatibility(tmp_path, monkeypatch):
    """Verify runtime_mode defaults to managed for new installs and custom for existing installs."""
    for k in ["OCR_RUNTIME_MODE", "RUNTIME_MODE", "OCR_MANAGED_BACKEND_OVERRIDE", "MANAGED_BACKEND_OVERRIDE",
              "OCR_LLAMA_SERVER_PATH", "LLAMA_SERVER_PATH"]:
        monkeypatch.delenv(k, raising=False)

    # 1. Clean installation without llama_server_path -> managed
    clean_env = tmp_path / "clean.env"
    clean_env.write_text("OCR_BACKEND='llama-cpp'\n", encoding="utf-8")
    s_clean = Settings.from_env(clean_env)
    assert s_clean.runtime_mode == "managed"
    assert s_clean.managed_backend_override == "auto"

    # 2. Existing installation with llama_server_path -> custom (backward compatibility)
    compat_env = tmp_path / "compat.env"
    compat_env.write_text("OCR_LLAMA_SERVER_PATH='C:/tools/llama-server.exe'\n", encoding="utf-8")
    s_compat = Settings.from_env(compat_env)
    assert s_compat.runtime_mode == "custom"
    assert s_compat.llama_server_path == "C:/tools/llama-server.exe"

    # 3. Explicit OCR_RUNTIME_MODE overrides backward compatibility logic
    explicit_env = tmp_path / "explicit.env"
    explicit_env.write_text(
        "OCR_LLAMA_SERVER_PATH='C:/tools/llama-server.exe'\nOCR_RUNTIME_MODE='managed'\n",
        encoding="utf-8",
    )
    s_explicit = Settings.from_env(explicit_env)
    assert s_explicit.runtime_mode == "managed"


def test_settings_direct_and_from_env_agree_on_default_runtime_mode(monkeypatch):
    """Verify Settings() and Settings.from_env() agree on the default runtime_mode.

    Both construction paths must yield 'managed' on a clean machine so that
    library-style construction (OCREngine(), ServerManager(), VisionClient())
    silently using Settings() resolves the managed runtime, not custom mode.
    """
    for k in [
        "OCR_RUNTIME_MODE", "RUNTIME_MODE", "OCR_LLAMA_SERVER_PATH", "LLAMA_SERVER_PATH",
        "OCR_MANAGED_BACKEND_OVERRIDE", "MANAGED_BACKEND_OVERRIDE",
    ]:
        monkeypatch.delenv(k, raising=False)

    direct = Settings()
    assert direct.runtime_mode == "managed"

    from_env = Settings.from_env()
    assert from_env.runtime_mode == "managed"

    assert direct.runtime_mode == from_env.runtime_mode


def test_runtime_mode_and_backend_validation():
    """Verify validation of runtime_mode and managed_backend_override values."""
    # Invalid runtime_mode
    with pytest.raises(ValueError, match="Invalid RUNTIME_MODE"):
        Settings(runtime_mode="invalid_mode")

    with pytest.raises(ValueError, match="RUNTIME_MODE must be a string"):
        Settings(runtime_mode=123)  # type: ignore[arg-type]  # intentional invalid argument type to test runtime type validation

    # Invalid managed_backend_override
    with pytest.raises(ValueError, match="Invalid MANAGED_BACKEND_OVERRIDE"):
        Settings(managed_backend_override="rocm")

    with pytest.raises(ValueError, match="MANAGED_BACKEND_OVERRIDE must be a string"):
        Settings(managed_backend_override=None)  # type: ignore[arg-type]  # intentional invalid argument type to test runtime type validation

    # Case normalization and stripping
    s = Settings(runtime_mode="  MANAGED  ", managed_backend_override="  CUDA  ")
    assert s.runtime_mode == "managed"
    assert s.managed_backend_override == "cuda"


def test_effective_llama_server_path():
    """Verify effective_llama_server_path property behavior in custom and managed modes."""
    # 1. Custom mode returns manual path
    s_custom = Settings(runtime_mode="custom", llama_server_path="C:/custom/llama-server.exe")
    assert s_custom.effective_llama_server_path == "C:/custom/llama-server.exe"

    # 2. Managed mode with no installed binary returns None
    s_managed = Settings(runtime_mode="managed", managed_backend_override="cpu")
    with patch("core.runtime_manager.get_installed_runtime_path", return_value=None) as mock_get_path:
        assert s_managed.effective_llama_server_path is None
        mock_get_path.assert_called_once_with(backend="cpu")

    # 3. Managed mode with auto backend queries cached hardware profile
    from core.hardware import HardwareProfile
    fake_profile = HardwareProfile(
        gpu_name="NVIDIA GeForce RTX 3050",
        vram_mb=4096,
        cuda_driver_version="560.94",
        cuda_available=True,
        cuda_supported=True,
        vulkan_available=True,
        recommended_backend="cuda",
        details="NVIDIA RTX 3050 detected",
    )
    s_auto = Settings(runtime_mode="managed", managed_backend_override="auto")
    with patch("core.hardware.get_cached_hardware_profile", return_value=fake_profile) as mock_hw, \
         patch("core.runtime_manager.get_installed_runtime_path", return_value=Path("C:/managed/llama-server.exe")) as mock_get_path:
        path = s_auto.effective_llama_server_path
        assert path == "C:\\managed\\llama-server.exe" or path == "C:/managed/llama-server.exe"
        mock_hw.assert_called_once()
        mock_get_path.assert_called_once_with(backend="cuda")


def test_runtime_mode_env_round_trip(tmp_path, monkeypatch):
    """Verify runtime_mode and managed_backend_override save to and load from .env file."""
    for k in ["OCR_RUNTIME_MODE", "RUNTIME_MODE", "OCR_MANAGED_BACKEND_OVERRIDE", "MANAGED_BACKEND_OVERRIDE"]:
        monkeypatch.delenv(k, raising=False)

    env_file = tmp_path / "runtime.env"
    s = Settings(runtime_mode="managed", managed_backend_override="vulkan")
    s.save_to_env(env_file)

    content = env_file.read_text(encoding="utf-8")
    assert "OCR_RUNTIME_MODE='managed'" in content
    assert "OCR_MANAGED_BACKEND_OVERRIDE='vulkan'" in content

    loaded = Settings.from_env(env_file)
    assert loaded.runtime_mode == "managed"
    assert loaded.managed_backend_override == "vulkan"


def test_frozen_env_path_resolution(tmp_path, monkeypatch):
    """Verify _resolve_default_env_path prioritizes executable parent directory when frozen."""
    from config.settings import _resolve_default_env_path

    # Case 1: Non-frozen defaults to Path(".env")
    monkeypatch.delattr(sys, "frozen", raising=False)
    assert _resolve_default_env_path() == Path(".env")

    # Case 2: Frozen prioritizes sys.executable parent directory
    dummy_exe = tmp_path / "bin" / "AksaraSight.exe"
    dummy_exe.parent.mkdir(parents=True, exist_ok=True)
    monkeypatch.setattr(sys, "frozen", True, raising=False)
    monkeypatch.setattr(sys, "executable", str(dummy_exe))

    resolved = _resolve_default_env_path()
    assert resolved == tmp_path / "bin" / ".env"


def test_aksara_env_file_env_override(tmp_path, monkeypatch):
    """Verify _resolve_default_env_path prioritizes AKSARA_ENV_FILE environment variable."""
    from config.settings import _resolve_default_env_path

    custom_env = tmp_path / "custom" / "aksara.env"
    monkeypatch.setenv("AKSARA_ENV_FILE", str(custom_env))
    assert _resolve_default_env_path() == custom_env

    # Verify frozen does not take precedence over AKSARA_ENV_FILE
    dummy_exe = tmp_path / "bin" / "AksaraSight.exe"
    monkeypatch.setattr(sys, "frozen", True, raising=False)
    monkeypatch.setattr(sys, "executable", str(dummy_exe))
    assert _resolve_default_env_path() == custom_env

    # When unset, falls back to standard resolution
    monkeypatch.delenv("AKSARA_ENV_FILE", raising=False)
    assert _resolve_default_env_path() == tmp_path / "bin" / ".env"


def test_frozen_from_and_save_to_env(tmp_path, monkeypatch):
    """Verify Settings.from_env and save_to_env use executable directory when frozen."""
    dummy_exe = tmp_path / "portable_app" / "AksaraSight.exe"
    dummy_exe.parent.mkdir(parents=True, exist_ok=True)
    monkeypatch.setattr(sys, "frozen", True, raising=False)
    monkeypatch.setattr(sys, "executable", str(dummy_exe))

    # Save to env in frozen mode with no explicit env_path
    s = Settings(dpi=150)
    saved_path = s.save_to_env()
    expected_env = tmp_path / "portable_app" / ".env"
    assert saved_path == expected_env.resolve()
    assert expected_env.is_file()

    # Load from env in frozen mode with no explicit env_path
    loaded = Settings.from_env()
    assert loaded.dpi == 150


def test_default_max_tokens(monkeypatch):
    """Verify default max_tokens value is 4096."""
    monkeypatch.delenv("OCR_MAX_TOKENS", raising=False)
    monkeypatch.delenv("MAX_TOKENS", raising=False)
    s = Settings.from_env()
    assert s.max_tokens == 4096


def test_ocr_max_tokens_valid(monkeypatch):
    """Verify loading valid max_tokens from OCR_MAX_TOKENS and legacy MAX_TOKENS."""
    monkeypatch.setenv("OCR_MAX_TOKENS", "2048")
    s = Settings.from_env()
    assert s.max_tokens == 2048

    monkeypatch.delenv("OCR_MAX_TOKENS")
    monkeypatch.setenv("MAX_TOKENS", "1024")
    s = Settings.from_env()
    assert s.max_tokens == 1024


@pytest.mark.parametrize("bad_tokens", [0, -1, -100, "abc", ""])
def test_invalid_max_tokens_direct(bad_tokens):
    """Verify non-positive or non-integer max_tokens raises ValueError on direct construction."""
    with pytest.raises(ValueError, match="MAX_TOKENS must be a positive integer"):
        Settings(max_tokens=bad_tokens)


@pytest.mark.parametrize("bad_tokens", ["0", "-1", "-100", "abc"])
def test_invalid_max_tokens_env(monkeypatch, bad_tokens):
    """Verify non-positive or non-integer max_tokens raises ValueError via environment variable."""
    monkeypatch.setenv("OCR_MAX_TOKENS", bad_tokens)
    with pytest.raises(ValueError, match="MAX_TOKENS must be a positive integer"):
        Settings.from_env()


def test_save_to_env_max_tokens(tmp_path):
    """Verify OCR_MAX_TOKENS is properly saved and reloaded via save_to_env."""
    env_file = tmp_path / ".env"
    s = Settings(max_tokens=8192)
    s.save_to_env(env_file)

    content = env_file.read_text(encoding="utf-8")
    assert "OCR_MAX_TOKENS='8192'" in content


def test_save_to_env_cleans_up_tmp_on_write_failure(tmp_path):
    """Verify save_to_env cleans up .env.tmp if writing fails (e.g. disk full)."""
    env_file = tmp_path / ".env"
    tmp_file = tmp_path / ".env.tmp"
    s = Settings()

    original_write_text = Path.write_text

    def failing_write_text(self, *args, **kwargs):
        if self.name.endswith(".tmp"):
            original_write_text(self, "partial data", encoding="utf-8")
            raise OSError("Disk full")
        return original_write_text(self, *args, **kwargs)

    with patch.object(Path, "write_text", side_effect=failing_write_text, autospec=True):
        with pytest.raises(OSError, match="Disk full"):
            s.save_to_env(env_file)

    assert not tmp_file.exists()


def test_save_to_env_temp_file_naming(tmp_path):
    """Verify save_to_env creates a temp file named <target.name>.tmp during the write cycle."""
    env_file = tmp_path / ".env"
    custom_env_file = tmp_path / "custom.env"
    s = Settings()

    observed_temp_files: list[tuple[str, bool]] = []
    original_replace = Path.replace

    def spy_replace(self, target):
        observed_temp_files.append((self.name, self.exists()))
        return original_replace(self, target)

    with patch.object(Path, "replace", side_effect=spy_replace, autospec=True):
        s.save_to_env(env_file)
        s.save_to_env(custom_env_file)

    assert observed_temp_files == [(".env.tmp", True), ("custom.env.tmp", True)]
    assert env_file.is_file()
    assert custom_env_file.is_file()
    assert not (tmp_path / ".env.tmp").exists()
    assert not (tmp_path / "custom.env.tmp").exists()


def test_save_to_env_apostrophe_quote_handling(tmp_path, monkeypatch):
    """Verify values containing apostrophes and Windows backslashes round-trip cleanly."""
    for k in ["OCR_LLAMA_SERVER_PATH", "LLAMA_SERVER_PATH", "OCR_MODEL_REPO", "MODEL_REPO"]:
        monkeypatch.delenv(k, raising=False)

    env_file = tmp_path / ".env"
    test_path = r"C:\Users\O'Brien\server.exe"
    test_repo = "user's/custom-model"
    s = Settings(llama_server_path=test_path, model_repo=test_repo)
    s.save_to_env(env_file)

    content = env_file.read_text(encoding="utf-8")
    assert 'OCR_LLAMA_SERVER_PATH="C:\\\\Users\\\\O\'Brien\\\\server.exe"' in content
    assert 'OCR_MODEL_REPO="user\'s/custom-model"' in content

    # Clear os.environ sync side-effects so from_env is forced to read and parse from disk
    for k in ["OCR_LLAMA_SERVER_PATH", "LLAMA_SERVER_PATH", "OCR_MODEL_REPO", "MODEL_REPO"]:
        monkeypatch.delenv(k, raising=False)

    loaded = Settings.from_env(env_file)
    assert loaded.llama_server_path == test_path
    assert loaded.model_repo == test_repo


def test_model_repo_flag_injection_and_null_byte_rejection() -> None:
    """Verify model_repo rejects CLI flag injection and null bytes."""
    with pytest.raises(ValueError, match="CLI flag injection guard"):
        Settings(model_repo="--flag-injection")
    with pytest.raises(ValueError, match="CLI flag injection guard"):
        Settings(model_repo="-hf")
    with pytest.raises(ValueError, match="null byte is not permitted"):
        Settings(model_repo="valid/repo\x00malicious")


def test_legacy_glm_ocr_model_repo_migrated_only_in_from_env(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, caplog: pytest.LogCaptureFixture
) -> None:
    """Verify pinned legacy GLM-OCR repos migrate in from_env() without breaking direct/custom overrides."""
    import logging

    for k in ["OCR_MODEL_REPO", "MODEL_REPO"]:
        monkeypatch.delenv(k, raising=False)

    env_file = tmp_path / "legacy.env"
    env_file.write_text("OCR_MODEL_REPO='ggml-org/GLM-OCR-GGUF'\n", encoding="utf-8")

    with caplog.at_level(logging.WARNING):
        loaded = Settings.from_env(env_file)
    assert loaded.model_repo == "PaddlePaddle/PaddleOCR-VL-1.6-GGUF"
    assert any("ggml-org/GLM-OCR-GGUF" in r.message or "deprecated" in r.message.lower() for r in caplog.records)

    # Unprefixed MODEL_REPO short alias also migrates
    monkeypatch.delenv("OCR_MODEL_REPO", raising=False)
    monkeypatch.setenv("MODEL_REPO", "glm-ocr-gguf")
    caplog.clear()
    with caplog.at_level(logging.WARNING):
        loaded_short = Settings.from_env()
    assert loaded_short.model_repo == "PaddlePaddle/PaddleOCR-VL-1.6-GGUF"
    assert len(caplog.records) >= 1

    # Boundary: direct Settings() and custom .gguf path containing 'glm-ocr' must NOT migrate
    direct = Settings(model_repo="ggml-org/GLM-OCR-GGUF")
    assert direct.model_repo == "ggml-org/GLM-OCR-GGUF"

    monkeypatch.setenv("OCR_MODEL_REPO", "custom/my-glm-ocr-finetune.gguf")
    custom_loaded = Settings.from_env()
    assert custom_loaded.model_repo == "custom/my-glm-ocr-finetune.gguf"


def test_layout_mode_default_and_env_round_trip(tmp_path: Path, monkeypatch: pytest.MonkeyPatch, caplog: pytest.LogCaptureFixture) -> None:
    """Verify layout_mode defaults to 'auto', loads from env/legacy alias, and round-trips via save_to_env."""
    import logging

    for k in ["OCR_LAYOUT_MODE", "LAYOUT_MODE"]:
        monkeypatch.delenv(k, raising=False)

    assert Settings.from_env().layout_mode == "auto"
    assert Settings(layout_mode="  TWO_STAGE  ").layout_mode == "two_stage"

    monkeypatch.setenv("OCR_LAYOUT_MODE", "single_stage")
    assert Settings.from_env().layout_mode == "single_stage"

    monkeypatch.delenv("OCR_LAYOUT_MODE", raising=False)
    monkeypatch.setenv("LAYOUT_MODE", "two_stage")
    with caplog.at_level(logging.WARNING):
        legacy_loaded = Settings.from_env()
    assert legacy_loaded.layout_mode == "two_stage"
    assert "Legacy environment variable 'LAYOUT_MODE' is deprecated" in caplog.text

    monkeypatch.delenv("LAYOUT_MODE", raising=False)
    env_file = tmp_path / "layout.env"
    Settings(layout_mode="two_stage").save_to_env(env_file)
    assert "OCR_LAYOUT_MODE='two_stage'" in env_file.read_text(encoding="utf-8")

    for k in ["OCR_LAYOUT_MODE", "LAYOUT_MODE"]:
        monkeypatch.delenv(k, raising=False)
    assert Settings.from_env(env_file).layout_mode == "two_stage"


@pytest.mark.parametrize("bad_mode", ["", "three_stage", 123])
def test_invalid_layout_mode_rejected(bad_mode) -> None:
    """Verify Settings rejects invalid layout_mode values."""
    with pytest.raises(ValueError, match="LAYOUT_MODE"):
        Settings(layout_mode=bad_mode)


def test_invalid_layout_mode_env_rejected(monkeypatch: pytest.MonkeyPatch) -> None:
    """Verify Settings.from_env rejects invalid OCR_LAYOUT_MODE values."""
    monkeypatch.setenv("OCR_LAYOUT_MODE", "bogus_mode")
    with pytest.raises(ValueError, match="Invalid LAYOUT_MODE"):
        Settings.from_env()
