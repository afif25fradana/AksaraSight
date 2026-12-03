"""Unit tests for core/server_manager.py."""

import atexit
import logging
from pathlib import Path
import socket
import subprocess
import sys
import threading
import time
from unittest.mock import MagicMock, patch

import pytest
import requests

from config.settings import Settings
from core.hardware import HardwareProfile
from core.server_manager import (
    ServerManager,
    ServerOwnership,
    ServerStatus,
    _model_matches,
    probe_server_health,
    resolve_base_url,
)


@pytest.fixture(autouse=True)
def mock_default_local_model_paths(tmp_path):
    """Provide dummy local model paths for ServerManager subprocess tests."""
    mock_dir = tmp_path / "_mock_models_isolated_"
    mock_dir.mkdir(exist_ok=True)
    dummy_model = mock_dir / "model.gguf"
    if not dummy_model.exists():
        dummy_model.write_bytes(b"dummy-model-bytes")
    dummy_mmproj = mock_dir / "mmproj.gguf"
    if not dummy_mmproj.exists():
        dummy_mmproj.write_bytes(b"dummy-mmproj-bytes")
    with patch("core.server_manager.get_local_model_paths", return_value=(dummy_model, dummy_mmproj)):
        yield (dummy_model, dummy_mmproj)


def test_resolve_base_url():
    """Verify endpoint string normalization to base URL."""
    assert resolve_base_url("http://localhost:8080/v1/chat/completions") == "http://localhost:8080"
    assert resolve_base_url("http://127.0.0.1:8080/v1/") == "http://127.0.0.1:8080"
    assert resolve_base_url("http://localhost:8080") == "http://localhost:8080"
    assert resolve_base_url("https://192.168.1.100:9000/v1") == "https://192.168.1.100:9000"


def test_probe_server_health_ready():
    """Verify probe returns READY on HTTP 200 {"status": "ok"}."""
    mock_resp = MagicMock()
    mock_resp.status_code = 200
    mock_resp.json.return_value = {"status": "ok"}

    with patch("requests.Session.get", return_value=mock_resp):
        status, msg = probe_server_health("http://localhost:8080/v1")
        assert status == ServerStatus.READY
        assert "healthy" in msg


def test_probe_server_health_starting_model_loading():
    """Verify probe returns STARTING on HTTP 503 Loading model."""
    mock_resp = MagicMock()
    mock_resp.status_code = 503
    mock_resp.json.return_value = {
        "error": {"message": "Loading model", "type": "unavailable_error", "code": 503}
    }

    with patch("requests.Session.get", return_value=mock_resp):
        status, msg = probe_server_health("http://localhost:8080/v1")
        assert status == ServerStatus.STARTING
        assert "Loading model" in msg


def test_probe_server_health_openai_fallback_ready():
    """Verify probe falls back to /v1/models when /health returns 404."""
    health_resp = MagicMock()
    health_resp.status_code = 404

    models_resp = MagicMock()
    models_resp.status_code = 200
    models_resp.json.return_value = {"data": [{"id": "glm-ocr"}]}

    def _mock_get(url, **kwargs):
        if url.endswith("/health"):
            return health_resp
        if url.endswith("/models"):
            return models_resp
        return MagicMock(status_code=404)

    with patch("requests.Session.get", side_effect=_mock_get):
        status, msg = probe_server_health("http://localhost:8080/v1")
        assert status == ServerStatus.READY
        assert "OpenAI-compatible" in msg


def test_probe_server_health_offline_connection_refused():
    """Verify ConnectionError maps to OFFLINE status."""
    with patch("requests.Session.get", side_effect=requests.exceptions.ConnectionError("Refused")):
        status, msg = probe_server_health("http://localhost:8080/v1")
        assert status == ServerStatus.OFFLINE
        assert "Connection refused" in msg


def test_probe_server_health_offline_timeout():
    """Verify request Timeout maps to OFFLINE status."""
    with patch("requests.Session.get", side_effect=requests.exceptions.Timeout("Timed out")):
        status, msg = probe_server_health("http://localhost:8080/v1")
        assert status == ServerStatus.OFFLINE
        assert "timed out" in msg


def test_probe_server_health_unexpected_status():
    """Verify unexpected HTTP error statuses map to ERROR."""
    mock_resp = MagicMock()
    mock_resp.status_code = 500

    with patch("requests.Session.get", return_value=mock_resp):
        status, msg = probe_server_health("http://localhost:8080/v1")
        assert status == ServerStatus.ERROR
        assert "HTTP 500" in msg


def test_probe_server_health_disables_trust_env():
    """Verify probe creates an ephemeral session with trust_env=False to prevent proxy bypass."""
    with patch("requests.Session") as mock_sess_cls:
        mock_inst = MagicMock()
        mock_resp = MagicMock(status_code=200)
        mock_resp.json.return_value = {"status": "ok"}
        mock_inst.get.return_value = mock_resp
        mock_sess_cls.return_value = mock_inst

        status, _ = probe_server_health("http://localhost:8080/v1")
        assert status == ServerStatus.READY
        assert mock_inst.trust_env is False
        mock_inst.close.assert_called_once()


def test_probe_server_health_uses_independent_session():
    """Verify probe uses the session passed to it without cross-session pollution."""
    mock_session = MagicMock()
    mock_resp = MagicMock(status_code=200)
    mock_resp.json.return_value = {"status": "ok"}
    mock_session.get.return_value = mock_resp

    status, _ = probe_server_health("http://localhost:8080/v1", session=mock_session)
    assert status == ServerStatus.READY
    mock_session.get.assert_called_once()
    assert "http://localhost:8080/health" in mock_session.get.call_args[0][0]


def test_server_manager_initial_state():
    """Verify ServerManager starts in an idle, offline, unmanaged state."""
    mgr = ServerManager()
    try:
        assert mgr.status == ServerStatus.OFFLINE
        assert mgr.ownership == ServerOwnership.NONE
        assert mgr.is_managed is False
        info = mgr.get_status_info()
        assert info.status == ServerStatus.OFFLINE
        assert info.ownership == ServerOwnership.NONE
        assert info.recent_logs == []
    finally:
        mgr.shutdown()


def test_server_manager_start_missing_binary():
    """Verify start() raises FileNotFoundError if binary does not exist."""
    settings = Settings(llama_server_path=r"C:\nonexistent\llama-server.exe", runtime_mode="custom")
    mgr = ServerManager(settings=settings)
    try:
        with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.OFFLINE, "Offline")):
            with pytest.raises(FileNotFoundError, match="llama-server executable not found"):
                mgr.start()
    finally:
        mgr.shutdown()


def test_server_manager_start_adopts_existing_external_server():
    """Verify start() adopts an already-running server without spawning a process."""
    mgr = ServerManager()
    try:
        with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.READY, "Online")):
            with patch("subprocess.Popen") as mock_popen:
                mgr.start()
                mock_popen.assert_not_called()
                assert mgr.status == ServerStatus.READY
                assert mgr.ownership == ServerOwnership.EXTERNAL
                assert mgr.is_managed is False
    finally:
        mgr.shutdown()


def test_model_matches_helper():
    """Verify _model_matches performs case-insensitive substring and stem matching."""
    # Exact and case-insensitive
    assert _model_matches("ggml-org/GLM-OCR-GGUF", "ggml-org/GLM-OCR-GGUF")
    assert _model_matches("GLM-OCR-GGUF", "glm-ocr-gguf")

    # Substring matching
    assert _model_matches("GLM-OCR-GGUF", "ggml-org/GLM-OCR-GGUF")
    assert _model_matches("glm-ocr", "ggml-org/GLM-OCR-GGUF")
    assert _model_matches("ggml-org/GLM-OCR-GGUF", "glm-ocr")

    # Stem matching with paths and extensions
    assert _model_matches("C:/models/GLM-OCR-GGUF.gguf", "ggml-org/GLM-OCR-GGUF")
    assert _model_matches("GLM-OCR-GGUF", "C:/models/GLM-OCR-GGUF.gguf")
    assert _model_matches("/models/glm-ocr.gguf", "glm-ocr")

    # Filename-style IDs vs repo-style expected
    assert _model_matches("GLM-OCR-Q8_0.gguf", "unsloth/GLM-OCR-GGUF")
    assert _model_matches("GLM-OCR.Q4_K_M.gguf", "zai-org/GLM-OCR")
    assert _model_matches("models/GLM-OCR-Q8_0.gguf", "unsloth/GLM-OCR-GGUF")

    # Repo-style IDs vs filename-style expected
    assert _model_matches("unsloth/GLM-OCR-GGUF", "GLM-OCR-Q8_0.gguf")
    assert _model_matches("zai-org/GLM-OCR", "models/GLM-OCR-Q4_K_M.gguf")

    # Genuinely different models
    assert not _model_matches("llama-3-8b-instruct.Q4_K_M.gguf", "unsloth/GLM-OCR-GGUF")
    assert not _model_matches("mistral-7b.gguf", "GLM-OCR")
    assert not _model_matches("qwen2.5-vl-7b-instruct.gguf", "unsloth/GLM-OCR-GGUF")

    # Mismatches
    assert not _model_matches("unrelated-model", "ggml-org/GLM-OCR-GGUF")
    assert not _model_matches("llama-3-8b", "GLM-OCR-GGUF")

    # Empty values
    assert not _model_matches("", "ggml-org/GLM-OCR-GGUF")
    assert not _model_matches("GLM-OCR-GGUF", "")

    # Pinned production model family (PaddleOCR-VL-1.6)
    assert _model_matches("PaddleOCR-VL-1.6-GGUF.gguf", "PaddlePaddle/PaddleOCR-VL-1.6-GGUF")
    assert _model_matches("paddleocr-vl-1.6", "PaddlePaddle/PaddleOCR-VL-1.6-GGUF")
    assert _model_matches("C:/models/PaddleOCR-VL-1.6-GGUF.gguf", "PaddlePaddle/PaddleOCR-VL-1.6-GGUF")
    assert not _model_matches("PaddleOCR-VL-1.6-GGUF.gguf", "unrelated-org/other-model")


