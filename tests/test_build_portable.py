"""Unit tests for portable packaging and frozen DOCX verification scripts."""

from __future__ import annotations

import ast
import http.server
import json
import os
from pathlib import Path
import subprocess
import sys
import threading
import urllib.request

import pytest

from core.model_manager import PINNED_MODEL_REPO
import scripts.build_portable as build_portable
import scripts.verify_frozen_build as verify_frozen_build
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

    with pytest.raises(PermissionError):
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


def test_build_portable_spec_includes_core_layout_and_omits_onnxruntime_numpy_collect_all() -> None:
    """build_portable.spec must include core.layout in all_hiddenimports without collect_all for onnxruntime/numpy."""
    spec_path = Path(__file__).resolve().parent.parent / "build_portable.spec"
    tree = ast.parse(spec_path.read_text(encoding="utf-8"), filename=str(spec_path))

    hidden_imports: list[str] = []
    collect_all_pkgs: list[str] = []

    for node in ast.walk(tree):
        if isinstance(node, ast.Assign):
            for target in node.targets:
                if isinstance(target, ast.Name) and target.id == "all_hiddenimports":
                    if isinstance(node.value, ast.List):
                        hidden_imports = [
                            elt.value
                            for elt in node.value.elts
                            if isinstance(elt, ast.Constant) and isinstance(elt.value, str)
                        ]
        elif isinstance(node, ast.For) and isinstance(node.iter, ast.List):
            for body_node in node.body:
                for sub in ast.walk(body_node):
                    if isinstance(sub, ast.Call) and isinstance(sub.func, ast.Name) and sub.func.id == "collect_all":
                        collect_all_pkgs.extend(
                            elt.value
                            for elt in node.iter.elts
                            if isinstance(elt, ast.Constant) and isinstance(elt.value, str)
                        )
        elif isinstance(node, ast.Call) and isinstance(node.func, ast.Name) and node.func.id == "collect_all":
            for arg in node.args:
                if isinstance(arg, ast.Constant) and isinstance(arg.value, str):
                    collect_all_pkgs.append(arg.value)

    assert "core.layout" in hidden_imports
    assert "onnxruntime" not in collect_all_pkgs
    assert "numpy" not in collect_all_pkgs


def _setup_mock_bundle(
    tmp_path: Path,
    platform_name: str,
    *,
    include_ort_providers: bool = True,
    include_ort_pybind: bool = True,
    include_license: bool = True,
    include_notices: bool = True,
) -> Path:
    dist_dir = tmp_path / "dist" / "AksaraSight"
    dist_dir.mkdir(parents=True, exist_ok=True)

    if include_license:
        (dist_dir / "LICENSE").write_text("Apache-2.0 mock license", encoding="utf-8")
    if include_notices:
        (dist_dir / "THIRD_PARTY_NOTICES.txt").write_text("Third-party notices mock", encoding="utf-8")

    if platform_name == "win32":
        (dist_dir / "AksaraSight.exe").write_bytes(b"MZ mock gui")
        (dist_dir / "AksaraSight-CLI.exe").write_bytes(b"MZ mock cli")
    else:
        gui_bin = dist_dir / "AksaraSight"
        cli_bin = dist_dir / "AksaraSight-CLI"
        gui_bin.write_bytes(b"\x7fELF mock gui")
        cli_bin.write_bytes(b"\x7fELF mock cli")
        if os.name == "posix":
            gui_bin.chmod(0o755)
            cli_bin.chmod(0o755)

    internal_dir = dist_dir / "_internal"
    internal_dir.mkdir(parents=True, exist_ok=True)
    if platform_name == "win32":
        (internal_dir / "pdfium.dll").write_bytes(b"mock pdfium")
    else:
        (internal_dir / "libpdfium.so").write_bytes(b"mock pdfium")

    web_assets = internal_dir / "web" / "static" / "assets"
    web_assets.mkdir(parents=True, exist_ok=True)
    (internal_dir / "web" / "static" / "index.html").write_text("<!DOCTYPE html>", encoding="utf-8")
    (web_assets / "index.css").write_text("body {}", encoding="utf-8")
    (web_assets / "index.js").write_text("console.log()", encoding="utf-8")

    templates_dir = internal_dir / "templates"
    templates_dir.mkdir(parents=True, exist_ok=True)
    (templates_dir / "default.docx").write_bytes(b"mock docx")

    ort_capi = internal_dir / "onnxruntime" / "capi"
    ort_capi.mkdir(parents=True, exist_ok=True)
    if include_ort_providers:
        prov_name = (
            "onnxruntime_providers_shared.dll"
            if platform_name == "win32"
            else "libonnxruntime_providers_shared.so"
        )
        (ort_capi / prov_name).write_bytes(b"mock ort providers")
    if include_ort_pybind:
        pybind_name = (
            "onnxruntime_pybind11_state.cp312-win_amd64.pyd"
            if platform_name == "win32"
            else "onnxruntime_pybind11_state.cpython-312-x86_64-linux-gnu.so"
        )
        (ort_capi / pybind_name).write_bytes(b"mock ort pybind")

    return dist_dir


