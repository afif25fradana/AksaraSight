import copy
import inspect
import logging
from pathlib import Path
import threading
import time
from typing import Any, Callable, Dict, List, Optional, Tuple, Union

from config.settings import Settings
from core.client import ClientError, ServerOfflineError, VisionClient, resolve_chat_endpoint
from core.formatter import _OTSL_TAG_RE, convert_otsl_to_html, trim_repetition_loop
from core.layout import (
    LayoutDetector,
    LayoutUnavailableError,
    MAX_REGIONS_PER_PAGE,
    RegionResult,
    crop_region,
    is_blank_page,
    select_regions_for_mode,
    stitch_regions,
)
from core.model_manager import LayoutModelCorruptError, get_local_layout_model_path
from core.models import JobConfig, JobStatus, OCRResult, PageResult, PROMPT_PRESETS
from core.pipeline import CorruptDocumentError, PipelineError, image_to_base64_url, ingest

logger = logging.getLogger(__name__)

_DRY_PROMPTS = frozenset({
    "OCR:",
    "Table Recognition:",
    "Chart Recognition:",
    "Seal Recognition:",
})
_LAYOUT_MODEL_LABEL = "PP-DocLayoutV3"


def _filter_complete_kwargs(complete_fn: Any, kwargs: Dict[str, Any]) -> Dict[str, Any]:
    """Filter completion kwargs against accepted signature parameters without masking TypeError."""
    try:
        sig = inspect.signature(complete_fn)
    except (TypeError, ValueError):
        return kwargs
    params = sig.parameters
    if any(p.kind == inspect.Parameter.VAR_KEYWORD for p in params.values()):
        return kwargs
    return {k: v for k, v in kwargs.items() if k in params}


def _build_two_stage_raw_json(
    *,
    region_results: List[RegionResult],
    layout_latency: float,
    regions_detected: int,
    fallback_reason: Optional[str],
    regions_truncated: int = 0,
    base_raw: Optional[Dict[str, Any]] = None,
) -> Dict[str, Any]:
    """Build backward-compatible superset raw_json metadata for two-stage pages."""
    prompt_tokens = 0
    completion_tokens = 0
    total_tokens = 0
    for region in region_results:
        if isinstance(region.raw_json, dict):
            usage = region.raw_json.get("usage")
            if isinstance(usage, dict):
                prompt_tokens += int(usage.get("prompt_tokens", 0) or 0)
                completion_tokens += int(usage.get("completion_tokens", 0) or 0)
                total_tokens += int(usage.get("total_tokens", 0) or 0)

    superset: Dict[str, Any] = dict(base_raw) if isinstance(base_raw, dict) else {}
    if "usage" not in superset or not isinstance(superset.get("usage"), dict):
        superset["usage"] = {
            "prompt_tokens": prompt_tokens,
            "completion_tokens": completion_tokens,
            "total_tokens": total_tokens,
        }

    superset.update({
        "pipeline_mode": "two_stage",
        "layout_model": _LAYOUT_MODEL_LABEL,
        "layout_latency": layout_latency,
        "regions_detected": regions_detected,
        "layout_fallback_reason": fallback_reason,
        "regions": [
            {
                "index": idx,
                "label": region.box.label,
                "category": region.box.category,
                "bbox": list(region.box.bbox),
                "confidence": region.box.confidence,
                "reading_order": region.box.reading_order,
                "prompt": region.box.prompt,
                "status": region.status.value,
                "latency": region.latency,
                "truncated": region.truncated,
                "error": region.error,
            }
            for idx, region in enumerate(region_results, 1)
        ],
    })
    if regions_truncated > 0:
        superset["regions_truncated"] = regions_truncated
    return superset