def test_server_manager_start_adopts_matching_model(caplog):
    """Verify start() adopts external server and records matched model ID."""
    settings = Settings(model_repo="ggml-org/GLM-OCR-GGUF")
    mock_session = MagicMock()
    mock_resp = MagicMock()
    mock_resp.status_code = 200
    mock_resp.json.return_value = {"data": [{"id": "GLM-OCR-GGUF"}]}
    mock_session.get.return_value = mock_resp

    mgr = ServerManager(settings=settings, session=mock_session)
    try:
        with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.READY, "Online")):
            with patch("subprocess.Popen") as mock_popen:
                with caplog.at_level(logging.INFO):
                    mgr.start()
                mock_popen.assert_not_called()
                assert mgr.status == ServerStatus.READY
                assert mgr.ownership == ServerOwnership.EXTERNAL
                assert mgr.is_managed is False
                assert mgr.get_status_info().message == "Connected to existing server (GLM-OCR-GGUF)"
                assert "Adopted external server at" in caplog.text
                assert "serving expected model: GLM-OCR-GGUF" in caplog.text
                mock_session.get.assert_called_once_with("http://localhost:8080/v1/models", timeout=1.5)
    finally:
        mgr.shutdown()


def test_server_manager_start_adopts_mismatched_model(caplog):
    """Verify start() logs a warning and notes mismatch when external server serves a different model."""
    settings = Settings(model_repo="ggml-org/GLM-OCR-GGUF")
    mock_session = MagicMock()
    mock_resp = MagicMock()
    mock_resp.status_code = 200
    mock_resp.json.return_value = {"data": [{"id": "unrelated-llama-3"}]}
    mock_session.get.return_value = mock_resp

    mgr = ServerManager(settings=settings, session=mock_session)
    try:
        with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.READY, "Online")):
            with patch("subprocess.Popen") as mock_popen:
                with caplog.at_level(logging.WARNING):
                    mgr.start()
                mock_popen.assert_not_called()
                assert mgr.status == ServerStatus.READY
                assert mgr.ownership == ServerOwnership.EXTERNAL
                assert mgr.is_managed is False
                expected_msg = (
                    "Connected to existing server (serving 'unrelated-llama-3', expected 'ggml-org/GLM-OCR-GGUF')"
                )
                assert mgr.get_status_info().message == expected_msg
                assert "Adopted external server at" in caplog.text
                assert "serving model 'unrelated-llama-3', but settings expect 'ggml-org/GLM-OCR-GGUF'" in caplog.text
    finally:
        mgr.shutdown()


def test_server_manager_start_adopts_fallback_on_models_failure():
    """Verify start() gracefully falls back when /v1/models returns non-200, empty, or raises."""
    settings = Settings(model_repo="ggml-org/GLM-OCR-GGUF")

    # Non-200 HTTP status (e.g. 404 or 500)
    mock_session_404 = MagicMock()
    mock_session_404.get.return_value = MagicMock(status_code=404)
    mgr_404 = ServerManager(settings=settings, session=mock_session_404)
    try:
        with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.READY, "Online")):
            mgr_404.start()
            assert mgr_404.status == ServerStatus.READY
            assert mgr_404.ownership == ServerOwnership.EXTERNAL
            assert mgr_404.get_status_info().message == "Connected to existing server (Online)"
    finally:
        mgr_404.shutdown()

    # Network exception / timeout
    mock_session_err = MagicMock()
    mock_session_err.get.side_effect = requests.exceptions.Timeout("Connection timed out")
    mgr_err = ServerManager(settings=settings, session=mock_session_err)
    try:
        with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.READY, "Online")):
            mgr_err.start()
            assert mgr_err.status == ServerStatus.READY
            assert mgr_err.ownership == ServerOwnership.EXTERNAL
            assert mgr_err.get_status_info().message == "Connected to existing server (Online)"
    finally:
        mgr_err.shutdown()

    # 200 with empty model list
    mock_session_empty = MagicMock()
    mock_session_empty.get.return_value = MagicMock(status_code=200, json=lambda: {"data": []})
    mgr_empty = ServerManager(settings=settings, session=mock_session_empty)
    try:
        with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.READY, "Online")):
            mgr_empty.start()
            assert mgr_empty.status == ServerStatus.READY
            assert mgr_empty.ownership == ServerOwnership.EXTERNAL
            assert mgr_empty.get_status_info().message == "Connected to existing server (Online)"
    finally:
        mgr_empty.shutdown()


def test_server_manager_start_spawns_managed_process(tmp_path):
    """Verify start() spawns subprocess with required flags and manages it."""
    fake_exe = tmp_path / "llama-server.exe"
    fake_exe.write_text("binary", encoding="utf-8")
    fake_model = tmp_path / "model.gguf"
    fake_model.write_text("weights", encoding="utf-8")
    fake_mmproj = tmp_path / "mmproj.gguf"
    fake_mmproj.write_text("weights", encoding="utf-8")

    settings = Settings(
        llama_server_path=str(fake_exe),
        runtime_mode="custom",
        model_repo="test-org/model-gguf",
        local_endpoint="http://127.0.0.1:8080/v1",
    )
    mgr = ServerManager(settings=settings)

    mock_proc = MagicMock()
    mock_proc.poll.return_value = None
    mock_proc.stdout = iter(["[server] listening on 127.0.0.1:8080\n"])

    try:
        with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.OFFLINE, "Offline")):
            with patch("core.server_manager.get_local_model_paths", return_value=(fake_model, fake_mmproj)):
                with patch("subprocess.Popen", return_value=mock_proc) as mock_popen:
                    mgr.start()
                    assert mock_popen.called
                    cmd_args = mock_popen.call_args[0][0]

                    assert str(fake_exe) in cmd_args[0]
                    assert "-m" in cmd_args
                    assert str(fake_model) in cmd_args
                    assert "--mmproj" in cmd_args
                    assert str(fake_mmproj) in cmd_args
                    assert "--port" in cmd_args
                    assert "8080" in cmd_args
                assert "-c" in cmd_args
                assert "8192" in cmd_args
                assert "--parallel" in cmd_args
                assert "1" in cmd_args

                assert mgr.status == ServerStatus.STARTING
                assert mgr.ownership == ServerOwnership.MANAGED
                assert mgr.is_managed is True
                assert mock_popen.call_args.kwargs.get("cwd") == str(fake_exe.parent)
                popen_env = mock_popen.call_args.kwargs.get("env")
                assert popen_env is not None
                assert popen_env.get("NO_PROXY") == "*"
                assert "HTTP_PROXY" not in popen_env
    finally:
        mgr.shutdown()


def test_server_manager_start_spawns_with_local_gguf_flag(tmp_path):
    """Verify start() passes -m instead of -hf when model is a local .gguf file."""
    fake_exe = tmp_path / "llama-server.exe"
    fake_exe.write_text("binary", encoding="utf-8")
    fake_model = tmp_path / "model.gguf"
    fake_model.write_text("weights", encoding="utf-8")

    settings = Settings(
        llama_server_path=str(fake_exe),
        runtime_mode="custom",
        model_repo=str(fake_model),
        local_endpoint="http://127.0.0.1:8080/v1",
    )
    mgr = ServerManager(settings=settings)

    mock_proc = MagicMock()
    mock_proc.poll.return_value = None
    mock_proc.stdout = iter([])

    try:
        with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.OFFLINE, "Offline")):
            with patch("subprocess.Popen", return_value=mock_proc) as mock_popen:
                mgr.start()
                cmd_args = mock_popen.call_args[0][0]
                assert "-m" in cmd_args
                assert str(fake_model) in cmd_args
                assert "-hf" not in cmd_args
                assert "--mmproj" not in cmd_args
                assert "--host" in cmd_args
                assert cmd_args[cmd_args.index("--host") + 1] == "127.0.0.1"
    finally:
        mgr.shutdown()


