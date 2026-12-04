"""Unit tests for output formatting and artifact saving (core/formatter.py)."""

import io
import json
from pathlib import Path
from unittest.mock import patch
import pytest
from docx import Document

from core.docx_export import build_docx
from core.formatter import (
    convert_otsl_to_html,
    format_output,
    resolve_unique_stem,
    sanitize_export_path,
    sanitize_filename_stem,
    save_artifacts,
    trim_repetition_loop,
)
from core.models import JobConfig, JobStatus, OCRResult, OutputFormat, PageResult


# Fixtures

@pytest.fixture
def sample_ocr_result() -> OCRResult:
    result = OCRResult(
        file_path="reports/financial_audit.pdf",
        pages=[
            PageResult(
                page_num=1,
                markdown="# Financial Report 2026\nQuarterly Revenue: $1.2M",
                raw_json={"id": "cmpl-1"},
                latency=0.3,
                status=JobStatus.SUCCESS,
            ),
            PageResult(
                page_num=2,
                markdown="## Expenses Breakdown\nOperational Cost: $400K",
                raw_json={"id": "cmpl-2"},
                latency=0.25,
                status=JobStatus.SUCCESS,
            ),
        ],
        total_duration=0.55,
        status=JobStatus.SUCCESS,
    )
    return result


# Format Output Tests

def test_format_output_markdown_only(sample_ocr_result: OCRResult) -> None:
    outputs = format_output(sample_ocr_result, OutputFormat.MARKDOWN)

    assert "markdown" in outputs
    assert "json" not in outputs
    assert "# Financial Report 2026" in outputs["markdown"]
    assert "## Expenses Breakdown" in outputs["markdown"]
    assert "---" in outputs["markdown"]


def test_format_output_json_only(sample_ocr_result: OCRResult) -> None:
    outputs = format_output(sample_ocr_result, OutputFormat.JSON)

    assert "json" in outputs
    assert "markdown" not in outputs

    parsed = json.loads(outputs["json"])
    assert parsed["file_path"] == "reports/financial_audit.pdf"
    assert parsed["status"] == "SUCCESS"
    assert parsed["page_count"] == 2


def test_format_output_both(sample_ocr_result: OCRResult) -> None:
    outputs = format_output(sample_ocr_result, OutputFormat.BOTH)

    assert "markdown" in outputs
    assert "json" in outputs
    assert "# Financial Report 2026" in outputs["markdown"]
    assert json.loads(outputs["json"])["page_count"] == 2


# Save Artifacts Tests

def test_save_artifacts_default_stem_from_file_path(
    sample_ocr_result: OCRResult,
    tmp_path: Path,
) -> None:
    config = JobConfig(output_format=OutputFormat.BOTH)
    saved = save_artifacts(sample_ocr_result, config, output_dir=tmp_path)

    expected_md = tmp_path / "financial_audit.md"
    expected_json = tmp_path / "financial_audit.json"

    assert saved["markdown"] == expected_md.resolve()
    assert saved["json"] == expected_json.resolve()

    assert expected_md.exists()
    assert expected_json.exists()

    md_content = expected_md.read_text(encoding="utf-8")
    assert "# Financial Report 2026" in md_content

    json_data = json.loads(expected_json.read_text(encoding="utf-8"))
    assert json_data["status"] == "SUCCESS"


def test_save_artifacts_custom_base_name_and_format_markdown_only(
    sample_ocr_result: OCRResult,
    tmp_path: Path,
) -> None:
    config = JobConfig(output_format=OutputFormat.MARKDOWN)
    saved = save_artifacts(
        sample_ocr_result,
        config,
        output_dir=tmp_path,
        base_name="custom_export_name",
    )

    assert "markdown" in saved
    assert "json" not in saved

    expected_md = tmp_path / "custom_export_name.md"
    assert saved["markdown"] == expected_md.resolve()
    assert expected_md.exists()
    assert not (tmp_path / "custom_export_name.json").exists()


def test_save_artifacts_in_memory_fallback_stem(tmp_path: Path) -> None:
    result = OCRResult(
        file_path="<in-memory>",
        pages=[PageResult(page_num=1, markdown="In-memory page", status=JobStatus.SUCCESS)],
    )
    config = JobConfig(output_format=OutputFormat.JSON)

    saved = save_artifacts(result, config, output_dir=tmp_path)
    expected_json = tmp_path / "ocr_result.json"

    assert saved["json"] == expected_json.resolve()
    assert expected_json.exists()


# Filename Stem Sanitization Tests

@pytest.mark.parametrize(
    ("raw_stem", "expected"),
    [
        ("report:january*2026?", "report_january_2026_"),
        ("path/to\\bad|name<test>", "path_to_bad_name_test_"),
        ("trailing_dots....", "trailing_dots"),
        ("trailing_spaces   ", "trailing_spaces"),
        ("trailing_dots_and_spaces. . . ", "trailing_dots_and_spaces"),
        ("   ", "ocr_result"),
        ("....", "ocr_result"),
        ("CON", "_CON"),
        ("con", "_con"),
        ("PRN", "_PRN"),
        ("aux", "_aux"),
        ("NUL", "_NUL"),
        ("com1", "_com1"),
        ("COM9", "_COM9"),
        ("lpt1", "_lpt1"),
        ("LPT9", "_LPT9"),
    ],
)
def test_sanitize_filename_stem(raw_stem: str, expected: str) -> None:
    assert sanitize_filename_stem(raw_stem) == expected


# Unique Collision Resolution Tests

def test_resolve_unique_stem_with_existing_disk_files(tmp_path: Path) -> None:
    # Pre-create disk files
    (tmp_path / "report.md").write_text("existing", encoding="utf-8")
    (tmp_path / "report_2.json").write_text("{}", encoding="utf-8")

    stem = resolve_unique_stem("report", output_dir=tmp_path)
    assert stem == "report_3"


