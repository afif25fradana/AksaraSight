"""Unit tests for OCREngine orchestration (core/engine.py)."""

import io
from pathlib import Path
import threading
from unittest.mock import MagicMock, patch
from PIL import Image
import pypdfium2 as pdfium
import pytest

from config.settings import Settings
from core.client import (
    ClientError,
    ServerOfflineError,
    ServerTimeoutError,
    VisionClient,
)
from core.engine import OCREngine
from core.models import JobConfig, JobStatus
from core.pipeline import ExtractedPage
from tests.fixture_helpers import load_real_glm_ocr_response


# Fixtures & Helpers

@pytest.fixture
def mock_client() -> MagicMock:
    client = MagicMock(spec=VisionClient)
    client.complete.return_value = (
        "# Page Title\nRecognized text.",
        load_real_glm_ocr_response(content="# Page Title\nRecognized text.", cmpl_id="test-cmpl"),
        0.25,
        False,
    )
    return client


@pytest.fixture
def sample_image_bytes() -> bytes:
    img = Image.new("RGB", (100, 100), color="blue")
    buf = io.BytesIO()
    img.save(buf, format="PNG")
    return buf.getvalue()


@pytest.fixture
def sample_pdf_path(tmp_path: Path) -> Path:
    """Create a valid 3-page PDF for orchestration testing."""
    pdf = pdfium.PdfDocument.new()
    for _ in range(3):
        pdf.new_page(width=200, height=200)
    path = tmp_path / "test_doc_3pages.pdf"
    pdf.save(path)
    pdf.close()
    return path


# Pipeline & Generator Laziness Isolation Tests

def test_engine_catches_nonexistent_file_laziness_fix(mock_client: MagicMock) -> None:
    """Verify generator laziness: check_preflight runs and is caught cleanly."""
    engine = OCREngine(client=mock_client)
    nonexistent = "path_to_completely_missing_document_12345.pdf"

    result = engine.process_document(nonexistent)

    assert result.status == JobStatus.FAILED
    assert result.error is not None
    assert "not found" in result.error.lower()
    assert len(result.pages) == 0
    assert result.total_duration >= 0.0
    mock_client.complete.assert_not_called()


def test_engine_catches_zero_byte_file(tmp_path: Path, mock_client: MagicMock) -> None:
    zero_file = tmp_path / "empty.pdf"
    zero_file.write_bytes(b"")

    engine = OCREngine(client=mock_client)
    result = engine.process_document(zero_file)

    assert result.status == JobStatus.FAILED
    assert result.error is not None
    assert "empty" in result.error.lower() or "0 bytes" in result.error.lower()
    assert len(result.pages) == 0
    mock_client.complete.assert_not_called()



def test_engine_catches_unsupported_format(tmp_path: Path, mock_client: MagicMock) -> None:
    docx_file = tmp_path / "notes.docx"
    docx_file.write_bytes(b"PK\x03\x04Some fake docx bytes that are neither PDF nor image")

    engine = OCREngine(client=mock_client)
    result = engine.process_document(docx_file)

    assert result.status == JobStatus.FAILED
    assert result.error is not None
    assert "unsupported" in result.error.lower()
    assert len(result.pages) == 0
    mock_client.complete.assert_not_called()


# Happy Path Orchestration Tests

def test_engine_process_document_success(sample_pdf_path: Path, mock_client: MagicMock) -> None:
    engine = OCREngine(client=mock_client)
    config = JobConfig(prompt_mode="table")

    result = engine.process_document(sample_pdf_path, config=config)

    assert result.status == JobStatus.SUCCESS
    assert result.error is None
    assert len(result.pages) == 3
    assert mock_client.complete.call_count == 3

    # Check effective prompt was forwarded to client
    _, kwargs = mock_client.complete.call_args
    assert kwargs["prompt"] == "Table Recognition:"

    # Verify each page result
    for i, p in enumerate(result.pages, 1):
        assert p.page_num == i
        assert p.status == JobStatus.SUCCESS
        assert p.markdown == "# Page Title\nRecognized text."
        assert p.error is None
        assert p.latency == 0.25

    # Verify aggregate markdown
    assert "---" in result.markdown
    assert result.total_duration > 0.0




# Per-Page Fault Isolation Tests (Partial Success)

def test_engine_per_page_isolation_client_errors(sample_pdf_path: Path, mock_client: MagicMock) -> None:
    """Page 1 succeeds, Page 2 times out, Page 3 succeeds -> PARTIAL status."""
    mock_client.complete.side_effect = [
        ("Page 1 Markdown", load_real_glm_ocr_response(content="Page 1 Markdown", cmpl_id="cmpl-1"), 0.2, False),
        ServerTimeoutError("Request to backend timed out after 60s"),
        ("Page 3 Markdown", load_real_glm_ocr_response(content="Page 3 Markdown", cmpl_id="cmpl-3"), 0.3, False),
    ]

    engine = OCREngine(client=mock_client)
    result = engine.process_document(sample_pdf_path)

    assert result.status == JobStatus.PARTIAL
    assert len(result.pages) == 3

    assert result.pages[0].status == JobStatus.SUCCESS
    assert result.pages[0].markdown == "Page 1 Markdown"

    assert result.pages[1].status == JobStatus.FAILED
    assert "timed out" in str(result.pages[1].error)
    assert result.pages[1].markdown == ""

    assert result.pages[2].status == JobStatus.SUCCESS
    assert result.pages[2].markdown == "Page 3 Markdown"

    # Only successful pages are included in aggregate markdown
    assert "Page 1 Markdown" in result.markdown
    assert "Page 3 Markdown" in result.markdown


# ServerOfflineError Fail-Fast Short-Circuit Tests

def test_engine_server_offline_on_first_page_short_circuits(
    sample_pdf_path: Path,
    mock_client: MagicMock,
) -> None:
    """Server offline on page 1 aborts remaining pages with informative error."""
    mock_client.complete.side_effect = ServerOfflineError("Connection refused on port 8080")

    engine = OCREngine(client=mock_client)
    result = engine.process_document(sample_pdf_path)

    assert result.status == JobStatus.FAILED
    assert mock_client.complete.call_count == 1
    assert len(result.pages) == 1
    assert result.pages[0].status == JobStatus.FAILED

    # Error message explicitly details stopping page without claiming exact total count
    assert result.aborted is True
    assert result.error is not None
    assert "Inference backend offline on page 1" in result.error
    assert "remaining pages not attempted" in result.error
    assert "Connection refused on port 8080" in result.error


def test_engine_server_offline_mid_document_short_circuits(
    sample_pdf_path: Path,
    mock_client: MagicMock,
) -> None:
    """Server dies on page 2 after page 1 succeeds -> aborts page 3, marks FAILED."""
    mock_client.complete.side_effect = [
        ("Page 1 text", load_real_glm_ocr_response(content="Page 1 text", cmpl_id="cmpl-1"), 0.1, False),
        ServerOfflineError("Connection reset by peer"),
    ]

    engine = OCREngine(client=mock_client)
    result = engine.process_document(sample_pdf_path)

    # Status resolves to FAILED due to file-level abort error, while successful pages are preserved in pages
    assert result.status == JobStatus.FAILED
    assert result.aborted is True
    assert mock_client.complete.call_count == 2
    assert len(result.pages) == 2

    assert result.pages[0].status == JobStatus.SUCCESS
    assert result.pages[1].status == JobStatus.FAILED

    assert result.error is not None
    assert "Inference backend offline on page 2 (after 1 page(s) succeeded)" in result.error
    assert "remaining pages not attempted" in result.error
    assert "Connection reset by peer" in result.error