def test_server_manager_start_auto_detects_adjacent_mmproj(tmp_path):
    """Verify start() automatically detects and attaches adjacent mmproj for local GGUF."""
    fake_exe = tmp_path / "llama-server.exe"
    fake_exe.write_text("binary", encoding="utf-8")
    fake_model = tmp_path / "GLM-OCR-Q8_0.gguf"
    fake_model.write_text("weights", encoding="utf-8")
    fake_mmproj = tmp_path / "mmproj-GLM-OCR-Q8_0.gguf"
    fake_mmproj.write_text("vision-projector", encoding="utf-8")

    settings = Settings(
        llama_server_path=str(fake_exe),
        runtime_mode="custom",
        model_repo=str(fake_model),
        local_endpoint="http://127.0.0.1:8080/v1",
    )
    mgr = ServerManager(settings=settings)

    mock_proc = MagicMock()
    mock_proc.poll.return_value = None
    mock_proc.stdout = iter([])

    try:
        with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.OFFLINE, "Offline")):
            with patch("subprocess.Popen", return_value=mock_proc) as mock_popen:
                mgr.start()
                cmd_args = mock_popen.call_args[0][0]
                assert "-m" in cmd_args
                assert str(fake_model) in cmd_args
                assert "--mmproj" in cmd_args
                mmproj_idx = cmd_args.index("--mmproj")
                assert cmd_args[mmproj_idx + 1] == str(fake_mmproj)
    finally:
        mgr.shutdown()


def test_server_manager_start_prioritizes_matching_quant_mmproj(tmp_path, caplog):
    """Verify start() prioritizes mmproj matching the model quantization tag when multiple exist."""
    import logging

    fake_exe = tmp_path / "llama-server.exe"
    fake_exe.write_text("binary", encoding="utf-8")
    fake_model = tmp_path / "GLM-OCR-Q8_0.gguf"
    fake_model.write_text("weights", encoding="utf-8")
    fake_mmproj_f16 = tmp_path / "mmproj-GLM-OCR-f16.gguf"
    fake_mmproj_f16.write_text("vision-projector-f16", encoding="utf-8")
    fake_mmproj_q8 = tmp_path / "mmproj-GLM-OCR-Q8_0.gguf"
    fake_mmproj_q8.write_text("vision-projector-q8", encoding="utf-8")

    settings = Settings(
        llama_server_path=str(fake_exe),
        runtime_mode="custom",
        model_repo=str(fake_model),
        local_endpoint="http://127.0.0.1:8080/v1",
    )
    mgr = ServerManager(settings=settings)

    mock_proc = MagicMock()
    mock_proc.poll.return_value = None
    mock_proc.stdout = iter([])

    with caplog.at_level(logging.INFO):
        try:
            with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.OFFLINE, "Offline")):
                with patch("subprocess.Popen", return_value=mock_proc) as mock_popen:
                    mgr.start()
                    cmd_args = mock_popen.call_args[0][0]
                    assert "-m" in cmd_args
                    assert str(fake_model) in cmd_args
                    assert "--mmproj" in cmd_args
                    mmproj_idx = cmd_args.index("--mmproj")
                    assert cmd_args[mmproj_idx + 1] == str(fake_mmproj_q8)
                    assert cmd_args[mmproj_idx + 1] != str(fake_mmproj_f16)
                    assert "Found 2 mmproj candidates for 'GLM-OCR-Q8_0.gguf'" in caplog.text
        finally:
            mgr.shutdown()


def test_server_manager_start_warns_when_local_gguf_missing_mmproj(tmp_path, caplog):
    """Verify start() emits a helpful warning when local GGUF lacks an adjacent mmproj."""
    import logging
    fake_exe = tmp_path / "llama-server.exe"
    fake_exe.write_text("binary", encoding="utf-8")
    fake_model = tmp_path / "custom-model.gguf"
    fake_model.write_text("weights", encoding="utf-8")

    settings = Settings(
        llama_server_path=str(fake_exe),
        runtime_mode="custom",
        model_repo=str(fake_model),
        local_endpoint="http://127.0.0.1:8080/v1",
    )
    mgr = ServerManager(settings=settings)

    mock_proc = MagicMock()
    mock_proc.poll.return_value = None
    mock_proc.stdout = iter([])

    with caplog.at_level(logging.WARNING):
        try:
            with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.OFFLINE, "Offline")):
                with patch("subprocess.Popen", return_value=mock_proc):
                    mgr.start()
                    assert "Local GGUF model" in caplog.text
                    assert "without an adjacent mmproj file" in caplog.text
        finally:
            mgr.shutdown()


def test_server_manager_lifecycle_callback_on_start_and_stop(tmp_path):
    """Verify on_lifecycle_change callback is triggered on both start() and stop()."""
    fake_exe = tmp_path / "llama-server.exe"
    fake_exe.write_text("binary", encoding="utf-8")

    settings = Settings(
        llama_server_path=str(fake_exe),
        runtime_mode="custom",
        local_endpoint="http://127.0.0.1:8080/v1",
    )
    mgr = ServerManager(settings=settings)
    callback_mock = MagicMock()
    mgr.on_lifecycle_change = callback_mock

    mock_proc = MagicMock()
    mock_proc.poll.return_value = None
    mock_proc.stdout = iter([])

    try:
        with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.OFFLINE, "Offline")):
            with patch("subprocess.Popen", return_value=mock_proc):
                mgr.start()
                assert callback_mock.call_count == 1

        mgr.stop()
        assert callback_mock.call_count == 2
    finally:
        mgr.shutdown()


def test_server_manager_lifecycle_callback_may_reenter_manager(tmp_path):
    """Verify a lifecycle callback that calls poll_status()/get_status_info() does not deadlock."""
    fake_exe = tmp_path / "llama-server.exe"
    fake_exe.write_text("binary", encoding="utf-8")

    settings = Settings(
        llama_server_path=str(fake_exe),
        runtime_mode="custom",
        local_endpoint="http://127.0.0.1:8080/v1",
    )
    mgr = ServerManager(settings=settings)
    # This test deliberately provokes a deadlock on regression; the atexit hook
    # would then block interpreter shutdown on the held lock, so drop it.
    atexit.unregister(mgr._atexit_hook)

    def reentrant_callback() -> None:
        mgr.poll_status()
        mgr.get_status_info()
        mgr.get_recent_logs()

    mgr.on_lifecycle_change = reentrant_callback

    mock_proc = MagicMock()
    mock_proc.poll.return_value = None
    mock_proc.stdout = iter([])

    outcome = {"error": None}

    def run_lifecycle() -> None:
        try:
            with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.OFFLINE, "Offline")):
                with patch("subprocess.Popen", return_value=mock_proc):
                    mgr.start()
            mgr.stop()
        except Exception as exc:  # pragma: no cover - failure path
            outcome["error"] = exc

    worker = threading.Thread(target=run_lifecycle, name="B10ReentrantCallback", daemon=True)
    worker.start()
    worker.join(timeout=10.0)

    try:
        assert not worker.is_alive(), "Lifecycle callback re-entering ServerManager deadlocked"
        assert outcome["error"] is None, f"Callback raised {outcome['error']!r}"
    finally:
        mgr.on_lifecycle_change = None
        if not worker.is_alive():
            # A deadlocked worker still holds the lock; calling shutdown() here
            # would hang the main thread, so only clean up on the pass path.
            mgr.shutdown()


def test_server_manager_stop_does_not_block_stdout_reader(tmp_path):
    """Verify stop() releases the state lock while waiting so the reader keeps draining."""
    fake_exe = tmp_path / "llama-server.exe"
    fake_exe.write_text("binary", encoding="utf-8")

    settings = Settings(
        llama_server_path=str(fake_exe),
        runtime_mode="custom",
        model_repo="test/model",
        local_endpoint="http://127.0.0.1:8080/v1",
    )
    mgr = ServerManager(settings=settings)

    burst_size = 40
    drained = threading.Event()

    def _lines():
        for i in range(burst_size):
            yield f"[server] line {i}\n"
        drained.set()

    class FakeProc:
        def __init__(self):
            self.stdout = _lines()  # generator consumed by the reader thread
            self.pid = 4242

        def poll(self):
            return None

        def terminate(self):
            pass

        def wait(self, timeout=None):
            # Only returns once the reader has drained the burst; otherwise the
            # pipe would fill and a real child would block on write.
            if not drained.wait(timeout):
                raise subprocess.TimeoutExpired(cmd="fake", timeout=timeout)
            return 0

        def kill(self):
            pass

    try:
        with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.OFFLINE, "Offline")), \
             patch("subprocess.Popen", return_value=FakeProc()), \
             patch("core.server_manager._create_kill_on_close_job", return_value=None):
            mgr.start()
            t0 = time.time()
            mgr.stop()
            elapsed = time.time() - t0

        assert elapsed < 1.5, f"Stop() blocked on the stdout reader for {elapsed:.2f}s"
        assert drained.is_set(), "Reader never drained the burst while stop() waited"
        assert len(mgr.get_recent_logs(1000)) >= burst_size
    finally:
        mgr.on_lifecycle_change = None
        mgr.shutdown()


