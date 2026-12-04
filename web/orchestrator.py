"""Headless queue orchestrator for the AksaraSight Web UI."""

import asyncio
from dataclasses import dataclass, field
from enum import Enum
import logging
from pathlib import Path
import queue
import threading
from typing import Any, AsyncIterator, Dict, List, Optional, Set, Tuple
import uuid

from core.client import ServerOfflineError
from core.engine import OCREngine
from core.models import JobConfig, JobStatus as CoreJobStatus, OCRResult, PageResult

logger = logging.getLogger(__name__)

DEFAULT_MAX_QUEUE_SIZE: int = 50
MAX_STORED_JOBS: int = 50
TERMINAL_EVENTS: frozenset[str] = frozenset({"completed", "failed", "cancelled"})


def _safe_enqueue_event(target_q: asyncio.Queue, item: Dict[str, Any]) -> None:
    """Enqueue event payload into target subscriber queue with queue-full terminal eviction."""
    try:
        target_q.put_nowait(item)
    except asyncio.QueueFull:
        if item.get("event") not in TERMINAL_EVENTS:
            return
        deque_obj = getattr(target_q, "_queue", None)
        if deque_obj is not None:
            removed = False
            for idx, queued_item in enumerate(deque_obj):
                if not isinstance(queued_item, dict) or queued_item.get("event") not in TERMINAL_EVENTS:
                    del deque_obj[idx]
                    removed = True
                    break
            if not removed:
                deque_obj.popleft()
        else:
            try:
                target_q.get_nowait()
            except asyncio.QueueEmpty:
                pass
        try:
            target_q.put_nowait(item)
        except asyncio.QueueFull:
            pass



class JobStatus(str, Enum):
    """Job status lifecycle states in web orchestrator."""

    UPLOADED = "UPLOADED"
    QUEUED = "QUEUED"
    PROCESSING = "PROCESSING"
    SUCCESS = "SUCCESS"
    PARTIAL = "PARTIAL"
    FAILED = "FAILED"
    CANCELLED = "CANCELLED"


@dataclass
class JobState:
    """State tracking model for an extraction job."""

    job_id: str
    filename: str
    file_path: Path
    status: JobStatus = JobStatus.UPLOADED
    page_count: int = 0
    current_page: int = 0
    pages_data: Dict[int, Dict[str, Any]] = field(default_factory=dict)
    result: Optional[OCRResult] = None
    error: Optional[str] = None
    cancel_event: threading.Event = field(default_factory=threading.Event)
    run_id: str = field(default_factory=lambda: uuid.uuid4().hex[:8])
    prompt_mode: str = "text"
    dpi: Optional[int] = None
    layout_mode: Optional[str] = None