def test_resolve_unique_stem_with_scoped_extensions(tmp_path: Path) -> None:
    """Verify resolve_unique_stem checks collisions only against scoped extensions."""
    # Pre-create report.md
    (tmp_path / "report.md").write_text("existing md", encoding="utf-8")

    # Scoped to docx: report.md should NOT cause a collision bump
    stem_docx = resolve_unique_stem("report", output_dir=tmp_path, extensions=[".docx"])
    assert stem_docx == "report"

    # Scoped without leading dot: should normalize and also not collide
    stem_docx_nodot = resolve_unique_stem("report", output_dir=tmp_path, extensions=["docx"])
    assert stem_docx_nodot == "report"

    # Single string extension without dot
    stem_str = resolve_unique_stem("report", output_dir=tmp_path, extensions="docx")
    assert stem_str == "report"

    # Now create report.docx
    (tmp_path / "report.docx").write_bytes(b"existing docx")

    # Scoped to docx: now it should collide and bump to report_2
    stem_docx_colliding = resolve_unique_stem("report", output_dir=tmp_path, extensions=[".docx"])
    assert stem_docx_colliding == "report_2"

    # Scoped to json only: neither report.md nor report.docx collides
    stem_json = resolve_unique_stem("report", output_dir=tmp_path, extensions=[".json"])
    assert stem_json == "report"

    # Default extensions (None) checks .md, .json, .docx -> collides with both report.md and report.docx
    (tmp_path / "report_2.json").write_text("{}", encoding="utf-8")
    stem_default = resolve_unique_stem("report", output_dir=tmp_path)
    assert stem_default == "report_3"


def test_resolve_unique_stem_with_batch_used_stems(tmp_path: Path) -> None:
    used_stems = set()
    stem1 = resolve_unique_stem("invoice", output_dir=tmp_path, used_stems=used_stems)
    assert stem1 == "invoice"
    assert "invoice" in used_stems

    stem2 = resolve_unique_stem("invoice", output_dir=tmp_path, used_stems=used_stems)
    assert stem2 == "invoice_2"
    assert "invoice_2" in used_stems

    stem3 = resolve_unique_stem("invoice", output_dir=tmp_path, used_stems=used_stems)
    assert stem3 == "invoice_3"
    assert "invoice_3" in used_stems


def test_save_artifacts_avoids_clobbering_existing_disk_files(
    sample_ocr_result: OCRResult,
    tmp_path: Path,
) -> None:
    config = JobConfig(output_format=OutputFormat.MARKDOWN)

    # First save
    saved1 = save_artifacts(sample_ocr_result, config, output_dir=tmp_path)
    assert saved1["markdown"] == (tmp_path / "financial_audit.md").resolve()

    # Second save with same result (without used_stems) should still avoid overwriting
    saved2 = save_artifacts(sample_ocr_result, config, output_dir=tmp_path)
    assert saved2["markdown"] == (tmp_path / "financial_audit_2.md").resolve()

    assert (tmp_path / "financial_audit.md").exists()
    assert (tmp_path / "financial_audit_2.md").exists()


# Path Privacy Export Sanitization Tests

def test_sanitize_export_path_relative_to_base_and_cwd(tmp_path: Path) -> None:
    """Verify sanitize_export_path relativizes within base_dir or cwd."""
    sub_file = tmp_path / "batches" / "scan1.pdf"

    # Relativize against explicit base_dir
    sanitized = sanitize_export_path(sub_file, base_dir=tmp_path)
    assert sanitized == "batches/scan1.pdf"

    # In-memory marker preserved
    assert sanitize_export_path("<in-memory>") == "<in-memory>"
    assert sanitize_export_path("<bytes>") == "<bytes>"
    assert sanitize_export_path("") == ""


def test_save_artifacts_sanitizes_path_default(tmp_path: Path) -> None:
    """Verify save_artifacts sanitizes file_path and error strings in exported JSON by default without mutating OCRResult."""
    raw_path = tmp_path / "private_user_dir" / "secret_doc.pdf"
    error_msg = f"File is empty (0 bytes): '{raw_path}'"
    page_error_msg = f"Failed to render frame 1 for '{raw_path}'"
    result = OCRResult(
        file_path=str(raw_path),
        pages=[PageResult(page_num=1, markdown="Secret", status=JobStatus.FAILED, error=page_error_msg)],
        error=error_msg,
        status=JobStatus.FAILED,
    )
    config = JobConfig(output_format=OutputFormat.JSON)

    # 1. Default (sanitize_path=True) with custom base_dir
    saved = save_artifacts(
        result,
        config,
        output_dir=tmp_path / "out",
        base_dir=tmp_path / "private_user_dir",
    )
    exported_json = json.loads(saved["json"].read_text(encoding="utf-8"))
    assert exported_json["file_path"] == "secret_doc.pdf"
    assert exported_json["error"] == "File is empty (0 bytes): 'secret_doc.pdf'"
    assert exported_json["pages"][0]["error"] == "Failed to render frame 1 for 'secret_doc.pdf'"
    assert str(raw_path) not in exported_json["error"]
    assert str(raw_path) not in exported_json["pages"][0]["error"]

    # Verify OCRResult internal data model was NOT mutated
    assert result.file_path == str(raw_path)
    assert result.error == error_msg
    assert result.to_dict()["file_path"] == str(raw_path)
    assert result.to_dict()["error"] == error_msg

    # 2. Explicit sanitize_path=False preserves absolute path and error
    saved_raw = save_artifacts(
        result,
        config,
        output_dir=tmp_path / "out_raw",
        sanitize_path=False,
    )
    exported_raw_json = json.loads(saved_raw["json"].read_text(encoding="utf-8"))
    assert exported_raw_json["file_path"] == str(raw_path)
    assert exported_raw_json["error"] == error_msg
    assert exported_raw_json["pages"][0]["error"] == page_error_msg


def test_save_artifacts_atomic_write_preserves_existing_on_error(
    sample_ocr_result: OCRResult,
    tmp_path: Path,
) -> None:
    """Verify save_artifacts writes atomically and unlinks .tmp without corrupting existing file on error."""
    config = JobConfig(output_format=OutputFormat.BOTH)

    # 1. Clean run writes files atomically
    saved = save_artifacts(sample_ocr_result, config, output_dir=tmp_path)
    md_file = saved["markdown"]
    json_file = saved["json"]
    assert md_file.exists()
    assert json_file.exists()
    assert not list(tmp_path.glob("*.tmp"))

    orig_md_content = md_file.read_text(encoding="utf-8")

    # 2. Simulate write_text failure on next save
    real_write_text = Path.write_text

    def failing_write_text(self, data, *args, **kwargs):
        if str(self).endswith(".tmp"):
            raise OSError("Simulated disk error during temp write")
        return real_write_text(self, data, *args, **kwargs)

    with patch.object(Path, "write_text", side_effect=failing_write_text, autospec=True):
        with pytest.raises(OSError, match="Simulated disk error"):
            save_artifacts(sample_ocr_result, config, output_dir=tmp_path)

    # Verify original file was not corrupted and no lingering .tmp files remain
    assert md_file.read_text(encoding="utf-8") == orig_md_content
    assert not list(tmp_path.glob("*.tmp"))