def test_server_manager_start_waits_for_inflight_stop(tmp_path, monkeypatch):
    """Verify start() arriving during stop() waits until the old process is reported dead."""
    monkeypatch.setattr(sys, "platform", "win32")
    monkeypatch.setattr(
        "core.server_manager.get_cached_hardware_profile",
        lambda *a, **k: HardwareProfile(recommended_backend="cpu"),
    )
    fake_exe = tmp_path / "llama-server.exe"
    fake_exe.write_text("binary", encoding="utf-8")

    settings = Settings(
        llama_server_path=str(fake_exe),
        runtime_mode="custom",
        model_repo="test/model",
        local_endpoint="http://127.0.0.1:8080/v1",
    )
    mgr = ServerManager(settings=settings)

    wait_entered = threading.Event()
    stop_release = threading.Event()

    class OldProc:
        pid = 1111
        stdout = iter(())

        def poll(self):
            return None

        def terminate(self):
            pass

        def wait(self, timeout=None):
            wait_entered.set()
            stop_release.wait(timeout=30.0)
            return 0

        def kill(self):
            pass

    class NewProc:
        pid = 2222
        stdout = iter(())

        def poll(self):
            return None

        def terminate(self):
            pass

        def wait(self, timeout=None):
            return 0

        def kill(self):
            pass

    old_proc, new_proc = OldProc(), NewProc()
    spawns = [old_proc, new_proc]

    try:
        with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.OFFLINE, "Offline")), \
             patch("subprocess.Popen", side_effect=lambda *a, **k: spawns.pop(0)) as mock_popen, \
             patch("core.server_manager._create_kill_on_close_job", return_value=None):
            mgr.start()
            assert mgr._process is old_proc

            stop_thread = threading.Thread(target=mgr.stop, name="StopThread")
            stop_thread.start()
            assert wait_entered.wait(5.0), "stop() never reached the blocking wait"

            start_thread = threading.Thread(target=mgr.start, name="StartThread")
            start_thread.start()
            time.sleep(0.3)

            # start() must be serialized behind the in-flight stop(): no new spawn
            # and no adoption of the still-dying server as EXTERNAL.
            assert start_thread.is_alive()
            assert mock_popen.call_count == 1
            assert mgr.ownership == ServerOwnership.NONE

            stop_release.set()
            stop_thread.join(timeout=10.0)
            start_thread.join(timeout=10.0)

            assert not stop_thread.is_alive()
            assert not start_thread.is_alive()
            assert mock_popen.call_count == 2
            assert mgr._process is new_proc
            assert mgr.ownership == ServerOwnership.MANAGED
    finally:
        mgr.on_lifecycle_change = None
        mgr.shutdown()


def test_server_manager_poll_status_during_stop_does_not_adopt_or_corrupt_state(tmp_path):
    """Verify poll_status() called mid-stop() while probe answers READY does not adopt as EXTERNAL."""
    fake_exe = tmp_path / "llama-server.exe"
    fake_exe.write_text("binary", encoding="utf-8")

    settings = Settings(
        llama_server_path=str(fake_exe),
        runtime_mode="custom",
        model_repo="test/model",
        local_endpoint="http://127.0.0.1:8080/v1",
    )
    mgr = ServerManager(settings=settings)

    wait_entered = threading.Event()
    stop_release = threading.Event()

    class DyingProc:
        pid = 3333
        stdout = iter(())

        def poll(self):
            return None

        def terminate(self):
            pass

        def wait(self, timeout=None):
            wait_entered.set()
            stop_release.wait(timeout=30.0)
            return 0

        def kill(self):
            pass

    proc = DyingProc()

    try:
        with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.OFFLINE, "Offline")), \
             patch("subprocess.Popen", return_value=proc), \
             patch("core.server_manager._create_kill_on_close_job", return_value=None):
            mgr.start()
            assert mgr._process is proc
            assert mgr.ownership == ServerOwnership.MANAGED

        stop_thread = threading.Thread(target=mgr.stop, name="StopThread")
        stop_thread.start()
        assert wait_entered.wait(5.0), "stop() never reached wait"

        # During the stop wait, simulate the dying server still answering probes with READY
        with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.READY, "Old still answering")):
            mid_stop_info = mgr.poll_status()

        # poll_status must recognize the stopping state, return OFFLINE/NONE, and NOT adopt
        assert mid_stop_info.status == ServerStatus.OFFLINE
        assert mid_stop_info.ownership == ServerOwnership.NONE
        assert mgr.ownership == ServerOwnership.NONE
        assert mgr.status == ServerStatus.OFFLINE

        # Let stop() finish
        stop_release.set()
        stop_thread.join(timeout=10.0)
        assert not stop_thread.is_alive()

        # Final state must be completely clean and OFFLINE/NONE (never corrupted to EXTERNAL)
        assert mgr.status == ServerStatus.OFFLINE
        assert mgr.ownership == ServerOwnership.NONE
        assert mgr._process is None
        final_info = mgr.get_status_info()
        assert final_info.status == ServerStatus.OFFLINE
        assert final_info.ownership == ServerOwnership.NONE
    finally:
        mgr.on_lifecycle_change = None
        mgr.shutdown()


def test_server_manager_lifecycle_callback_may_call_stop_or_start_from_adoption():
    """Verify callback invoked on external adoption may call stop()/start() without deadlocking."""
    mgr = ServerManager()
    atexit.unregister(mgr._atexit_hook)
    call_log = []

    def callback():
        call_log.append("cb")
        if len(call_log) == 1:
            # First adoption: call stop() (noop for external) and poll_status()
            mgr.stop()
            mgr.poll_status()

    mgr.on_lifecycle_change = callback
    outcome = {"error": None}

    def run():
        try:
            with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.READY, "Online")):
                mgr.start()
        except Exception as exc:
            outcome["error"] = exc

    worker = threading.Thread(target=run, name="AdoptionCallbackReentry", daemon=True)
    worker.start()
    worker.join(timeout=5.0)

    try:
        assert not worker.is_alive(), "Adoption callback deadlocked on start()/stop()"
        assert outcome["error"] is None
        assert "cb" in call_log
    finally:
        mgr.on_lifecycle_change = None
        if not worker.is_alive():
            mgr.shutdown()


def test_server_manager_lifecycle_callback_may_call_stop_from_managed_spawn(tmp_path):
    """Verify callback invoked on managed spawn may call stop() without deadlocking."""
    fake_exe = tmp_path / "llama-server.exe"
    fake_exe.write_text("binary", encoding="utf-8")

    settings = Settings(
        llama_server_path=str(fake_exe),
        runtime_mode="custom",
        local_endpoint="http://127.0.0.1:8080/v1",
    )
    mgr = ServerManager(settings=settings)
    atexit.unregister(mgr._atexit_hook)

    mock_proc = MagicMock()
    mock_proc.poll.return_value = None
    mock_proc.stdout = iter([])

    called = [0]

    def callback():
        called[0] += 1
        if called[0] == 1:
            # Called from start() spawn path: immediately stop the server
            mgr.stop()

    mgr.on_lifecycle_change = callback
    outcome = {"error": None}

    def run():
        try:
            with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.OFFLINE, "Offline")), \
                 patch("subprocess.Popen", return_value=mock_proc):
                mgr.start()
        except Exception as exc:
            outcome["error"] = exc

    worker = threading.Thread(target=run, name="SpawnCallbackReentry", daemon=True)
    worker.start()
    worker.join(timeout=5.0)

    try:
        assert not worker.is_alive(), "Managed spawn callback deadlocked on stop()"
        assert outcome["error"] is None
        assert called[0] == 2  # Once for start, once for stop
        assert mgr.status == ServerStatus.OFFLINE
    finally:
        mgr.on_lifecycle_change = None
        if not worker.is_alive():
            mgr.shutdown()


def test_server_manager_lifecycle_callback_may_call_start_from_stop(tmp_path):
    """Verify callback invoked on stop() may call poll_status()/start() without deadlocking."""
    fake_exe = tmp_path / "llama-server.exe"
    fake_exe.write_text("binary", encoding="utf-8")

    settings = Settings(
        llama_server_path=str(fake_exe),
        runtime_mode="custom",
        local_endpoint="http://127.0.0.1:8080/v1",
    )
    mgr = ServerManager(settings=settings)
    atexit.unregister(mgr._atexit_hook)

    mock_proc = MagicMock()
    mock_proc.poll.return_value = None
    mock_proc.stdout = iter([])

    called = [0]

    def callback():
        called[0] += 1
        if called[0] == 2:
            # Called from stop(): call poll_status()
            mgr.poll_status()

    mgr.on_lifecycle_change = callback
    outcome = {"error": None}

    def run():
        try:
            with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.OFFLINE, "Offline")), \
                 patch("subprocess.Popen", return_value=mock_proc):
                mgr.start()
            mgr.stop()
        except Exception as exc:
            outcome["error"] = exc

    worker = threading.Thread(target=run, name="StopCallbackReentry", daemon=True)
    worker.start()
    worker.join(timeout=5.0)

    try:
        assert not worker.is_alive(), "Stop callback deadlocked"
        assert outcome["error"] is None
        assert called[0] == 2
    finally:
        mgr.on_lifecycle_change = None
        if not worker.is_alive():
            mgr.shutdown()


