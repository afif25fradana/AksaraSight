"""Unit tests for core/pipeline.py."""

import io
from pathlib import Path
from unittest.mock import MagicMock, patch
from PIL import Image
import pypdfium2 as pdfium
import pytest

from core.pipeline import (
    CorruptDocumentError,
    EmptyDocumentError,
    EncryptedDocumentError,
    FilePreflightError,
    MAX_RASTER_PIXELS,
    OversizedImageError,
    UnsupportedFormatError,
    check_preflight,
    get_page_count,
    image_to_base64_url,
    ingest,
    is_pdf,
    rasterize_page,
)

# Minimal valid PDF containing 0 pages (empty kids list)
MINIMAL_ZERO_PAGE_PDF = b"""%PDF-1.4
1 0 obj
<< /Type /Catalog /Pages 2 0 R >>
endobj
2 0 obj
<< /Type /Pages /Kids [] /Count 0 >>
endobj
xref
0 3
0000000000 65535 f 
0000000009 00000 n 
0000000058 00000 n 
trailer
<< /Size 3 /Root 1 0 R >>
startxref
110
%%EOF"""

# Minimal standard-encrypted PDF (triggers FPDF_ERR_PASSWORD = 4)
MINIMAL_ENCRYPTED_PDF = b"""%PDF-1.4
1 0 obj
<< /Type /Catalog /Pages 2 0 R >>
endobj
2 0 obj
<< /Type /Pages /Kids [] /Count 0 >>
endobj
3 0 obj
<< /Filter /Standard /V 1 /R 2 /O (12345678901234567890123456789012) /U (12345678901234567890123456789012) /P -4 >>
endobj
xref
0 4
0000000000 65535 f 
0000000009 00000 n 
0000000058 00000 n 
0000000109 00000 n 
trailer
<< /Size 4 /Root 1 0 R /Encrypt 3 0 R >>
startxref
225
%%EOF"""


# Pre-Flight Checks

def test_preflight_nonexistent_file(tmp_path):
    """Verify preflight rejects missing file path."""
    missing = tmp_path / "nonexistent.png"
    with pytest.raises(FilePreflightError, match="File not found"):
        check_preflight(missing)


def test_preflight_directory_target(tmp_path):
    """Verify preflight rejects directories."""
    dir_target = tmp_path / "somedir"
    dir_target.mkdir()
    with pytest.raises(FilePreflightError, match="Target is not a regular file"):
        check_preflight(dir_target)


def test_preflight_zero_byte_path(tmp_path):
    """Verify preflight rejects 0-byte file on disk."""
    empty_file = tmp_path / "empty.pdf"
    empty_file.write_bytes(b"")
    with pytest.raises(FilePreflightError, match="File is empty"):
        check_preflight(empty_file)


def test_preflight_invalid_input_type():
    """Verify preflight rejects unsupported types."""
    with pytest.raises(TypeError, match="Unsupported input type"):
        check_preflight(12345)  # type: ignore[bad-argument-type]  # intentional invalid argument type to test runtime TypeError


def test_preflight_valid_path(tmp_path):
    """Verify preflight passes on readable non-empty file."""
    valid_file = tmp_path / "valid.txt"
    valid_file.write_text("content", encoding="utf-8")
    check_preflight(valid_file)  # No exception raised


# Helper Functions (is_pdf, image_to_base64_url)

def test_is_pdf_detection(tmp_path):
    """Verify is_pdf identifies files by extension and magic bytes."""
    pdf_path = tmp_path / "doc.pdf"
    pdf_path.write_bytes(b"%PDF-1.4 header")
    assert is_pdf(pdf_path) is True

    # PDF with non-pdf extension but magic bytes
    disguised = tmp_path / "doc.bin"
    disguised.write_bytes(b"%PDF-1.7 header")
    assert is_pdf(disguised) is True

    # Image file
    img_path = tmp_path / "photo.png"
    img_path.write_bytes(b"\x89PNG\r\n\x1a\n")
    assert is_pdf(img_path) is False


def test_image_to_base64_url():
    """Verify image conversion to RFC-2397 JPEG base64 data URL in RGB mode."""
    # RGBA image should be converted to RGB for JPEG
    img = Image.new("RGBA", (10, 10), color=(255, 0, 0, 128))
    url = image_to_base64_url(img, quality=90)
    assert url.startswith("data:image/jpeg;base64,")

    # Default quality
    url_default = image_to_base64_url(img)
    assert url_default.startswith("data:image/jpeg;base64,")


