"""Document ingestion, validation, and rasterization pipeline."""

import base64
from dataclasses import dataclass, field
import io
import os
from pathlib import Path
import sys
import threading
from typing import Iterator, Optional, Union
from PIL import Image, ImageFile, ImageSequence, UnidentifiedImageError
import pypdfium2 as pdfium
import pypdfium2.raw as pdfium_c

# Enforce strict rejection of truncated images
ImageFile.LOAD_TRUNCATED_IMAGES = False

# Maximum pixel threshold for rasterization safety (matches Pillow's MAX_IMAGE_PIXELS)
MAX_RASTER_PIXELS: int = getattr(Image, "MAX_IMAGE_PIXELS", 89_478_485) or 89_478_485

# Module-level reentrant lock synchronizing all pypdfium2 C API calls across threads
_PDFIUM_LOCK = threading.RLock()

DEFAULT_JPEG_QUALITY: int = 95


class PipelineError(Exception):
    """Base exception for all document ingestion and pre-flight validation failures."""


class FilePreflightError(PipelineError):
    """Raised when file does not exist, permission is denied, or input is 0 bytes."""


class UnsupportedFormatError(PipelineError):
    """Raised when input format is neither a recognized image nor a PDF."""


class CorruptDocumentError(PipelineError):
    """Raised when an image or PDF contains corrupt headers or unreadable raster streams."""


class OversizedImageError(PipelineError):
    """Raised when an image's pixel dimensions exceed the MAX_RASTER_PIXELS safety threshold."""


class EncryptedDocumentError(PipelineError):
    """Raised when a PDF is password-protected or uses an unsupported security scheme."""


class EmptyDocumentError(PipelineError):
    """Raised when a document contains 0 pages or no rasterizable content."""


@dataclass
class ExtractedPage:
    """Validated, rasterized document page prepared for vision model inference.

    Attributes:
        page_num: 1-indexed page sequence number.
        image_b64: RFC-2397 Data URL string (e.g. 'data:image/jpeg;base64,...').
        width: Pixel width of the rasterized page.
        height: Pixel height of the rasterized page.
        error: Descriptive error message if rendering this specific page failed.
    """

    page_num: int
    total_pages: int = 1
    image_b64: Optional[str] = None
    width: int = 0
    height: int = 0
    error: Optional[str] = None
    pil_image: Optional[Image.Image] = field(default=None, repr=False, compare=False)

    @property
    def is_success(self) -> bool:
        """Indicate whether the page was successfully extracted and rasterized."""
        return self.error is None and self.image_b64 is not None


def check_preflight(source: Union[str, Path]) -> None:
    """Verify source existence, read permissions, and non-empty status.

    Args:
        source: File path (str or Path).

    Raises:
        FilePreflightError: If target is missing, not a file, unreadable, or 0 bytes.
        TypeError: If input is not a path (str or Path).
    """
    if not isinstance(source, (str, Path)):
        raise TypeError(
            f"Unsupported input type '{type(source).__name__}'. Expected str or Path."
        )

    p = Path(source).expanduser().resolve()
    if not p.exists():
        raise FilePreflightError(f"File not found: '{p}'")
    if not p.is_file():
        raise FilePreflightError(f"Target is not a regular file: '{p}'")
    if not os.access(p, os.R_OK):
        raise FilePreflightError(f"Permission denied: cannot read '{p}'")
    if p.stat().st_size == 0:
        raise FilePreflightError(f"File is empty (0 bytes): '{p}'")


def is_pdf(source: Union[str, Path]) -> bool:
    """Determine whether the source represents a PDF document.

    Checks file suffix and inspecting header magic bytes (%PDF).

    Args:
        source: File path (str or Path).

    Returns:
        bool: True if PDF signature or extension is detected.
    """
    p = Path(source)
    if p.suffix.lower() == ".pdf":
        return True
    try:
        with open(p, "rb") as f:
            header = f.read(1024)
            return b"%PDF" in header
    except Exception:
        return False


def image_to_base64_url(image: Image.Image, quality: int = DEFAULT_JPEG_QUALITY) -> str:
    """Convert a Pillow Image to an RFC-2397 JPEG Data URL base64 string.

    Converts non-RGB images to standard RGB prior to encoding.

    Args:
        image: Pillow Image instance.
        quality: JPEG compression quality (1-100, default: 95).

    Returns:
        str: RFC-2397 formatted data URL ('data:image/jpeg;base64,...').
    """
    if image.mode != "RGB":
        image = image.convert("RGB")

    buffer = io.BytesIO()
    image.save(buffer, format="JPEG", quality=quality)
    encoded = base64.b64encode(buffer.getvalue()).decode("ascii")
    return f"data:image/jpeg;base64,{encoded}"