def test_server_manager_start_failure_after_popen_kills_orphan_and_sets_error(tmp_path, monkeypatch):
    """Verify failure after Popen (e.g. reader thread or job setup) kills the child and sets ERROR."""
    monkeypatch.setattr(sys, "platform", "win32")
    monkeypatch.setattr(
        "core.server_manager.get_cached_hardware_profile",
        lambda *a, **k: HardwareProfile(recommended_backend="cpu"),
    )
    fake_exe = tmp_path / "llama-server.exe"
    fake_exe.write_text("binary", encoding="utf-8")

    settings = Settings(
        llama_server_path=str(fake_exe),
        runtime_mode="custom",
        model_repo="test/model",
    )
    mgr = ServerManager(settings=settings)

    mock_proc = MagicMock()
    mock_proc.poll.return_value = None
    mock_stdout = MagicMock()
    mock_proc.stdout = mock_stdout

    with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.OFFLINE, "Offline")), \
         patch("subprocess.Popen", return_value=mock_proc), \
         patch("threading.Thread.start", side_effect=RuntimeError("Can't start thread")):
        with pytest.raises(RuntimeError, match="Failed to launch llama-server"):
            mgr.start()

    # The child process must be killed, waited on, and its stdout pipe closed
    mock_proc.kill.assert_called_once()
    mock_proc.wait.assert_called_once_with(timeout=2.0)
    mock_stdout.close.assert_called_once()

    # State must be cleanly ERROR, ownership NONE, and _process None
    assert mgr.status == ServerStatus.ERROR
    assert mgr.ownership == ServerOwnership.NONE
    assert mgr._process is None


def test_server_manager_registers_atexit():
    """Verify ServerManager registers an atexit shutdown hook."""
    mgr = ServerManager()
    try:
        assert hasattr(mgr, "_atexit_hook")
        assert mgr._atexit_hook is not None
    finally:
        mgr.shutdown()


def test_server_manager_job_object_lifecycle(tmp_path):
    """Verify ServerManager creates a Windows Job Object upon process spawn and releases it on stop."""
    import sys
    fake_exe = tmp_path / "llama-server.exe"
    fake_exe.write_text("binary", encoding="utf-8")

    settings = Settings(
        llama_server_path=str(fake_exe),
        runtime_mode="custom",
        model_repo="test/model",
    )
    mgr = ServerManager(settings=settings)

    mock_proc = MagicMock()
    mock_proc.poll.return_value = None
    mock_proc._handle = 1234
    mock_proc.stdout = iter([])

    with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.OFFLINE, "Offline")):
        with patch("subprocess.Popen", return_value=mock_proc):
            with patch("core.server_manager._create_kill_on_close_job", return_value=999) as mock_create_job:
                with patch("core.server_manager._assign_process_to_job", return_value=True) as mock_assign:
                    with patch("core.server_manager._close_job_handle") as mock_close_job:
                        mgr.start()
                        if sys.platform == "win32":
                            assert mock_create_job.called
                            assert mock_assign.called
                            assert mgr._job_handle == 999

                        mgr.stop()
                        if sys.platform == "win32":
                            assert mock_close_job.called
                            assert mgr._job_handle is None


def test_server_manager_stop_external_is_noop():
    """Verify stop() does NOT kill an external server."""
    mgr = ServerManager()
    try:
        mgr._ownership = ServerOwnership.EXTERNAL
        mgr._status = ServerStatus.READY
        mgr._process = None

        mgr.stop()
        # Remains external and untouched
        assert mgr.ownership == ServerOwnership.EXTERNAL
        assert mgr.status == ServerStatus.READY
    finally:
        mgr.shutdown()


def test_server_manager_stop_managed_terminates(monkeypatch):
    """Verify stop() terminates and reaps a managed subprocess."""
    monkeypatch.setattr(sys, "platform", "win32")
    mgr = ServerManager()
    mock_proc = MagicMock()
    mock_proc.pid = 12345
    mock_proc.poll.return_value = None

    mgr._process = mock_proc
    mgr._ownership = ServerOwnership.MANAGED
    mgr._status = ServerStatus.READY

    mgr.stop()
    mock_proc.terminate.assert_called_once()
    mock_proc.stdout.close.assert_called_once()
    assert mgr._process is None
    assert mgr.ownership == ServerOwnership.NONE
    assert mgr.status == ServerStatus.OFFLINE


def test_server_manager_poll_status_transitions():
    """Verify poll_status updates state correctly based on probe and process health."""
    mgr = ServerManager()
    try:
        # 1. Initially offline, no process -> OFFLINE, NONE
        with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.OFFLINE, "Offline")):
            info = mgr.poll_status()
            assert info.status == ServerStatus.OFFLINE
            assert info.ownership == ServerOwnership.NONE

        # 2. Managed process alive + socket not yet listening -> STARTING, MANAGED
        mock_proc = MagicMock()
        mock_proc.poll.return_value = None
        mgr._process = mock_proc
        mgr._ownership = ServerOwnership.MANAGED

        with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.OFFLINE, "Booting")):
            info = mgr.poll_status()
            assert info.status == ServerStatus.STARTING
            assert info.ownership == ServerOwnership.MANAGED

        # 3. Managed process alive + model loading (503) -> STARTING, MANAGED
        with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.STARTING, "Loading")):
            info = mgr.poll_status()
            assert info.status == ServerStatus.STARTING
            assert info.ownership == ServerOwnership.MANAGED

        # 4. Managed process alive + probe returns READY -> READY, MANAGED
        with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.READY, "Healthy")):
            info = mgr.poll_status()
            assert info.status == ServerStatus.READY
            assert info.ownership == ServerOwnership.MANAGED

        # 5. External server found -> READY, EXTERNAL
        mgr._process = None
        mgr._ownership = ServerOwnership.NONE
        with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.READY, "Healthy")):
            info = mgr.poll_status()
            assert info.status == ServerStatus.READY
            assert info.ownership == ServerOwnership.EXTERNAL

    finally:
        mgr.shutdown()


def test_server_manager_poll_diagnoses_crashed_process():
    """Verify poll_status detects premature process termination and diagnoses port in use."""
    mgr = ServerManager()
    try:
        mock_proc = MagicMock()
        mock_proc.poll.return_value = 1  # Exited with error
        mock_proc.returncode = 1
        mgr._process = mock_proc
        mgr._ownership = ServerOwnership.MANAGED
        mgr._log_buffer.append("error: failed to bind socket: Address already in use (WSAEADDRINUSE 10048)")

        info = mgr.poll_status()
        assert info.status == ServerStatus.ERROR
        assert info.ownership == ServerOwnership.NONE
        assert "Port already in use" in info.message
    finally:
        mgr.shutdown()


def test_server_manager_poll_invokes_lifecycle_callback_on_process_exit():
    """Verify on_lifecycle_change callback is invoked when process exits during poll_status()."""
    mgr = ServerManager()
    try:
        callback_mock = MagicMock()
        mgr.on_lifecycle_change = callback_mock

        mock_proc = MagicMock()
        mock_proc.poll.return_value = 1
        mock_proc.returncode = 1
        mgr._process = mock_proc
        mgr._ownership = ServerOwnership.MANAGED

        info = mgr.poll_status()
        assert info.status == ServerStatus.ERROR
        callback_mock.assert_called_once()
    finally:
        mgr.shutdown()


def test_server_manager_poll_preserves_crash_error_on_subsequent_ticks():
    """Verify ERROR status and diagnosis message persist across subsequent poll_status calls."""
    mgr = ServerManager()
    try:
        mock_proc = MagicMock()
        mock_proc.poll.return_value = 1
        mock_proc.returncode = 1
        mgr._process = mock_proc
        mgr._ownership = ServerOwnership.MANAGED
        mgr._log_buffer.append("failed to initialize cuda")

        # First tick: detects crash
        info1 = mgr.poll_status()
        assert info1.status == ServerStatus.ERROR
        assert "CUDA/GPU" in info1.message
        assert mgr._process is None

        # Second tick: probe returns OFFLINE, status must remain ERROR (not overwritten to OFFLINE)
        with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.OFFLINE, "Connection refused")):
            info2 = mgr.poll_status()
            assert info2.status == ServerStatus.ERROR
            assert "CUDA/GPU" in info2.message
            assert info2.ownership == ServerOwnership.NONE
    finally:
        mgr.shutdown()


def test_server_manager_log_buffer_caps_and_retrieves():
    """Verify log ring-buffer caps at 200 items and get_recent_logs returns proper slice."""
    mgr = ServerManager()
    try:
        for i in range(250):
            mgr._log_buffer.append(f"log line {i}")

        assert len(mgr._log_buffer) == 200
        assert mgr._log_buffer[0] == "log line 50"
        assert mgr._log_buffer[-1] == "log line 249"

        recent = mgr.get_recent_logs(10)
        assert len(recent) == 10
        assert recent[-1] == "log line 249"
        assert recent[0] == "log line 240"
    finally:
        mgr.shutdown()


def test_server_manager_start_managed_not_installed_raises_clear_error():
    """Verify start() raises helpful error when managed runtime is not yet installed."""
    settings = Settings(
        runtime_mode="managed",
        managed_backend_override="cpu",
        local_endpoint="http://127.0.0.1:8080/v1",
    )
    mgr = ServerManager(settings=settings)
    try:
        with patch("core.runtime_manager.get_installed_runtime_path", return_value=None), \
             patch("shutil.which", return_value=None):
            with pytest.raises(FileNotFoundError, match="Managed llama.cpp runtime is not installed for backend 'cpu'"):
                mgr.start()
    finally:
        mgr.shutdown()