# Pipeline-Yielded Page Failure Test

def test_engine_handles_pipeline_rasterization_failure(mock_client: MagicMock) -> None:
    """Simulate a single page failing during rasterization from pipeline."""
    bad_page = ExtractedPage(page_num=1, error="Corrupt page raster stream")
    good_page = ExtractedPage(page_num=2, image_b64="data:image/jpeg;base64,abc")

    engine = OCREngine(client=mock_client)

    # Mock pipeline.ingest
    with pytest.MonkeyPatch.context() as mp:
        mp.setattr("core.engine.ingest", lambda *args, **kwargs: iter([bad_page, good_page]))
        result = engine.process_document("mock_multipage.pdf")

    assert result.status == JobStatus.PARTIAL
    assert len(result.pages) == 2
    assert result.pages[0].status == JobStatus.FAILED
    assert "Corrupt page raster stream" in str(result.pages[0].error)
    assert result.pages[1].status == JobStatus.SUCCESS
    # Client should only be called for the successful page
    assert mock_client.complete.call_count == 1


# Page Limits & Cancellation Tests

def test_engine_max_pages_limit(sample_pdf_path: Path, mock_client: MagicMock) -> None:
    """Verify max_pages limits number of pages processed on multi-page documents."""
    engine = OCREngine(client=mock_client)
    config = JobConfig(max_pages=2)

    result = engine.process_document(sample_pdf_path, config=config)

    assert result.status == JobStatus.SUCCESS
    assert len(result.pages) == 2
    assert mock_client.complete.call_count == 2
    assert result.pages[0].page_num == 1
    assert result.pages[1].page_num == 2


def test_engine_inter_page_cancellation(sample_pdf_path: Path, mock_client: MagicMock) -> None:
    """Verify cancel_token halts processing cleanly between pages."""
    cancel_token = threading.Event()

    def complete_side_effect(*args, **kwargs):
        # Trigger cancellation after the first page completes
        cancel_token.set()
        return ("# Page 1 Text", load_real_glm_ocr_response(content="# Page 1 Text", cmpl_id="cmpl-1"), 0.1, False)

    mock_client.complete.side_effect = complete_side_effect

    engine = OCREngine(client=mock_client)
    result = engine.process_document(sample_pdf_path, cancel_token=cancel_token)

    assert result.status == JobStatus.CANCELLED
    assert result.cancelled is True
    assert result.error is not None
    assert "Processing cancelled by user after page 1" in result.error
    assert result.pages[0].status == JobStatus.SUCCESS
    assert result.pages[0].markdown == "# Page 1 Text"


# Progress Callback & Image Retention Tests

def test_engine_progress_callback_invoked(sample_pdf_path: Path, mock_client: MagicMock) -> None:
    """Verify progress_callback is called after each page with current_page, total_pages, and PageResult."""
    events = []

    def on_progress(current_page: int, total_pages: int, page_res) -> None:
        events.append((current_page, total_pages, page_res.page_num, page_res.status))

    engine = OCREngine(client=mock_client)
    result = engine.process_document(sample_pdf_path, progress_callback=on_progress)

    assert result.status == JobStatus.SUCCESS
    assert len(events) == 3
    assert events == [
        (1, 3, 1, JobStatus.SUCCESS),
        (2, 3, 2, JobStatus.SUCCESS),
        (3, 3, 3, JobStatus.SUCCESS),
    ]



def test_engine_progress_callback_exception_does_not_crash_pipeline(
    sample_pdf_path: Path,
    mock_client: MagicMock,
) -> None:
    """Verify an exception raised inside progress_callback does not abort engine processing."""
    def buggy_callback(current_page: int, total_pages: int, page_res) -> None:
        raise RuntimeError("Bug in user callback!")

    engine = OCREngine(client=mock_client)
    result = engine.process_document(sample_pdf_path, progress_callback=buggy_callback)

    assert result.status == JobStatus.SUCCESS
    assert len(result.pages) == 3


def test_engine_forwards_dpi_and_max_image_dimension(mock_client: MagicMock) -> None:
    """Verify OCREngine resolves and forwards dpi and max_image_dimension to ingest()."""
    from unittest.mock import patch

    settings = Settings(dpi=150, max_image_dimension=1024)
    engine = OCREngine(settings=settings, client=mock_client)

    with patch("core.engine.ingest", return_value=iter([])) as mock_ingest:
        # Default config: reads from settings
        engine.process_document("dummy.pdf")
        mock_ingest.assert_called_with("dummy.pdf", dpi=150, max_image_dimension=1024, include_pil=False)

    with patch("core.engine.ingest", return_value=iter([])) as mock_ingest:
        # Explicit JobConfig override
        custom_cfg = JobConfig(dpi=200, max_image_dimension=4096)
        engine.process_document("dummy.pdf", config=custom_cfg)
        mock_ingest.assert_called_with("dummy.pdf", dpi=200, max_image_dimension=4096, include_pil=False)


def test_engine_verify_backend_lifecycle_and_caching(mock_client: MagicMock) -> None:
    """Verify OCREngine.verify_backend caches result and respects invalidation."""
    engine = OCREngine(client=mock_client)
    assert engine._multimodal_verified is False

    # First call: runs probe
    engine.verify_backend()
    assert mock_client.verify_multimodal_support.call_count == 1
    assert engine._multimodal_verified is True

    # Second call: cached (no-op)
    engine.verify_backend()
    assert mock_client.verify_multimodal_support.call_count == 1

    # Force bypasses cache
    engine.verify_backend(force=True)
    assert mock_client.verify_multimodal_support.call_count == 2

    # Invalidation resets cache
    engine.invalidate_backend_verification()
    assert engine._multimodal_verified is False
    engine.verify_backend()
    assert mock_client.verify_multimodal_support.call_count == 3


def test_engine_verify_backend_raises_on_failure(mock_client: MagicMock) -> None:
    """Verify OCREngine.verify_backend raises error when client probe fails."""
    mock_client.verify_multimodal_support.side_effect = ClientError("Backend failed multimodal self-test")
    engine = OCREngine(client=mock_client)
    with pytest.raises(ClientError, match="Backend failed multimodal self-test"):
        engine.verify_backend()
    assert engine._multimodal_verified is False


# End-to-End Loopback Server & Engine Lifecycle Integration Tests

def test_engine_close_lifecycle() -> None:
    """Verify engine.close() safely releases client network session."""
    client = MagicMock(spec=VisionClient)
    engine = OCREngine(client=client)
    engine.close()
    assert client.close.call_count == 1

    # Safe to call multiple times or when client lacks close
    engine_no_client = OCREngine()
    engine_no_client.close()


def test_engine_context_manager_lifecycle() -> None:
    """Verify engine context manager (__enter__/__exit__) closes client session."""
    client = MagicMock(spec=VisionClient)
    with OCREngine(client=client) as engine:
        assert isinstance(engine, OCREngine)
    assert client.close.call_count == 1


