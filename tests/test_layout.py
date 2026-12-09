"""Unit tests for core.layout (PP-DocLayoutV3 ONNX detection, NMS, cropping, stitching)."""

import ast
import dataclasses
import os
from pathlib import Path
import sys
import threading
import types
from typing import Any, Dict, List
from unittest.mock import MagicMock

import numpy as np
from PIL import Image, ImageDraw
import pytest

from core.models import JobStatus


def _install_fake_ort(
    monkeypatch: pytest.MonkeyPatch,
    *,
    session_factory: Any = None,
    providers: List[str] | None = None,
) -> MagicMock:
    """Install a lightweight fake onnxruntime module in sys.modules."""
    fake_ort = types.ModuleType("onnxruntime")
    fake_ort.__version__ = "1.32.0"
    avail = ["CPUExecutionProvider"] if providers is None else providers
    fake_ort.get_available_providers = lambda: list(avail)

    created_options: List[Any] = []

    class FakeSessionOptions:
        def __init__(self) -> None:
            self.intra_op_num_threads = 0
            self.inter_op_num_threads = 0
            created_options.append(self)

    fake_ort.SessionOptions = FakeSessionOptions
    if session_factory is None:
        mock_sess = MagicMock()
        mock_sess.run.return_value = [np.zeros((0, 7), dtype=np.float32), np.array([0], dtype=np.int32)]
        session_cls = MagicMock(return_value=mock_sess)
    else:
        session_cls = session_factory

    fake_ort.InferenceSession = session_cls
    fake_ort._created_options = created_options  # type: ignore[attr-defined]
    monkeypatch.setitem(sys.modules, "onnxruntime", fake_ort)
    return session_cls


def test_layout_module_has_zero_client_or_engine_imports() -> None:
    """core/layout.py must remain acyclic with zero imports from core.client or core.engine."""
    layout_path = Path(__file__).resolve().parent.parent / "core" / "layout.py"
    tree = ast.parse(layout_path.read_text(encoding="utf-8"))
    imported_modules: List[str] = []
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            imported_modules.extend(alias.name for alias in node.names)
        elif isinstance(node, ast.ImportFrom) and node.module:
            imported_modules.append(node.module)

    assert not any(
        mod == "core.client" or mod.startswith("core.client.")
        or mod == "core.engine" or mod.startswith("core.engine.")
        for mod in imported_modules
    )


def test_layout_constants_and_prompts_contract() -> None:
    """Verify exact 25-class PP-DocLayoutV3 labels, label sets, cap, and REGION_PROMPTS."""
    from core.layout import (
        FORMULA_LABELS,
        LAYOUT_LABELS,
        MAX_REGIONS_PER_PAGE,
        REGION_PROMPTS,
        SKIP_FULL_TEXT_LABELS,
        TABLE_LABELS,
    )

    expected_labels = (
        "abstract",
        "algorithm",
        "aside_text",
        "chart",
        "content",
        "display_formula",
        "doc_title",
        "figure_title",
        "footer",
        "footer_image",
        "footnote",
        "formula_number",
        "header",
        "header_image",
        "image",
        "inline_formula",
        "number",
        "paragraph_title",
        "reference",
        "reference_content",
        "seal",
        "table",
        "text",
        "vertical_text",
        "vision_footnote",
    )
    assert LAYOUT_LABELS == expected_labels
    assert len(LAYOUT_LABELS) == 25
    assert MAX_REGIONS_PER_PAGE == 40
    assert TABLE_LABELS == frozenset({"table"})
    assert FORMULA_LABELS == frozenset({"display_formula", "inline_formula"})
    assert SKIP_FULL_TEXT_LABELS == frozenset({"image"})

    assert REGION_PROMPTS["table"] == "Table Recognition:"
    assert REGION_PROMPTS["display_formula"] == "Formula Recognition:"
    assert REGION_PROMPTS["inline_formula"] == "Formula Recognition:"
    assert REGION_PROMPTS["chart"] == "Chart Recognition:"
    assert REGION_PROMPTS["seal"] == "Seal Recognition:"
    for text_like in ("text", "doc_title", "paragraph_title", "header", "footer", "abstract"):
        assert REGION_PROMPTS[text_like] == "OCR:"