def test_server_manager_start_custom_unconfigured_raises_clear_error():
    """Verify start() raises helpful error when custom path is empty or not configured."""
    settings = Settings(
        runtime_mode="custom",
        llama_server_path=None,
        local_endpoint="http://127.0.0.1:8080/v1",
    )
    mgr = ServerManager(settings=settings)
    try:
        with patch("shutil.which", return_value=None):
            with pytest.raises(FileNotFoundError, match="llama-server executable path is not configured"):
                mgr.start()
    finally:
        mgr.shutdown()


def test_server_manager_start_managed_installed_resolves_effective_path(tmp_path):
    """Verify start() automatically resolves and invokes the installed managed runtime binary."""
    fake_exe = tmp_path / "llama-server.exe"
    fake_exe.write_text("binary", encoding="utf-8")

    settings = Settings(
        runtime_mode="managed",
        managed_backend_override="cpu",
        local_endpoint="http://127.0.0.1:8080/v1",
    )
    mgr = ServerManager(settings=settings)

    mock_proc = MagicMock()
    mock_proc.poll.return_value = None
    mock_proc.stdout = iter([])

    try:
        with patch("core.runtime_manager.get_installed_runtime_path", return_value=fake_exe), \
             patch("core.server_manager.probe_server_health", return_value=(ServerStatus.OFFLINE, "Offline")), \
             patch("subprocess.Popen", return_value=mock_proc) as mock_popen:
            mgr.start()
            cmd_args = mock_popen.call_args[0][0]
            assert cmd_args[0] == str(fake_exe)
    finally:
        mgr.shutdown()


def test_real_loopback_server_manager_and_vision_client_integration():
    """Verify ServerManager and VisionClient communicate cohesively across a real loopback TCP socket."""
    import http.server
    import json
    import threading
    from core.client import VisionClient

    class FakeOpenAIHandler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            if self.path in ("/health", "/v1/health"):
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(b'{"status": "ok"}')
            elif self.path in ("/v1/models", "/models"):
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(b'{"data": [{"id": "PaddleOCR-VL"}]}')
            else:
                self.send_response(404)
                self.end_headers()

        def do_POST(self):
            try:
                content_length = int(self.headers.get("Content-Length", 0))
            except (ValueError, TypeError):
                content_length = 0

            if self.path in ("/v1/chat/completions", "/chat/completions"):
                req_body = self.rfile.read(content_length)
                assert len(req_body) > 0

                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                resp_payload = {
                    "id": "cmpl-test-loopback",
                    "object": "chat.completion",
                    "choices": [
                        {
                            "index": 0,
                            "message": {
                                "role": "assistant",
                                "content": "# Extracted OCR Heading\nReal loopback content.",
                            },
                            "finish_reason": "stop",
                        }
                    ],
                }
                self.wfile.write(json.dumps(resp_payload).encode("utf-8"))
            else:
                if content_length > 0:
                    self.rfile.read(content_length)
                self.send_response(404)
                self.end_headers()

        def log_message(self, format, *args):
            pass

    server = http.server.HTTPServer(("127.0.0.1", 0), FakeOpenAIHandler)
    server_port = server.server_address[1]
    server_thread = threading.Thread(target=server.serve_forever, daemon=True)
    server_thread.start()

    try:
        endpoint = f"http://127.0.0.1:{server_port}/v1"
        settings = Settings(
            local_endpoint=endpoint,
            model_repo="PaddlePaddle/PaddleOCR-VL-1.6-GGUF",
            timeout=5.0,
            max_retries=1,
        )

        # 1. Test ServerManager status polling against real loopback socket
        sm = ServerManager(settings=settings)
        try:
            status_info = sm.poll_status()
            assert status_info.status == ServerStatus.READY
            assert "ready" in status_info.message.lower()
        finally:
            sm.shutdown()

        # 2. Test VisionClient completion against real loopback socket
        client = VisionClient(settings=settings)
        try:
            text, raw_json, latency, truncated = client.complete(
                image_b64="data:image/jpeg;base64,ZmFrZQ==",
                prompt="Text Recognition:",
            )
            assert text == "# Extracted OCR Heading\nReal loopback content."
            assert raw_json["id"] == "cmpl-test-loopback"
            assert latency > 0.0
            assert truncated is False
        finally:
            client.close()
    finally:
        server.shutdown()
        server.server_close()


def test_real_win32_job_object_creation_and_assignment():
    """Verify real unmocked Win32 Job Object creation, process assignment, and handle cleanup on Windows."""
    if sys.platform != "win32":
        pytest.skip("Win32 Job Objects are Windows-only")

    from core.server_manager import _create_kill_on_close_job, _assign_process_to_job, _close_job_handle
    import subprocess

    job = _create_kill_on_close_job()
    assert job is not None and job != 0

    proc = subprocess.Popen(
        ["cmd.exe", "/c", "exit", "0"],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        creationflags=subprocess.CREATE_NO_WINDOW,
    )
    handle = getattr(proc, "_handle", None)
    assert handle is not None
    assigned = _assign_process_to_job(job, int(handle))
    proc.wait(timeout=5)
    _close_job_handle(job)

    assert assigned is True


def test_server_manager_trust_env_disabled() -> None:
    """Verify ServerManager default session has trust_env=False to block proxy leaks."""
    mgr = ServerManager()
    try:
        assert mgr._session.trust_env is False
    finally:
        mgr.shutdown()


def test_server_manager_start_popen_raises_oserror_leaves_no_orphan(tmp_path, monkeypatch):
    """Popen raising OSError must surface as RuntimeError with the original message.

    Because proc is never assigned, the kill/wait/stdout.close cleanup branch
    must not be entered, and state must be cleanly ERROR/NONE with no job handle.
    """
    monkeypatch.setattr(sys, "platform", "win32")
    monkeypatch.setattr(
        "core.server_manager.get_cached_hardware_profile",
        lambda *a, **k: HardwareProfile(recommended_backend="cpu"),
    )
    fake_exe = tmp_path / "llama-server.exe"
    fake_exe.write_text("binary", encoding="utf-8")

    settings = Settings(
        llama_server_path=str(fake_exe),
        runtime_mode="custom",
        model_repo="test/model",
    )
    mgr = ServerManager(settings=settings)
    try:
        with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.OFFLINE, "Offline")), \
             patch("subprocess.Popen", side_effect=OSError("Permission denied")) as mock_popen:
            with pytest.raises(RuntimeError, match="Failed to launch llama-server.*Permission denied"):
                mgr.start()

        mock_popen.assert_called_once()
        # Popen raised, so proc was never assigned; kill must not have been called.
        assert mock_popen.return_value.kill.call_count == 0
        # Original error message must be reflected in manager state.
        assert "Permission denied" in mgr._last_message
        # State must be cleanly reset
        assert mgr.status == ServerStatus.ERROR
        assert mgr.ownership == ServerOwnership.NONE
        assert mgr._process is None
        assert mgr._job_handle is None
    finally:
        mgr.shutdown()


def test_poll_status_releases_lock_during_health_probe():
    """Verify poll_status releases _lock during HTTP probe so concurrent callers do not block."""
    mgr = ServerManager()
    probe_started = threading.Event()
    thread_b_done = threading.Event()
    thread_b_elapsed = []

    def slow_probe(*args, **kwargs):
        probe_started.set()
        time.sleep(2.0)
        return ServerStatus.READY, "Server is healthy"

    def thread_b_worker():
        assert probe_started.wait(timeout=2.0) is True
        start_time = time.monotonic()
        info = mgr.get_status_info()
        elapsed = time.monotonic() - start_time
        thread_b_elapsed.append((elapsed, info))
        thread_b_done.set()

    try:
        with patch("core.server_manager.probe_server_health", side_effect=slow_probe):
            thread_a = threading.Thread(target=mgr.poll_status, daemon=True)
            thread_b = threading.Thread(target=thread_b_worker, daemon=True)

            thread_a.start()
            thread_b.start()

            assert thread_b_done.wait(timeout=1.5) is True
            assert len(thread_b_elapsed) == 1
            elapsed, info = thread_b_elapsed[0]
            assert elapsed < 0.5
            assert info is not None

            thread_a.join(timeout=3.0)
            assert not thread_a.is_alive()
    finally:
        mgr.shutdown()


def test_server_manager_start_vram_warning(tmp_path, caplog):
    """Verify start() logs a warning if detected VRAM is below recommended 2.2 GB."""
    from core.hardware import HardwareProfile

    fake_exe = tmp_path / "llama-server.exe"
    fake_exe.write_text("binary", encoding="utf-8")

    settings = Settings(
        llama_server_path=str(fake_exe),
        runtime_mode="custom",
        local_endpoint="http://127.0.0.1:8080/v1",
    )
    mgr = ServerManager(settings=settings)

    mock_proc = MagicMock()
    mock_proc.poll.return_value = None
    mock_proc.stdout = iter([])

    low_vram_profile = HardwareProfile(
        gpu_name="NVIDIA GeForce GTX 1050",
        vram_mb=2048,
        cuda_available=True,
    )

    with caplog.at_level(logging.WARNING):
        try:
            with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.OFFLINE, "Offline")), \
                 patch("core.server_manager.get_cached_hardware_profile", return_value=low_vram_profile) as mock_hw, \
                 patch("subprocess.Popen", return_value=mock_proc):
                mgr.start()
                mock_hw.assert_called_once_with(blocking=False)
                assert "Detected 2048 MB VRAM on 'NVIDIA GeForce GTX 1050'" in caplog.text
                assert "below recommended ~3.0 GB for PaddleOCR-VL-1.6" in caplog.text
        finally:
            mgr.shutdown()