@pytest.mark.parametrize("platform_name", ["win32", "linux"])
def test_verify_bundle_integrity_onnxruntime_capi_artifacts(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    platform_name: str,
) -> None:
    """verify_bundle_integrity() passes with onnxruntime capi libs and exits 1 if either is missing."""
    monkeypatch.setattr(sys, "platform", platform_name)
    monkeypatch.setattr(build_portable, "REPO_ROOT", tmp_path)

    dist_dir = _setup_mock_bundle(tmp_path, platform_name)
    assert build_portable.verify_bundle_integrity() == dist_dir

    missing_prov_root = tmp_path / "missing_prov"
    monkeypatch.setattr(build_portable, "REPO_ROOT", missing_prov_root)
    _setup_mock_bundle(missing_prov_root, platform_name, include_ort_providers=False)
    with pytest.raises(SystemExit) as exc_prov:
        build_portable.verify_bundle_integrity()
    assert exc_prov.value.code == 1

    missing_pybind_root = tmp_path / "missing_pybind"
    monkeypatch.setattr(build_portable, "REPO_ROOT", missing_pybind_root)
    _setup_mock_bundle(missing_pybind_root, platform_name, include_ort_pybind=False)
    with pytest.raises(SystemExit) as exc_pybind:
        build_portable.verify_bundle_integrity()
    assert exc_pybind.value.code == 1


def test_verify_frozen_build_cli_layout_engine_runtime(monkeypatch: pytest.MonkeyPatch) -> None:
    """test_cli_layout_engine_runtime() validates --doctor Layout Engine output and tolerates exit code 1."""
    assert hasattr(verify_frozen_build, "test_cli_layout_engine_runtime")
    recorded_cmds: list[list[str]] = []

    def make_runner(returncode: int, stdout: str, stderr: str = ""):
        def _run(cmd: list[str], **kwargs: object) -> subprocess.CompletedProcess[str]:
            recorded_cmds.append(cmd)
            return subprocess.CompletedProcess(args=cmd, returncode=returncode, stdout=stdout, stderr=stderr)
        return _run

    # Clean environment without models/runtime: --doctor exits 1, but Layout Engine reports CPUExecutionProvider
    monkeypatch.setattr(
        verify_frozen_build.subprocess,
        "run",
        make_runner(
            1,
            "6. Layout Engine\n   [WARN] Layout Engine:       MODEL NOT CACHED (onnxruntime 1.24.4 (CPUExecutionProvider); auto fallback to single-stage)\n",
        ),
    )
    assert verify_frozen_build.test_cli_layout_engine_runtime() is True
    assert recorded_cmds[-1] == [str(verify_frozen_build.CLI_EXE), "--doctor"]

    # Fully healthy environment: exit code 0
    monkeypatch.setattr(
        verify_frozen_build.subprocess,
        "run",
        make_runner(
            0,
            "6. Layout Engine\n   [PASS] Layout Engine:       READY (onnxruntime 1.24.4 (CPUExecutionProvider), model.onnx)\n",
        ),
    )
    assert verify_frozen_build.test_cli_layout_engine_runtime() is True

    # Missing CPUExecutionProvider (e.g. onnxruntime DLL load failure) -> False
    monkeypatch.setattr(
        verify_frozen_build.subprocess,
        "run",
        make_runner(
            1,
            "6. Layout Engine\n   [WARN] Layout Engine:       onnxruntime unavailable: DLL load failed\n",
        ),
    )
    assert verify_frozen_build.test_cli_layout_engine_runtime() is False

    # Missing section header -> False
    monkeypatch.setattr(
        verify_frozen_build.subprocess,
        "run",
        make_runner(1, "No layout section (CPUExecutionProvider)\n"),
    )
    assert verify_frozen_build.test_cli_layout_engine_runtime() is False

    # Unexpected crash exit code -> False
    monkeypatch.setattr(
        verify_frozen_build.subprocess,
        "run",
        make_runner(2, "6. Layout Engine\n(CPUExecutionProvider)\n"),
    )
    assert verify_frozen_build.test_cli_layout_engine_runtime() is False

    # Verify wired into verify_frozen_build.main()
    vfb_path = Path(verify_frozen_build.__file__)
    vfb_tree = ast.parse(vfb_path.read_text(encoding="utf-8"))
    main_names: list[str] = []
    for node in ast.walk(vfb_tree):
        if isinstance(node, ast.FunctionDef) and node.name == "main":
            for sub in ast.walk(node):
                if isinstance(sub, ast.Name):
                    main_names.append(sub.id)
    assert "test_cli_layout_engine_runtime" in main_names


