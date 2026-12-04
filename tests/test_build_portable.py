"""Unit tests for portable packaging and frozen DOCX verification scripts."""

from __future__ import annotations

import http.server
import json
import os
from pathlib import Path
import threading
import urllib.request

import pytest

from core.model_manager import PINNED_MODEL_REPO
import scripts.build_portable as build_portable
import scripts.verify_frozen_docx as verify_frozen_docx


def test_clean_build_directories_removes_build_and_aksarasight_dist(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """clean_build_directories() removes build/ and dist/AksaraSight/ while preserving other dist files."""
    monkeypatch.setattr(build_portable, "REPO_ROOT", tmp_path)

    build_dir = tmp_path / "build"
    build_dir.mkdir()
    (build_dir / "temp.o").write_text("obj", encoding="utf-8")

    dist_app = tmp_path / "dist" / "AksaraSight"
    dist_app.mkdir(parents=True)
    (dist_app / "app.bin").write_text("bin", encoding="utf-8")

    sibling_archive = tmp_path / "dist" / "existing.zip"
    sibling_archive.write_text("keep", encoding="utf-8")

    build_portable.clean_build_directories()

    assert not build_dir.exists()
    assert not dist_app.exists()
    assert sibling_archive.is_file()


def test_clean_build_directories_fails_loud_on_oserror(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """clean_build_directories() must raise OSError instead of swallowing removal failures."""
    monkeypatch.setattr(build_portable, "REPO_ROOT", tmp_path)

    build_dir = tmp_path / "build"
    build_dir.mkdir()
    locked_file = build_dir / "locked.txt"
    locked_file.write_text("locked", encoding="utf-8")

    real_unlink = os.unlink

    def failing_unlink(path: os.PathLike[str] | str, *args: object, **kwargs: object) -> None:
        if Path(path).name == locked_file.name:
            raise PermissionError("Simulated locked build artifact")
        real_unlink(path, *args, **kwargs)

    monkeypatch.setattr(os, "unlink", failing_unlink)

    with pytest.raises(PermissionError, match="Simulated locked build artifact"):
        build_portable.clean_build_directories()


def test_verify_frozen_docx_mock_model_id_matches_pinned_repo() -> None:
    """MockOCRHandler /v1/models must advertise PINNED_MODEL_REPO."""
    server = http.server.HTTPServer(("127.0.0.1", 0), verify_frozen_docx.MockOCRHandler)
    port = server.server_address[1]
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/v1/models", timeout=5.0) as resp:
            assert resp.status == 200
            payload = json.loads(resp.read().decode("utf-8"))
        model_ids = [entry["id"] for entry in payload["data"]]
        assert model_ids == [PINNED_MODEL_REPO]
        assert model_ids == ["PaddlePaddle/PaddleOCR-VL-1.6-GGUF"]
    finally:
        server.shutdown()
        server.server_close()