def test_server_manager_start_enforces_verify_hash_and_raises_filenotfound(tmp_path: Path) -> None:
    """Verify start() checks hash verification and raises FileNotFoundError if model weights missing."""
    fake_exe = tmp_path / "llama-server.exe"
    fake_exe.write_text("binary", encoding="utf-8")
    settings = Settings(
        llama_server_path=str(fake_exe),
        runtime_mode="custom",
        model_repo="PaddlePaddle/PaddleOCR-VL-1.6-GGUF",
        local_endpoint="http://127.0.0.1:8080/v1",
    )
    mgr = ServerManager(settings=settings)

    with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.OFFLINE, "Offline")), \
         patch("core.server_manager.get_local_model_paths") as mock_get_paths:
        mock_get_paths.return_value = None
        with pytest.raises(FileNotFoundError, match="Model weights for 'PaddlePaddle/PaddleOCR-VL-1.6-GGUF' not found. Download the model before starting the server."):
            mgr.start()
        mock_get_paths.assert_called_once_with("PaddlePaddle/PaddleOCR-VL-1.6-GGUF", verify_hash=True)



def test_server_manager_start_vram_warning_cold_start(tmp_path, caplog):
    """Verify start() spawns async worker and warns when cold-start detection completes."""
    from core.hardware import HardwareProfile

    fake_exe = tmp_path / "llama-server.exe"
    fake_exe.write_text("binary", encoding="utf-8")

    settings = Settings(
        llama_server_path=str(fake_exe),
        runtime_mode="custom",
        local_endpoint="http://127.0.0.1:8080/v1",
    )
    mgr = ServerManager(settings=settings)

    mock_proc = MagicMock()
    mock_proc.poll.return_value = None
    mock_proc.stdout = iter([])

    low_vram_profile = HardwareProfile(
        gpu_name="NVIDIA GeForce GTX 1050",
        vram_mb=2048,
        cuda_available=True,
    )

    def fake_get_hardware(force_refresh=False, blocking=True):
        if not blocking:
            return None
        return low_vram_profile

    with caplog.at_level(logging.WARNING):
        try:
            with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.OFFLINE, "Offline")), \
                 patch("core.server_manager.get_cached_hardware_profile", side_effect=fake_get_hardware) as mock_hw, \
                 patch("subprocess.Popen", return_value=mock_proc):
                mgr.start()
                assert mgr._vram_check_thread is not None
                mgr._vram_check_thread.join(timeout=2.0)
                assert mock_hw.call_count >= 1
                assert "Detected 2048 MB VRAM on 'NVIDIA GeForce GTX 1050'" in caplog.text
                assert "below recommended ~3.0 GB for PaddleOCR-VL-1.6" in caplog.text
        finally:
            mgr.shutdown()


def test_shutdown_vram_check_thread_bounded_timeout() -> None:
    """Verify shutdown(timeout=None) bounds _vram_check_thread.join timeout to 2.0s."""
    settings = Settings(
        llama_server_path="dummy_server.exe",
        runtime_mode="custom",
        local_endpoint="http://127.0.0.1:8080/v1",
    )
    mgr = ServerManager(settings=settings)
    try:
        mock_thread = MagicMock()
        mock_thread.is_alive.return_value = True
        mgr._vram_check_thread = mock_thread

        mgr.shutdown(timeout=None)

        mock_thread.join.assert_called_once_with(timeout=2.0)
    finally:
        atexit.unregister(mgr._atexit_hook)


def test_server_manager_launch_args_never_verbose(tmp_path):
    """Verify neither -hf nor local -m launch paths pass verbose flags."""
    fake_exe = tmp_path / "llama-server.exe"
    fake_exe.write_text("binary", encoding="utf-8")
    fake_model = tmp_path / "model.gguf"
    fake_model.write_text("weights", encoding="utf-8")

    forbidden_flags = {"--verbose", "-v", "--log-verbose", "-lv"}

    mock_proc = MagicMock()
    mock_proc.poll.return_value = None
    mock_proc.stdout = iter([])

    # 1. Test pinned repo launch path with local model weights
    settings_repo = Settings(
        llama_server_path=str(fake_exe),
        runtime_mode="custom",
        model_repo="test-org/model-gguf",
        local_endpoint="http://127.0.0.1:8080/v1",
    )
    mgr_repo = ServerManager(settings=settings_repo)
    try:
        with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.OFFLINE, "Offline")), \
             patch("core.server_manager.get_local_model_paths", return_value=(fake_model, fake_model)), \
             patch("subprocess.Popen", return_value=mock_proc) as mock_popen:
            mgr_repo.start()
            cmd_args = mock_popen.call_args[0][0]
            assert "-m" in cmd_args
            assert "--mmproj" in cmd_args
            assert not any(flag in cmd_args for flag in forbidden_flags)
    finally:
        mgr_repo.shutdown()

    # 2. Test local -m model launch path
    settings_m = Settings(
        llama_server_path=str(fake_exe),
        runtime_mode="custom",
        model_repo=str(fake_model),
        local_endpoint="http://127.0.0.1:8080/v1",
    )
    mgr_m = ServerManager(settings=settings_m)
    try:
        with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.OFFLINE, "Offline")), \
             patch("subprocess.Popen", return_value=mock_proc) as mock_popen:
            mgr_m.start()
            cmd_args = mock_popen.call_args[0][0]
            assert "-m" in cmd_args
            assert not any(flag in cmd_args for flag in forbidden_flags)
    finally:
        mgr_m.shutdown()


def test_server_manager_concurrent_double_start_raises(tmp_path):
    """Verify that concurrent start() calls from multiple threads raise on the second caller."""
    fake_exe = tmp_path / "llama-server.exe"
    fake_exe.write_text("binary", encoding="utf-8")

    settings = Settings(
        llama_server_path=str(fake_exe),
        runtime_mode="custom",
        model_repo="test/model",
        local_endpoint="http://127.0.0.1:8080/v1",
    )
    mgr = ServerManager(settings=settings)

    mock_proc = MagicMock()
    mock_proc.poll.return_value = None
    mock_proc.stdout = iter([])

    barrier = threading.Barrier(2)
    errors: list[Exception] = []
    successes: list[bool] = []

    def _worker():
        barrier.wait()
        try:
            mgr.start()
            successes.append(True)
        except Exception as exc:
            errors.append(exc)

    def _slow_popen(*args, **kwargs):
        time.sleep(0.05)
        return mock_proc

    try:
        with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.OFFLINE, "Offline")), \
             patch("subprocess.Popen", side_effect=_slow_popen), \
             patch("core.server_manager._create_kill_on_close_job", return_value=None):
            t1 = threading.Thread(target=_worker, name="StartWorker1")
            t2 = threading.Thread(target=_worker, name="StartWorker2")
            t1.start()
            t2.start()
            t1.join(timeout=5.0)
            t2.join(timeout=5.0)

            assert len(successes) == 1
            assert len(errors) == 1
            assert isinstance(errors[0], RuntimeError)
            assert "A managed server process is already running." in str(errors[0])
    finally:
        mgr.shutdown()


def test_server_manager_start_while_starting_raises(tmp_path):
    """Verify start() raises RuntimeError when server is in STARTING state with an active process."""
    fake_exe = tmp_path / "llama-server.exe"
    fake_exe.write_text("binary", encoding="utf-8")

    settings = Settings(
        llama_server_path=str(fake_exe),
        runtime_mode="custom",
        model_repo="test/model",
        local_endpoint="http://127.0.0.1:8080/v1",
    )
    mgr = ServerManager(settings=settings)

    mock_proc = MagicMock()
    mock_proc.poll.return_value = None
    mock_proc.stdout = iter([])

    mgr._process = mock_proc
    mgr._status = ServerStatus.STARTING
    mgr._ownership = ServerOwnership.MANAGED

    try:
        with pytest.raises(RuntimeError, match="A managed server process is already running"):
            mgr.start()
    finally:
        mgr.shutdown()


def test_server_manager_stop_while_starting_terminates(tmp_path, monkeypatch):
    """Verify stop() terminates active process when server is in STARTING state."""
    monkeypatch.setattr(sys, "platform", "win32")
    fake_exe = tmp_path / "llama-server.exe"
    fake_exe.write_text("binary", encoding="utf-8")

    settings = Settings(
        llama_server_path=str(fake_exe),
        runtime_mode="custom",
        model_repo="test/model",
        local_endpoint="http://127.0.0.1:8080/v1",
    )
    mgr = ServerManager(settings=settings)

    mock_proc = MagicMock()
    mock_proc.poll.return_value = None
    mock_proc.stdout = iter([])

    mgr._process = mock_proc
    mgr._status = ServerStatus.STARTING
    mgr._ownership = ServerOwnership.MANAGED

    try:
        mgr.stop()
        assert mock_proc.terminate.called
        assert mgr.status == ServerStatus.OFFLINE
        assert mgr.ownership == ServerOwnership.NONE
    finally:
        mgr.shutdown()