def test_stage_compliance_files_happy_path(tmp_path: Path) -> None:
    """stage_compliance_files() copies non-empty LICENSE and THIRD_PARTY_NOTICES.txt into dist_dir."""
    project_root = tmp_path / "repo"
    project_root.mkdir()
    (project_root / "LICENSE").write_text("Apache License 2.0", encoding="utf-8")
    (project_root / "THIRD_PARTY_NOTICES.txt").write_text("Notices content", encoding="utf-8")

    dist_dir = tmp_path / "dist" / "AksaraSight"
    dist_dir.mkdir(parents=True)

    build_portable.stage_compliance_files(dist_dir, project_root=project_root)

    assert (dist_dir / "LICENSE").read_text(encoding="utf-8") == "Apache License 2.0"
    assert (dist_dir / "THIRD_PARTY_NOTICES.txt").read_text(encoding="utf-8") == "Notices content"


@pytest.mark.parametrize("missing_name", ["LICENSE", "THIRD_PARTY_NOTICES.txt"])
def test_stage_compliance_files_fails_when_source_missing(
    tmp_path: Path, missing_name: str
) -> None:
    """stage_compliance_files() exits 1 when a required compliance source file is missing."""
    project_root = tmp_path / "repo"
    project_root.mkdir()
    for name in ("LICENSE", "THIRD_PARTY_NOTICES.txt"):
        if name != missing_name:
            (project_root / name).write_text("valid content", encoding="utf-8")

    dist_dir = tmp_path / "dist" / "AksaraSight"
    dist_dir.mkdir(parents=True)

    with pytest.raises(SystemExit) as exc_info:
        build_portable.stage_compliance_files(dist_dir, project_root=project_root)
    assert exc_info.value.code == 1


@pytest.mark.parametrize("empty_name", ["LICENSE", "THIRD_PARTY_NOTICES.txt"])
def test_stage_compliance_files_fails_when_source_empty(
    tmp_path: Path, empty_name: str
) -> None:
    """stage_compliance_files() exits 1 when a required compliance source file is empty."""
    project_root = tmp_path / "repo"
    project_root.mkdir()
    for name in ("LICENSE", "THIRD_PARTY_NOTICES.txt"):
        content = "" if name == empty_name else "valid content"
        (project_root / name).write_text(content, encoding="utf-8")

    dist_dir = tmp_path / "dist" / "AksaraSight"
    dist_dir.mkdir(parents=True)

    with pytest.raises(SystemExit) as exc_info:
        build_portable.stage_compliance_files(dist_dir, project_root=project_root)
    assert exc_info.value.code == 1