# Ingestion: Images

def test_ingest_valid_png(tmp_path):
    """Verify ingestion of a valid PNG image."""
    img_path = tmp_path / "test.png"
    img = Image.new("RGB", (100, 80), color="blue")
    img.save(img_path, format="PNG")

    pages = list(ingest(img_path))
    assert len(pages) == 1
    assert pages[0].page_num == 1
    assert pages[0].is_success is True
    assert pages[0].width == 100
    assert pages[0].height == 80
    assert pages[0].image_b64 is not None
    assert pages[0].image_b64.startswith("data:image/jpeg;base64,")


def test_ingest_truncated_jpeg(tmp_path: Path) -> None:
    """Verify truncated JPEG without EOI fails with CorruptDocumentError and single-wrapped message."""
    img = Image.new("RGB", (100, 100), color="red")
    buf = io.BytesIO()
    img.save(buf, format="JPEG")
    raw = buf.getvalue()

    # Truncate end of image
    truncated = raw[:-25]
    trunc_path = tmp_path / "truncated.jpg"
    trunc_path.write_bytes(truncated)

    with pytest.raises(CorruptDocumentError) as exc_info:
        list(ingest(trunc_path))

    err_msg = str(exc_info.value)
    assert err_msg.startswith("Corrupt or truncated image raster stream: ")
    assert err_msg.count("Corrupt or truncated image raster stream:") == 1
    assert "image file is truncated" in err_msg