def test_layout_box_frozen_and_region_result_defaults() -> None:
    """LayoutBox must be immutable and RegionResult holds expected fields."""
    from core.layout import LayoutBox, RegionResult

    box = LayoutBox(
        index=0,
        label="text",
        category="text",
        bbox=(10, 20, 100, 80),
        confidence=0.95,
        reading_order=0,
        prompt="OCR:",
    )
    with pytest.raises(dataclasses.FrozenInstanceError):
        box.label = "table"  # type: ignore[misc]

    res = RegionResult(box=box, markdown="Hello")
    assert res.box == box
    assert res.markdown == "Hello"
    assert res.status == JobStatus.SUCCESS
    assert res.truncated is False
    assert res.error is None
    assert res.raw_json is None


def test_layout_detector_lazy_thread_safe_session_init(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """InferenceSession initializes lazily once with CPUExecutionProvider and bounded threads."""
    from core.layout import LayoutDetector

    model_file = tmp_path / "inference.onnx"
    model_file.write_bytes(b"fake-onnx")

    mock_session = MagicMock()
    mock_session.run.return_value = [np.zeros((0, 7), dtype=np.float32), np.array([0], dtype=np.int32)]
    session_cls = _install_fake_ort(monkeypatch, session_factory=MagicMock(return_value=mock_session))

    detector = LayoutDetector(model_path=model_file)
    assert session_cls.call_count == 0  # Lazy until first detect()

    img = Image.new("RGB", (400, 600), "white")
    barrier = threading.Barrier(4)
    errors: List[Exception] = []

    def worker() -> None:
        try:
            barrier.wait(timeout=5.0)
            detector.detect(img)
        except Exception as exc:  # pragma: no cover
            errors.append(exc)

    threads = [threading.Thread(target=worker) for _ in range(4)]
    for t in threads:
        t.start()
    for t in threads:
        t.join(timeout=5.0)

    assert not errors
    assert session_cls.call_count == 1
    call_kwargs = session_cls.call_args.kwargs
    assert call_kwargs["providers"] == ["CPUExecutionProvider"]
    sess_opts = call_kwargs["sess_options"]
    assert sess_opts.intra_op_num_threads == min(4, os.cpu_count() or 1)
    assert sess_opts.inter_op_num_threads == 1

    detector.close()
    assert detector._session is None


def test_layout_detector_missing_ort_raises_unavailable(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Missing or broken onnxruntime raises LayoutUnavailableError."""
    from core.layout import LayoutDetector, LayoutUnavailableError

    model_file = tmp_path / "inference.onnx"
    model_file.write_bytes(b"fake-onnx")
    detector = LayoutDetector(model_path=model_file)

    # Case 1: ImportError when importing onnxruntime
    monkeypatch.setitem(sys.modules, "onnxruntime", None)  # type: ignore[arg-type]
    with pytest.raises(LayoutUnavailableError):
        detector.detect(Image.new("RGB", (200, 200), "white"))

    # Case 2: CPUExecutionProvider absent
    _install_fake_ort(monkeypatch, providers=["TensorrtExecutionProvider"])
    with pytest.raises(LayoutUnavailableError, match="CPUExecutionProvider"):
        detector.detect(Image.new("RGB", (200, 200), "white"))


def test_layout_detector_corrupt_model_raises_layout_model_corrupt(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Protobuf/session load error or missing file raises LayoutModelCorruptError."""
    from core.layout import LayoutDetector
    from core.model_manager import LayoutModelCorruptError

    model_file = tmp_path / "inference.onnx"
    model_file.write_bytes(b"corrupt-protobuf")

    _install_fake_ort(
        monkeypatch,
        session_factory=MagicMock(side_effect=RuntimeError("INVALID_PROTOBUF")),
    )
    detector = LayoutDetector(model_path=model_file)
    with pytest.raises(LayoutModelCorruptError):
        detector.detect(Image.new("RGB", (200, 200), "white"))

    missing_detector = LayoutDetector(model_path=tmp_path / "missing.onnx")
    with pytest.raises(LayoutModelCorruptError):
        missing_detector.detect(Image.new("RGB", (200, 200), "white"))


def test_layout_detector_preprocessing_tensors_and_reading_order(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Verify exact tensor shapes, [0..1] RGB normalization, col 6 sort, score > 0.3, and clamping."""
    from core.layout import LayoutDetector

    model_file = tmp_path / "inference.onnx"
    model_file.write_bytes(b"fake-onnx")

    captured: Dict[str, Any] = {}

    def fake_run(output_names: List[str], input_feed: Dict[str, Any]) -> List[np.ndarray]:
        captured["output_names"] = list(output_names)
        captured["input_feed"] = {k: np.array(v, copy=True) for k, v in input_feed.items()}
        # Columns: [cls_id, score, xmin, ymin, xmax, ymax, reading_order]
        # Class 22 = text, Class 21 = table, Class 17 = paragraph_title, Class 16 = number, Class 5 = display_formula
        boxes = np.array(
            [
                # Higher y (ymin=500) but reading_order=0 -> must come FIRST
                [22, 0.91, -10.0, 500.0, 300.0, 650.0, 0.0],
                # Lower y (ymin=50) but reading_order=3 -> must come FOURTH
                [21, 0.88, 50.0, 50.0, 1200.0, 250.0, 3.0],
                # reading_order=1 -> must come SECOND (non-overlapping with table)
                [5, 0.75, 400.0, 300.0, 700.0, 400.0, 1.0],
                # score == 0.47 (> 0.3 -> must be KEPT, reading_order=2)
                [17, 0.47, 50.0, 300.0, 350.0, 340.0, 2.0],
                # score == 0.29 (<= 0.3 -> must be dropped)
                [22, 0.29, 10.0, 10.0, 100.0, 100.0, 4.0],
                # Sliver width 5px (< 6px -> must be dropped)
                [22, 0.95, 100.0, 100.0, 105.0, 200.0, 5.0],
                # Sliver height 5px (< 6px -> must be dropped)
                [22, 0.95, 100.0, 100.0, 200.0, 105.0, 6.0],
                # Small 6x20px cell (>= 6px -> must be KEPT, reading_order=7)
                [16, 0.85, 800.0, 400.0, 806.0, 420.0, 7.0],
            ],
            dtype=np.float32,
        )
        return [boxes, np.array([len(boxes)], dtype=np.int32)]

    mock_session = MagicMock()
    mock_session.run.side_effect = fake_run
    _install_fake_ort(monkeypatch, session_factory=MagicMock(return_value=mock_session))

    # Non-RGB (RGBA) non-square image 1000x700
    img = Image.new("RGBA", (1000, 700), (255, 128, 0, 255))
    detector = LayoutDetector(model_path=model_file)
    result = detector.detect(img)

    assert captured["output_names"] == ["fetch_name_0", "fetch_name_1"]
    feed = captured["input_feed"]
    assert set(feed.keys()) == {"im_shape", "image", "scale_factor"}

    assert feed["im_shape"].shape == (1, 2)
    assert feed["im_shape"].dtype == np.float32
    np.testing.assert_allclose(feed["im_shape"], [[800.0, 800.0]])

    assert feed["scale_factor"].shape == (1, 2)
    assert feed["scale_factor"].dtype == np.float32
    np.testing.assert_allclose(feed["scale_factor"], [[800.0 / 700.0, 800.0 / 1000.0]])

    img_tensor = feed["image"]
    assert img_tensor.shape == (1, 3, 800, 800)
    assert img_tensor.dtype == np.float32
    assert float(img_tensor.min()) >= 0.0
    assert float(img_tensor.max()) <= 1.0
    # R=1.0, G=128/255, B=0.0
    np.testing.assert_allclose(img_tensor[0, 0].mean(), 1.0, atol=1e-4)
    np.testing.assert_allclose(img_tensor[0, 1].mean(), 128.0 / 255.0, atol=1e-3)
    np.testing.assert_allclose(img_tensor[0, 2].mean(), 0.0, atol=1e-4)

    # Sorted by col 6 (reading_order): text(0) -> display_formula(1) -> paragraph_title(2) -> table(3) -> number(7)
    assert [b.label for b in result] == ["text", "display_formula", "paragraph_title", "table", "number"]
    assert [b.index for b in result] == [0, 1, 2, 3, 4]
    assert [b.reading_order for b in result] == [0, 1, 2, 3, 7]
    assert [b.prompt for b in result] == [
        "OCR:",
        "Formula Recognition:",
        "OCR:",
        "Table Recognition:",
        "OCR:",
    ]

    # Clamped to [0, 1000] x [0, 700]
    assert result[0].bbox == (0, 500, 300, 650)
    assert result[3].bbox == (50, 50, 1000, 250)


def test_layout_detector_clamps_before_sliver_check(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Boxes extending past image bounds are clamped and dropped if clamped size < 6px."""
    from core.layout import LayoutDetector

    model_file = tmp_path / "inference.onnx"
    model_file.write_bytes(b"fake-onnx")

    boxes = np.array(
        [
            # Valid after clamping: (-10, 10, 300, 450) -> (0, 10, 300, 450)
            [22, 0.90, -10.0, 10.0, 300.0, 450.0, 0.0],
            # Clamped height becomes 495..500 = 5px (<6px) -> dropped
            [22, 0.95, 10.0, 495.0, 300.0, 600.0, 1.0],
            # Clamped height becomes 494..500 = 6px (>=6px) -> kept
            [22, 0.92, 350.0, 494.0, 500.0, 600.0, 2.0],
        ],
        dtype=np.float32,
    )
    mock_session = MagicMock()
    mock_session.run.return_value = [boxes, np.array([len(boxes)], dtype=np.int32)]
    _install_fake_ort(monkeypatch, session_factory=MagicMock(return_value=mock_session))

    detector = LayoutDetector(model_path=model_file)
    result = detector.detect(Image.new("RGB", (800, 500), "white"))
    assert [b.bbox for b in result] == [(0, 10, 300, 450), (350, 494, 500, 500)]


def test_layout_detector_nms_fullpage_image_overlap_and_preserves_all_boxes(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Verify class-aware NMS, full-page image suppression, overlap suppression, and >40 boxes preserved."""
    from core.layout import LayoutDetector, MAX_REGIONS_PER_PAGE

    model_file = tmp_path / "inference.onnx"
    model_file.write_bytes(b"fake-onnx")

    # 1. Class-aware NMS + full-page image + overlap suppression
    boxes_case1 = np.array(
        [
            # Full-page 'image' (class 14) covering 96% of 1000x1000 -> dropped when len > 1
            [14, 0.99, 10.0, 10.0, 990.0, 990.0, 0.0],
            # High-score text box
            [22, 0.92, 50.0, 50.0, 450.0, 250.0, 1.0],
            # Duplicate same-class text box (IoU > 0.6) -> suppressed by NMS
            [22, 0.80, 60.0, 55.0, 445.0, 245.0, 2.0],
            # Different-class box ('table' 21) overlapping text at IoU ~0.85 (< 0.98) -> kept!
            # Wait: to avoid overlap suppression dropping the smaller text box (>0.7), place table slightly offset or larger
            # Let's test diff-class IoU <= 0.98 between table (21) and seal (20) (both protected!)
            [21, 0.90, 50.0, 300.0, 450.0, 500.0, 3.0],
            [20, 0.85, 60.0, 310.0, 440.0, 490.0, 4.0],  # IoU ~ 0.81 <= 0.98 -> kept
            # inline_formula (15) overlapping >0.5 inside text -> dropped
            [15, 0.70, 100.0, 100.0, 200.0, 150.0, 5.0],
        ],
        dtype=np.float32,
    )
    mock_session = MagicMock()
    mock_session.run.return_value = [boxes_case1, np.array([len(boxes_case1)], dtype=np.int32)]
    _install_fake_ort(monkeypatch, session_factory=MagicMock(return_value=mock_session))

    detector = LayoutDetector(model_path=model_file)
    res1 = detector.detect(Image.new("RGB", (1000, 1000), "white"))
    assert [b.label for b in res1] == ["text", "table", "seal"]

    # 2. Preserve all >MAX_REGIONS_PER_PAGE boxes without silent truncation in detect()
    many_boxes = np.array(
        [
            [22, 0.90, 10.0, float(i * 25), 200.0, float(i * 25 + 20), float(i)]
            for i in range(55)
        ],
        dtype=np.float32,
    )
    mock_session.run.return_value = [many_boxes, np.array([len(many_boxes)], dtype=np.int32)]
    res2 = detector.detect(Image.new("RGB", (1000, 2000), "white"))
    assert len(res2) == 55
    assert len(res2) > MAX_REGIONS_PER_PAGE
    assert [b.index for b in res2] == list(range(55))
    assert [b.reading_order for b in res2] == list(range(55))


def test_layout_detector_overlap_preserves_text_over_image_seal_chart_drops_inside_table_and_text(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Preserve text overlapping image/seal/chart (>0.7) while dropping text inside table or larger text."""
    from core.layout import LayoutDetector

    model_file = tmp_path / "inference.onnx"
    model_file.write_bytes(b"fake-onnx")

    # Class IDs: 14=image, 20=seal, 3=chart, 21=table, 22=text
    boxes = np.array(
        [
            # 1. text inside image -> both preserved
            [14, 0.90, 20.0, 20.0, 320.0, 220.0, 0.0],
            [22, 0.80, 40.0, 40.0, 200.0, 120.0, 1.0],
            # 2. text inside seal -> both preserved
            [20, 0.90, 360.0, 20.0, 660.0, 220.0, 2.0],
            [22, 0.80, 380.0, 40.0, 540.0, 120.0, 3.0],
            # 3. text inside chart -> both preserved
            [3, 0.90, 700.0, 20.0, 980.0, 220.0, 4.0],
            [22, 0.80, 720.0, 40.0, 880.0, 120.0, 5.0],
            # 4. text inside table -> text suppressed, table kept
            [21, 0.95, 20.0, 300.0, 500.0, 600.0, 6.0],
            [22, 0.85, 40.0, 320.0, 300.0, 380.0, 7.0],
            # 5. smaller text inside larger text -> smaller text suppressed
            [22, 0.92, 550.0, 300.0, 950.0, 400.0, 8.0],
            [22, 0.45, 560.0, 310.0, 720.0, 390.0, 9.0],
        ],
        dtype=np.float32,
    )
    mock_session = MagicMock()
    mock_session.run.return_value = [boxes, np.array([len(boxes)], dtype=np.int32)]
    _install_fake_ort(monkeypatch, session_factory=MagicMock(return_value=mock_session))

    detector = LayoutDetector(model_path=model_file)
    result = detector.detect(Image.new("RGB", (1000, 1000), "white"))
    assert [(b.label, b.reading_order) for b in result] == [
        ("image", 0),
        ("text", 1),
        ("seal", 2),
        ("text", 3),
        ("chart", 4),
        ("text", 5),
        ("table", 6),
        ("text", 8),
    ]


def test_crop_region_is_blank_select_and_stitch() -> None:
    """Verify crop_region padding/clamping, is_blank_page, select_regions_for_mode, and stitch_regions."""
    from core.layout import (
        LayoutBox,
        RegionResult,
        crop_region,
        is_blank_page,
        select_regions_for_mode,
        stitch_regions,
    )

    # crop_region
    img = Image.new("RGB", (200, 100), "white")
    cropped = crop_region(img, (2, 3, 50, 40), pad_px=4)
    assert cropped.size == (54, 44)  # (0, 0, 54, 44)
    with pytest.raises(ValueError):
        crop_region(img, (50, 50, 50, 60), pad_px=0)

    # is_blank_page
    blank = Image.new("RGB", (800, 1000), "white")
    assert is_blank_page(blank) is True

    non_blank = Image.new("RGB", (800, 1000), "white")
    draw = ImageDraw.Draw(non_blank)
    draw.rectangle([100, 100, 300, 120], fill="black")
    assert is_blank_page(non_blank) is False

    # select_regions_for_mode
    boxes = [
        LayoutBox(0, "doc_title", "text", (0, 0, 100, 30), 0.9, 0, "OCR:"),
        LayoutBox(1, "image", "image", (0, 40, 100, 100), 0.9, 1, "OCR:"),
        LayoutBox(2, "table", "table", (0, 110, 100, 200), 0.9, 2, "Table Recognition:"),
        LayoutBox(3, "display_formula", "formula", (0, 210, 100, 250), 0.9, 3, "Formula Recognition:"),
        LayoutBox(4, "inline_formula", "formula", (0, 260, 100, 290), 0.9, 4, "Formula Recognition:"),
    ]
    assert [b.label for b in select_regions_for_mode(boxes, "text")] == [
        "doc_title",
        "table",
        "display_formula",
        "inline_formula",
    ]
    assert [b.label for b in select_regions_for_mode(boxes, "table")] == ["table"]
    assert [b.label for b in select_regions_for_mode(boxes, "formula")] == [
        "display_formula",
        "inline_formula",
    ]
    with pytest.raises(ValueError):
        select_regions_for_mode(boxes, "unknown")

    # stitch_regions
    regions = [
        RegionResult(box=boxes[0], markdown="# Title\n", status=JobStatus.SUCCESS),
        RegionResult(box=boxes[1], markdown="   ", status=JobStatus.SUCCESS),
        RegionResult(box=boxes[2], markdown="<table><tr><td>A</td></tr></table>", status=JobStatus.SUCCESS),
        RegionResult(box=boxes[3], markdown="", status=JobStatus.FAILED, error="Timeout"),
    ]
    stitched = stitch_regions(regions)
    assert stitched == "# Title\n\n<table><tr><td>A</td></tr></table>\n\n[Region 4 (display_formula) failed: Timeout]"


def test_layout_detector_session_run_error_raises_layout_unavailable(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """session.run() failures (RuntimeError, ValueError, ORT pybind11 errors) raise LayoutUnavailableError."""
    from core.layout import LayoutDetector, LayoutUnavailableError

    model_file = tmp_path / "inference.onnx"
    model_file.write_bytes(b"fake-onnx")

    mock_session = MagicMock()
    _install_fake_ort(monkeypatch, session_factory=MagicMock(return_value=mock_session))

    # 1. RuntimeError from session.run() -> LayoutUnavailableError
    mock_session.run.side_effect = RuntimeError("ORT execution failure")
    detector = LayoutDetector(model_path=model_file)
    with pytest.raises(LayoutUnavailableError, match="Layout inference failed: ORT execution failure"):
        detector.detect(Image.new("RGB", (200, 200), "white"))

    # 2. Fake onnxruntime.capi.onnxruntime_pybind11_state Fail / InvalidArgument
    class FakeFail(Exception):
        pass

    class FakeInvalidArgument(Exception):
        pass

    fake_capi = types.ModuleType("onnxruntime.capi")
    fake_pybind = types.ModuleType("onnxruntime.capi.onnxruntime_pybind11_state")
    fake_pybind.Fail = FakeFail  # type: ignore[attr-defined]
    fake_pybind.InvalidArgument = FakeInvalidArgument  # type: ignore[attr-defined]
    fake_capi.onnxruntime_pybind11_state = fake_pybind  # type: ignore[attr-defined]
    monkeypatch.setitem(sys.modules, "onnxruntime.capi", fake_capi)
    monkeypatch.setitem(sys.modules, "onnxruntime.capi.onnxruntime_pybind11_state", fake_pybind)
    sys.modules["onnxruntime"].capi = fake_capi  # type: ignore[attr-defined]

    mock_session.run.side_effect = FakeFail("CUDA OOM in ORT")
    with pytest.raises(LayoutUnavailableError, match="Layout inference failed: CUDA OOM in ORT"):
        detector.detect(Image.new("RGB", (200, 200), "white"))

    mock_session.run.side_effect = FakeInvalidArgument("Bad tensor shape")
    with pytest.raises(LayoutUnavailableError, match="Layout inference failed: Bad tensor shape"):
        detector.detect(Image.new("RGB", (200, 200), "white"))

    # 3. Direct LayoutUnavailableError passes through without double-wrapping
    mock_session.run.side_effect = LayoutUnavailableError("Direct unavailable")
    with pytest.raises(LayoutUnavailableError, match=r"^Direct unavailable$"):
        detector.detect(Image.new("RGB", (200, 200), "white"))