def _downscale_if_needed(image: Image.Image, max_dim: int) -> Image.Image:
    """Downscale image if longest edge exceeds max_dim, preserving aspect ratio."""
    w, h = image.size
    if max(w, h) > max_dim:
        scale = max_dim / max(w, h)
        new_w = max(1, int(w * scale))
        new_h = max(1, int(h * scale))
        return image.resize((new_w, new_h), Image.Resampling.LANCZOS)
    return image


def _process_image(
    source: Union[str, Path],
    max_image_dimension: int = 2048,
    include_pil: bool = False,
) -> Iterator[ExtractedPage]:
    """Validate and extract image frames via Pillow using two-stage validation.

    Stage 1: Image.verify() to validate headers and container structures.
    Stage 2: Reopen and Image.load() to enforce full raster data decoding and
             detect mid-stream truncation.

    Args:
        source: Image file path (str or Path).
        max_image_dimension: Upper limit in pixels on longest image edge (default: 2048).

    Yields:
        ExtractedPage: Page results for each valid frame.

    Raises:
        UnsupportedFormatError: If file is not an image Pillow recognizes.
        CorruptDocumentError: If headers are corrupt or raster data is truncated.
        OversizedImageError: If image pixel dimensions exceed MAX_RASTER_PIXELS.
    """

    # Stage 1: Header verification & pre-decode dimension check
    try:
        with Image.open(source) as img_verify:
            width, height = img_verify.size
            pixel_area = width * height
            if pixel_area > MAX_RASTER_PIXELS:
                raise OversizedImageError(
                    f"Image dimensions ({width}x{height} = {pixel_area:,} pixels) "
                    f"exceed safety threshold of {MAX_RASTER_PIXELS:,} pixels"
                )
            img_verify.verify()
    except PipelineError:
        raise
    except UnidentifiedImageError as e:
        filename = getattr(source, "name", str(source))
        raise UnsupportedFormatError(
            f"Unsupported file format for '{filename}': neither a recognized image nor a PDF ({e})"
        ) from e
    except Exception as e:
        raise CorruptDocumentError(f"Corrupt image structure: {e}") from e

    # Stage 2: Re-open and decode raster data to catch mid-stream truncation
    try:
        with Image.open(source) as img:
            n_frames = getattr(img, "n_frames", 1)
            for page_num, frame in enumerate(ImageSequence.Iterator(img), start=1):
                try:
                    frame_w, frame_h = frame.size
                    frame_area = frame_w * frame_h
                    if frame_area > MAX_RASTER_PIXELS:
                        raise OversizedImageError(
                            f"Frame {page_num} dimensions ({frame_w}x{frame_h} = {frame_area:,} pixels) "
                            f"exceed safety threshold of {MAX_RASTER_PIXELS:,} pixels"
                        )
                    if n_frames == 1:
                        img.load()
                    else:
                        frame.load()
                    rgb_frame = frame.convert("RGB")
                    scaled_frame = _downscale_if_needed(rgb_frame, max_image_dimension)
                    b64 = image_to_base64_url(scaled_frame)
                    yield ExtractedPage(
                        page_num=page_num,
                        total_pages=n_frames,
                        image_b64=b64,
                        width=scaled_frame.width,
                        height=scaled_frame.height,
                        pil_image=scaled_frame.copy() if include_pil else None,
                    )
                except PipelineError:
                    raise
                except (OSError, SyntaxError, ValueError) as e:
                    if n_frames == 1:
                        raise CorruptDocumentError(f"Corrupt or truncated image raster stream: {e}") from e
                    yield ExtractedPage(
                        page_num=page_num,
                        total_pages=n_frames,
                        error=f"Failed to rasterize frame {page_num}: {e}",
                    )
                except Exception as frame_err:
                    yield ExtractedPage(
                        page_num=page_num,
                        total_pages=n_frames,
                        error=f"Failed to rasterize frame {page_num}: {frame_err}",
                    )
    except PipelineError:
        raise
    except Exception as e:
        raise CorruptDocumentError(f"Corrupt or truncated image raster stream: {e}") from e