@pytest.mark.parametrize("platform_name", ["win32", "linux"])
@pytest.mark.parametrize("target_file", ["LICENSE", "THIRD_PARTY_NOTICES.txt"])
@pytest.mark.parametrize("mode", ["missing", "empty"])
def test_verify_bundle_integrity_compliance_files(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    platform_name: str,
    target_file: str,
    mode: str,
) -> None:
    """verify_bundle_integrity() exits 1 when LICENSE or THIRD_PARTY_NOTICES.txt is missing or empty."""
    monkeypatch.setattr(sys, "platform", platform_name)
    monkeypatch.setattr(build_portable, "REPO_ROOT", tmp_path)

    dist_dir = _setup_mock_bundle(
        tmp_path,
        platform_name,
        include_license=not (target_file == "LICENSE" and mode == "missing"),
        include_notices=not (target_file == "THIRD_PARTY_NOTICES.txt" and mode == "missing"),
    )
    if mode == "empty":
        (dist_dir / target_file).write_text("", encoding="utf-8")

    with pytest.raises(SystemExit) as exc_info:
        build_portable.verify_bundle_integrity()
    assert exc_info.value.code == 1


def test_build_portable_main_stages_before_verify(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """build_portable.main() calls stage_compliance_files() after run_pyinstaller() and before verify_bundle_integrity()."""
    call_order: list[str] = []
    dist_dir = tmp_path / "dist" / "AksaraSight"
    archive = tmp_path / "dist" / "AksaraSight-test.zip"

    monkeypatch.setattr(build_portable, "REPO_ROOT", tmp_path)
    monkeypatch.setattr(build_portable, "check_environment", lambda: call_order.append("check"))
    monkeypatch.setattr(build_portable, "clean_build_directories", lambda: call_order.append("clean"))
    monkeypatch.setattr(build_portable, "run_pyinstaller", lambda: call_order.append("pyinstaller"))
    monkeypatch.setattr(
        build_portable,
        "stage_compliance_files",
        lambda d: call_order.append(f"stage:{Path(d).name}"),
    )
    monkeypatch.setattr(
        build_portable,
        "verify_bundle_integrity",
        lambda d=None: call_order.append("verify") or dist_dir,
    )
    monkeypatch.setattr(
        build_portable,
        "package_distribution_archive",
        lambda d: call_order.append("package") or archive,
    )

    build_portable.main()

    assert call_order == ["check", "clean", "pyinstaller", "stage:AksaraSight", "verify", "package"]


def test_verify_frozen_build_preflight_compliance_files(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """verify_frozen_build preflight compliance check passes when non-empty and fails when missing/empty."""
    dist_dir = tmp_path / "dist" / "AksaraSight"
    dist_dir.mkdir(parents=True)
    gui_exe = dist_dir / verify_frozen_build._resolve_exe_name("AksaraSight")
    cli_exe = dist_dir / verify_frozen_build._resolve_exe_name("AksaraSight-CLI")
    gui_exe.write_bytes(b"mock gui")
    cli_exe.write_bytes(b"mock cli")

    monkeypatch.setattr(verify_frozen_build, "DIST_DIR", dist_dir)
    monkeypatch.setattr(verify_frozen_build, "GUI_EXE", gui_exe)
    monkeypatch.setattr(verify_frozen_build, "CLI_EXE", cli_exe)

    # Missing both -> False and main() exits 1
    assert verify_frozen_build.verify_compliance_files(dist_dir) is False
    with pytest.raises(SystemExit) as exc_missing:
        verify_frozen_build.main()
    assert exc_missing.value.code == 1

    # Present but one empty -> False and main() exits 1
    (dist_dir / "LICENSE").write_text("Apache-2.0", encoding="utf-8")
    (dist_dir / "THIRD_PARTY_NOTICES.txt").write_text("", encoding="utf-8")
    assert verify_frozen_build.verify_compliance_files(dist_dir) is False
    with pytest.raises(SystemExit) as exc_empty:
        verify_frozen_build.main()
    assert exc_empty.value.code == 1

    # Both non-empty -> True
    (dist_dir / "THIRD_PARTY_NOTICES.txt").write_text("Notices", encoding="utf-8")
    assert verify_frozen_build.verify_compliance_files(dist_dir) is True