def test_save_artifacts_json_atomic_replace_preserves_existing_on_error(
    sample_ocr_result: OCRResult,
    tmp_path: Path,
) -> None:
    """Verify save_artifacts unlinks .json.tmp and preserves existing .json on replace failure."""
    config = JobConfig(output_format=OutputFormat.JSON)

    saved = save_artifacts(sample_ocr_result, config, output_dir=tmp_path)
    json_file = saved["json"]
    assert json_file.exists()
    orig_json_content = json_file.read_text(encoding="utf-8")

    real_replace = Path.replace

    def failing_replace(self, target, *args, **kwargs):
        if str(self).endswith(".json.tmp"):
            raise OSError("Simulated disk error during json replace")
        return real_replace(self, target, *args, **kwargs)

    with patch.object(Path, "replace", side_effect=failing_replace, autospec=True):
        with pytest.raises(OSError, match="Simulated disk error during json replace"):
            save_artifacts(sample_ocr_result, config, output_dir=tmp_path)

    # Verify original json file was not corrupted and no lingering .tmp files remain
    assert json_file.read_text(encoding="utf-8") == orig_json_content
    assert not list(tmp_path.glob("*.tmp"))


def test_format_output_docx_returns_raw_bytes(sample_ocr_result: OCRResult) -> None:
    """Verify format_output returns raw bytes for OutputFormat.DOCX without str encoding."""
    outputs = format_output(sample_ocr_result, OutputFormat.DOCX)

    assert "docx" in outputs
    assert "markdown" not in outputs
    assert "json" not in outputs
    assert isinstance(outputs["docx"], bytes)
    assert len(outputs["docx"]) > 0

    # Verify binary payload is a valid DOCX loadable by python-docx Document()
    doc = Document(io.BytesIO(outputs["docx"]))
    assert len(doc.paragraphs) > 0


def test_format_output_both_untouched_never_produces_docx(sample_ocr_result: OCRResult) -> None:
    """Verify OutputFormat.BOTH still strictly produces markdown and json only, never docx."""
    outputs = format_output(sample_ocr_result, OutputFormat.BOTH)

    assert "markdown" in outputs
    assert "json" in outputs
    assert "docx" not in outputs


def test_resolve_unique_stem_checks_existing_docx(tmp_path: Path) -> None:
    """Verify resolve_unique_stem increments suffix when an existing .docx file exists on disk."""
    # Pre-create foo.docx
    existing_docx = tmp_path / "foo.docx"
    existing_docx.write_bytes(b"mock docx binary content")

    stem = resolve_unique_stem("foo", output_dir=tmp_path)
    assert stem == "foo_2", f"Expected 'foo_2' when 'foo.docx' exists, got '{stem}'"

    # Pre-create foo_2.docx as well
    (tmp_path / "foo_2.docx").write_bytes(b"mock docx 2")
    stem2 = resolve_unique_stem("foo", output_dir=tmp_path)
    assert stem2 == "foo_3"


def test_save_artifacts_docx_only(
    sample_ocr_result: OCRResult,
    tmp_path: Path,
) -> None:
    """Verify save_artifacts saves .docx file in binary mode when OutputFormat.DOCX is configured."""
    config = JobConfig(output_format=OutputFormat.DOCX)
    saved = save_artifacts(sample_ocr_result, config, output_dir=tmp_path)

    assert "docx" in saved
    assert "markdown" not in saved
    assert "json" not in saved

    expected_docx = tmp_path / "financial_audit.docx"
    assert saved["docx"] == expected_docx.resolve()
    assert expected_docx.exists()

    # Reopen document to verify it is valid Word OpenXML
    doc = Document(str(expected_docx))
    assert any("Financial Report 2026" in p.text for p in doc.paragraphs)
    assert any("Expenses Breakdown" in p.text for p in doc.paragraphs)


def test_save_artifacts_docx_ignores_existing_markdown_collision(
    sample_ocr_result: OCRResult,
    tmp_path: Path,
) -> None:
    """Verify save_artifacts does not bump DOCX stem counter when unrelated .md file exists."""
    # Pre-create financial_audit.md in output_dir
    existing_md = tmp_path / "financial_audit.md"
    existing_md.write_text("pre-existing markdown content", encoding="utf-8")

    config = JobConfig(output_format=OutputFormat.DOCX)
    saved = save_artifacts(sample_ocr_result, config, output_dir=tmp_path)

    expected_docx = tmp_path / "financial_audit.docx"
    assert saved["docx"] == expected_docx.resolve()
    assert expected_docx.exists()
    assert not (tmp_path / "financial_audit_2.docx").exists()

    # Pre-existing markdown file must remain intact
    assert existing_md.read_text(encoding="utf-8") == "pre-existing markdown content"


def test_save_artifacts_docx_atomic_write_and_tmp_cleanup_on_error(
    sample_ocr_result: OCRResult,
    tmp_path: Path,
) -> None:
    """Verify save_artifacts unlinks .docx.tmp and preserves existing .docx on write error."""
    config = JobConfig(output_format=OutputFormat.DOCX)

    # 1. Clean run writes docx file
    saved = save_artifacts(sample_ocr_result, config, output_dir=tmp_path)
    docx_file = saved["docx"]
    assert docx_file.exists()
    orig_bytes = docx_file.read_bytes()

    # 2. Simulate failure during write_bytes on .docx.tmp
    real_write_bytes = Path.write_bytes

    def failing_write_bytes(self, data, *args, **kwargs):
        if str(self).endswith(".docx.tmp"):
            raise OSError("Simulated disk error during docx temp write")
        return real_write_bytes(self, data, *args, **kwargs)

    with patch.object(Path, "write_bytes", side_effect=failing_write_bytes, autospec=True):
        with pytest.raises(OSError, match="Simulated disk error during docx temp write"):
            save_artifacts(sample_ocr_result, config, output_dir=tmp_path)

    # Verify original file preserved and no lingering .tmp files
    assert docx_file.read_bytes() == orig_bytes
    assert not list(tmp_path.glob("*.tmp"))


