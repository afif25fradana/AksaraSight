"""Document layout detection, region selection, cropping, and stitching via PP-DocLayoutV3 ONNX."""

from dataclasses import dataclass
import os
from pathlib import Path
import threading
from typing import Any, Dict, List, Optional, Sequence, Tuple

import numpy as np
from PIL import Image

from core.model_manager import LayoutModelCorruptError
from core.models import JobStatus

MAX_REGIONS_PER_PAGE = 40
_INPUT_SIZE = 800
_MIN_BOX_EDGE_PX = 6
_NMS_IOU_SAME = 0.6
_NMS_IOU_DIFF = 0.98

_ORT_STATE_ERROR_NAMES: Tuple[str, ...] = (
    "InvalidArgument",
    "Fail",
    "RuntimeException",
    "EPFail",
    "EngineError",
    "InvalidGraph",
    "InvalidProtobuf",
    "NotImplemented",
    "NotFound",
    "NoSuchFile",
    "NoModel",
    "ModelLoaded",
    "ModelLoadCanceled",
    "ModelRequiresCompilation",
    "DeviceReset",
)


def _get_ort_inference_exceptions() -> Tuple[type[BaseException], ...]:
    """Resolve ORT pybind11 runtime exceptions plus standard runtime/value errors."""
    exc_types: List[type[BaseException]] = [RuntimeError, ValueError]
    try:
        import onnxruntime.capi.onnxruntime_pybind11_state as ort_state  # type: ignore[import-untyped]
    except Exception:
        ort_state = None
    if ort_state is not None:
        for name in _ORT_STATE_ERROR_NAMES:
            err_cls = getattr(ort_state, name, None)
            if isinstance(err_cls, type) and issubclass(err_cls, BaseException):
                exc_types.append(err_cls)
    return tuple(exc_types)