def test_engine_real_loopback_e2e_pipeline_and_client_integration(tmp_path: Path) -> None:
    """Verify complete vertical stack: pypdfium2 PDF -> OCREngine -> VisionClient -> TCP loopback server."""
    import http.server
    import json
    from core.formatter import format_output, save_artifacts
    from core.models import OutputFormat

    class FakeOCRHandler(http.server.BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            if self.path in ("/health", "/v1/health"):
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(b'{"status": "ok"}')
            elif self.path in ("/models", "/v1/models"):
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(b'{"data": [{"id": "PaddleOCR-VL"}]}')
            else:
                self.send_response(404)
                self.end_headers()

        def do_POST(self) -> None:
            try:
                content_len = int(self.headers.get("Content-Length", 0))
            except (ValueError, TypeError):
                content_len = 0

            if self.path in ("/v1/chat/completions", "/chat/completions"):
                req_body = self.rfile.read(content_len)
                req_json = json.loads(req_body.decode("utf-8"))

                # Validate OpenAI wire structure generated by VisionClient
                assert "messages" in req_json
                assert "model" in req_json
                content_list = req_json["messages"][0]["content"]
                assert any(part.get("type") == "image_url" for part in content_list)

                # Send wire-accurate PaddleOCR-VL completion
                resp_payload = load_real_glm_ocr_response(
                    content="# E2E Recognized Invoice\nInvoice content line.",
                    cmpl_id="e2e-cmpl-001",
                )
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(json.dumps(resp_payload).encode("utf-8"))
            else:
                if content_len > 0:
                    self.rfile.read(content_len)
                self.send_response(404)
                self.end_headers()

        def log_message(self, format: str, *args: object) -> None:
            pass

    server = http.server.HTTPServer(("127.0.0.1", 0), FakeOCRHandler)
    server_port = server.server_address[1]
    server_thread = threading.Thread(target=server.serve_forever, daemon=True)
    server_thread.start()

    try:
        endpoint = f"http://127.0.0.1:{server_port}/v1"
        settings = Settings(
            local_endpoint=endpoint,
            timeout=5.0,
            max_retries=1,
        )
        client = VisionClient(settings=settings)
        engine = OCREngine(settings=settings, client=client)

        # 1. Verify backend probe over live loopback TCP socket
        engine.verify_backend()
        assert engine._multimodal_verified is True

        # 2. Process real 2-page PDF generated via pypdfium2
        pdf = pdfium.PdfDocument.new()
        pdf.new_page(width=300, height=400)
        pdf.new_page(width=300, height=400)
        test_pdf = tmp_path / "e2e_doc.pdf"
        pdf.save(str(test_pdf))
        pdf.close()

        result = engine.process_document(test_pdf)

        # 3. Assert end-to-end result validity
        assert result.status == JobStatus.SUCCESS
        assert len(result.pages) == 2
        for page in result.pages:
            assert page.status == JobStatus.SUCCESS
            assert page.markdown == "# E2E Recognized Invoice\nInvoice content line."
            assert page.raw_json is not None
            assert page.raw_json["id"] == "e2e-cmpl-001"
            assert page.raw_json["model"] == "PaddleOCR-VL-1.6-GGUF.gguf"
            assert page.raw_json["timings"]["prompt_n"] == 242
            assert page.latency > 0

        assert result.total_duration > 0

        # 4. Assert downstream formatting and disk persistence
        formatted = format_output(result, OutputFormat.BOTH)
        assert "# E2E Recognized Invoice" in formatted["markdown"]
        assert '"status": "SUCCESS"' in formatted["json"]

        out_dir = tmp_path / "e2e_out"
        out_dir.mkdir()
        save_artifacts(result, JobConfig(output_format=OutputFormat.BOTH), output_dir=out_dir)
        assert (out_dir / "e2e_doc.md").exists()
        assert (out_dir / "e2e_doc.json").exists()

        # 5. Engine cleanup
        engine.close()
    finally:
        server.shutdown()
        server.server_close()


def test_engine_truncation_resolves_partial_status(sample_pdf_path: Path, mock_client: MagicMock) -> None:
    """Verify finish_reason='length' (truncated=True) resolves to PARTIAL at both page and document level."""
    from core.docx_export import build_docx

    mock_client.complete.return_value = (
        "# Truncated Heading\nPartial transcription that hit max_tokens limit...",
        {"id": "cmpl-trunc", "choices": [{"finish_reason": "length"}]},
        0.25,
        True,
    )

    engine = OCREngine(client=mock_client)
    result = engine.process_document(sample_pdf_path)

    # Document-level status must be PARTIAL, not SUCCESS
    assert result.status == JobStatus.PARTIAL
    assert len(result.pages) == 3

    for page in result.pages:
        assert page.status == JobStatus.PARTIAL
        assert page.truncated is True
        assert "Truncated Heading" in page.markdown

    # Aggregated markdown preserves partial/truncated pages
    assert "Truncated Heading" in result.markdown

    # DOCX export preserves partial/truncated pages
    doc = build_docx(result)
    text_content = "\n".join(p.text for p in doc.paragraphs)
    assert "Truncated Heading" in text_content

    # Serialized dict reflects status and truncation
    res_dict = result.to_dict()
    assert res_dict["status"] == "PARTIAL"
    assert res_dict["pages"][0]["status"] == "PARTIAL"
    assert res_dict["pages"][0]["truncated"] is True


def test_engine_normal_completion_resolves_success_status(sample_pdf_path: Path, mock_client: MagicMock) -> None:
    """Regression test: finish_reason='stop' (truncated=False) resolves to SUCCESS at both page and document level."""
    mock_client.complete.return_value = (
        "# Full Heading\nComplete transcription without truncation.",
        {"id": "cmpl-ok", "choices": [{"finish_reason": "stop"}]},
        0.15,
        False,
    )

    engine = OCREngine(client=mock_client)
    result = engine.process_document(sample_pdf_path)

    assert result.status == JobStatus.SUCCESS
    assert len(result.pages) == 3

    for page in result.pages:
        assert page.status == JobStatus.SUCCESS
        assert page.truncated is False
        assert "Full Heading" in page.markdown

    assert "Full Heading" in result.markdown

    res_dict = result.to_dict()
    assert res_dict["status"] == "SUCCESS"
    assert res_dict["pages"][0]["status"] == "SUCCESS"
    assert res_dict["pages"][0]["truncated"] is False


def test_engine_process_document_handles_unexpected_exception(sample_pdf_path: Path) -> None:
    """Verify unexpected non-pipeline exceptions during ingestion are caught and recorded as FAILED."""
    engine = OCREngine()
    with patch("core.engine.ingest", side_effect=RuntimeError("Unexpected unhandled engine failure")):
        result = engine.process_document(sample_pdf_path)

    assert result.status == JobStatus.FAILED
    assert result.error is not None
    assert "Unexpected processing failure: Unexpected unhandled engine failure" in result.error


def test_engine_missing_image_b64_raises_corrupt_document_error(
    sample_pdf_path: Path,
    mock_client: MagicMock,
) -> None:
    """Verify that an extracted page claiming success but missing image_b64 fails with
    CorruptDocumentError, setting a specific document error rather than the generic unexpected failure message."""
    mock_page = MagicMock()
    mock_page.is_success = True
    mock_page.image_b64 = None
    mock_page.page_num = 1
    mock_page.total_pages = 1

    engine = OCREngine(client=mock_client)

    with patch("core.engine.ingest", return_value=iter([mock_page])):
        result = engine.process_document(sample_pdf_path)

    assert result.status == JobStatus.FAILED
    assert result.error == "Extracted page 1 contains no image data"
    assert "Unexpected processing failure" not in (result.error or "")
    mock_client.complete.assert_not_called()


def test_engine_reconfigure() -> None:
    """Verify OCREngine.reconfigure updates settings, syncs client endpoint, and invalidates verification."""
    engine = OCREngine()
    engine._multimodal_verified = True

    new_settings = Settings(local_endpoint="http://127.0.0.1:9999/v1", allow_remote=False)
    engine.reconfigure(new_settings)

    assert engine.settings == new_settings
    assert engine.client.settings == new_settings
    assert engine.client.endpoint == "http://127.0.0.1:9999/v1/chat/completions"
    assert engine._multimodal_verified is False






def test_process_document_in_flight_config_isolation(sample_pdf_path: Path, mock_client: MagicMock) -> None:
    """Verify that in-flight document processing completes with snapshotted client config despite engine reconfigure."""
    initial_settings = Settings(timeout=15.0, local_endpoint="http://127.0.0.1:8080/v1")
    engine = OCREngine(settings=initial_settings, client=mock_client)
    
    reconfigured_settings = Settings(timeout=99.0, local_endpoint="http://127.0.0.1:9999/v1")

    call_kwargs_history = []

    def complete_side_effect(*args, **kwargs):
        call_kwargs_history.append(kwargs)
        # Reconfigure engine mid-document between pages
        engine.reconfigure(reconfigured_settings)
        return ("# Page Text", load_real_glm_ocr_response(content="# Page Text", cmpl_id="cmpl-1"), 0.1, False)

    mock_client.complete.side_effect = complete_side_effect

    result = engine.process_document(sample_pdf_path)
    assert result.status == JobStatus.SUCCESS
    assert len(call_kwargs_history) == 3

    # In bug condition, complete() was called without endpoint/timeout kwargs, dynamically reading mutable client
    # In fixed condition, each complete() call explicitly receives snapshotted endpoint and timeout
    for call_kw in call_kwargs_history:
        assert call_kw.get("endpoint") == "http://127.0.0.1:8080/v1/chat/completions"
        assert call_kw.get("timeout") == 15.0


def test_process_document_formula_repeat_penalty(sample_pdf_path: Path, mock_client: MagicMock) -> None:
    """Verify formula prompt preset passes repeat_penalty=1.1 to client.complete()."""
    engine = OCREngine(client=mock_client)
    cfg = JobConfig(prompt_mode="formula")
    result = engine.process_document(sample_pdf_path, config=cfg)
    assert result.status == JobStatus.SUCCESS
    assert mock_client.complete.called
    for call in mock_client.complete.call_args_list:
        assert call.kwargs.get("repeat_penalty") == 1.1


def test_process_document_otsl_table_conversion(sample_pdf_path: Path) -> None:
    """Verify OTSL response tokens are converted to HTML table in result markdown."""
    client = MagicMock(spec=VisionClient)
    otsl_output = "<fcel>Col 1<fcel>Col 2<nl><fcel>Val 1<fcel>Val 2"
    client.complete.return_value = (otsl_output, {"id": "cmpl-table"}, 0.1, False)

    engine = OCREngine(client=client)
    cfg = JobConfig(prompt_mode="table")
    result = engine.process_document(sample_pdf_path, config=cfg)
    assert result.status == JobStatus.SUCCESS
    assert "<table>" in result.pages[0].markdown
    assert "<td>Col 1</td>" in result.pages[0].markdown


def test_engine_trims_repetition_loop_and_sets_partial_status(sample_pdf_path: Path) -> None:
    """Verify repetition loop trimming triggers PARTIAL status and preserves table + notice cleanly."""
    client = MagicMock(spec=VisionClient)
    loop_otsl = "<fcel>Header<nl>" + ("repeated cell text. " * 10)
    client.complete.return_value = (loop_otsl, {"id": "cmpl-loop"}, 0.1, False)

    engine = OCREngine(client=client)
    result = engine.process_document(sample_pdf_path, config=JobConfig(max_pages=1))

    assert result.status == JobStatus.PARTIAL
    assert result.pages[0].status == JobStatus.PARTIAL
    assert result.pages[0].truncated is True
    assert "<table>" in result.pages[0].markdown
    assert "[...output truncated at token limit...]" in result.pages[0].markdown


def test_engine_does_not_false_positive_truncate_wide_empty_table(sample_pdf_path: Path) -> None:
    """Verify legitimate 15 trailing <ecel> cells on normal stop stay JobStatus.SUCCESS."""
    client = MagicMock(spec=VisionClient)
    wide_otsl = "<fcel>Col1" + ("<ecel>" * 15) + "<nl><fcel>Val1" + ("<ecel>" * 15)
    client.complete.return_value = (wide_otsl, {"id": "cmpl-wide"}, 0.1, False)

    engine = OCREngine(client=client)
    result = engine.process_document(sample_pdf_path, config=JobConfig(prompt_mode="table", max_pages=1))

    assert result.status == JobStatus.SUCCESS
    assert result.pages[0].status == JobStatus.SUCCESS
    assert result.pages[0].truncated is False
    assert "[...output truncated at token limit...]" not in result.pages[0].markdown


def test_engine_triggers_otsl_conversion_on_any_otsl_tag_in_default_mode(sample_pdf_path: Path) -> None:
    """Verify OTSL conversion triggers on any _OTSL_TAG_RE match (e.g. <lcel><nl>) even in default mode."""
    client = MagicMock(spec=VisionClient)
    client.complete.return_value = ("Title<lcel><nl>", {"id": "cmpl-stray"}, 0.1, False)

    engine = OCREngine(client=client)
    result = engine.process_document(sample_pdf_path, config=JobConfig(prompt_mode="text", max_pages=1))

    assert result.status == JobStatus.SUCCESS
    assert result.pages[0].markdown == "Title"


# Two-Stage Layout Pipeline Tests


def _make_non_blank_png(path: Path, width: int = 200, height: int = 200) -> Path:
    from PIL import ImageDraw

    img = Image.new("RGB", (width, height), "white")
    draw = ImageDraw.Draw(img)
    draw.rectangle([20, 20, 180, 60], fill="black")
    img.save(path, format="PNG")
    return path


def _make_blank_png(path: Path, width: int = 200, height: int = 200) -> Path:
    img = Image.new("RGB", (width, height), "white")
    img.save(path, format="PNG")
    return path


def test_engine_init_lazy_layout_detector_and_close() -> None:
    """Verify OCREngine.__init__ leaves _layout_detector None and close() closes it."""
    client = MagicMock(spec=VisionClient)
    engine = OCREngine(client=client)
    assert engine._layout_detector is None
    assert hasattr(engine, "_layout_detector_lock")

    fake_detector = MagicMock()
    engine._layout_detector = fake_detector
    engine.close()
    fake_detector.close.assert_called_once()
    assert engine._layout_detector is None


def test_engine_layout_corrupt_fails_loud_never_falls_back(tmp_path: Path, mock_client: MagicMock) -> None:
    """LayoutModelCorruptError must fail loud with aborted=True even in auto mode."""
    from core.model_manager import LayoutModelCorruptError

    img_path = _make_non_blank_png(tmp_path / "doc.png")
    engine = OCREngine(settings=Settings(layout_mode="auto"), client=mock_client)

    with patch("core.engine.get_local_layout_model_path", side_effect=LayoutModelCorruptError("SHA-256 mismatch")):
        result = engine.process_document(img_path)

    assert result.status == JobStatus.FAILED
    assert result.aborted is True
    assert "SHA-256 mismatch" in (result.error or "")
    assert result.layout_fallback_reason is None
    mock_client.complete.assert_not_called()


def test_engine_layout_missing_auto_falls_back_two_stage_fails(
    tmp_path: Path,
    mock_client: MagicMock,
    caplog: pytest.LogCaptureFixture,
) -> None:
    """Missing layout weights fail loud in two_stage and log warning once + fallback in auto."""
    img_path = _make_non_blank_png(tmp_path / "doc.png")
    engine = OCREngine(client=mock_client)

    with patch("core.engine.get_local_layout_model_path", return_value=None):
        res_strict = engine.process_document(img_path, config=JobConfig(layout_mode="two_stage"))
        assert res_strict.status == JobStatus.FAILED
        assert res_strict.aborted is True
        mock_client.complete.assert_not_called()

        caplog.clear()
        res_auto = engine.process_document(img_path, config=JobConfig(layout_mode="auto"))
        assert res_auto.status == JobStatus.SUCCESS
        assert res_auto.layout_fallback_reason is not None
        assert res_auto.pages[0].raw_json == load_real_glm_ocr_response(
            content="# Page Title\nRecognized text.", cmpl_id="test-cmpl"
        )
        assert mock_client.complete.call_count == 1
        warn_records = [r for r in caplog.records if r.levelname == "WARNING"]
        assert len(warn_records) == 1


def test_engine_custom_prompt_and_single_stage_skip_layout(tmp_path: Path, mock_client: MagicMock) -> None:
    """custom_prompt and layout_mode='single_stage' bypass layout model lookup completely."""
    img_path = _make_non_blank_png(tmp_path / "doc.png")
    engine = OCREngine(client=mock_client)

    with patch("core.engine.get_local_layout_model_path") as mock_get_layout:
        res_single = engine.process_document(img_path, config=JobConfig(layout_mode="single_stage"))
        assert res_single.status == JobStatus.SUCCESS
        mock_get_layout.assert_not_called()

        res_custom = engine.process_document(
            img_path,
            config=JobConfig(layout_mode="two_stage", custom_prompt="Custom prompt:"),
        )
        assert res_custom.status == JobStatus.SUCCESS
        mock_get_layout.assert_not_called()


def test_engine_two_stage_multi_region_flow_sampling_otsl_and_pil_cleanup(
    tmp_path: Path,
) -> None:
    """Verify two-stage flow: region crops, sampling kwargs, OTSL/loop trim, superset raw_json, PIL close."""
    from core.layout import LayoutBox

    img_path = _make_non_blank_png(tmp_path / "multi.png")
    model_path = tmp_path / "inference.onnx"
    model_path.write_bytes(b"onnx")

    boxes = [
        LayoutBox(0, "doc_title", "text", (10, 10, 180, 40), 0.95, 0, "OCR:"),
        LayoutBox(1, "image", "image", (10, 45, 180, 80), 0.90, 1, "OCR:"),
        LayoutBox(2, "table", "table", (10, 85, 180, 140), 0.92, 2, "Table Recognition:"),
        LayoutBox(3, "display_formula", "formula", (10, 145, 180, 190), 0.91, 3, "Formula Recognition:"),
    ]

    mock_detector = MagicMock()
    mock_detector.detect.return_value = boxes

    seen_calls = []

    def complete_side_effect(**kwargs):
        seen_calls.append(kwargs)
        prompt = kwargs["prompt"]
        if prompt == "OCR:":
            return ("# Title", {"usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}}, 0.1, False)
        if prompt == "Table Recognition:":
            return (
                "<fcel>H1<fcel>H2<nl><fcel>A<fcel>B",
                {"usage": {"prompt_tokens": 20, "completion_tokens": 10, "total_tokens": 30}},
                0.2,
                False,
            )
        return ("$$E=mc^2$$", {"usage": {"prompt_tokens": 12, "completion_tokens": 8, "total_tokens": 20}}, 0.15, False)

    client = MagicMock(spec=VisionClient)
    client.complete.side_effect = complete_side_effect

    cancel_token = threading.Event()
    progress_events = []

    engine = OCREngine(settings=Settings(backend="llama-cpp", layout_mode="two_stage"), client=client)
    engine._layout_detector = mock_detector

    closed_images = []
    orig_ingest = __import__("core.engine", fromlist=["ingest"]).ingest

    def tracking_ingest(*args, **kwargs):
        assert kwargs.get("include_pil") is True
        for pg in orig_ingest(*args, **kwargs):
            if pg.pil_image is not None:
                orig_close = pg.pil_image.close

                def _track_close(fn=orig_close, p=pg):
                    closed_images.append(p.page_num)
                    fn()

                pg.pil_image.close = _track_close  # type: ignore[method-assign]
            yield pg

    with (
        patch("core.engine.get_local_layout_model_path", return_value=model_path),
        patch("core.engine.ingest", side_effect=tracking_ingest),
    ):
        result = engine.process_document(
            img_path,
            cancel_token=cancel_token,
            progress_callback=lambda p, t, r: progress_events.append((p, t, r)),
        )

    assert result.status == JobStatus.SUCCESS
    assert len(progress_events) == 1
    assert closed_images == [1]

    # Image region skipped; 3 VLM calls executed
    assert len(seen_calls) == 3
    assert seen_calls[0]["prompt"] == "OCR:"
    assert seen_calls[0]["dry_multiplier"] == 0.5
    assert seen_calls[0]["dry_base"] == 1.75
    assert seen_calls[0]["dry_allowed_length"] == 3
    assert seen_calls[0]["dry_penalty_last_n"] == 256
    assert seen_calls[0]["cancel_token"] is cancel_token
    assert "repeat_penalty" not in seen_calls[0]

    assert seen_calls[1]["prompt"] == "Table Recognition:"
    assert seen_calls[1]["dry_multiplier"] == 0.5

    assert seen_calls[2]["prompt"] == "Formula Recognition:"
    assert seen_calls[2]["repeat_penalty"] == 1.1
    assert "dry_multiplier" not in seen_calls[2]

    page = result.pages[0]
    assert "# Title" in page.markdown
    assert "<table>" in page.markdown
    assert "$$E=mc^2$$" in page.markdown

    assert page.raw_json is not None
    assert page.raw_json["pipeline_mode"] == "two_stage"
    assert page.raw_json["regions_detected"] == 3
    assert page.raw_json["usage"] == {"prompt_tokens": 42, "completion_tokens": 23, "total_tokens": 65}
    assert len(page.raw_json["regions"]) == 3
    assert page.raw_json["layout_latency"] >= 0.0
    assert "layout_model" in page.raw_json
    assert "layout_fallback_reason" in page.raw_json


def test_engine_dry_kwargs_omitted_for_non_llama_cpp_backend(tmp_path: Path) -> None:
    """DRY sampling defaults are only passed when doc_settings.backend == 'llama-cpp'."""
    img_path = _make_non_blank_png(tmp_path / "doc.png")
    client = MagicMock(spec=VisionClient)
    client.complete.return_value = ("Text", {"usage": {"total_tokens": 5}}, 0.1, False)

    engine = OCREngine(settings=Settings(backend="ollama", layout_mode="single_stage"), client=client)
    res = engine.process_document(img_path)

    assert res.status == JobStatus.SUCCESS
    call_kw = client.complete.call_args.kwargs
    assert "dry_multiplier" not in call_kw


def test_engine_zero_region_rules_a_b_c_d(tmp_path: Path) -> None:
    """Verify all 4 zero-region rules: blank skip, non-blank fallback, text-mode fallback, table/formula empty."""
    from core.layout import LayoutBox

    blank_path = _make_blank_png(tmp_path / "blank.png")
    non_blank_path = _make_non_blank_png(tmp_path / "non_blank.png")
    model_path = tmp_path / "inference.onnx"
    model_path.write_bytes(b"onnx")

    client = MagicMock(spec=VisionClient)
    client.complete.return_value = ("Fallback OCR", {"usage": {"total_tokens": 12}}, 0.1, False)
    mock_detector = MagicMock()

    engine = OCREngine(settings=Settings(layout_mode="two_stage"), client=client)
    engine._layout_detector = mock_detector

    with patch("core.engine.get_local_layout_model_path", return_value=model_path):
        # (a) all_boxes == [] and is_blank_page -> SUCCESS, "", 0 VLM calls
        mock_detector.detect.return_value = []
        res_a = engine.process_document(blank_path)
        assert res_a.status == JobStatus.SUCCESS
        assert res_a.pages[0].markdown == ""
        assert res_a.pages[0].raw_json is not None
        assert res_a.pages[0].raw_json["regions_detected"] == 0
        assert client.complete.call_count == 0

        # (b) all_boxes == [] and non-blank -> fallback to full-page VLM (cfg.effective_prompt)
        res_b = engine.process_document(non_blank_path, config=JobConfig(prompt_mode="table"))
        assert res_b.status == JobStatus.SUCCESS
        assert res_b.pages[0].markdown == "Fallback OCR"
        assert client.complete.call_count == 1
        assert client.complete.call_args.kwargs["prompt"] == "Table Recognition:"

        # (c) all_boxes != [] (only image) and matching == [] in text mode -> fallback to full-page "OCR:"
        client.complete.reset_mock()
        mock_detector.detect.return_value = [
            LayoutBox(0, "image", "image", (10, 10, 180, 180), 0.9, 0, "OCR:")
        ]
        res_c = engine.process_document(non_blank_path, config=JobConfig(prompt_mode="text"))
        assert res_c.status == JobStatus.SUCCESS
        assert res_c.pages[0].markdown == "Fallback OCR"
        assert client.complete.call_count == 1
        assert client.complete.call_args.kwargs["prompt"] == "OCR:"

        # (d) all_boxes != [] and matching == [] in table/formula mode -> "", SUCCESS, regions_detected=0, 0 VLM calls
        client.complete.reset_mock()
        mock_detector.detect.return_value = [
            LayoutBox(0, "text", "text", (10, 10, 180, 100), 0.9, 0, "OCR:")
        ]
        res_d_table = engine.process_document(non_blank_path, config=JobConfig(prompt_mode="table"))
        assert res_d_table.status == JobStatus.SUCCESS
        assert res_d_table.pages[0].markdown == ""
        assert res_d_table.pages[0].raw_json["regions_detected"] == 0
        assert client.complete.call_count == 0


def test_engine_two_stage_mid_page_cancel_discards_page_and_skips_callback(tmp_path: Path) -> None:
    """Mid-page cancel after Stage 1 or between regions discards incomplete page and does not fire progress_callback."""
    from core.layout import LayoutBox

    img_path = _make_non_blank_png(tmp_path / "doc.png")
    model_path = tmp_path / "inference.onnx"
    model_path.write_bytes(b"onnx")
    cancel_token = threading.Event()

    boxes = [
        LayoutBox(0, "text", "text", (10, 10, 180, 80), 0.9, 0, "OCR:"),
        LayoutBox(1, "text", "text", (10, 90, 180, 180), 0.9, 1, "OCR:"),
    ]
    mock_detector = MagicMock()
    mock_detector.detect.return_value = boxes

    client = MagicMock(spec=VisionClient)

    def complete_and_cancel(**kwargs):
        cancel_token.set()
        return ("Region 1", {"usage": {"total_tokens": 5}}, 0.1, False)

    client.complete.side_effect = complete_and_cancel

    cb_calls = []
    engine = OCREngine(settings=Settings(layout_mode="two_stage"), client=client)
    engine._layout_detector = mock_detector

    with patch("core.engine.get_local_layout_model_path", return_value=model_path):
        res = engine.process_document(
            img_path,
            cancel_token=cancel_token,
            progress_callback=lambda p, t, r: cb_calls.append((p, t, r)),
        )

    assert res.cancelled is True
    assert res.status == JobStatus.CANCELLED
    assert len(res.pages) == 0
    assert cb_calls == []
    assert client.complete.call_count == 1


def test_engine_two_stage_per_page_deadline_stops_and_marks_partial(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """When per-page deadline expires mid-regions, remaining regions are marked failed and page is PARTIAL."""
    from core.layout import LayoutBox

    img_path = _make_non_blank_png(tmp_path / "doc.png")
    model_path = tmp_path / "inference.onnx"
    model_path.write_bytes(b"onnx")

    boxes = [
        LayoutBox(0, "text", "text", (10, 10, 180, 80), 0.9, 0, "OCR:"),
        LayoutBox(1, "table", "table", (10, 90, 180, 180), 0.9, 1, "Table Recognition:"),
    ]
    mock_detector = MagicMock()
    mock_detector.detect.return_value = boxes

    now = [1000.0]
    monkeypatch.setattr("core.engine.time.monotonic", lambda: now[0])

    client = MagicMock(spec=VisionClient)

    def complete_slow(**kwargs):
        now[0] += 50.0  # Exceeds 10.0 * 4.0 = 40.0s page budget after region 1
        return ("Region 1 OK", {"usage": {"total_tokens": 5}}, 0.2, False)

    client.complete.side_effect = complete_slow

    engine = OCREngine(settings=Settings(timeout=10.0, layout_mode="two_stage"), client=client)
    engine._layout_detector = mock_detector

    with patch("core.engine.get_local_layout_model_path", return_value=model_path):
        res = engine.process_document(img_path)

    assert res.status == JobStatus.PARTIAL
    assert res.pages[0].status == JobStatus.PARTIAL
    assert res.pages[0].truncated is False
    assert "Region 1 OK" in res.pages[0].markdown
    assert "> [Region 2 (table) failed:" in res.pages[0].markdown
    assert client.complete.call_count == 1


def test_engine_signature_filtering_and_no_masked_typeerror(tmp_path: Path) -> None:
    """inspect.signature filters unsupported kwargs and never masks a real TypeError inside complete()."""
    img_path = _make_non_blank_png(tmp_path / "doc.png")

    class MinimalClient:
        def __init__(self) -> None:
            self.calls = 0

        def complete(self, image_b64: str, prompt: str, max_tokens: int | None = None):
            self.calls += 1
            return ("Minimal OK", {"usage": {"total_tokens": 3}}, 0.05, False)

    minimal_engine = OCREngine(settings=Settings(layout_mode="single_stage"), client=MinimalClient())  # type: ignore[arg-type]
    res = minimal_engine.process_document(img_path)
    assert res.status == JobStatus.SUCCESS
    assert res.pages[0].markdown == "Minimal OK"

    class BuggyClient:
        def __init__(self) -> None:
            self.calls = 0

        def complete(self, image_b64: str, prompt: str, max_tokens: int | None = None):
            self.calls += 1
            raise TypeError("real internal bug")

    buggy_client = BuggyClient()
    buggy_engine = OCREngine(settings=Settings(layout_mode="single_stage"), client=buggy_client)  # type: ignore[arg-type]
    res_bug = buggy_engine.process_document(img_path)
    assert res_bug.status == JobStatus.FAILED
    assert buggy_client.calls == 1
    assert "real internal bug" in (res_bug.error or "")


def test_engine_two_stage_region_client_error_partial_and_all_fail(tmp_path: Path) -> None:
    """Per-region ClientError emits inline placeholder; partial failure -> PARTIAL, all fail -> FAILED."""
    from core.layout import LayoutBox

    img_path = _make_non_blank_png(tmp_path / "doc.png")
    model_path = tmp_path / "inference.onnx"
    model_path.write_bytes(b"onnx")

    boxes = [
        LayoutBox(0, "text", "text", (10, 10, 180, 80), 0.9, 0, "OCR:"),
        LayoutBox(1, "table", "table", (10, 90, 180, 180), 0.9, 1, "Table Recognition:"),
    ]
    mock_detector = MagicMock()
    mock_detector.detect.return_value = boxes

    client = MagicMock(spec=VisionClient)
    engine = OCREngine(settings=Settings(layout_mode="two_stage"), client=client)
    engine._layout_detector = mock_detector

    with patch("core.engine.get_local_layout_model_path", return_value=model_path):
        # 1 of 2 fails -> PARTIAL
        client.complete.side_effect = [
            ("First region OK", {"usage": {"total_tokens": 4}}, 0.1, False),
            ClientError("region timeout"),
        ]
        res_partial = engine.process_document(img_path)
        assert res_partial.status == JobStatus.PARTIAL
        assert res_partial.pages[0].status == JobStatus.PARTIAL
        assert "First region OK" in res_partial.pages[0].markdown
        assert "> [Region 2 (table) failed: region timeout]" in res_partial.pages[0].markdown
        assert res_partial.pages[0].error is not None

        # All 2 fail -> FAILED
        client.complete.side_effect = [
            ClientError("err 1"),
            ClientError("err 2"),
        ]
        res_failed = engine.process_document(img_path)
        assert res_failed.status == JobStatus.FAILED
        assert res_failed.pages[0].status == JobStatus.FAILED


def test_engine_two_stage_dense_page_preserves_bottom_table_in_table_mode(tmp_path: Path) -> None:
    """Dense page with 45 text boxes + bottom table preserves the table in table mode as SUCCESS."""
    from core.layout import LayoutBox

    img_path = _make_non_blank_png(tmp_path / "dense_table.png")
    model_path = tmp_path / "inference.onnx"
    model_path.write_bytes(b"onnx")

    boxes = [
        LayoutBox(i, "text", "text", (10, 10, 180, 30), 0.9, i, "OCR:")
        for i in range(45)
    ]
    boxes.append(LayoutBox(45, "table", "table", (10, 100, 180, 180), 0.95, 45, "Table Recognition:"))

    mock_detector = MagicMock()
    mock_detector.detect.return_value = boxes

    client = MagicMock(spec=VisionClient)
    client.complete.return_value = (
        "<table><tr><td>Preserved</td></tr></table>",
        {"usage": {"total_tokens": 10}},
        0.1,
        False,
    )

    engine = OCREngine(settings=Settings(layout_mode="two_stage"), client=client)
    engine._layout_detector = mock_detector

    with patch("core.engine.get_local_layout_model_path", return_value=model_path):
        res = engine.process_document(img_path, config=JobConfig(prompt_mode="table"))

    assert res.status == JobStatus.SUCCESS
    assert res.pages[0].status == JobStatus.SUCCESS
    assert res.pages[0].error is None
    assert client.complete.call_count == 1
    assert "<table><tr><td>Preserved</td></tr></table>" in res.pages[0].markdown
    assert "[Layout warning:" not in res.pages[0].markdown
    assert res.pages[0].raw_json is not None
    assert res.pages[0].raw_json["regions_detected"] == 1
    assert "regions_truncated" not in res.pages[0].raw_json


def test_engine_two_stage_truncates_matching_regions_above_max_as_partial(
    tmp_path: Path,
    caplog: pytest.LogCaptureFixture,
) -> None:
    """Matching regions > MAX_REGIONS_PER_PAGE truncate cleanly, log warning, and mark PARTIAL."""
    from core.layout import LayoutBox, MAX_REGIONS_PER_PAGE

    img_path = _make_non_blank_png(tmp_path / "dense_text.png")
    model_path = tmp_path / "inference.onnx"
    model_path.write_bytes(b"onnx")

    total_boxes = MAX_REGIONS_PER_PAGE + 3
    boxes = [
        LayoutBox(i, "text", "text", (10, 10, 180, 50), 0.9, i, "OCR:")
        for i in range(total_boxes)
    ]

    mock_detector = MagicMock()
    mock_detector.detect.return_value = boxes

    client = MagicMock(spec=VisionClient)
    client.complete.return_value = ("Line", {"usage": {"total_tokens": 2}}, 0.01, False)

    engine = OCREngine(settings=Settings(layout_mode="two_stage"), client=client)
    engine._layout_detector = mock_detector

    with (
        caplog.at_level("WARNING", logger="core.engine"),
        patch("core.engine.get_local_layout_model_path", return_value=model_path),
    ):
        res = engine.process_document(img_path, config=JobConfig(prompt_mode="text"))

    assert client.complete.call_count == MAX_REGIONS_PER_PAGE
    assert res.status == JobStatus.PARTIAL
    page = res.pages[0]
    assert page.status == JobStatus.PARTIAL
    assert page.error is not None
    assert "3" in page.error
    assert page.raw_json is not None
    assert page.raw_json["regions_detected"] == MAX_REGIONS_PER_PAGE
    assert page.raw_json["regions_truncated"] == 3
    assert (
        f"> [Layout warning: omitted 3 additional region(s) beyond MAX_REGIONS_PER_PAGE={MAX_REGIONS_PER_PAGE}]"
        in page.markdown
    )
    assert any("MAX_REGIONS_PER_PAGE" in rec.message for rec in caplog.records)


def test_engine_two_stage_cancel_wakeup_in_client_error_discards_page(tmp_path: Path) -> None:
    """When final region raises ClientError while cancel_token is set, cancel cleanly without callback."""
    from core.layout import LayoutBox

    img_path = _make_non_blank_png(tmp_path / "cancel_reg.png")
    model_path = tmp_path / "inference.onnx"
    model_path.write_bytes(b"onnx")
    cancel_token = threading.Event()

    boxes = [
        LayoutBox(0, "text", "text", (10, 10, 180, 80), 0.9, 0, "OCR:"),
        LayoutBox(1, "table", "table", (10, 90, 180, 180), 0.9, 1, "Table Recognition:"),
    ]
    mock_detector = MagicMock()
    mock_detector.detect.return_value = boxes

    call_idx = 0

    def complete_side_effect(**kwargs):
        nonlocal call_idx
        call_idx += 1
        if call_idx == 1:
            return ("Region 1 OK", {"usage": {"total_tokens": 5}}, 0.1, False)
        cancel_token.set()
        raise ClientError("Request cancelled by user")

    client = MagicMock(spec=VisionClient)
    client.complete.side_effect = complete_side_effect

    cb_calls = []
    engine = OCREngine(settings=Settings(layout_mode="two_stage"), client=client)
    engine._layout_detector = mock_detector

    with patch("core.engine.get_local_layout_model_path", return_value=model_path):
        res = engine.process_document(
            img_path,
            cancel_token=cancel_token,
            progress_callback=lambda p, t, r: cb_calls.append((p, t, r)),
        )

    assert res.cancelled is True
    assert res.status == JobStatus.CANCELLED
    assert res.error == "Processing cancelled by user on page 1"
    assert len(res.pages) == 0
    assert cb_calls == []
    assert client.complete.call_count == 2


def test_engine_single_stage_cancel_wakeup_in_client_error_discards_page(
    sample_pdf_path: Path,
    mock_client: MagicMock,
) -> None:
    """Single-stage ClientError while cancel_token is set cancels cleanly and discards incomplete page."""
    cancel_token = threading.Event()
    call_idx = 0

    def complete_side_effect(*args, **kwargs):
        nonlocal call_idx
        call_idx += 1
        if call_idx == 1:
            return ("# Page 1", load_real_glm_ocr_response(content="# Page 1", cmpl_id="cmpl-1"), 0.1, False)
        cancel_token.set()
        raise ClientError("Request cancelled by user")

    mock_client.complete.side_effect = complete_side_effect

    cb_calls = []
    engine = OCREngine(settings=Settings(layout_mode="single_stage"), client=mock_client)
    res = engine.process_document(
        sample_pdf_path,
        cancel_token=cancel_token,
        progress_callback=lambda p, t, r: cb_calls.append((p, t, r)),
    )

    assert res.cancelled is True
    assert res.status == JobStatus.CANCELLED
    assert res.error == "Processing cancelled by user on page 2"
    assert len(res.pages) == 1
    assert res.pages[0].page_num == 1
    assert len(cb_calls) == 1
    assert cb_calls[0][0] == 1
    assert mock_client.complete.call_count == 2


def test_engine_layout_ensure_session_failure_does_not_cache_new_detector(
    tmp_path: Path,
    mock_client: MagicMock,
) -> None:
    """When _ensure_session() fails on a newly constructed LayoutDetector, it is not cached on engine."""
    from core.layout import LayoutUnavailableError

    img_path = _make_non_blank_png(tmp_path / "doc.png")
    model_path = tmp_path / "inference.onnx"
    model_path.write_bytes(b"onnx")

    new_detector = MagicMock()
    new_detector._ensure_session.side_effect = LayoutUnavailableError("EP init failed")

    engine = OCREngine(settings=Settings(layout_mode="auto"), client=mock_client)
    with (
        patch("core.engine.get_local_layout_model_path", return_value=model_path),
        patch("core.engine.LayoutDetector", return_value=new_detector),
    ):
        res = engine.process_document(img_path)

    assert res.status == JobStatus.SUCCESS
    assert "EP init failed" in (res.layout_fallback_reason or "")
    assert engine._layout_detector is None


def test_engine_layout_model_path_switch_closes_old_detector_and_caches_new(
    tmp_path: Path,
    mock_client: MagicMock,
) -> None:
    """Switching layout model path closes the old cached detector and caches the new one; None invalidates it."""
    from core.layout import LayoutBox

    img_path = _make_non_blank_png(tmp_path / "doc.png")
    path_a = tmp_path / "a" / "inference.onnx"
    path_b = tmp_path / "b" / "inference.onnx"
    path_a.parent.mkdir(parents=True, exist_ok=True)
    path_b.parent.mkdir(parents=True, exist_ok=True)
    path_a.write_bytes(b"onnx-a")
    path_b.write_bytes(b"onnx-b")

    detector_a = MagicMock()
    detector_a.model_path = path_a
    detector_a.detect.return_value = [
        LayoutBox(0, "text", "text", (10, 10, 180, 80), 0.9, 0, "OCR:")
    ]

    detector_b = MagicMock()
    detector_b.model_path = path_b
    detector_b.detect.return_value = [
        LayoutBox(0, "text", "text", (10, 10, 180, 80), 0.9, 0, "OCR:")
    ]

    engine = OCREngine(settings=Settings(layout_mode="auto"), client=mock_client)

    with (
        patch("core.engine.get_local_layout_model_path", return_value=path_a),
        patch("core.engine.LayoutDetector", return_value=detector_a),
    ):
        res1 = engine.process_document(img_path)
    assert res1.status == JobStatus.SUCCESS
    assert engine._layout_detector is detector_a

    with (
        patch("core.engine.get_local_layout_model_path", return_value=path_b),
        patch("core.engine.LayoutDetector", return_value=detector_b),
    ):
        res2 = engine.process_document(img_path)
    assert res2.status == JobStatus.SUCCESS
    detector_a.close.assert_called_once()
    assert engine._layout_detector is detector_b

    with patch("core.engine.get_local_layout_model_path", return_value=None):
        res3 = engine.process_document(img_path)
    assert res3.status == JobStatus.SUCCESS
    detector_b.close.assert_called_once()
    assert engine._layout_detector is None


def test_engine_layout_detect_unavailable_falls_back_in_auto_and_aborts_in_two_stage(
    tmp_path: Path,
    mock_client: MagicMock,
) -> None:
    """detect() raising LayoutUnavailableError falls back in auto mode and aborts in two_stage mode."""
    from core.layout import LayoutUnavailableError

    img_path = _make_non_blank_png(tmp_path / "doc.png")
    model_path = tmp_path / "inference.onnx"
    model_path.write_bytes(b"onnx")

    detector = MagicMock()
    detector.model_path = model_path
    detector.detect.side_effect = LayoutUnavailableError("Layout inference failed: ORT crash")

    engine = OCREngine(settings=Settings(layout_mode="auto"), client=mock_client)
    engine._layout_detector = detector

    with patch("core.engine.get_local_layout_model_path", return_value=model_path):
        res_auto = engine.process_document(img_path, config=JobConfig(layout_mode="auto"))
        assert res_auto.status == JobStatus.SUCCESS
        assert "Layout inference failed: ORT crash" in (res_auto.layout_fallback_reason or "")
        assert mock_client.complete.call_count == 1

        mock_client.complete.reset_mock()
        res_strict = engine.process_document(img_path, config=JobConfig(layout_mode="two_stage"))
        assert res_strict.status == JobStatus.FAILED
        assert res_strict.aborted is True
        assert "Layout inference failed: ORT crash" in (res_strict.error or "")
        mock_client.complete.assert_not_called()