def test_save_artifacts_docx_sanitizes_path_leak_on_error(
    sample_ocr_result: OCRResult,
    tmp_path: Path,
) -> None:
    """Verify save_artifacts sanitizes absolute user paths when DOCX write fails."""
    config = JobConfig(output_format=OutputFormat.DOCX)
    raw_path = tmp_path / "private_user_dir" / "secret_doc.pdf"
    sample_ocr_result.file_path = str(raw_path)

    real_write_bytes = Path.write_bytes

    def failing_write_bytes(self, data, *args, **kwargs):
        if str(self).endswith(".docx.tmp"):
            # Raise an error containing the raw absolute private path
            raise OSError(f"Permission denied on private file: '{raw_path}'")
        return real_write_bytes(self, data, *args, **kwargs)

    with patch.object(Path, "write_bytes", side_effect=failing_write_bytes, autospec=True):
        with pytest.raises(OSError) as exc_info:
            save_artifacts(
                sample_ocr_result,
                config,
                output_dir=tmp_path / "out",
                base_dir=tmp_path / "private_user_dir",
                sanitize_path=True,
            )

        err_str = str(exc_info.value)
        # Verify the raw absolute path was sanitized to relativized form and not leaked
        assert str(raw_path) not in err_str
        assert "secret_doc.pdf" in err_str


def test_save_artifacts_docx_sanitizes_real_oserror_with_attributes(
    sample_ocr_result: OCRResult,
    tmp_path: Path,
) -> None:
    """Verify save_artifacts handles real multi-arg PermissionError without crashing and preserves attributes."""
    config = JobConfig(output_format=OutputFormat.DOCX)
    raw_path = tmp_path / "private_user_dir" / "secret_doc.pdf"
    sample_ocr_result.file_path = str(raw_path)

    real_write_bytes = Path.write_bytes

    def failing_write_bytes(self, data, *args, **kwargs):
        if str(self).endswith(".docx.tmp"):
            # Standard multi-arg OS exception: (errno, strerror, filename)
            raise PermissionError(13, "Permission denied", str(raw_path))
        return real_write_bytes(self, data, *args, **kwargs)

    with patch.object(Path, "write_bytes", side_effect=failing_write_bytes, autospec=True):
        with pytest.raises(PermissionError) as exc_info:
            save_artifacts(
                sample_ocr_result,
                config,
                output_dir=tmp_path / "out",
                base_dir=tmp_path / "private_user_dir",
                sanitize_path=True,
            )

    exc = exc_info.value
    # (a) Confirm reconstruction did not crash and preserved the exact exception class
    assert isinstance(exc, PermissionError)
    # (b) Confirm OS attributes are preserved and filename is sanitized
    assert exc.errno == 13
    assert exc.filename == "secret_doc.pdf"
    assert str(raw_path) not in (exc.filename or "")
    # (c) Confirm str(exc) does not leak the absolute path
    err_str = str(exc)
    assert str(raw_path) not in err_str
    assert "secret_doc.pdf" in err_str


def test_save_artifacts_docx_sanitizes_custom_multi_arg_exception(
    sample_ocr_result: OCRResult,
    tmp_path: Path,
) -> None:
    """Verify save_artifacts falls back cleanly without TypeError when exception has non-single-string init."""
    class CustomMultiArgError(Exception):
        def __init__(self, code: int, details: str):
            super().__init__(code, details)
            self.code = code
            self.details = details

    config = JobConfig(output_format=OutputFormat.DOCX)
    raw_path = tmp_path / "private_user_dir" / "secret_doc.pdf"
    sample_ocr_result.file_path = str(raw_path)

    real_write_bytes = Path.write_bytes

    def failing_write_bytes(self, data, *args, **kwargs):
        if str(self).endswith(".docx.tmp"):
            raise CustomMultiArgError(500, f"Critical storage fault on '{raw_path}'")
        return real_write_bytes(self, data, *args, **kwargs)

    with patch.object(Path, "write_bytes", side_effect=failing_write_bytes, autospec=True):
        with pytest.raises(Exception) as exc_info:
            save_artifacts(
                sample_ocr_result,
                config,
                output_dir=tmp_path / "out",
                base_dir=tmp_path / "private_user_dir",
                sanitize_path=True,
            )

    err_str = str(exc_info.value)
    assert str(raw_path) not in err_str
    assert "secret_doc.pdf" in err_str


def test_format_output_docx_sanitizes_embedded_error_message(tmp_path: Path) -> None:
    """Verify format_output redacts user home directories when rendering an OCRResult with error into DOCX."""
    raw_path = tmp_path / "private_user_dir" / "secret_doc.pdf"
    error_msg = f"Fatal pipeline error processing '{raw_path}'"
    result = OCRResult(
        file_path=str(raw_path),
        pages=[],
        error=error_msg,
        status=JobStatus.FAILED,
    )

    outputs = format_output(
        result,
        OutputFormat.DOCX,
        sanitize_path=True,
        base_dir=tmp_path / "private_user_dir",
    )

    assert "docx" in outputs
    assert isinstance(outputs["docx"], bytes)

    # Reopen document and inspect error paragraph text
    doc = Document(io.BytesIO(outputs["docx"]))
    doc_text = " ".join(p.text for p in doc.paragraphs)
    assert str(raw_path) not in doc_text
    assert "secret_doc.pdf" in doc_text


def test_save_artifacts_markdown_sanitizes_real_oserror_with_attributes(
    sample_ocr_result: OCRResult,
    tmp_path: Path,
) -> None:
    """Verify save_artifacts handles real multi-arg PermissionError without crashing and preserves attributes on markdown write."""
    config = JobConfig(output_format=OutputFormat.MARKDOWN)
    raw_path = tmp_path / "private_user_dir" / "secret_doc.pdf"
    sample_ocr_result.file_path = str(raw_path)

    real_write_text = Path.write_text

    def failing_write_text(self, data, *args, **kwargs):
        if str(self).endswith(".md.tmp"):
            raise PermissionError(13, "Permission denied", str(raw_path))
        return real_write_text(self, data, *args, **kwargs)

    with patch.object(Path, "write_text", side_effect=failing_write_text, autospec=True):
        with pytest.raises(PermissionError) as exc_info:
            save_artifacts(
                sample_ocr_result,
                config,
                output_dir=tmp_path / "out",
                base_dir=tmp_path / "private_user_dir",
                sanitize_path=True,
            )

    exc = exc_info.value
    assert isinstance(exc, PermissionError)
    assert exc.errno == 13
    assert exc.filename == "secret_doc.pdf"
    assert str(raw_path) not in (exc.filename or "")
    err_str = str(exc)
    assert str(raw_path) not in err_str
    assert "secret_doc.pdf" in err_str