def _process_pdf(
    source: Union[str, Path],
    dpi: int = 100,
    max_image_dimension: int = 2048,
    include_pil: bool = False,
) -> Iterator[ExtractedPage]:
    """Render PDF pages to base64 images via pypdfium2.

    Error Handling & Code Diagnostics:
    - FPDF_ERR_PASSWORD (4): Password required (per PDFium C API fpdfview.h).
    - FPDF_ERR_SECURITY (5): Unsupported security scheme/DRM (per PDFium C API fpdfview.h).
    - FPDF_ERR_FORMAT (3): Data format error. Triggers fallback check: if the file has
      a .pdf extension but is actually a mislabeled valid image (e.g. renamed JPEG/PNG),
      it is processed as an image. If Pillow also fails, CorruptDocumentError is raised.
    - Empty PDF (0 pages): Detected via FPDF_GetPageCount(raw_doc) == 0 on the opened
      document handle, decoupling zero-page classification from PDFium's global last-error state.

    Thread Safety:
    - All pypdfium2 C API calls (document load, page render, explicit close) are
      synchronized via module-level _PDFIUM_LOCK. Pillow image encoding and page yielding
      run outside the lock to allow concurrent vision inference across threads.

    Args:
        source: PDF file path (str or Path).
        dpi: Target rasterization resolution (default: 100).
        max_image_dimension: Longest edge cap forwarded to image fallback if applicable.

    Yields:
        ExtractedPage: Page results for each rendered page.

    Raises:
        EncryptedDocumentError: If PDF requires password or uses unsupported security scheme.
        EmptyDocumentError: If PDF contains 0 pages.
        CorruptDocumentError: If PDF data format is corrupt.
    """
    scale = dpi / 72.0

    enc_errhandler = "strict" if sys.platform.startswith("win32") else "surrogateescape"
    cstr_path = (str(source) + "\x00").encode("utf-8", errors=enc_errhandler)

    is_zero_page = False
    err_code = None
    doc = None

    with _PDFIUM_LOCK:
        raw_doc = pdfium_c.FPDF_LoadDocument(cstr_path, None)
        if not raw_doc:
            err_code = pdfium_c.FPDF_GetLastError()
        else:
            total_pages = pdfium_c.FPDF_GetPageCount(raw_doc)
            if total_pages < 1:
                pdfium_c.FPDF_CloseDocument(raw_doc)
                is_zero_page = True
            else:
                doc = pdfium.PdfDocument(raw_doc)

    if is_zero_page:
        raise EmptyDocumentError("PDF document contains 0 pages")

    if doc is None:
        if err_code == pdfium_c.FPDF_ERR_PASSWORD:
            raise EncryptedDocumentError(
                "Password-protected PDF: decryption password required"
            )

        if err_code == pdfium_c.FPDF_ERR_SECURITY:
            raise EncryptedDocumentError(
                "Encrypted PDF: unsupported security scheme or DRM handler"
            )

        if err_code == pdfium_c.FPDF_ERR_FORMAT:
            # Fallback for mislabeled extensions (e.g. JPEG/PNG renamed to .pdf):
            # Attempt to process via Pillow before declaring corrupt PDF.
            # Runs outside _PDFIUM_LOCK since it invokes Pillow, not pypdfium2.
            try:
                yield from _process_image(
                    source,
                    max_image_dimension=max_image_dimension,
                    include_pil=include_pil,
                )
                return
            except (UnsupportedFormatError, CorruptDocumentError) as img_err:
                raise CorruptDocumentError(
                    f"Corrupt PDF document: data format error ({img_err})"
                ) from img_err

        raise CorruptDocumentError(f"Failed to load PDF document (PDFium error code: {err_code})")

    try:
        for i in range(total_pages):
            page_num = i + 1
            render_error: Optional[str] = None
            pil_img: Optional[Image.Image] = None

            with _PDFIUM_LOCK:
                try:
                    page = doc[i]
                    try:
                        width_pt, height_pt = page.get_size()
                        pixel_width = int(width_pt * scale)
                        pixel_height = int(height_pt * scale)
                        pixel_area = pixel_width * pixel_height

                        if pixel_area > MAX_RASTER_PIXELS:
                            render_error = (
                                f"Page {page_num} dimensions ({pixel_width}x{pixel_height} = "
                                f"{pixel_area:,} pixels) exceed safety threshold of "
                                f"{MAX_RASTER_PIXELS:,} pixels"
                            )
                        else:
                            bitmap = page.render(scale=scale)
                            try:
                                raw_pil = bitmap.to_pil()
                                pil_img = raw_pil.copy() if raw_pil is not None else None
                            finally:
                                bitmap.close()
                    finally:
                        page.close()
                except Exception as page_err:
                    render_error = f"Failed to rasterize page {page_num}: {page_err}"

            if render_error:
                yield ExtractedPage(
                    page_num=page_num,
                    total_pages=total_pages,
                    error=render_error,
                )
                continue

            if pil_img is None:
                raise CorruptDocumentError(f"Page {page_num} rasterization produced no image data")
            if pil_img.mode != "RGB":
                pil_img = pil_img.convert("RGB")
            scaled_img = _downscale_if_needed(pil_img, max_image_dimension)
            b64 = image_to_base64_url(scaled_img)
            yield ExtractedPage(
                page_num=page_num,
                total_pages=total_pages,
                image_b64=b64,
                width=scaled_img.width,
                height=scaled_img.height,
                pil_image=scaled_img.copy() if include_pil else None,
            )
    finally:
        with _PDFIUM_LOCK:
            doc.close()