class OCREngine:
    """Orchestrates end-to-end OCR processing for images and PDF documents.

    Coordinates document ingestion and rasterization via core.pipeline, dispatches
    page images to the local vision backend via core.client, and aggregates results
    into a structured OCRResult model.

    Attributes:
        settings: Application runtime configuration.
        client: Vision inference client communicating with the local backend.
    """

    def __init__(
        self,
        settings: Optional[Settings] = None,
        client: Optional[VisionClient] = None,
    ) -> None:
        """Initialize the OCR engine with runtime settings and inference client.

        Args:
            settings: Optional Settings instance (defaults to Settings()).
            client: Optional VisionClient instance (defaults to new client configured from settings).
        """
        self.settings = settings or Settings()
        self.client = client or VisionClient(settings=self.settings)
        self._multimodal_verified: bool = False
        self._layout_detector: Optional[LayoutDetector] = None
        self._layout_detector_lock = threading.Lock()

    def invalidate_backend_verification(self) -> None:
        """Reset the multimodal verification cache (e.g. on server restart, stop, or endpoint switch)."""
        self._multimodal_verified = False

    def reconfigure(self, settings: Settings) -> None:
        """Update runtime settings and synchronize internal client endpoint and caches."""
        self.settings = settings
        if self.client:
            self.client.settings = settings
            self.client.endpoint = resolve_chat_endpoint(settings.local_endpoint)
        self.invalidate_backend_verification()

    def verify_backend(self, force: bool = False) -> None:
        """Verify that the backend is online and accepts multimodal vision requests.

        Sends a lightweight 1x1 test image probe once per session (cached in self._multimodal_verified).
        If force=True, bypasses the session cache and re-probes.

        Raises:
            ServerOfflineError: If the server is offline or unreachable.
            ClientError: If the backend fails to process multimodal input.
        """
        if self._multimodal_verified and not force:
            return
        self.client.verify_multimodal_support()
        self._multimodal_verified = True

    def process_document(
        self,
        source: Union[str, Path],
        config: Optional[JobConfig] = None,
        cancel_token: Optional[threading.Event] = None,
        progress_callback: Optional[Callable[[int, int, PageResult], None]] = None,
    ) -> OCRResult:
        """Process a single document file through the OCR pipeline.

        Execution Lifecycle:
        1. Ingestion: Reads the document via core.pipeline.ingest() generator.
        2. Per-Page Rasterization: PDF pages and multi-frame images are converted to base64 Data URLs.
        3. Inference Dispatch: Each page is sent to the local vision model via self.client.complete().
        4. Error Isolation: Failures on individual pages (timeout, 400/5xx, parsing) are recorded in
           PageResult with JobStatus.FAILED; processing continues for remaining pages. If the
           backend server is offline (ServerOfflineError), processing aborts immediately,
           logging the count of skipped pages in result.error.
        5. Cancellation Support: Checked between pages via cancel_token.
        6. Status Resolution: OCRResult.resolve_status() is called explicitly once at the end
           of document processing (CQS compliance).

        Args:
            source: Document file path (str | Path).
            config: Job configuration containing prompt mode, overrides, and target format.
            cancel_token: Optional threading.Event instance checked between document pages.
                NOTE ON IN-FLIGHT LATENCY: Cancellation is evaluated strictly between pages,
                not during an in-flight VisionClient.complete() HTTP request. Because network
                socket calls are blocking, setting this token while page inference is underway
                will have a short latency (until the current page response arrives) before
                processing cleanly halts.
            progress_callback: Optional callback invoked after each page completes
                (page_num, total_pages, page_result).

        Returns:
            OCRResult: Aggregated document result containing page results, status, and duration.
        """
        start_time = time.perf_counter()
        cfg = config or JobConfig()
        file_path = str(source)

        result = OCRResult(file_path=file_path)
        doc_settings = copy.deepcopy(self.settings) if getattr(self, "settings", None) else None
        effective_dpi = (
            cfg.dpi
            if cfg.dpi is not None
            else (getattr(doc_settings, "dpi", 100) if doc_settings else 100)
        )
        effective_max_dim = (
            cfg.max_image_dimension
            if cfg.max_image_dimension is not None
            else (getattr(doc_settings, "max_image_dimension", 2048) if doc_settings else 2048)
        )
        effective_max_tokens = getattr(doc_settings, "max_tokens", None) if doc_settings else None
        effective_endpoint = (
            resolve_chat_endpoint(doc_settings.local_endpoint)
            if doc_settings and hasattr(doc_settings, "local_endpoint")
            else getattr(self.client, "endpoint", None)
        )
        effective_timeout = getattr(doc_settings, "timeout", None) if doc_settings else None
        effective_max_retries = getattr(doc_settings, "max_retries", None) if doc_settings else None
        backend_name = getattr(doc_settings, "backend", None) if doc_settings else None
        effective_layout_mode = (
            cfg.layout_mode
            or (getattr(doc_settings, "layout_mode", "auto") if doc_settings else "auto")
        )

        def _invoke_complete(
            image_b64: str,
            prompt: str,
            timeout_val: Optional[float],
        ) -> Tuple[str, Dict[str, Any], float, bool]:
            complete_kwargs: Dict[str, Any] = {
                "image_b64": image_b64,
                "prompt": prompt,
                "max_tokens": effective_max_tokens,
            }
            if prompt == PROMPT_PRESETS["formula"]:
                complete_kwargs["repeat_penalty"] = 1.1
            elif prompt in _DRY_PROMPTS and backend_name == "llama-cpp":
                complete_kwargs["dry_multiplier"] = 0.5
                complete_kwargs["dry_base"] = 1.75
                complete_kwargs["dry_allowed_length"] = 3
                complete_kwargs["dry_penalty_last_n"] = 256
            if effective_endpoint is not None:
                complete_kwargs["endpoint"] = effective_endpoint
            if timeout_val is not None:
                complete_kwargs["timeout"] = timeout_val
            if effective_max_retries is not None:
                complete_kwargs["max_retries"] = effective_max_retries
            if cancel_token is not None:
                complete_kwargs["cancel_token"] = cancel_token

            filtered = _filter_complete_kwargs(self.client.complete, complete_kwargs)
            return self.client.complete(**filtered)

        def _postprocess_text(
            raw_text: str,
            raw_truncated: bool,
            *,
            is_table: bool,
        ) -> Tuple[str, bool]:
            text, loop_trimmed = trim_repetition_loop(
                raw_text,
                finish_reason_truncated=raw_truncated,
            )
            truncated = raw_truncated or loop_trimmed
            if is_table or _OTSL_TAG_RE.search(text):
                text = convert_otsl_to_html(text)
            return text, truncated

        def _run_full_page_vlm(
            image_b64: str,
            prompt: str,
        ) -> Tuple[str, Dict[str, Any], float, bool]:
            raw_text, raw_json, latency, truncated = _invoke_complete(
                image_b64, prompt, effective_timeout
            )
            is_table = (
                cfg.prompt_mode == "table"
                or prompt == PROMPT_PRESETS["table"]
            )
            text, truncated = _postprocess_text(raw_text, truncated, is_table=is_table)
            return text, raw_json, latency, truncated

        use_two_stage = False
        detector: Optional[LayoutDetector] = None
        if effective_layout_mode != "single_stage" and not cfg.custom_prompt:
            try:
                layout_path = get_local_layout_model_path(verify_hash=True)
            except LayoutModelCorruptError as exc:
                with self._layout_detector_lock:
                    if self._layout_detector is not None and hasattr(self._layout_detector, "close"):
                        self._layout_detector.close()
                    self._layout_detector = None
                result.aborted = True
                result.error = str(exc)
                result.total_duration = time.perf_counter() - start_time
                result.resolve_status()
                return result

            if layout_path is None:
                with self._layout_detector_lock:
                    if self._layout_detector is not None and hasattr(self._layout_detector, "close"):
                        self._layout_detector.close()
                    self._layout_detector = None
                reason = "Layout model not cached; fell back to single-stage OCR"
                if effective_layout_mode == "two_stage":
                    result.aborted = True
                    result.error = "PP-DocLayoutV3 layout model is not installed; cannot run two_stage mode."
                    result.total_duration = time.perf_counter() - start_time
                    result.resolve_status()
                    return result
                logger.warning("%s", reason)
                result.layout_fallback_reason = reason
            else:
                created_new_detector = False
                with self._layout_detector_lock:
                    cached = self._layout_detector
                    if cached is not None:
                        cached_path = getattr(cached, "model_path", None)
                        if isinstance(cached_path, (Path, str)) and Path(cached_path) != Path(layout_path):
                            if hasattr(cached, "close"):
                                cached.close()
                            self._layout_detector = None
                            cached = None
                    detector = cached
                if detector is None:
                    detector = LayoutDetector(model_path=layout_path)
                    created_new_detector = True
                try:
                    if hasattr(detector, "_ensure_session"):
                        detector._ensure_session()
                    if created_new_detector:
                        with self._layout_detector_lock:
                            if self._layout_detector is None:
                                self._layout_detector = detector
                            else:
                                if hasattr(detector, "close"):
                                    detector.close()
                                detector = self._layout_detector
                    use_two_stage = True
                except LayoutModelCorruptError as exc:
                    if created_new_detector and hasattr(detector, "close"):
                        detector.close()
                    result.aborted = True
                    result.error = str(exc)
                    result.total_duration = time.perf_counter() - start_time
                    result.resolve_status()
                    return result
                except LayoutUnavailableError as exc:
                    if created_new_detector and hasattr(detector, "close"):
                        detector.close()
                    if effective_layout_mode == "two_stage":
                        result.aborted = True
                        result.error = str(exc)
                        result.total_duration = time.perf_counter() - start_time
                        result.resolve_status()
                        return result
                    logger.warning("Layout detector unavailable (%s); falling back to single-stage OCR", exc)
                    result.layout_fallback_reason = str(exc)
                    detector = None

        try:
            # Note: ingest() is a generator; validation and pre-flight execute
            # once iteration begins (on the first next() call). Wrapping the iteration
            # loop ensures all PipelineErrors are caught cleanly.
            for page in ingest(
                source,
                dpi=effective_dpi,
                max_image_dimension=effective_max_dim,
                include_pil=use_two_stage,
            ):
                page_cancelled = False
                page_res: Optional[PageResult] = None
                total_pages = getattr(page, "total_pages", 1)

                try:
                    # Stop if document page limit reached
                    if cfg.max_pages is not None and page.page_num > cfg.max_pages:
                        break

                    # Cooperative cancellation check between pages (before Stage 1)
                    if cancel_token is not None and cancel_token.is_set():
                        result.cancelled = True
                        result.error = f"Processing cancelled by user after page {len(result.pages)}"
                        break

                    # Pipeline-level rasterization failure for this individual page
                    if not page.is_success:
                        page_res = PageResult(
                            page_num=page.page_num,
                            status=JobStatus.FAILED,
                            error=page.error or "Unknown rasterization failure",
                        )
                        result.pages.append(page_res)
                    else:
                        # Vision model inference for this page
                        try:
                            if page.image_b64 is None:
                                raise CorruptDocumentError(f"Extracted page {page.page_num} contains no image data")

                            if use_two_stage and detector is not None and page.pil_image is not None:
                                t_layout_0 = time.perf_counter()
                                try:
                                    all_boxes = detector.detect(page.pil_image)
                                    layout_latency = time.perf_counter() - t_layout_0
                                except LayoutModelCorruptError:
                                    raise
                                except LayoutUnavailableError as exc:
                                    if effective_layout_mode == "two_stage":
                                        raise
                                    if result.layout_fallback_reason is None:
                                        logger.warning(
                                            "Layout detector unavailable (%s); falling back to single-stage OCR",
                                            exc,
                                        )
                                        result.layout_fallback_reason = str(exc)
                                    use_two_stage = False
                                    detector = None
                                    all_boxes = None
                                    layout_latency = 0.0

                                if all_boxes is not None:
                                    if cancel_token is not None and cancel_token.is_set():
                                        result.cancelled = True
                                        result.error = f"Processing cancelled by user after page {len(result.pages)}"
                                        page_cancelled = True
                                        break

                                    if not all_boxes:
                                        if is_blank_page(page.pil_image):
                                            page_res = PageResult(
                                                page_num=page.page_num,
                                                markdown="",
                                                raw_json=_build_two_stage_raw_json(
                                                    region_results=[],
                                                    layout_latency=layout_latency,
                                                    regions_detected=0,
                                                    fallback_reason=result.layout_fallback_reason,
                                                ),
                                                latency=layout_latency,
                                                status=JobStatus.SUCCESS,
                                            )
                                            result.pages.append(page_res)
                                        else:
                                            text, raw_json, latency, truncated = _run_full_page_vlm(
                                                page.image_b64, cfg.effective_prompt
                                            )
                                            page_res = PageResult(
                                                page_num=page.page_num,
                                                markdown=text,
                                                raw_json=_build_two_stage_raw_json(
                                                    region_results=[],
                                                    layout_latency=layout_latency,
                                                    regions_detected=0,
                                                    fallback_reason=result.layout_fallback_reason or "no_regions_detected",
                                                    base_raw=raw_json,
                                                ),
                                                latency=layout_latency + latency,
                                                status=JobStatus.PARTIAL if truncated else JobStatus.SUCCESS,
                                                truncated=truncated,
                                            )
                                            result.pages.append(page_res)
                                    else:
                                        matching = select_regions_for_mode(all_boxes, cfg.prompt_mode)
                                        if not matching:
                                            if cfg.prompt_mode.strip().lower() == "text":
                                                text, raw_json, latency, truncated = _run_full_page_vlm(
                                                    page.image_b64, PROMPT_PRESETS["text"]
                                                )
                                                page_res = PageResult(
                                                    page_num=page.page_num,
                                                    markdown=text,
                                                    raw_json=_build_two_stage_raw_json(
                                                        region_results=[],
                                                        layout_latency=layout_latency,
                                                        regions_detected=0,
                                                        fallback_reason=result.layout_fallback_reason or "no_matching_regions",
                                                        base_raw=raw_json,
                                                    ),
                                                    latency=layout_latency + latency,
                                                    status=JobStatus.PARTIAL if truncated else JobStatus.SUCCESS,
                                                    truncated=truncated,
                                                )
                                                result.pages.append(page_res)
                                            else:
                                                page_res = PageResult(
                                                    page_num=page.page_num,
                                                    markdown="",
                                                    raw_json=_build_two_stage_raw_json(
                                                        region_results=[],
                                                        layout_latency=layout_latency,
                                                        regions_detected=0,
                                                        fallback_reason=result.layout_fallback_reason,
                                                    ),
                                                    latency=layout_latency,
                                                    status=JobStatus.SUCCESS,
                                                )
                                                result.pages.append(page_res)
                                        else:
                                            omitted_regions = 0
                                            if len(matching) > MAX_REGIONS_PER_PAGE:
                                                omitted_regions = len(matching) - MAX_REGIONS_PER_PAGE
                                                logger.warning(
                                                    "Page %d matched %d regions for prompt_mode=%s; "
                                                    "truncating to MAX_REGIONS_PER_PAGE=%d (omitted %d)",
                                                    page.page_num,
                                                    len(matching),
                                                    cfg.prompt_mode,
                                                    MAX_REGIONS_PER_PAGE,
                                                    omitted_regions,
                                                )
                                                matching = matching[:MAX_REGIONS_PER_PAGE]
                                            page_start = time.monotonic()
                                            eff_to = float(effective_timeout) if effective_timeout is not None else 60.0
                                            page_budget = max(eff_to, min(eff_to * 4.0, 600.0))
                                            page_deadline = page_start + page_budget
                                            region_results: List[RegionResult] = []

                                            for reg_idx, box in enumerate(matching, 1):
                                                if cancel_token is not None and cancel_token.is_set():
                                                    result.cancelled = True
                                                    result.error = (
                                                        f"Processing cancelled by user after page {len(result.pages)}"
                                                    )
                                                    page_cancelled = True
                                                    break

                                                remaining = page_deadline - time.monotonic()
                                                if remaining <= 0:
                                                    for rem_idx, rem_box in enumerate(
                                                        matching[reg_idx - 1 :], reg_idx
                                                    ):
                                                        deadline_msg = "Page processing deadline exceeded"
                                                        region_results.append(
                                                            RegionResult(
                                                                box=rem_box,
                                                                markdown=f"> [Region {rem_idx} ({rem_box.label}) failed: {deadline_msg}]",
                                                                status=JobStatus.FAILED,
                                                                error=deadline_msg,
                                                            )
                                                        )
                                                    break

                                                reg_timeout = (
                                                    min(eff_to, max(1.0, remaining))
                                                    if effective_timeout is not None
                                                    else None
                                                )
                                                cropped = crop_region(page.pil_image, box.bbox)
                                                try:
                                                    reg_b64 = image_to_base64_url(cropped)
                                                finally:
                                                    cropped.close()

                                                try:
                                                    reg_text, reg_raw, reg_latency, reg_truncated = _invoke_complete(
                                                        reg_b64, box.prompt, reg_timeout
                                                    )
                                                except ServerOfflineError:
                                                    raise
                                                except ClientError as reg_exc:
                                                    if cancel_token is not None and cancel_token.is_set():
                                                        result.cancelled = True
                                                        result.error = (
                                                            f"Processing cancelled by user on page {page.page_num}"
                                                        )
                                                        page_cancelled = True
                                                        break
                                                    region_results.append(
                                                        RegionResult(
                                                            box=box,
                                                            markdown=f"> [Region {reg_idx} ({box.label}) failed: {reg_exc}]",
                                                            status=JobStatus.FAILED,
                                                            error=str(reg_exc),
                                                        )
                                                    )
                                                    continue

                                                is_table_reg = (
                                                    box.category == "table"
                                                    or box.prompt == PROMPT_PRESETS["table"]
                                                )
                                                reg_text, reg_truncated = _postprocess_text(
                                                    reg_text, reg_truncated, is_table=is_table_reg
                                                )
                                                region_results.append(
                                                    RegionResult(
                                                        box=box,
                                                        markdown=reg_text,
                                                        latency=reg_latency,
                                                        status=JobStatus.PARTIAL if reg_truncated else JobStatus.SUCCESS,
                                                        truncated=reg_truncated,
                                                        raw_json=reg_raw,
                                                    )
                                                )

                                            if page_cancelled:
                                                break

                                            stitched_md = stitch_regions(region_results)
                                            if omitted_regions > 0:
                                                omission_note = (
                                                    f"> [Layout warning: omitted {omitted_regions} additional region(s) "
                                                    f"beyond MAX_REGIONS_PER_PAGE={MAX_REGIONS_PER_PAGE}]"
                                                )
                                                stitched_md = (
                                                    f"{stitched_md}\n\n{omission_note}"
                                                    if stitched_md
                                                    else omission_note
                                                )
                                            failed_regions = [
                                                (idx, r)
                                                for idx, r in enumerate(region_results, 1)
                                                if r.status == JobStatus.FAILED
                                            ]
                                            any_truncated = any(r.truncated for r in region_results)
                                            if len(failed_regions) == len(matching):
                                                page_status = JobStatus.FAILED
                                            elif failed_regions or any_truncated or omitted_regions > 0:
                                                page_status = JobStatus.PARTIAL
                                            else:
                                                page_status = JobStatus.SUCCESS

                                            page_error = (
                                                "; ".join(
                                                    f"Region {idx} ({r.box.label}): {r.error}"
                                                    for idx, r in failed_regions
                                                    if r.error
                                                )
                                                or None
                                            )
                                            if omitted_regions > 0 and not page_error:
                                                page_error = (
                                                    f"Omitted {omitted_regions} additional region(s) "
                                                    f"beyond MAX_REGIONS_PER_PAGE={MAX_REGIONS_PER_PAGE}"
                                                )
                                            page_res = PageResult(
                                                page_num=page.page_num,
                                                markdown=stitched_md,
                                                raw_json=_build_two_stage_raw_json(
                                                    region_results=region_results,
                                                    layout_latency=layout_latency,
                                                    regions_detected=len(matching),
                                                    fallback_reason=result.layout_fallback_reason,
                                                    regions_truncated=omitted_regions,
                                                ),
                                                latency=layout_latency + sum(r.latency for r in region_results),
                                                status=page_status,
                                                error=page_error,
                                                truncated=any_truncated,
                                            )
                                            result.pages.append(page_res)
                            if page_res is None:
                                text, raw_json, latency, truncated = _run_full_page_vlm(
                                    page.image_b64, cfg.effective_prompt
                                )
                                page_res = PageResult(
                                    page_num=page.page_num,
                                    markdown=text,
                                    raw_json=raw_json,
                                    latency=latency,
                                    status=JobStatus.PARTIAL if truncated else JobStatus.SUCCESS,
                                    truncated=truncated,
                                )
                                result.pages.append(page_res)
                        except (LayoutModelCorruptError, LayoutUnavailableError) as exc:
                            page_res = PageResult(
                                page_num=page.page_num,
                                status=JobStatus.FAILED,
                                error=str(exc),
                            )
                            result.pages.append(page_res)
                            result.aborted = True
                            result.error = str(exc)
                        except ServerOfflineError as exc:
                            # Fail-fast short-circuit: record failure for current page and abort
                            page_res = PageResult(
                                page_num=page.page_num,
                                status=JobStatus.FAILED,
                                error=str(exc),
                            )
                            result.pages.append(page_res)
                            result.aborted = True
                            succeeded = sum(1 for p in result.pages if p.status in (JobStatus.SUCCESS, JobStatus.PARTIAL))
                            if succeeded > 0:
                                result.error = (
                                    f"Inference backend offline on page {page.page_num} "
                                    f"(after {succeeded} page(s) succeeded); remaining pages not attempted: {exc}"
                                )
                            else:
                                result.error = (
                                    f"Inference backend offline on page 1; remaining pages not attempted: {exc}"
                                )
                        except ClientError as exc:
                            if cancel_token is not None and cancel_token.is_set():
                                result.cancelled = True
                                result.error = f"Processing cancelled by user on page {page.page_num}"
                                page_cancelled = True
                                break
                            # Per-page isolation for non-offline errors (timeout, 400, 5xx exhaustion, parsing)
                            page_res = PageResult(
                                page_num=page.page_num,
                                status=JobStatus.FAILED,
                                error=str(exc),
                            )
                            result.pages.append(page_res)

                    # Thread-safe progress notification: isolated in its own error boundary so a callback
                    # exception (e.g. GUI bug) can NEVER crash or alter engine document processing.
                    if progress_callback is not None and page_res is not None and not page_cancelled:
                        try:
                            progress_callback(page.page_num, total_pages, page_res)
                        except Exception as cb_exc:
                            logger.warning(
                                "OCREngine progress_callback raised an exception on page %d: %s",
                                page.page_num,
                                cb_exc,
                            )

                    if result.aborted:
                        break
                finally:
                    if getattr(page, "pil_image", None) is not None:
                        try:
                            page.pil_image.close()
                        except Exception:
                            pass
                        page.pil_image = None

            if not result.pages and not result.error:
                result.error = "Document produced 0 extractable pages"

        except PipelineError as exc:
            # File-level ingestion failure (nonexistent file, permission denied, 0-byte, corrupt)
            result.error = str(exc)
        except Exception as exc:
            # Unhandled failure during ingestion or processing
            logger.exception("Unexpected error processing document '%s': %s", file_path, exc)
            result.error = f"Unexpected processing failure: {exc}"

        result.total_duration = time.perf_counter() - start_time
        result.resolve_status()
        return result

    def close(self) -> None:
        """Release underlying client network session, connection pool, and layout detector resources."""
        if self.client and hasattr(self.client, "close"):
            self.client.close()
        with self._layout_detector_lock:
            if self._layout_detector is not None and hasattr(self._layout_detector, "close"):
                self._layout_detector.close()
            self._layout_detector = None

    def __enter__(self) -> "OCREngine":
        return self

    def __exit__(self, exc_type: Any, exc_val: Any, exc_tb: Any) -> None:
        self.close()