def test_save_artifacts_markdown_sanitizes_custom_multi_arg_exception(
    sample_ocr_result: OCRResult,
    tmp_path: Path,
) -> None:
    """Verify save_artifacts falls back cleanly without TypeError when exception has non-single-string init on markdown write."""
    class CustomMultiArgError(Exception):
        def __init__(self, code: int, details: str):
            super().__init__(code, details)
            self.code = code
            self.details = details

    config = JobConfig(output_format=OutputFormat.MARKDOWN)
    raw_path = tmp_path / "private_user_dir" / "secret_doc.pdf"
    sample_ocr_result.file_path = str(raw_path)

    real_write_text = Path.write_text

    def failing_write_text(self, data, *args, **kwargs):
        if str(self).endswith(".md.tmp"):
            raise CustomMultiArgError(500, f"Critical storage fault on '{raw_path}'")
        return real_write_text(self, data, *args, **kwargs)

    with patch.object(Path, "write_text", side_effect=failing_write_text, autospec=True):
        with pytest.raises(Exception) as exc_info:
            save_artifacts(
                sample_ocr_result,
                config,
                output_dir=tmp_path / "out",
                base_dir=tmp_path / "private_user_dir",
                sanitize_path=True,
            )

    err_str = str(exc_info.value)
    assert str(raw_path) not in err_str
    assert "secret_doc.pdf" in err_str


def test_save_artifacts_json_sanitizes_real_oserror_with_attributes(
    sample_ocr_result: OCRResult,
    tmp_path: Path,
) -> None:
    """Verify save_artifacts handles real multi-arg PermissionError without crashing and preserves attributes on json write."""
    config = JobConfig(output_format=OutputFormat.JSON)
    raw_path = tmp_path / "private_user_dir" / "secret_doc.pdf"
    sample_ocr_result.file_path = str(raw_path)

    real_write_text = Path.write_text

    def failing_write_text(self, data, *args, **kwargs):
        if str(self).endswith(".json.tmp"):
            raise PermissionError(13, "Permission denied", str(raw_path))
        return real_write_text(self, data, *args, **kwargs)

    with patch.object(Path, "write_text", side_effect=failing_write_text, autospec=True):
        with pytest.raises(PermissionError) as exc_info:
            save_artifacts(
                sample_ocr_result,
                config,
                output_dir=tmp_path / "out",
                base_dir=tmp_path / "private_user_dir",
                sanitize_path=True,
            )

    exc = exc_info.value
    assert isinstance(exc, PermissionError)
    assert exc.errno == 13
    assert exc.filename == "secret_doc.pdf"
    assert str(raw_path) not in (exc.filename or "")
    err_str = str(exc)
    assert str(raw_path) not in err_str
    assert "secret_doc.pdf" in err_str


def test_save_artifacts_json_sanitizes_custom_multi_arg_exception(
    sample_ocr_result: OCRResult,
    tmp_path: Path,
) -> None:
    """Verify save_artifacts falls back cleanly without TypeError when exception has non-single-string init on json write."""
    class CustomMultiArgError(Exception):
        def __init__(self, code: int, details: str):
            super().__init__(code, details)
            self.code = code
            self.details = details

    config = JobConfig(output_format=OutputFormat.JSON)
    raw_path = tmp_path / "private_user_dir" / "secret_doc.pdf"
    sample_ocr_result.file_path = str(raw_path)

    real_write_text = Path.write_text

    def failing_write_text(self, data, *args, **kwargs):
        if str(self).endswith(".json.tmp"):
            raise CustomMultiArgError(500, f"Critical storage fault on '{raw_path}'")
        return real_write_text(self, data, *args, **kwargs)

    with patch.object(Path, "write_text", side_effect=failing_write_text, autospec=True):
        with pytest.raises(Exception) as exc_info:
            save_artifacts(
                sample_ocr_result,
                config,
                output_dir=tmp_path / "out",
                base_dir=tmp_path / "private_user_dir",
                sanitize_path=True,
            )

    err_str = str(exc_info.value)
    assert str(raw_path) not in err_str
    assert "secret_doc.pdf" in err_str


def test_convert_otsl_to_html_basic_table() -> None:
    """Verify basic 2x2 OTSL table conversion into standard HTML table."""
    otsl = "<fcel>Col 1<fcel>Col 2<nl><fcel>Val 1<fcel>Val 2"
    html_out = convert_otsl_to_html(otsl)
    assert "<table>" in html_out
    assert "</table>" in html_out
    assert "<td>Col 1</td>" in html_out
    assert "<td>Col 2</td>" in html_out
    assert "<td>Val 1</td>" in html_out
    assert "<td>Val 2</td>" in html_out


def test_convert_otsl_to_html_spans_and_empty() -> None:
    """Verify colspan, rowspan, cross-cell and empty cell conversions."""
    # Row 0: Merged cell spanning 2 columns: <fcel>Top<lcel>
    # Row 1: Merged cell spanning 2 rows: <fcel>Tall<fcel>Right
    # Row 2: Continued row span with empty cell: <ucel><ecel>
    otsl = "<fcel>Top<lcel><nl><fcel>Tall<fcel>Right<nl><ucel><ecel>"
    html_out = convert_otsl_to_html(otsl)
    assert '<td colspan="2">Top</td>' in html_out
    assert '<td rowspan="2">Tall</td>' in html_out
    assert "<td>Right</td>" in html_out
    assert "<td></td>" in html_out


def test_convert_otsl_to_html_cross_cell() -> None:
    """Verify 2x2 block merge with <lcel>, <ucel>, and <xcel>."""
    otsl = "<fcel>Big Block<lcel><nl><ucel><xcel>"
    html_out = convert_otsl_to_html(otsl)
    assert 'colspan="2"' in html_out
    assert 'rowspan="2"' in html_out
    assert "Big Block" in html_out