def ingest(
    source: Union[str, Path],
    dpi: int = 100,
    max_image_dimension: int = 2048,
    include_pil: bool = False,
) -> Iterator[ExtractedPage]:
    """Ingest, validate, and rasterize a document into base64 vision API pages.

    Supports both single/multi-page images (PNG, JPEG, TIFF, etc.) and PDF documents.
    Safe to call from multiple threads concurrently (internally synchronized around
    pypdfium2 C API calls).

    Args:
        source: File path (str | Path).
        dpi: PDF rasterization resolution (default: 100, recommended for PaddleOCR-VL).
        max_image_dimension: Longest edge resolution cap for standalone images (default: 2048).
        include_pil: When True, attach a detached RGB Pillow Image copy on each page.

    Yields:
        ExtractedPage: Validated, RGB base64-encoded page objects.

    Raises:
        FilePreflightError: If target file does not exist, permission is denied, or 0 bytes.
        UnsupportedFormatError: If file is neither a supported image format nor a PDF.
        CorruptDocumentError: If headers are corrupted, truncated, or unreadable.
        EncryptedDocumentError: If PDF is password-protected or uses unsupported DRM.
        EmptyDocumentError: If PDF contains 0 pages.
    """
    check_preflight(source)

    if is_pdf(source):
        yield from _process_pdf(
            source,
            dpi=dpi,
            max_image_dimension=max_image_dimension,
            include_pil=include_pil,
        )
    else:
        yield from _process_image(
            source,
            max_image_dimension=max_image_dimension,
            include_pil=include_pil,
        )