class WebOrchestrator:
    """Coordinates headless extraction queues and broadcasts real-time SSE events."""

    def __init__(
        self,
        engine: OCREngine,
        max_queue_size: Optional[int] = None,
        max_stored_jobs: Optional[int] = None,
    ) -> None:
        self.engine = engine
        self.jobs: Dict[str, JobState] = {}
        self.max_stored_jobs = max_stored_jobs or MAX_STORED_JOBS
        self._queue: queue.Queue[str] = queue.Queue(
            maxsize=max_queue_size or DEFAULT_MAX_QUEUE_SIZE
        )
        self._lock = threading.RLock()
        self._subscribers: Set[Tuple[asyncio.Queue, asyncio.AbstractEventLoop]] = set()
        self._stop_event = threading.Event()
        self._is_worker_executing: bool = False
        self._current_job_id: Optional[str] = None
        self._pending_unlinks: Set[Path] = set()
        self._worker_thread = threading.Thread(
            target=self._worker_loop, daemon=True, name="AksaraSight-WebWorker"
        )
        self._worker_thread.start()

    def is_busy(self) -> bool:
        """Return True if any job is queued in memory or currently executing on the worker thread."""
        with self._lock:
            return self._is_worker_executing or not self._queue.empty()

    def is_processing(self) -> bool:
        """Return True if any job in the orchestrator registry is currently processing or actively executing."""
        with self._lock:
            return self._is_worker_executing or any(job.status == JobStatus.PROCESSING for job in self.jobs.values())

    def defer_or_unlink(self, file_path: Optional[Path], job_id: Optional[str] = None) -> bool:
        """Unlink file immediately, or defer until current worker thread execution completes."""
        if not file_path:
            return False
        with self._lock:
            if self._is_worker_executing and (job_id is None or job_id == self._current_job_id):
                self._pending_unlinks.add(file_path)
                return False
        if file_path.exists():
            try:
                file_path.unlink()
                return True
            except OSError as unlink_err:
                logger.warning("Failed to unlink file %s: %s", file_path, unlink_err)
                return False
        return False

    def get_jobs_snapshot(self) -> List[Dict[str, Any]]:
        """Return an in-memory snapshot of all active documents in frontend DocumentItem format."""
        with self._lock:
            status_map = {
                JobStatus.UPLOADED: "Not extracted",
                JobStatus.QUEUED: "Waiting",
                JobStatus.PROCESSING: "Processing",
                JobStatus.SUCCESS: "Done",
                JobStatus.PARTIAL: "Truncated",
                JobStatus.FAILED: "Failed",
                JobStatus.CANCELLED: "Waiting",
            }
            snapshot: List[Dict[str, Any]] = []

            for job in self.jobs.values():
                sorted_page_items = sorted(list(job.pages_data.items()), key=lambda kv: kv[0])
                page_texts = [p.get("text", "") for _, p in sorted_page_items if p.get("text", "").strip()]
                full_text = "\n\n---\n\n".join(page_texts) if page_texts else ""

                doc_status = status_map.get(job.status, "Waiting")
                if job.status == JobStatus.SUCCESS and any(
                    p.get("truncated", False) for p in list(job.pages_data.values())
                ):
                    doc_status = "Truncated"

                if job.status == JobStatus.UPLOADED:
                    status_note = "Ready to extract"
                elif job.status == JobStatus.CANCELLED:
                    status_note = "Job cancelled"
                else:
                    status_note = job.error

                pages_data: Dict[int, Dict[str, Any]] = {}
                for p_num, p in sorted_page_items:
                    pages_data[p_num] = {
                        "pageNumber": p_num,
                        "text": p.get("text", ""),
                        "latency": p.get("latency", 0.0),
                        "tokens": p.get("tokens", 0),
                        "isTruncated": p.get("truncated", False),
                        "error": p.get("error"),
                        "status": p.get("status"),
                    }

                file_size_str = "0.0 MB"
                if job.file_path and job.file_path.exists():
                    try:
                        size_bytes = job.file_path.stat().st_size
                        if size_bytes >= 1024 * 1024:
                            file_size_str = f"{size_bytes / (1024 * 1024):.1f} MB"
                        else:
                            file_size_str = f"{size_bytes / 1024:.1f} KB"
                    except OSError:
                        file_size_str = "0.0 MB"

                processed_pages = (
                    job.current_page
                    if job.status == JobStatus.PROCESSING
                    else len(job.pages_data)
                )

                snapshot.append(
                    {
                        "id": job.job_id,
                        "name": job.filename,
                        "pages": job.page_count,
                        "processedPages": processed_pages,
                        "size": file_size_str,
                        "status": doc_status,
                        "statusNote": status_note,
                        "currentPage": 1,
                        "docType": "custom-image",
                        "previewImageUrl": f"/api/documents/{job.job_id}/pages/1/preview",
                        "extractedText": full_text,
                        "pagesData": pages_data,
                        "run_id": job.run_id,
                        "runId": job.run_id,
                        "promptMode": job.prompt_mode,
                    }
                )

            return snapshot

    def _prune_terminal_jobs(self) -> None:
        """Prune oldest terminal jobs (SUCCESS, FAILED, CANCELLED) if total jobs exceed capacity."""
        pruned: List[JobState] = []
        with self._lock:
            if len(self.jobs) <= self.max_stored_jobs:
                return
            for job in list(self.jobs.values()):
                if job.status in (JobStatus.SUCCESS, JobStatus.FAILED, JobStatus.CANCELLED, JobStatus.PARTIAL):
                    self.jobs.pop(job.job_id, None)
                    pruned.append(job)
                    if len(self.jobs) <= self.max_stored_jobs:
                        break

        for job in pruned:
            if job.file_path:
                self.defer_or_unlink(job.file_path, job_id=job.job_id)

    def register_job(self, job: JobState) -> None:
        """Register a newly uploaded job in the orchestrator registry."""
        with self._lock:
            self.jobs[job.job_id] = job
        self._prune_terminal_jobs()

    def get_job(self, job_id: str) -> Optional[JobState]:
        """Retrieve a job by its unique identifier."""
        with self._lock:
            return self.jobs.get(job_id)

    def remove_job(self, job_id: str) -> Optional[JobState]:
        """Cancel and remove a job from the registry."""
        with self._lock:
            job = self.jobs.pop(job_id, None)
        if job:
            job.cancel_event.set()
        return job

    def enqueue(
        self,
        job_id: str,
        prompt_mode: str = "text",
        dpi: Optional[int] = None,
        layout_mode: Optional[str] = None,
    ) -> None:
        """Enqueue an existing job for processing."""
        with self._lock:
            job = self.jobs.get(job_id)
            if not job:
                raise KeyError(f"Job '{job_id}' not found")
            if job.status == JobStatus.QUEUED:
                raise RuntimeError(
                    f"Job '{job_id}' is already queued"
                )
            if job.status == JobStatus.PROCESSING:
                if not job.cancel_event.is_set():
                    raise RuntimeError(
                        f"Job '{job_id}' is already processing"
                    )

            run_id = uuid.uuid4().hex[:8]
            cancel_event = threading.Event()
            token = (job_id, run_id, cancel_event)
            try:
                self._queue.put_nowait(token)
            except queue.Full as exc:
                raise queue.Full(
                    f"Processing queue is full (max {self._queue.maxsize} jobs)"
                ) from exc
            job.prompt_mode = prompt_mode
            job.dpi = dpi
            job.layout_mode = layout_mode
            job.run_id = run_id
            job.pages_data.clear()
            job.current_page = 0
            job.cancel_event = cancel_event
            job.error = None
            job.result = None
            job.status = JobStatus.QUEUED
            self.broadcast("queued", {"job_id": job.job_id})


    def cancel(self, job_id: str) -> bool:
        """Signal cooperative cancellation for a job."""
        with self._lock:
            job = self.jobs.get(job_id)
            if not job:
                return False
            job.cancel_event.set()
            if job.status in (JobStatus.QUEUED, JobStatus.UPLOADED, JobStatus.PROCESSING):
                job.status = JobStatus.CANCELLED
                self.broadcast("cancelled", {"job_id": job.job_id})
        self._prune_terminal_jobs()
        return True

    def broadcast(self, event_type: str, data: Dict[str, Any]) -> None:
        """Broadcast an event payload to all active SSE subscriber queues."""
        payload = {"event": event_type, "data": data}
        with self._lock:
            dead = []
            for entry in list(self._subscribers):
                q, loop = entry
                if loop.is_closed():
                    dead.append(entry)
                else:
                    try:
                        loop.call_soon_threadsafe(_safe_enqueue_event, q, payload)
                    except RuntimeError:
                        dead.append(entry)
            for entry in dead:
                self._subscribers.discard(entry)

    async def subscribe(self, timeout: Optional[float] = 15.0) -> AsyncIterator[Dict[str, Any]]:
        """Subscribe to broadcast events, yielding event dictionaries."""
        q: asyncio.Queue = asyncio.Queue(maxsize=100)
        loop = asyncio.get_running_loop()
        entry = (q, loop)
        with self._lock:
            self._subscribers.add(entry)
        try:
            while not self._stop_event.is_set():
                try:
                    if timeout is not None:
                        try:
                            msg = await asyncio.wait_for(q.get(), timeout=timeout)
                        except (asyncio.TimeoutError, TimeoutError):
                            yield {"event": "_ping"}
                            continue
                    else:
                        msg = await q.get()
                    yield msg
                except asyncio.CancelledError:
                    break
        finally:
            with self._lock:
                self._subscribers.discard(entry)

    def stop(self) -> None:
        """Signal worker thread and subscribers to stop."""
        self._stop_event.set()
        try:
            self._queue.put_nowait("")
        except queue.Full:
            pass

    def shutdown(self, timeout: float = 2.0) -> None:
        """Stop worker thread and wait for it to exit."""
        self.stop()
        if self._worker_thread.is_alive():
            self._worker_thread.join(timeout=timeout)

    def _worker_loop(self) -> None:
        """Background thread executing queued jobs sequentially."""
        while not self._stop_event.is_set():
            try:
                raw_item = self._queue.get()
            except Exception as exc:
                if self._stop_event.is_set():
                    break
                logger.exception("Unexpected exception retrieving job from queue: %s", exc)
                continue

            if self._stop_event.is_set() or not raw_item:
                break

            if isinstance(raw_item, tuple):
                job_id, item_run_id, item_cancel_event = raw_item
            else:
                job_id = raw_item
                item_run_id = None
                item_cancel_event = None

            with self._lock:
                job = self.jobs.get(job_id)
                if not job:
                    continue

                if item_run_id is not None and job.run_id != item_run_id:
                    continue

                if (item_cancel_event is not None and item_cancel_event.is_set()) or job.cancel_event.is_set():
                    if job.status != JobStatus.CANCELLED:
                        job.status = JobStatus.CANCELLED
                        self.broadcast("cancelled", {"job_id": job.job_id})
                    continue

                job.status = JobStatus.PROCESSING
                self._is_worker_executing = True
                self._current_job_id = job.job_id
                run_dpi = job.dpi
                run_prompt_mode = job.prompt_mode
                run_layout_mode = getattr(job, "layout_mode", None)
                run_cancel_event = (
                    item_cancel_event
                    if item_cancel_event is not None
                    else job.cancel_event
                )
                self.broadcast(
                    "started",
                    {
                        "job_id": job.job_id,
                        "filename": job.filename,
                        "pages": job.page_count,
                        "run_id": job.run_id,
                    },
                )

            def on_progress(page_num: int, total_pages: int, page_res: PageResult) -> None:
                with self._lock:
                    if (
                        (item_run_id is not None and job.run_id != item_run_id)
                        or (run_cancel_event is not None and run_cancel_event.is_set())
                        or job.cancel_event.is_set()
                    ):
                        return
                    tokens = 0
                    if page_res.raw_json and isinstance(page_res.raw_json, dict):
                        usage = page_res.raw_json.get("usage", {})
                        if isinstance(usage, dict):
                            tokens = usage.get("total_tokens", 0)
                    text = page_res.markdown or ""
                    latency = getattr(page_res, "latency", 0.0)
                    truncated = getattr(page_res, "truncated", False)
                    page_error = getattr(page_res, "error", None)
                    raw_status = getattr(page_res, "status", None)
                    page_status = (
                        raw_status.value
                        if hasattr(raw_status, "value")
                        else (str(raw_status) if raw_status is not None else None)
                    )

                    job.current_page = page_num
                    job.pages_data[page_num] = {
                        "text": text,
                        "latency": latency,
                        "tokens": tokens,
                        "truncated": truncated,
                        "error": page_error,
                        "status": page_status,
                    }
                self.broadcast(
                    "page_progress",
                    {
                        "job_id": job.job_id,
                        "page_number": page_num,
                        "total_pages": total_pages,
                        "text": text,
                        "latency": latency,
                        "tokens": tokens,
                        "truncated": truncated,
                        "status": page_status,
                        "error": page_error,
                    },
                )

            result = None
            try:
                try:
                    doc_settings = getattr(self.engine, "settings", None)
                    effective_dpi = (
                        run_dpi
                        if run_dpi is not None
                        else (getattr(doc_settings, "dpi", 100) if doc_settings is not None else 100)
                    )
                    if doc_settings is not None:
                        cfg = JobConfig(
                            dpi=effective_dpi,
                            max_image_dimension=getattr(doc_settings, "max_image_dimension", 2048),
                            prompt_mode=run_prompt_mode,
                            layout_mode=run_layout_mode,
                        )
                    else:
                        cfg = JobConfig(
                            dpi=effective_dpi,
                            prompt_mode=run_prompt_mode,
                            layout_mode=run_layout_mode,
                        )

                    logger.info(
                        "Executing job %s with prompt_mode '%s' (effective prompt: %r)",
                        job.job_id,
                        run_prompt_mode,
                        cfg.effective_prompt,
                    )

                    result = self.engine.process_document(
                        source=job.file_path,
                        config=cfg,
                        cancel_token=run_cancel_event,
                        progress_callback=on_progress,
                    )
                    with self._lock:
                        if item_run_id is None or job.run_id == item_run_id:
                            job.result = result
                except ServerOfflineError as e:
                    result = None
                    with self._lock:
                        if item_run_id is None or job.run_id == item_run_id:
                            is_cancelling = (
                                (run_cancel_event is not None and run_cancel_event.is_set())
                                or job.cancel_event.is_set()
                            )
                            if not is_cancelling:
                                job.status = JobStatus.FAILED
                                job.error = str(e)
                except Exception as e:
                    logger.exception("Unexpected error processing job %s", job.job_id)
                    result = None
                    with self._lock:
                        if item_run_id is None or job.run_id == item_run_id:
                            is_cancelling = (
                                (run_cancel_event is not None and run_cancel_event.is_set())
                                or job.cancel_event.is_set()
                            )
                            if not is_cancelling:
                                job.status = JobStatus.FAILED
                                job.error = str(e)
            finally:
                with self._lock:
                    self._is_worker_executing = False
                    self._current_job_id = None
                    unlinks_to_perform = list(self._pending_unlinks)
                    self._pending_unlinks.clear()
                for pending_p in unlinks_to_perform:
                    if pending_p and pending_p.exists():
                        try:
                            pending_p.unlink()
                        except OSError as e:
                            logger.warning("Deferred unlink failed for %s: %s", pending_p, e)

            try:
                with self._lock:
                    if item_run_id is not None and job.run_id != item_run_id:
                        continue
                    is_removed = job.job_id not in self.jobs

                if is_removed:
                    if job.file_path:
                        self.defer_or_unlink(job.file_path, job_id=job.job_id)
                    continue

                with self._lock:
                    if item_run_id is not None and job.run_id != item_run_id:
                        continue
                    if (
                        (run_cancel_event is not None and run_cancel_event.is_set())
                        or job.cancel_event.is_set()
                        or getattr(result, "status", None) == CoreJobStatus.CANCELLED
                    ):
                        if job.status != JobStatus.CANCELLED:
                            job.status = JobStatus.CANCELLED
                            self.broadcast("cancelled", {"job_id": job.job_id})
                    elif result is None:
                        self.broadcast("failed", {"job_id": job.job_id, "error": job.error})
                    elif (
                        getattr(result, "status", None) == CoreJobStatus.FAILED
                        or getattr(result, "aborted", False)
                        or any(getattr(p, "status", None) == CoreJobStatus.FAILED for p in getattr(result, "pages", []))
                    ):
                        job.status = JobStatus.FAILED
                        if getattr(result, "error", None):
                            job.error = result.error
                        else:
                            failed_pages = [
                                p for p in getattr(result, "pages", [])
                                if getattr(p, "status", None) == CoreJobStatus.FAILED
                            ]
                            if failed_pages:
                                max_visible_errors = 3
                                visible_failures = failed_pages[:max_visible_errors]
                                details = "; ".join(
                                    f"page {p.page_num}: {p.error or 'Extraction failed'}"
                                    for p in visible_failures
                                )
                                remaining_count = len(failed_pages) - len(visible_failures)
                                if remaining_count > 0:
                                    page_word = "page" if remaining_count == 1 else "pages"
                                    details += f"; and {remaining_count} other {page_word} failed"
                                job.error = f"Extraction failed on {details}"
                            else:
                                job.error = "Document processing failed"
                        self.broadcast("failed", {"job_id": job.job_id, "error": job.error})
                    elif (
                        getattr(result, "status", None) == CoreJobStatus.PARTIAL
                        or any(p.get("truncated", False) for p in job.pages_data.values())
                    ):
                        job.status = JobStatus.PARTIAL
                        truncated_pages = [
                            p_num
                            for p_num, p in sorted(job.pages_data.items())
                            if p.get("truncated", False)
                        ]
                        if truncated_pages:
                            note = (
                                f"Output truncated on page(s) {', '.join(map(str, truncated_pages))} (hit token limit)"
                            )
                        elif getattr(result, "error", None):
                            note = result.error
                        else:
                            partial_err_pages = [
                                p for p in getattr(result, "pages", [])
                                if getattr(p, "error", None)
                            ]
                            if partial_err_pages:
                                visible_errs = partial_err_pages[:3]
                                details = "; ".join(
                                    f"page {p.page_num}: {p.error}" for p in visible_errs
                                )
                                rem = len(partial_err_pages) - len(visible_errs)
                                if rem > 0:
                                    page_word = "page" if rem == 1 else "pages"
                                    details += f"; and {rem} other {page_word} had partial errors"
                                note = f"Partial extraction completed with errors on {details}"
                            else:
                                note = "Partial extraction completed with errors"
                        job.error = note
                        self.broadcast(
                            "completed",
                            {
                                "job_id": job.job_id,
                                "pages": job.page_count,
                                "total_pages": job.page_count,
                                "status": "partial",
                                "truncated": bool(truncated_pages),
                                "truncated_pages": truncated_pages,
                                "status_note": note,
                            },
                        )
                    else:
                        job.status = JobStatus.SUCCESS
                        self.broadcast(
                            "completed",
                            {
                                "job_id": job.job_id,
                                "pages": job.page_count,
                                "total_pages": job.page_count,
                                "status": "success",
                                "truncated": False,
                                "truncated_pages": [],
                                "status_note": None,
                            },
                        )
                self._prune_terminal_jobs()
            except Exception as exc:
                logger.exception("Unexpected error during post-processing for job %s", job.job_id)
                notify_failed = False
                with self._lock:
                    cur_job = self.jobs.get(job.job_id)
                    if (
                        cur_job is not None
                        and (item_run_id is None or cur_job.run_id == item_run_id)
                        and cur_job.status == JobStatus.PROCESSING
                    ):
                        cur_job.status = JobStatus.FAILED
                        cur_job.error = str(exc)
                        notify_failed = True
                if notify_failed:
                    try:
                        self.broadcast("failed", {"job_id": job.job_id, "error": str(exc)})
                    except Exception:
                        logger.exception("Failed to broadcast failure for job %s", job.job_id)