def test_convert_otsl_to_html_escapes_entities() -> None:
    """Verify HTML special characters are escaped safely."""
    otsl = "<fcel><script>alert(1)</script> & test"
    html_out = convert_otsl_to_html(otsl)
    assert "<script>" not in html_out
    assert "&lt;script&gt;alert(1)&lt;/script&gt; &amp; test" in html_out


def test_convert_otsl_to_html_passthrough_when_no_tags() -> None:
    """Verify strings without OTSL cell tags are returned unchanged."""
    raw = "Standard paragraph text without tables."
    assert convert_otsl_to_html(raw) == raw


def test_convert_otsl_to_html_strips_stray_tags_in_title_prefix() -> None:
    """Verify stray OTSL control tags in a title prefix before the first cell are stripped."""
    otsl = "FINANCIAL SUMMARY 2025<lcel><lcel><nl><fcel>Col 1<fcel>Col 2<fcel>Col 3<nl><fcel>10<fcel>20<fcel>30"
    html_out = convert_otsl_to_html(otsl)

    for tag in ("<lcel>", "<nl>", "<fcel>", "<ecel>", "<ucel>", "<xcel>"):
        assert tag not in html_out

    assert html_out.startswith("FINANCIAL SUMMARY 2025\n\n<table>")
    assert "<td>Col 1</td>" in html_out
    assert "<td>Col 2</td>" in html_out
    assert "<td>Col 3</td>" in html_out
    assert "<td>10</td>" in html_out
    assert "<td>20</td>" in html_out
    assert "<td>30</td>" in html_out


def test_convert_otsl_to_html_unwrapped_prefix_with_leading_table_wrapper() -> None:
    """Verify leading html/body/table wrapper before stray-tagged prefix is unwrapped and renders in DOCX."""
    otsl = "<html><body><table>TITLE TEXT<lcel><lcel><nl><fcel>A<fcel>B<nl></table></body></html>"
    html_out = convert_otsl_to_html(otsl)

    for tag in ("<lcel>", "<nl>", "<fcel>", "<ecel>", "<ucel>", "<xcel>"):
        assert tag not in html_out

    assert html_out.startswith("TITLE TEXT\n\n<table>")
    assert "<td>A</td>" in html_out
    assert "<td>B</td>" in html_out
    assert "</body>" not in html_out

    result = OCRResult(
        file_path="table_prefix.pdf",
        pages=[PageResult(page_num=1, markdown=html_out, status=JobStatus.SUCCESS)],
        status=JobStatus.SUCCESS,
    )
    doc = build_docx(result)
    assert any("TITLE TEXT" in p.text for p in doc.paragraphs)
    assert len(doc.tables) == 1
    assert [cell.text for cell in doc.tables[0].rows[0].cells] == ["A", "B"]


def test_convert_otsl_to_html_strips_stray_tags_in_suffix_and_multiline_prefix() -> None:
    """Verify stray OTSL tags are stripped from both multiline prefix and trailing suffix."""
    otsl = "Line 1<lcel><nl>Line 2<ucel><nl><fcel>A<nl></table><nl>Footnote<xcel>"
    html_out = convert_otsl_to_html(otsl)

    for tag in ("<lcel>", "<nl>", "<fcel>", "<ecel>", "<ucel>", "<xcel>"):
        assert tag not in html_out

    assert html_out.startswith("Line 1\nLine 2\n\n<table>")
    assert "<td>A</td>" in html_out
    assert html_out.endswith("</table>\n\nFootnote")


def test_convert_otsl_to_html_strips_otsl_when_no_fcel_or_ecel() -> None:
    """Verify OTSL control tags are stripped even when no <fcel> or <ecel> cell exists."""
    assert convert_otsl_to_html("TITLE ONLY<lcel><lcel><nl>") == "TITLE ONLY"


def test_convert_otsl_to_html_preserves_preceding_complete_html_table() -> None:
    """Verify a preceding closed HTML table is preserved while unclosed wrapper on next table prefix is stripped."""
    otsl = "<table><tr><td>Prev</td></tr></table>\n\n<table>TITLE<lcel><nl><fcel>Next<nl></table>"
    html_out = convert_otsl_to_html(otsl)

    for tag in ("<lcel>", "<nl>", "<fcel>", "<ecel>", "<ucel>", "<xcel>"):
        assert tag not in html_out

    assert html_out.startswith("<table><tr><td>Prev</td></tr></table>\n\nTITLE\n\n<table>")
    assert "<td>Next</td>" in html_out


def test_convert_otsl_to_html_multiple_explicit_tables_and_prose() -> None:
    """Verify multiple explicit <table>...</table> OTSL blocks and surrounding prose convert independently."""
    otsl = (
        "Intro heading\n\n"
        "<table><fcel>A1<fcel>B1<nl><fcel>A2<fcel>B2<nl></table>\n\n"
        "Middle prose\n\n"
        "<table><fcel>C1<fcel>D1<nl></table>\n\n"
        "Trailing prose"
    )
    html_out = convert_otsl_to_html(otsl)

    for tag in ("<lcel>", "<nl>", "<fcel>", "<ecel>", "<ucel>", "<xcel>"):
        assert tag not in html_out

    assert html_out.count("<table>") == 2
    assert html_out.count("</table>") == 2
    assert "<td>A1</td>" in html_out
    assert "<td>C1</td>" in html_out
    assert "Intro heading" in html_out
    assert "Middle prose" in html_out
    assert "Trailing prose" in html_out
    assert html_out.index("Intro heading") < html_out.index("<td>A1</td>") < html_out.index("Middle prose") < html_out.index("<td>C1</td>") < html_out.index("Trailing prose")