def rasterize_page(
    path: Union[str, Path],
    page_idx: int = 0,
    dpi: int = 100,
) -> bytes:
    """Rasterize a single document page into raw PNG image bytes.

    Encapsulates all PDFium C API calls under _PDFIUM_LOCK and handles
    single/multi-page image formats via Pillow.

    Args:
        path: Path to the target document or image file.
        page_idx: 0-indexed page sequence number to render.
        dpi: Target rasterization resolution (default: 100).

    Returns:
        bytes: Encoded PNG image bytes representing the rendered page raster.

    Raises:
        FilePreflightError: If the source file does not exist or is inaccessible.
        EmptyDocumentError: If the document contains 0 pages.
        CorruptDocumentError: If document raster streams or headers cannot be decoded.
        UnsupportedFormatError: If document format is unrecognized.
    """
    check_preflight(path)
    file_path = Path(path)
    suffix = file_path.suffix.lower()
    scale = max(0.1, dpi / 72.0)

    if suffix == ".pdf" or is_pdf(file_path):
        enc_errhandler = "strict" if sys.platform.startswith("win32") else "surrogateescape"
        cstr_path = (str(file_path) + "\x00").encode("utf-8", errors=enc_errhandler)

        is_zero_page = False
        err_code = None
        doc = None
        total_pages = 0

        with _PDFIUM_LOCK:
            raw_doc = pdfium_c.FPDF_LoadDocument(cstr_path, None)
            if not raw_doc:
                err_code = pdfium_c.FPDF_GetLastError()
            else:
                total_pages = pdfium_c.FPDF_GetPageCount(raw_doc)
                if total_pages < 1:
                    pdfium_c.FPDF_CloseDocument(raw_doc)
                    is_zero_page = True
                else:
                    doc = pdfium.PdfDocument(raw_doc)

        if is_zero_page:
            raise EmptyDocumentError(f"PDF contains 0 pages: {file_path.name}")

        if doc is not None:
            try:
                idx = max(0, min(page_idx, total_pages - 1))
                pil_img = None
                with _PDFIUM_LOCK:
                    page = doc[idx]
                    try:
                        width_pt, height_pt = page.get_size()
                        pixel_width = int(width_pt * scale)
                        pixel_height = int(height_pt * scale)
                        pixel_area = pixel_width * pixel_height

                        if pixel_area > MAX_RASTER_PIXELS:
                            raise OversizedImageError(
                                f"Page {idx + 1} dimensions ({pixel_width}x{pixel_height} = "
                                f"{pixel_area:,} pixels) exceed safety threshold of "
                                f"{MAX_RASTER_PIXELS:,} pixels"
                            )
                        bitmap = page.render(scale=scale)
                        try:
                            raw_pil = bitmap.to_pil()
                            pil_img = raw_pil.copy() if raw_pil is not None else None
                        finally:
                            bitmap.close()
                    finally:
                        page.close()
                if pil_img is not None:
                    buf = io.BytesIO()
                    pil_img.save(buf, format="PNG")
                    return buf.getvalue()
            except (EmptyDocumentError, OversizedImageError):
                raise
            except Exception as exc:
                raise CorruptDocumentError(f"Failed to rasterize PDF page: {exc}") from exc
            finally:
                with _PDFIUM_LOCK:
                    doc.close()
        else:
            if err_code == pdfium_c.FPDF_ERR_PASSWORD:
                raise EncryptedDocumentError(
                    "Password-protected PDF: decryption password required"
                )
            if err_code == pdfium_c.FPDF_ERR_SECURITY:
                raise EncryptedDocumentError(
                    "Encrypted PDF: unsupported security scheme or DRM handler"
                )

            # Fallback for mislabeled extension (e.g. JPEG renamed to .pdf)
            try:
                with Image.open(file_path) as img:
                    n_frames = getattr(img, "n_frames", 1)
                    idx = max(0, min(page_idx, n_frames - 1))
                    img.seek(idx)
                    w, h = img.size
                    if w * h > MAX_RASTER_PIXELS:
                        raise OversizedImageError(
                            f"Image dimensions ({w}x{h} = {w * h:,} px) "
                            f"exceed safety threshold of {MAX_RASTER_PIXELS:,} pixels"
                        )
                    rgb_img = img.convert("RGB")
                    buf = io.BytesIO()
                    rgb_img.save(buf, format="PNG")
                    return buf.getvalue()
            except OversizedImageError:
                raise
            except Image.DecompressionBombError as exc:
                raise OversizedImageError(f"Image exceeds decompression bomb limit: {exc}") from exc
            except Exception as fallback_exc:
                raise CorruptDocumentError(f"Failed to rasterize PDF page: {fallback_exc}") from fallback_exc

    # Standalone image formats (PNG, JPG, TIFF, etc.)
    try:
        with Image.open(file_path) as img:
            n_frames = getattr(img, "n_frames", 1)
            idx = max(0, min(page_idx, n_frames - 1))
            img.seek(idx)
            w, h = img.size
            if w * h > MAX_RASTER_PIXELS:
                raise OversizedImageError(
                    f"Image dimensions ({w}x{h} = {w * h:,} px) "
                    f"exceed safety threshold of {MAX_RASTER_PIXELS:,} pixels"
                )
            rgb_img = img.convert("RGB")
            buf = io.BytesIO()
            rgb_img.save(buf, format="PNG")
            return buf.getvalue()
    except OversizedImageError:
        raise
    except Image.DecompressionBombError as exc:
        raise OversizedImageError(f"Image exceeds decompression bomb limit: {exc}") from exc
    except Exception as img_exc:
        # Fallback if image extension was actually a mislabeled PDF
        try:
            enc_errhandler = "strict" if sys.platform.startswith("win32") else "surrogateescape"
            cstr_path = (str(file_path) + "\x00").encode("utf-8", errors=enc_errhandler)
            pil_img = None
            doc = None
            with _PDFIUM_LOCK:
                raw_doc = pdfium_c.FPDF_LoadDocument(cstr_path, None)
                if raw_doc:
                    total_pages = pdfium_c.FPDF_GetPageCount(raw_doc)
                    if total_pages > 0:
                        doc = pdfium.PdfDocument(raw_doc)
                    else:
                        pdfium_c.FPDF_CloseDocument(raw_doc)

            if doc is not None:
                try:
                    idx = max(0, min(page_idx, total_pages - 1))
                    with _PDFIUM_LOCK:
                        page = doc[idx]
                        try:
                            width_pt, height_pt = page.get_size()
                            pixel_width = int(width_pt * scale)
                            pixel_height = int(height_pt * scale)
                            pixel_area = pixel_width * pixel_height

                            if pixel_area > MAX_RASTER_PIXELS:
                                raise OversizedImageError(
                                    f"Page {idx + 1} dimensions ({pixel_width}x{pixel_height} = "
                                    f"{pixel_area:,} pixels) exceed safety threshold of "
                                    f"{MAX_RASTER_PIXELS:,} pixels"
                                ) from img_exc
                            bitmap = page.render(scale=scale)
                            try:
                                raw_pil = bitmap.to_pil()
                                pil_img = raw_pil.copy() if raw_pil is not None else None
                            finally:
                                bitmap.close()
                        finally:
                            page.close()
                finally:
                    with _PDFIUM_LOCK:
                        doc.close()

            if pil_img is not None:
                buf = io.BytesIO()
                pil_img.save(buf, format="PNG")
                return buf.getvalue()
        except OversizedImageError:
            raise
        except Exception:
            pass
        raise CorruptDocumentError(f"Failed to load image: {img_exc}") from img_exc