def test_ingest_truncated_png(tmp_path):
    """Verify truncated PNG fails with CorruptDocumentError."""
    img = Image.new("RGB", (80, 80), color="cyan")
    buf = io.BytesIO()
    img.save(buf, format="PNG")
    raw = buf.getvalue()

    # Truncate PNG IDAT chunk
    truncated = raw[: len(raw) // 2]
    trunc_path = tmp_path / "truncated.png"
    trunc_path.write_bytes(truncated)

    with pytest.raises(CorruptDocumentError, match="Corrupt"):
        list(ingest(trunc_path))


def test_ingest_unsupported_format(tmp_path):
    """Verify non-image/non-PDF file (e.g. .docx / text) raises UnsupportedFormatError."""
    text_file = tmp_path / "notes.docx"
    text_file.write_text("PK\x03\x04 fake docx archive content", encoding="utf-8")

    with pytest.raises(UnsupportedFormatError, match="neither a recognized image nor a PDF"):
        list(ingest(text_file))


# Ingestion: PDFs

def test_ingest_valid_multipage_pdf(tmp_path):
    """Verify rasterization of a valid multi-page PDF document."""
    pdf_path = tmp_path / "multipage.pdf"
    doc = pdfium.PdfDocument.new()
    doc.new_page(300, 400)
    doc.new_page(300, 400)
    doc.new_page(300, 400)
    doc.save(str(pdf_path))
    doc.close()

    pages = list(ingest(pdf_path, dpi=150))
    assert len(pages) == 3
    for i, page in enumerate(pages, start=1):
        assert page.page_num == i
        assert page.is_success is True
        assert page.image_b64 is not None
        assert page.image_b64.startswith("data:image/jpeg;base64,")
        assert page.error is None


def test_ingest_corrupt_pdf(tmp_path):
    """Verify genuinely corrupt PDF raises CorruptDocumentError."""
    corrupt_path = tmp_path / "bad.pdf"
    corrupt_path.write_bytes(b"%PDF-1.4\ncorrupted garbage xref %%EOF")

    with pytest.raises(CorruptDocumentError, match="Corrupt PDF document"):
        list(ingest(corrupt_path))


def test_ingest_encrypted_pdf(tmp_path):
    """Verify password-protected PDF raises EncryptedDocumentError."""
    enc_path = tmp_path / "encrypted.pdf"
    enc_path.write_bytes(MINIMAL_ENCRYPTED_PDF)

    with pytest.raises(EncryptedDocumentError, match="Password-protected PDF"):
        list(ingest(enc_path))


def test_ingest_zero_page_pdf(tmp_path):
    """Verify valid PDF structure with 0 pages raises EmptyDocumentError."""
    zero_page_path = tmp_path / "zero_pages.pdf"
    zero_page_path.write_bytes(MINIMAL_ZERO_PAGE_PDF)

    with pytest.raises(EmptyDocumentError, match="0 pages"):
        list(ingest(zero_page_path))


def test_rasterize_page_zero_page_pdf(tmp_path):
    """Verify rasterize_page on a valid 0-page PDF raises EmptyDocumentError."""
    zero_page_path = tmp_path / "zero_pages.pdf"
    zero_page_path.write_bytes(MINIMAL_ZERO_PAGE_PDF)

    with pytest.raises(EmptyDocumentError, match="0 pages"):
        rasterize_page(zero_page_path)


def test_rasterize_page_valid_pdf_and_image(tmp_path):
    """Verify rasterize_page succeeds on valid PDF and valid image."""
    pdf_path = tmp_path / "valid.pdf"
    doc = pdfium.PdfDocument.new()
    doc.new_page(200, 300)
    doc.save(str(pdf_path))
    doc.close()

    png_bytes = rasterize_page(pdf_path, page_idx=0, dpi=100)
    assert png_bytes.startswith(b"\x89PNG\r\n\x1a\n")

    img_path = tmp_path / "valid.png"
    Image.new("RGB", (100, 100), color="blue").save(img_path)
    img_bytes = rasterize_page(img_path, page_idx=0)
    assert img_bytes.startswith(b"\x89PNG\r\n\x1a\n")


def test_rasterize_page_encrypted_pdf_raises(tmp_path: Path) -> None:
    """Verify rasterize_page raises EncryptedDocumentError on encrypted PDF."""
    enc_path = tmp_path / "encrypted.pdf"
    enc_path.write_bytes(MINIMAL_ENCRYPTED_PDF)
    with pytest.raises(EncryptedDocumentError, match="Password-protected PDF"):
        rasterize_page(enc_path)


def test_rasterize_page_mislabeled_image_fallback(tmp_path: Path) -> None:
    """Verify rasterize_page returns PNG bytes for valid image mislabeled as .pdf."""
    fake_pdf = tmp_path / "real_image.pdf"
    Image.new("RGB", (64, 64), color="blue").save(fake_pdf, format="PNG")
    result = rasterize_page(fake_pdf)
    assert result.startswith(b"\x89PNG\r\n\x1a\n")


def test_rasterize_page_mislabeled_pdf_fallback(tmp_path: Path) -> None:
    """Verify rasterize_page returns PNG bytes for valid PDF saved with .png extension."""
    fake_img = tmp_path / "real_doc.png"
    doc = pdfium.PdfDocument.new()
    doc.new_page(100, 100)
    doc.save(str(fake_img))
    doc.close()

    with patch("core.pipeline.is_pdf", return_value=False):
        result = rasterize_page(fake_img)
    assert result.startswith(b"\x89PNG\r\n\x1a\n")


def test_rasterize_page_oversized_pdf_raises(tmp_path: Path) -> None:
    """Verify rasterize_page raises OversizedImageError when PDF page dimensions exceed MAX_RASTER_PIXELS."""
    pdf_path = tmp_path / "oversized.pdf"
    doc = pdfium.PdfDocument.new()
    doc.new_page(100, 100)
    doc.save(str(pdf_path))
    doc.close()

    mock_page = MagicMock()
    mock_page.get_size.return_value = (50000.0, 50000.0)
    with patch("pypdfium2.PdfDocument.__getitem__", return_value=mock_page):
        with pytest.raises(OversizedImageError, match="exceed safety threshold"):
            rasterize_page(pdf_path, dpi=100)


def test_rasterize_page_oversized_fallback_pdf_raises(tmp_path: Path) -> None:
    """Verify rasterize_page raises OversizedImageError on mislabeled PDF fallback exceeding MAX_RASTER_PIXELS."""
    fake_img = tmp_path / "real_doc_oversized.png"
    doc = pdfium.PdfDocument.new()
    doc.new_page(100, 100)
    doc.save(str(fake_img))
    doc.close()

    mock_page = MagicMock()
    mock_page.get_size.return_value = (50000.0, 50000.0)
    with patch("core.pipeline.is_pdf", return_value=False), \
         patch("pypdfium2.PdfDocument.__getitem__", return_value=mock_page):
        with pytest.raises(OversizedImageError, match="exceed safety threshold"):
            rasterize_page(fake_img, dpi=100)


# Edge Cases: Misnamed Extensions

def test_ingest_mislabeled_image_as_pdf(tmp_path):
    """Verify image misnamed with .pdf extension falls back to image processing."""
    img = Image.new("RGB", (120, 90), color="magenta")
    fake_pdf = tmp_path / "real_image.pdf"
    img.save(fake_pdf, format="JPEG")

    # Should detect format error in pdfium, fall back to Pillow, and succeed
    pages = list(ingest(fake_pdf))
    assert len(pages) == 1
    assert pages[0].page_num == 1
    assert pages[0].is_success is True
    assert pages[0].width == 120
    assert pages[0].height == 90


def test_ingest_mislabeled_garbage_as_pdf(tmp_path):
    """Verify arbitrary binary with .pdf extension fails as CorruptDocumentError."""
    fake_pdf = tmp_path / "garbage.pdf"
    fake_pdf.write_bytes(b"This is completely arbitrary text, not PDF or image")

    with pytest.raises(CorruptDocumentError, match="Corrupt PDF document"):
        list(ingest(fake_pdf))


def test_ingest_mislabeled_pdf_as_image(tmp_path):
    """Verify genuine PDF with non-.pdf extension (.jpg) routes via magic bytes to PDF processor."""
    fake_img_path = tmp_path / "document.jpg"
    doc = pdfium.PdfDocument.new()
    doc.new_page(250, 350)
    doc.new_page(250, 350)
    doc.save(str(fake_img_path))
    doc.close()

    # is_pdf() should inspect magic bytes (%PDF), route to _process_pdf, and yield 2 pages
    pages = list(ingest(fake_img_path, dpi=150))
    assert len(pages) == 2
    assert pages[0].page_num == 1
    assert pages[1].page_num == 2
    assert pages[0].is_success is True
    assert pages[1].is_success is True


# Thread Safety: Concurrent PDF Ingestion

def test_ingest_multithreaded_pdf_concurrency(tmp_path):
    """Verify concurrent calls to ingest() across multiple threads succeed without crash.

    pypdfium2 is inherently not thread-safe and terminates the process if C API calls
    are made concurrently without synchronization. core/pipeline._process_pdf synchronizes
    all calls via module-level _PDFIUM_LOCK.
    """
    import threading

    pdf_path = tmp_path / "concurrent_test.pdf"
    doc = pdfium.PdfDocument.new()
    doc.new_page(200, 200)
    doc.save(str(pdf_path))
    doc.close()

    # Also prepare a mislabeled image to verify unlocked fallback under concurrent load
    mislabeled_path = tmp_path / "mislabeled.pdf"
    img = Image.new("RGB", (100, 100), color="blue")
    img.save(mislabeled_path, format="JPEG")

    thread_count = 10
    iterations_per_thread = 5
    errors = []

    def worker(worker_id):
        try:
            for _ in range(iterations_per_thread):
                target = mislabeled_path if worker_id % 2 == 0 else pdf_path
                pages = list(ingest(target))
                assert len(pages) == 1
                assert pages[0].is_success is True
                assert pages[0].image_b64 is not None
                assert pages[0].image_b64.startswith("data:image/jpeg;base64,")
        except Exception as exc:
            errors.append(exc)

    threads = [threading.Thread(target=worker, args=(i,)) for i in range(thread_count)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()

    assert errors == []


# Pre-Render Dimension Safety Tests

def test_oversized_pdf_page_dimension_rejected(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Verify that a PDF page exceeding scaled raster limit is rejected with clean error."""
    pdf_path = tmp_path / "oversized.pdf"
    doc = pdfium.PdfDocument.new()
    doc.new_page(100, 100)
    doc.save(str(pdf_path))
    doc.close()

    # Monkeypatch MAX_RASTER_PIXELS to a low threshold (e.g. 5,000 pixels)
    monkeypatch.setattr("core.pipeline.MAX_RASTER_PIXELS", 5000)

    pages = list(ingest(pdf_path, dpi=100))
    assert len(pages) == 1
    assert pages[0].is_success is False
    assert pages[0].error is not None
    assert "exceed safety threshold of 5,000 pixels" in pages[0].error


def test_oversized_pdf_page_with_mocked_huge_size(tmp_path: Path) -> None:
    """Verify that a page reporting massive dimensions (>89M px) rejects before calling render()."""
    pdf_path = tmp_path / "mock_huge.pdf"
    doc = pdfium.PdfDocument.new()
    doc.new_page(100, 100)
    doc.save(str(pdf_path))
    doc.close()

    with patch("pypdfium2.PdfPage.get_size", return_value=(50000.0, 50000.0)), \
         patch("pypdfium2.PdfPage.render") as mock_render:
        pages = list(ingest(pdf_path, dpi=100))
        assert len(pages) == 1
        assert pages[0].is_success is False
        assert pages[0].error is not None
        assert "exceed safety threshold" in pages[0].error
        mock_render.assert_not_called()


def test_ingest_image_sets_total_pages(tmp_path: Path) -> None:
    """Verify single-frame and multi-frame images correctly set total_pages."""
    # Single frame PNG
    img_path = tmp_path / "single.png"
    Image.new("RGB", (50, 50), color="red").save(img_path)
    pages = list(ingest(img_path))
    assert len(pages) == 1
    assert pages[0].page_num == 1
    assert pages[0].total_pages == 1

    # Multi-frame TIFF
    tiff_path = tmp_path / "multi.tiff"
    img1 = Image.new("RGB", (50, 50), color="red")
    img2 = Image.new("RGB", (50, 50), color="blue")
    img1.save(tiff_path, save_all=True, append_images=[img2])
    tiff_pages = list(ingest(tiff_path))
    assert len(tiff_pages) == 2
    assert tiff_pages[0].page_num == 1
    assert tiff_pages[0].total_pages == 2
    assert tiff_pages[1].page_num == 2
    assert tiff_pages[1].total_pages == 2


def test_ingest_pdf_sets_total_pages(tmp_path: Path) -> None:
    """Verify PDF ingestion correctly propagates document total_pages to all pages."""
    pdf_path = tmp_path / "three_page.pdf"
    doc = pdfium.PdfDocument.new()
    doc.new_page(100, 100)
    doc.new_page(100, 100)
    doc.new_page(100, 100)
    doc.save(str(pdf_path))
    doc.close()

    pages = list(ingest(pdf_path))
    assert len(pages) == 3
    for idx, p in enumerate(pages, start=1):
        assert p.page_num == idx
        assert p.total_pages == 3


def test_ingest_image_downscales_oversized_image(tmp_path: Path) -> None:
    """Verify standalone images exceeding max_image_dimension are downscaled with aspect ratio."""
    img_path = tmp_path / "oversized.png"
    Image.new("RGB", (3000, 4000), color="green").save(img_path)

    pages = list(ingest(img_path, max_image_dimension=2048))
    assert len(pages) == 1
    assert pages[0].width == 1536
    assert pages[0].height == 2048


def test_ingest_image_preserves_smaller_image(tmp_path: Path) -> None:
    """Verify standalone images within max_image_dimension are not resized."""
    img_path = tmp_path / "small.png"
    Image.new("RGB", (800, 600), color="blue").save(img_path)

    pages = list(ingest(img_path, max_image_dimension=2048))
    assert len(pages) == 1
    assert pages[0].width == 800
    assert pages[0].height == 600


def test_ingest_pdf_respects_custom_dpi(tmp_path: Path) -> None:
    """Verify PDF rasterization scales dimensions proportionally to passed dpi."""
    pdf_path = tmp_path / "dpi_test.pdf"
    doc = pdfium.PdfDocument.new()
    doc.new_page(72, 72)  # 72 points = 1 inch
    doc.save(str(pdf_path))
    doc.close()

    pages_72 = list(ingest(pdf_path, dpi=72))
    assert pages_72[0].width == 72
    assert pages_72[0].height == 72

    pages_144 = list(ingest(pdf_path, dpi=144))
    assert pages_144[0].width == 144
    assert pages_144[0].height == 144


def test_ingest_pdf_downscales_oversized_rendered_page(tmp_path: Path) -> None:
    """Verify rendered PDF page exceeding max_image_dimension is downscaled preserving aspect ratio."""
    pdf_path = tmp_path / "oversized_pdf.pdf"
    doc = pdfium.PdfDocument.new()
    # 720 x 1440 pt -> at dpi=144 (scale=2.0) = 1440 x 2880 px
    doc.new_page(720, 1440)
    doc.save(str(pdf_path))
    doc.close()

    # Pass max_image_dimension=1024 -> longest edge (2880) downscales to 1024, width (1440) to 512
    pages = list(ingest(pdf_path, dpi=144, max_image_dimension=1024))
    assert len(pages) == 1
    assert pages[0].width == 512
    assert pages[0].height == 1024


def test_process_image_oversized_raises_oversized_image_error(tmp_path: Path) -> None:
    """Verify images with pixel dimensions exceeding MAX_RASTER_PIXELS fail-fast before load."""
    img_path = tmp_path / "huge.png"
    # Create valid small image file
    Image.new("RGB", (10, 10), color="red").save(img_path)

    # Mock Image.open to report dimensions exceeding MAX_RASTER_PIXELS
    mock_img = MagicMock()
    mock_img.size = (10000, 10000)  # 100,000,000 pixels > 89,478,485 threshold
    mock_img.__enter__.return_value = mock_img

    with patch("PIL.Image.open", return_value=mock_img):
        with pytest.raises(OversizedImageError) as exc_info:
            list(ingest(img_path))

        assert "exceed safety threshold of" in str(exc_info.value)
        assert f"{MAX_RASTER_PIXELS:,}" in str(exc_info.value)


def test_process_image_decompression_bomb_error_caught(tmp_path: Path) -> None:
    """Verify PIL.Image.DecompressionBombError is caught and wrapped as CorruptDocumentError."""
    img_path = tmp_path / "bomb.png"
    Image.new("RGB", (10, 10), color="blue").save(img_path)

    with patch("PIL.Image.open", side_effect=Image.DecompressionBombError("Decompression bomb DOS attack")):
        with pytest.raises(CorruptDocumentError, match="Corrupt image structure"):
            list(ingest(img_path))


def test_process_pdf_rasterization_none_raises_corrupt_document_error(tmp_path: Path) -> None:
    """Verify that if PDF page rasterization produces None, CorruptDocumentError is raised."""
    pdf_path = tmp_path / "sample.pdf"
    doc = pdfium.PdfDocument.new()
    doc.new_page(100, 100)
    doc.save(str(pdf_path))
    doc.close()

    mock_page = MagicMock()
    mock_page.get_size.return_value = (100.0, 100.0)
    mock_render_result = MagicMock()
    mock_render_result.to_pil.return_value = None
    mock_page.render.return_value = mock_render_result

    with patch("pypdfium2.PdfDocument.__getitem__", return_value=mock_page):
        with pytest.raises(CorruptDocumentError, match="Page 1 rasterization produced no image data"):
            list(ingest(pdf_path))


def test_get_page_count_valid_pdf(tmp_path: Path) -> None:
    """Verify get_page_count accurately counts pages in a multi-page PDF."""
    pdf_path = tmp_path / "multi.pdf"
    doc = pdfium.PdfDocument.new()
    doc.new_page(200, 200)
    doc.new_page(200, 200)
    doc.new_page(200, 200)
    doc.save(str(pdf_path))
    doc.close()

    assert get_page_count(pdf_path) == 3


def test_get_page_count_valid_image(tmp_path: Path) -> None:
    """Verify get_page_count returns 1 for standard single-frame image."""
    img_path = tmp_path / "single.png"
    Image.new("RGB", (50, 50), color="red").save(img_path)

    assert get_page_count(img_path) == 1


def test_get_page_count_multi_frame_image(tmp_path: Path) -> None:
    """Verify get_page_count accurately counts frames in animated/multi-frame image."""
    gif_path = tmp_path / "multi.gif"
    img1 = Image.new("RGB", (50, 50), color="red")
    img2 = Image.new("RGB", (50, 50), color="blue")
    img1.save(gif_path, save_all=True, append_images=[img2])

    assert get_page_count(gif_path) == 2


def test_get_page_count_zero_page_pdf_raises(tmp_path: Path) -> None:
    """Verify get_page_count raises EmptyDocumentError on 0-page PDF."""
    pdf_path = tmp_path / "zero_page.pdf"
    pdf_path.write_bytes(MINIMAL_ZERO_PAGE_PDF)

    with pytest.raises(EmptyDocumentError, match="0 pages"):
        get_page_count(pdf_path)


def test_get_page_count_encrypted_pdf_raises(tmp_path: Path) -> None:
    """Verify get_page_count raises EncryptedDocumentError on password-protected PDF."""
    pdf_path = tmp_path / "encrypted.pdf"
    pdf_path.write_bytes(MINIMAL_ENCRYPTED_PDF)

    with pytest.raises(EncryptedDocumentError, match="Password-protected PDF"):
        get_page_count(pdf_path)


def test_get_page_count_mislabeled_image_as_pdf(tmp_path: Path) -> None:
    """Verify get_page_count handles valid image mislabeled with .pdf extension."""
    fake_pdf = tmp_path / "mislabeled.pdf"
    Image.new("RGB", (60, 60), color="green").save(fake_pdf, format="JPEG")

    assert get_page_count(fake_pdf) == 1


def test_get_page_count_corrupt_file_raises(tmp_path: Path) -> None:
    """Verify get_page_count raises CorruptDocumentError on corrupt PDF or image."""
    corrupt_pdf = tmp_path / "corrupt.pdf"
    corrupt_pdf.write_bytes(b"%PDF-1.4 corrupt garbage content that cannot parse")

    with pytest.raises(CorruptDocumentError):
        get_page_count(corrupt_pdf)


def test_rasterize_page_rejects_oversized_image(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Verify rasterize_page rejects standalone images exceeding MAX_RASTER_PIXELS."""
    img_path = tmp_path / "oversized.png"
    Image.new("RGB", (100, 100), color="blue").save(img_path)

    monkeypatch.setattr("core.pipeline.MAX_RASTER_PIXELS", 5000)
    with pytest.raises(OversizedImageError, match="exceed safety threshold of 5,000 pixels"):
        rasterize_page(img_path, page_idx=0)


def test_extracted_page_pil_image_default_and_metadata(tmp_path: Path) -> None:
    """Verify ExtractedPage.pil_image defaults to None and is excluded from repr/equality."""
    from core.pipeline import ExtractedPage

    img_a = Image.new("RGB", (10, 10), color="red")
    img_b = Image.new("RGB", (10, 10), color="blue")
    page_default = ExtractedPage(page_num=1, image_b64="data:image/jpeg;base64,abc", width=10, height=10)
    page_with_a = ExtractedPage(
        page_num=1, image_b64="data:image/jpeg;base64,abc", width=10, height=10, pil_image=img_a
    )
    page_with_b = ExtractedPage(
        page_num=1, image_b64="data:image/jpeg;base64,abc", width=10, height=10, pil_image=img_b
    )

    assert page_default.pil_image is None
    assert page_with_a == page_with_b
    assert "pil_image" not in repr(page_with_a)


def test_ingest_image_include_pil_detached_rgb(tmp_path: Path) -> None:
    """Verify ingest() attaches a detached, downscaled RGB Image only when include_pil=True."""
    img_path = tmp_path / "rgba_sample.png"
    Image.new("RGBA", (120, 80), color=(255, 0, 0, 128)).save(img_path, format="PNG")

    default_pages = list(ingest(img_path, max_image_dimension=60))
    assert len(default_pages) == 1
    assert default_pages[0].pil_image is None

    pil_pages = list(ingest(img_path, max_image_dimension=60, include_pil=True))
    assert len(pil_pages) == 1
    pil_img = pil_pages[0].pil_image
    assert isinstance(pil_img, Image.Image)
    assert pil_img.mode == "RGB"
    assert pil_img.size == (60, 40)
    assert pil_img.getpixel((0, 0)) == (255, 0, 0)


def test_ingest_pdf_include_pil_detached_rgb(tmp_path: Path) -> None:
    """Verify PDF ingestion attaches detached RGB Image copies when include_pil=True."""
    pdf_path = tmp_path / "two_page.pdf"
    doc = pdfium.PdfDocument.new()
    doc.new_page(200, 100)
    doc.new_page(100, 200)
    doc.save(str(pdf_path))
    doc.close()

    default_pages = list(ingest(pdf_path))
    assert all(p.pil_image is None for p in default_pages)

    pil_pages = list(ingest(pdf_path, dpi=144, max_image_dimension=300, include_pil=True))
    assert len(pil_pages) == 2
    for page in pil_pages:
        assert isinstance(page.pil_image, Image.Image)
        assert page.pil_image.mode == "RGB"
        assert page.pil_image.size == (page.width, page.height)
        assert page.pil_image.getpixel((0, 0)) is not None


def test_ingest_mislabeled_pdf_include_pil(tmp_path: Path) -> None:
    """Verify PDF format fallback to Pillow preserves include_pil=True."""
    fake_pdf = tmp_path / "mislabeled.pdf"
    Image.new("RGB", (40, 30), color="green").save(fake_pdf, format="PNG")

    pages = list(ingest(fake_pdf, include_pil=True))
    assert len(pages) == 1
    assert isinstance(pages[0].pil_image, Image.Image)
    assert pages[0].pil_image.mode == "RGB"
    assert pages[0].pil_image.size == (40, 30)