def test_convert_otsl_to_html_multiple_unwrapped_tables_and_trailing_prose() -> None:
    """Verify blank-line transitions after <nl> outside <table>...</table> split multiple tables and trailing prose."""
    otsl = (
        "<fcel>A1<fcel>B1<nl><fcel>A2<fcel>B2<nl>\n\n"
        "Interlude paragraph.\n\n"
        "<fcel>C1<fcel>D1<nl>\n\n"
        "Trailing conclusion."
    )
    html_out = convert_otsl_to_html(otsl)

    assert html_out.count("<table>") == 2
    assert html_out.count("</table>") == 2
    assert "<td>A1</td>" in html_out
    assert "<td>C1</td>" in html_out
    assert "<td>Interlude paragraph.</td>" not in html_out
    assert "<td>Trailing conclusion.</td>" not in html_out
    assert "\n\nInterlude paragraph.\n\n" in html_out
    assert html_out.endswith("</table>\n\nTrailing conclusion.")


def test_convert_otsl_to_html_preserves_blank_line_inside_explicit_table_wrapper() -> None:
    """Verify blank lines after <nl> inside explicit <table>...</table> stay in a single table."""
    otsl = "<table><fcel>Row 1<nl>\n\n<fcel>Row 2<nl></table>"
    html_out = convert_otsl_to_html(otsl)

    assert html_out.count("<table>") == 1
    assert html_out.count("</table>") == 1
    assert "<td>Row 1</td>" in html_out
    assert "<td>Row 2</td>" in html_out


def test_convert_otsl_to_html_normalizes_ragged_rows() -> None:
    """Verify shorter ragged OTSL rows are padded to uniform logical grid width."""
    otsl = "<fcel>H1<fcel>H2<fcel>H3<nl><fcel>R1<nl>"
    html_out = convert_otsl_to_html(otsl)

    assert html_out.count("<tr>") == 2
    assert html_out.count("<td>") == 6
    assert "<td>R1</td>" in html_out


def test_convert_otsl_to_html_validates_2d_span_rectangle_and_unconsumed_tags() -> None:
    """Verify 2D rowspan collisions cap rowspan and unconsumed span tags emit <td></td> instead of shifting."""
    # Row 0 has colspan=2 ('Wide') then 'Right'. Row 1 has <ucel> under col 0, <fcel>Collision under col 1.
    # Because (1, 1) is <fcel>, 'Wide' must cap rowspan at 1 and (1, 0) <ucel> must emit <td></td>.
    otsl_collision = "<fcel>Wide<lcel><fcel>Right<nl><ucel><fcel>Collision<fcel>R1C2<nl>"
    html_col = convert_otsl_to_html(otsl_collision)
    assert '<td colspan="2">Wide</td>' in html_col
    assert "rowspan=" not in html_col
    assert "  <tr>\n    <td></td>\n    <td>Collision</td>\n    <td>R1C2</td>\n  </tr>" in html_col

    # Unconsumed <lcel> at col 0 and unconsumed <xcel> at col 2 must emit <td></td>
    otsl_orphan = "<lcel><fcel>Col1<xcel><fcel>Col3<nl>"
    html_orphan = convert_otsl_to_html(otsl_orphan)
    assert "  <tr>\n    <td></td>\n    <td>Col1</td>\n    <td></td>\n    <td>Col3</td>\n  </tr>" in html_orphan


def test_convert_otsl_to_html_escapes_and_converts_internal_newlines_to_br() -> None:
    """Verify internal newlines inside OTSL cells become <br /> after html.escape and survive DOCX export."""
    otsl = "<fcel><tag>Line 1\n\nLine 2 & more<fcel>Next<nl>"
    html_out = convert_otsl_to_html(otsl)

    assert "<td>&lt;tag&gt;Line 1<br /><br />Line 2 &amp; more</td>" in html_out
    assert "\n\n" not in html_out

    result = OCRResult(
        file_path="multiline_cell.pdf",
        pages=[PageResult(page_num=1, markdown=html_out, status=JobStatus.SUCCESS)],
        status=JobStatus.SUCCESS,
    )
    doc = build_docx(result)
    assert len(doc.tables) == 1
    assert doc.tables[0].rows[0].cells[0].text == "<tag>Line 1\n\nLine 2 & more"
    assert doc.tables[0].rows[0].cells[1].text == "Next"


def test_convert_otsl_to_html_trims_trailing_empty_columns_preserving_colspan_tails() -> None:
    """Verify trailing all-empty columns are trimmed while non-empty colspan tails remain intact."""
    otsl_trim = "<fcel>A<fcel>B<ecel><ecel><nl><fcel>1<fcel>2<ecel><nl>"
    html_trim = convert_otsl_to_html(otsl_trim)
    assert html_trim.count("<td>") == 4
    assert "<td>A</td>" in html_trim
    assert "<td>B</td>" in html_trim
    assert "<td>1</td>" in html_trim
    assert "<td>2</td>" in html_trim

    otsl_span_tail = "<fcel>SpanTitle<lcel><lcel><ecel><nl><fcel>1<fcel>2<ecel><ecel><nl>"
    html_span = convert_otsl_to_html(otsl_span_tail)
    assert '<td colspan="3">SpanTitle</td>' in html_span
    assert "  <tr>\n    <td>1</td>\n    <td>2</td>\n    <td></td>\n  </tr>" in html_span


def test_trim_repetition_loop_runaway_and_otsl_guardrail() -> None:
    """Verify repetition loop trimming detects runaway loops while guarding legitimate wide empty OTSL/HTML cells."""
    # 1. Truncated finish_reason allows >= 8 repeats even on short OTSL tags
    trimmed, did_trim = trim_repetition_loop(
        "<fcel>H<nl>" + ("<ecel>" * 10),
        finish_reason_truncated=True,
    )
    assert did_trim is True
    assert trimmed == "<fcel>H<nl><ecel>\n\n[...output truncated at token limit...]"

    # 2. Normal stop with >= 120 chars non-OTSL repeated unit trims
    long_loop = "Intro\n" + ("repeated sentence. " * 8)
    trimmed_long, did_trim_long = trim_repetition_loop(long_loop, finish_reason_truncated=False)
    assert did_trim_long is True
    assert trimmed_long == "Intro\nrepeated sentence. \n\n[...output truncated at token limit...]"

    # 3. Normal stop with >= 24 consecutive bare OTSL tags trims as runaway
    runaway_otsl = "<fcel>H<nl>" + ("<ecel>" * 24)
    trimmed_runaway, did_trim_runaway = trim_repetition_loop(runaway_otsl, finish_reason_truncated=False)
    assert did_trim_runaway is True
    assert trimmed_runaway == "<fcel>H<nl><ecel>\n\n[...output truncated at token limit...]"

    # 4. CRITICAL GUARDRAIL: 8-20 bare <ecel> or <td></td> on finish_reason_truncated=False must NOT trigger
    for count in (8, 15, 20):
        wide_otsl = "<fcel>H<nl>" + ("<ecel>" * count)
        out_otsl, flag_otsl = trim_repetition_loop(wide_otsl, finish_reason_truncated=False)
        assert flag_otsl is False
        assert out_otsl == wide_otsl

    wide_html = "<table><tr>" + ("<td></td>" * 15)
    out_html, flag_html = trim_repetition_loop(wide_html, finish_reason_truncated=False)
    assert flag_html is False
    assert out_html == wide_html

    # 5. Short non-OTSL repeat below 120-char floor on normal stop must NOT trigger
    short_repeat = "ok " + ("ha" * 10)
    out_short, flag_short = trim_repetition_loop(short_repeat, finish_reason_truncated=False)
    assert flag_short is False
    assert out_short == short_repeat

    assert trim_repetition_loop("") == ("", False)