def get_page_count(source: Union[str, Path]) -> int:
    """Determine the number of pages or frames in a document (PDF or image).

    Args:
        source: File path (str or Path).

    Returns:
        int: Number of pages in PDF or frames in image.

    Raises:
        FilePreflightError: If target file does not exist, permission is denied, or 0 bytes.
        EmptyDocumentError: If document contains 0 pages.
        EncryptedDocumentError: If PDF is password-protected or uses unsupported security scheme.
        CorruptDocumentError: If document structure or headers cannot be decoded.
        UnsupportedFormatError: If file is neither a supported image nor a PDF.
    """
    check_preflight(source)
    file_path = Path(source)

    if is_pdf(file_path):
        enc_errhandler = "strict" if sys.platform.startswith("win32") else "surrogateescape"
        cstr_path = (str(file_path) + "\x00").encode("utf-8", errors=enc_errhandler)

        is_zero_page = False
        err_code = None
        doc = None
        total_pages = 0

        with _PDFIUM_LOCK:
            raw_doc = pdfium_c.FPDF_LoadDocument(cstr_path, None)
            if not raw_doc:
                err_code = pdfium_c.FPDF_GetLastError()
            else:
                total_pages = pdfium_c.FPDF_GetPageCount(raw_doc)
                if total_pages < 1:
                    pdfium_c.FPDF_CloseDocument(raw_doc)
                    is_zero_page = True
                else:
                    doc = pdfium.PdfDocument(raw_doc)

        if is_zero_page:
            raise EmptyDocumentError(f"PDF contains 0 pages: {file_path.name}")

        if doc is not None:
            try:
                if total_pages <= 0:
                    raise EmptyDocumentError(f"PDF contains 0 pages: {file_path.name}")
                return total_pages
            finally:
                with _PDFIUM_LOCK:
                    doc.close()
        else:
            if err_code == pdfium_c.FPDF_ERR_PASSWORD:
                raise EncryptedDocumentError(
                    "Password-protected PDF: decryption password required"
                )
            if err_code == pdfium_c.FPDF_ERR_SECURITY:
                raise EncryptedDocumentError(
                    "Encrypted PDF: unsupported security scheme or DRM handler"
                )
            if err_code == pdfium_c.FPDF_ERR_FORMAT:
                try:
                    with Image.open(file_path) as img:
                        count = getattr(img, "n_frames", 1)
                        if count <= 0:
                            raise EmptyDocumentError(f"Document contains 0 pages: {file_path.name}")
                        return count
                except EmptyDocumentError:
                    raise
                except Exception as img_err:
                    raise CorruptDocumentError(
                        f"Corrupt PDF document: data format error ({img_err})"
                    ) from img_err
            raise CorruptDocumentError(f"Failed to load PDF document (PDFium error code: {err_code})")
    else:
        try:
            with Image.open(file_path) as img:
                count = getattr(img, "n_frames", 1)
                if count <= 0:
                    raise EmptyDocumentError(f"Document contains 0 pages: {file_path.name}")
                return count
        except EmptyDocumentError:
            raise
        except UnidentifiedImageError as err:
            raise UnsupportedFormatError(f"Unsupported image format: {err}") from err
        except Exception as err:
            raise CorruptDocumentError(f"Failed to load image: {err}") from err