def test_server_manager_start_port_in_use_preflight_fails(tmp_path):
    """Verify start() fails pre-flight check when port is already occupied by another process."""
    fake_exe = tmp_path / "llama-server.exe"
    fake_exe.write_text("binary", encoding="utf-8")

    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as blocker_sock:
        blocker_sock.bind(("127.0.0.1", 0))
        blocker_sock.listen(1)
        port = blocker_sock.getsockname()[1]

        settings = Settings(
            llama_server_path=str(fake_exe),
            runtime_mode="custom",
            model_repo="test/model",
            local_endpoint=f"http://127.0.0.1:{port}/v1",
        )
        mgr = ServerManager(settings=settings)

        try:
            with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.OFFLINE, "No server")):
                with pytest.raises(RuntimeError, match=f"Port {port} is already in use"):
                    mgr.start()

            assert mgr.status == ServerStatus.ERROR
            assert mgr.ownership == ServerOwnership.NONE
            assert f"Port {port} is already in use" in mgr._last_message
        finally:
            mgr.shutdown()



def test_job_object_win32_failure_branches(monkeypatch, caplog):
    """Verify core.job_object uses WinDLL(use_last_error=True), get_last_error(), and _close_job_handle."""
    import core.job_object as jo

    if sys.platform == "win32":
        import ctypes
        from ctypes import wintypes

        mock_k32 = MagicMock()
        windll_calls = []

        def fake_windll(name, use_last_error=False):
            windll_calls.append((name, use_last_error))
            return mock_k32

        monkeypatch.setattr(ctypes, "WinDLL", fake_windll)

        # 1. CreateJobObjectW returns 0/NULL
        mock_k32.CreateJobObjectW.return_value = 0
        assert jo._create_kill_on_close_job() is None
        assert ("kernel32", True) in windll_calls

        # 2. SetInformationJobObject returns False with 64-bit handle -> closes via _close_job_handle
        closed = []
        handle_64 = 0x1_0000_0001
        mock_k32.CreateJobObjectW.return_value = handle_64
        mock_k32.SetInformationJobObject.return_value = False
        mock_k32.CloseHandle.side_effect = lambda h: closed.append(h) or True
        assert jo._create_kill_on_close_job() is None
        assert handle_64 in closed
        assert mock_k32.CloseHandle.argtypes == [wintypes.HANDLE]

        # 3. CreateJobObjectW raises unexpected exception
        mock_k32.CreateJobObjectW.side_effect = OSError("Access denied")
        assert jo._create_kill_on_close_job() is None
        mock_k32.CreateJobObjectW.side_effect = None

        # 4. AssignProcessToJobObject returns False -> reads ctypes.get_last_error()
        mock_k32.AssignProcessToJobObject.return_value = False
        monkeypatch.setattr(ctypes, "get_last_error", lambda: 5)
        with caplog.at_level(logging.WARNING):
            assert jo._assign_process_to_job(1234, 5678) is False
        assert any("Win32 error 5" in r.message for r in caplog.records)

        # 5. AssignProcessToJobObject raises unexpected exception
        mock_k32.AssignProcessToJobObject.side_effect = OSError("Access violation")
        assert jo._assign_process_to_job(1234, 5678) is False

        # 6. CloseHandle returns False -> logs debug without raising; raising also does not raise
        mock_k32.CloseHandle.side_effect = None
        mock_k32.CloseHandle.return_value = False
        caplog.clear()
        with caplog.at_level(logging.DEBUG):
            jo._close_job_handle(1234)
        assert any("CloseHandle" in r.message for r in caplog.records)

        mock_k32.CloseHandle.side_effect = OSError("Boom")
        jo._close_job_handle(1234)  # Must not raise


def test_job_object_non_win32_stubs(monkeypatch):
    """Verify core.job_object non-win32 fallback stubs."""
    from pathlib import Path
    import types
    mod_code = Path("core/job_object.py").read_text(encoding="utf-8")
    fake_mod = types.ModuleType("core.job_object_linux")
    fake_mod.__file__ = "core/job_object.py"
    with monkeypatch.context() as m:
        m.setattr(sys, "platform", "linux")
        exec(compile(mod_code, "core/job_object.py", "exec"), fake_mod.__dict__)
    assert fake_mod._create_kill_on_close_job() is None
    assert fake_mod._assign_process_to_job(123, 456) is False
    fake_mod._close_job_handle(123)


def test_start_cleans_dead_process_and_job_handle_on_external_adoption():
    """Verify start() clears dead _process, closes stale _job_handle, and clears _log_buffer on external adoption."""
    mgr = ServerManager()
    dead_proc = MagicMock()
    dead_proc.poll.return_value = 1
    mgr._process = dead_proc
    mgr._job_handle = 777
    mgr._ownership = ServerOwnership.MANAGED
    mgr._log_buffer.append("stale managed log")

    mock_resp = MagicMock()
    mock_resp.status_code = 200
    mock_resp.json.return_value = {"data": [{"id": "PaddleOCR-VL-1.6-GGUF"}]}

    closed_handles = []
    with (
        patch.object(sys, "platform", "win32"),
        patch("core.server_manager._close_job_handle", side_effect=closed_handles.append),
        patch("core.server_manager.probe_server_health", return_value=(ServerStatus.READY, "healthy")),
        patch.object(mgr._session, "get", return_value=mock_resp),
    ):
        mgr.start()
        assert closed_handles == [777]
        assert mgr._process is None
        assert mgr._job_handle is None
        assert mgr.ownership == ServerOwnership.EXTERNAL
        assert len(mgr._log_buffer) == 0

        info = mgr.poll_status()
        assert info.ownership == ServerOwnership.EXTERNAL
    mgr.shutdown()


def test_start_cleans_dead_process_and_job_handle_on_managed_restart(tmp_path):
    """Verify start() closes stale _job_handle from dead managed process before launching a new one."""
    fake_exe = tmp_path / "llama-server.exe"
    fake_exe.write_bytes(b"MZ")
    mgr = ServerManager(settings=Settings(runtime_mode="custom", llama_server_path=str(fake_exe)))
    dead_proc = MagicMock()
    dead_proc.poll.return_value = 1
    mgr._process = dead_proc
    mgr._job_handle = 888
    mgr._ownership = ServerOwnership.MANAGED

    new_proc = MagicMock()
    new_proc.poll.return_value = None
    new_proc.pid = 4321
    new_proc._handle = 1234
    new_proc.stdout = None

    closed_handles = []
    try:
        with (
            patch.object(sys, "platform", "win32"),
            patch("core.server_manager._close_job_handle", side_effect=closed_handles.append),
            patch("core.server_manager._create_kill_on_close_job", return_value=999),
            patch("core.server_manager._assign_process_to_job", return_value=True),
            patch("core.server_manager.probe_server_health", return_value=(ServerStatus.OFFLINE, "offline")),
            patch("subprocess.Popen", return_value=new_proc),
        ):
            mgr.start()
        assert 888 in closed_handles
        assert mgr._job_handle == 999
        assert mgr.get_status_info().pid == 4321
    finally:
        with mgr._lock:
            mgr._process = None
            mgr._job_handle = None
        mgr.shutdown()


def test_start_closes_job_handle_when_assign_process_fails(tmp_path):
    """Verify start() closes and clears job_handle if _assign_process_to_job returns False."""
    fake_exe = tmp_path / "llama-server.exe"
    fake_exe.write_bytes(b"MZ")
    mgr = ServerManager(settings=Settings(runtime_mode="custom", llama_server_path=str(fake_exe)))

    new_proc = MagicMock()
    new_proc.poll.return_value = None
    new_proc.pid = 2468
    new_proc._handle = 1234
    new_proc.stdout = None

    closed_handles = []
    try:
        with (
            patch.object(sys, "platform", "win32"),
            patch("core.server_manager._close_job_handle", side_effect=closed_handles.append),
            patch("core.server_manager._create_kill_on_close_job", return_value=555),
            patch("core.server_manager._assign_process_to_job", return_value=False),
            patch("core.server_manager.probe_server_health", return_value=(ServerStatus.OFFLINE, "offline")),
            patch("subprocess.Popen", return_value=new_proc),
        ):
            mgr.start()
        assert closed_handles == [555]
        assert mgr._job_handle is None
    finally:
        with mgr._lock:
            mgr._process = None
            mgr._job_handle = None
        mgr.shutdown()


def test_poll_status_clears_log_buffer_on_external_transition():
    """Verify poll_status() clears stale _log_buffer when transitioning into ServerOwnership.EXTERNAL."""
    mgr = ServerManager()
    mgr._log_buffer.append("stale previous log")
    mgr._ownership = ServerOwnership.NONE
    try:
        with patch("core.server_manager.probe_server_health", return_value=(ServerStatus.READY, "healthy")):
            info = mgr.poll_status()
        assert info.ownership == ServerOwnership.EXTERNAL
        assert info.recent_logs == []
        assert len(mgr._log_buffer) == 0
    finally:
        mgr.shutdown()