# Exact 25-class label map from PP-DocLayoutV3 inference.yml (indices 0..24)
LAYOUT_LABELS: Tuple[str, ...] = (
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

TABLE_LABELS: frozenset[str] = frozenset({"table"})
FORMULA_LABELS: frozenset[str] = frozenset({"display_formula", "inline_formula"})
SKIP_FULL_TEXT_LABELS: frozenset[str] = frozenset({"image"})
_PROTECTED_OVERLAP_LABELS: frozenset[str] = frozenset({"table", "image", "seal", "chart"})

REGION_PROMPTS: Dict[str, str] = {
    label: (
        "Table Recognition:"
        if label in TABLE_LABELS
        else "Formula Recognition:"
        if label in FORMULA_LABELS
        else "Chart Recognition:"
        if label == "chart"
        else "Seal Recognition:"
        if label == "seal"
        else "OCR:"
    )
    for label in LAYOUT_LABELS
}


class LayoutUnavailableError(RuntimeError):
    """Raised when ONNX Runtime or its CPUExecutionProvider is unavailable."""


@dataclass(frozen=True)
class LayoutBox:
    """Detected document layout region with reading order and resolved VLM prompt."""

    index: int
    label: str
    category: str
    bbox: Tuple[int, int, int, int]
    confidence: float
    reading_order: int
    prompt: str


@dataclass
class RegionResult:
    """OCR extraction result for a single detected layout region."""

    box: LayoutBox
    markdown: str = ""
    latency: float = 0.0
    status: JobStatus = JobStatus.SUCCESS
    truncated: bool = False
    error: Optional[str] = None
    raw_json: Optional[Dict[str, Any]] = None


def _resolve_category(label: str) -> str:
    if label in TABLE_LABELS:
        return "table"
    if label in FORMULA_LABELS:
        return "formula"
    if label in ("chart", "seal", "image"):
        return label
    return "text"


def _box_area(bbox: Tuple[int, int, int, int]) -> int:
    return max(0, bbox[2] - bbox[0]) * max(0, bbox[3] - bbox[1])


def _intersection_area(a: Tuple[int, int, int, int], b: Tuple[int, int, int, int]) -> int:
    ix1 = max(a[0], b[0])
    iy1 = max(a[1], b[1])
    ix2 = min(a[2], b[2])
    iy2 = min(a[3], b[3])
    if ix2 <= ix1 or iy2 <= iy1:
        return 0
    return (ix2 - ix1) * (iy2 - iy1)


def _compute_iou(a: Tuple[int, int, int, int], b: Tuple[int, int, int, int]) -> float:
    inter = _intersection_area(a, b)
    if inter <= 0:
        return 0.0
    union = _box_area(a) + _box_area(b) - inter
    return inter / float(union) if union > 0 else 0.0


def crop_region(
    image: Image.Image,
    bbox: Tuple[int, int, int, int],
    pad_px: int = 4,
) -> Image.Image:
    """Crop a region bbox from image with clamped pixel padding."""
    w, h = image.size
    x1, y1, x2, y2 = (int(v) for v in bbox)
    if x2 <= x1 or y2 <= y1:
        raise ValueError(f"Invalid crop bbox {bbox} for image size {image.size}")
    pad = max(0, int(pad_px))
    cx1 = max(0, min(w, x1 - pad))
    cy1 = max(0, min(h, y1 - pad))
    cx2 = max(0, min(w, x2 + pad))
    cy2 = max(0, min(h, y2 + pad))
    if cx2 <= cx1 or cy2 <= cy1:
        raise ValueError(f"Invalid crop bbox {bbox} for image size {image.size}")
    return image.crop((cx1, cy1, cx2, cy2))


def is_blank_page(image: Image.Image, std_threshold: float = 2.0) -> bool:
    """Return True when image luminance variance is below threshold (blank/uniform page)."""
    gray = np.asarray(image.convert("L"), dtype=np.float32)
    if gray.size == 0:
        return True
    return float(np.std(gray)) < std_threshold


def select_regions_for_mode(
    boxes: Sequence[LayoutBox],
    prompt_mode: str,
) -> List[LayoutBox]:
    """Filter layout boxes matching the requested OCR prompt_mode."""
    mode = (prompt_mode or "text").strip().lower()
    if mode == "table":
        return [b for b in boxes if b.label in TABLE_LABELS]
    if mode == "formula":
        return [b for b in boxes if b.label in FORMULA_LABELS]
    if mode == "text":
        return [b for b in boxes if b.label not in SKIP_FULL_TEXT_LABELS]
    raise ValueError(f"Unsupported prompt_mode for region selection: '{prompt_mode}'")


def stitch_regions(regions: Sequence[RegionResult]) -> str:
    """Stitch ordered region markdown results with blank-line separation."""
    parts: List[str] = []
    for region in regions:
        text = (region.markdown or "").strip()
        if region.status == JobStatus.FAILED:
            if text:
                parts.append(text)
            elif region.error:
                parts.append(
                    f"[Region {region.box.index + 1} ({region.box.label}) failed: {region.error}]"
                )
        elif text:
            parts.append(text)
    return "\n\n".join(parts)


class LayoutDetector:
    """Lazy, thread-safe CPU ONNX Runtime detector for PP-DocLayoutV3."""

    def __init__(self, model_path: Path, score_threshold: float = 0.3) -> None:
        self.model_path = Path(model_path)
        self.score_threshold = float(score_threshold)
        self._session: Any = None
        self._lock = threading.Lock()

    def _ensure_session(self) -> Any:
        with self._lock:
            if self._session is not None:
                return self._session
            try:
                import onnxruntime as ort
            except (ImportError, OSError) as exc:
                raise LayoutUnavailableError(
                    f"ONNX Runtime is unavailable for layout detection: {exc}"
                ) from exc

            providers = list(getattr(ort, "get_available_providers", lambda: [])())
            if "CPUExecutionProvider" not in providers:
                raise LayoutUnavailableError(
                    f"CPUExecutionProvider is unavailable in ONNX Runtime (available: {providers})"
                )

            if not self.model_path.is_file():
                raise LayoutModelCorruptError(
                    f"Layout model file not found: '{self.model_path}'"
                )

            try:
                sess_options = ort.SessionOptions()
                sess_options.intra_op_num_threads = min(4, os.cpu_count() or 1)
                sess_options.inter_op_num_threads = 1
                self._session = ort.InferenceSession(
                    str(self.model_path),
                    sess_options=sess_options,
                    providers=["CPUExecutionProvider"],
                )
            except LayoutUnavailableError:
                raise
            except Exception as exc:
                raise LayoutModelCorruptError(
                    f"Failed to load layout ONNX model '{self.model_path}': {exc}"
                ) from exc
            return self._session

    def detect(self, image: Image.Image) -> List[LayoutBox]:
        """Run PP-DocLayoutV3 inference, NMS, overlap filtering, and reading-order sorting."""
        orig_w, orig_h = image.size
        if orig_w <= 0 or orig_h <= 0:
            return []

        rgb = image if image.mode == "RGB" else image.convert("RGB")
        resized = rgb.resize((_INPUT_SIZE, _INPUT_SIZE), Image.Resampling.BICUBIC)
        arr = np.asarray(resized, dtype=np.float32) / 255.0
        image_tensor = np.ascontiguousarray(np.transpose(arr, (2, 0, 1))[np.newaxis, ...], dtype=np.float32)
        im_shape = np.array([[float(_INPUT_SIZE), float(_INPUT_SIZE)]], dtype=np.float32)
        scale_factor = np.array(
            [[float(_INPUT_SIZE) / float(orig_h), float(_INPUT_SIZE) / float(orig_w)]],
            dtype=np.float32,
        )

        session = self._ensure_session()
        try:
            outputs = session.run(
                ["fetch_name_0", "fetch_name_1"],
                {
                    "im_shape": im_shape,
                    "image": image_tensor,
                    "scale_factor": scale_factor,
                },
            )
        except LayoutUnavailableError:
            raise
        except _get_ort_inference_exceptions() as exc:
            raise LayoutUnavailableError(f"Layout inference failed: {exc}") from exc

        raw_boxes = np.asarray(outputs[0], dtype=np.float32)
        if len(outputs) > 1 and outputs[1] is not None:
            counts = np.asarray(outputs[1]).reshape(-1)
            if counts.size > 0:
                n_valid = int(counts[0])
                if n_valid <= 0:
                    return []
                raw_boxes = raw_boxes[:n_valid]

        if raw_boxes.size == 0:
            return []
        if raw_boxes.ndim == 1:
            raw_boxes = raw_boxes.reshape(1, -1)

        candidates: List[Tuple[str, float, Tuple[int, int, int, int], float, int]] = []
        for idx, row in enumerate(raw_boxes):
            cls_id = int(round(float(row[0])))
            score = float(row[1])
            if cls_id < 0 or cls_id >= len(LAYOUT_LABELS) or score <= self.score_threshold:
                continue

            x1 = max(0, min(orig_w, int(round(float(row[2])))))
            y1 = max(0, min(orig_h, int(round(float(row[3])))))
            x2 = max(0, min(orig_w, int(round(float(row[4])))))
            y2 = max(0, min(orig_h, int(round(float(row[5])))))
            if (x2 - x1) < _MIN_BOX_EDGE_PX or (y2 - y1) < _MIN_BOX_EDGE_PX:
                continue

            order_val = float(row[6]) if raw_boxes.shape[1] > 6 else float(idx)
            candidates.append((LAYOUT_LABELS[cls_id], score, (x1, y1, x2, y2), order_val, idx))

        if not candidates:
            return []

        # Class-aware NMS descending by score
        candidates.sort(key=lambda c: c[1], reverse=True)
        kept: List[Tuple[str, float, Tuple[int, int, int, int], float, int]] = []
        for cand in candidates:
            suppressed = False
            for prev in kept:
                thresh = _NMS_IOU_SAME if cand[0] == prev[0] else _NMS_IOU_DIFF
                if _compute_iou(cand[2], prev[2]) > thresh:
                    suppressed = True
                    break
            if not suppressed:
                kept.append(cand)

        # Suppress full-page 'image' wrapper boxes when other regions exist
        if len(kept) > 1:
            img_area = float(orig_w * orig_h)
            full_ratio = 0.82 if orig_w > orig_h else 0.93
            filtered_full = [
                c for c in kept
                if not (c[0] == "image" and _box_area(c[2]) > full_ratio * img_area)
            ]
            if filtered_full:
                kept = filtered_full

        # Overlap suppression (prefer larger area; protect table/image/seal/chart)
        if len(kept) > 1:
            drop_indices: set[int] = set()
            for i in range(len(kept)):
                if i in drop_indices:
                    continue
                for j in range(i + 1, len(kept)):
                    if j in drop_indices:
                        continue
                    inter = _intersection_area(kept[i][2], kept[j][2])
                    if inter <= 0:
                        continue
                    area_i = _box_area(kept[i][2])
                    area_j = _box_area(kept[j][2])
                    if area_i < area_j or (area_i == area_j and kept[i][1] < kept[j][1]):
                        small_idx, small_item, small_area = i, kept[i], area_i
                        large_item = kept[j]
                    else:
                        small_idx, small_item, small_area = j, kept[j], area_j
                        large_item = kept[i]
                    ratio = inter / float(small_area)
                    if small_item[0] == "inline_formula" and ratio > 0.5:
                        drop_indices.add(small_idx)
                    elif (
                        small_item[0] not in _PROTECTED_OVERLAP_LABELS
                        and large_item[0] not in (_PROTECTED_OVERLAP_LABELS - TABLE_LABELS)
                        and ratio > 0.7
                    ):
                        drop_indices.add(small_idx)
                    if i in drop_indices:
                        break
            kept = [c for idx, c in enumerate(kept) if idx not in drop_indices]

        # Sort ascending by ONNX col 6 reading order
        kept.sort(key=lambda c: (c[3], c[4]))

        return [
            LayoutBox(
                index=i,
                label=label,
                category=_resolve_category(label),
                bbox=bbox,
                confidence=score,
                reading_order=int(round(order_val)),
                prompt=REGION_PROMPTS.get(label, "OCR:"),
            )
            for i, (label, score, bbox, order_val, _orig_idx) in enumerate(kept)
        ]

    crop_region = staticmethod(crop_region)
    is_blank_page = staticmethod(is_blank_page)
    select_regions_for_mode = staticmethod(select_regions_for_mode)
    stitch_regions = staticmethod(stitch_regions)

    def close(self) -> None:
        """Release the underlying ONNX Runtime session if initialized."""
        with self._lock:
            self._session = None