def test_convert_otsl_to_html_recovers_missing_leading_fcel_in_merged_headers() -> None:
    """Verify omitted leading <fcel> before first header cell is recovered inside the table."""
    peserta_otsl = (
        "No<fcel>Peserta<fcel>Jumlah<lcel><fcel>Total<fcel>Keterangan<nl>"
        "<ucel><ucel><fcel>Lk<fcel>Pr<ucel><ucel><nl>"
        "<fcel>1<fcel>Siswa<fcel>12<fcel>15<fcel>27<fcel>Aktif<nl>"
        "<fcel>2<fcel>Guru<fcel>3<fcel>5<fcel>8<fcel>Hadir<nl>"
    )
    peserta_html = convert_otsl_to_html(peserta_otsl)
    assert peserta_html.startswith("<table>")
    assert peserta_html.count("<tr>") == 4
    assert '<td rowspan="2">No</td>' in peserta_html
    assert '<td rowspan="2">Peserta</td>' in peserta_html
    assert '<td colspan="2">Jumlah</td>' in peserta_html
    assert '<td rowspan="2">Total</td>' in peserta_html
    assert '<td rowspan="2">Keterangan</td>' in peserta_html
    assert "  <tr>\n    <td>Lk</td>\n    <td>Pr</td>\n  </tr>" in peserta_html

    komponen_rows = [
        f"<fcel>{idx}<fcel>Komponen {idx}<fcel>✓<ecel><ecel><fcel>Baik<ecel><nl>"
        for idx in range(1, 16)
    ]
    komponen_otsl = (
        "No<fcel>Komponen Kegiatan<fcel>Hasil Monitoring<lcel><lcel><lcel><lcel><nl>"
        "<ucel><ucel><fcel>Ada Lengkap<fcel>Ada Tidak Lengkap<fcel>Tidak Ada<fcel>Ket<fcel>Catatan<nl>"
        + "".join(komponen_rows)
    )
    komponen_html = convert_otsl_to_html(komponen_otsl)
    assert komponen_html.startswith("<table>")
    assert komponen_html.count("<tr>") == 17
    assert '<td rowspan="2">No</td>' in komponen_html
    assert '<td rowspan="2">Komponen Kegiatan</td>' in komponen_html
    assert '<td colspan="5">Hasil Monitoring</td>' in komponen_html
    assert (
        "  <tr>\n"
        "    <td>Ada Lengkap</td>\n"
        "    <td>Ada Tidak Lengkap</td>\n"
        "    <td>Tidak Ada</td>\n"
        "    <td>Ket</td>\n"
        "    <td>Catatan</td>\n"
        "  </tr>"
    ) in komponen_html


def test_convert_otsl_to_html_missing_leading_fcel_edge_cases_and_prose_guard() -> None:
    """Verify leading-cell recovery handles spans/prose boundaries without swallowing genuine prose."""
    # Top-left cell spans horizontally and vertically with omitted leading <fcel>
    span_otsl = "No<lcel><fcel>Total<nl><ucel><xcel><fcel>B<nl>"
    span_html = convert_otsl_to_html(span_otsl)
    assert span_html.startswith("<table>")
    assert '<td colspan="2" rowspan="2">No</td>' in span_html
    assert "<td>Total</td>" in span_html
    assert "<td>B</td>" in span_html

    # Preceding prose separated by blank line stays outside while 'No' enters the table
    mixed_otsl = "Ringkasan:\n\nNo<fcel>Nama<nl><fcel>1<fcel>Adi<nl>"
    mixed_html = convert_otsl_to_html(mixed_otsl)
    assert mixed_html.startswith("Ringkasan:\n\n<table>")
    assert "<td>No</td>" in mixed_html
    assert "<td>Nama</td>" in mixed_html

    # Single-row table with clean adjacent cell token
    single_otsl = "No<fcel>Peserta<nl>"
    single_html = convert_otsl_to_html(single_otsl)
    assert single_html.startswith("<table>")
    assert "<td>No</td>" in single_html
    assert "<td>Peserta</td>" in single_html

    # Genuine prose prefixes must remain outside <table>
    for prose_otsl, expected_prefix in (
        ("Intro text <fcel>Col 1<fcel>Col 2<nl><fcel>Val 1<fcel>Val 2<nl>", "Intro text\n\n<table>"),
        ("Intro text <fcel>Col 1<nl>", "Intro text\n\n<table>"),
        ("Summary:<fcel>Col 1<fcel>Col 2<nl><fcel>Val 1<fcel>Val 2<nl>", "Summary:\n\n<table>"),
        ("Summary:<fcel>Col 1<nl><fcel>1<fcel>2<nl>", "Summary:\n\n<table>"),
        ("Intro text<fcel>Col 1<fcel>Col 2<nl><fcel>Val 1<fcel>Val 2<nl>", "Intro text\n\n<table>"),
        ("Here is the table.<fcel>Col 1<nl>", "Here is the table.\n\n<table>"),
        ("Intro\n\n<fcel>Col 1<fcel>Col 2<nl><fcel>Val 1<fcel>Val 2<nl>", "Intro\n\n<table>"),
    ):
        out = convert_otsl_to_html(prose_otsl)
        assert out.startswith(expected_prefix), f"Unexpected output for {prose_otsl!r}: {out!r}"








