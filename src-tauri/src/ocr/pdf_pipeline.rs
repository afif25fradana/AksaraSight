use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use fast_image_resize::{
    FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer, images::Image as FirImage,
};
use image::{DynamicImage, ImageDecoder, ImageEncoder, ImageFormat, ImageReader, RgbImage};
use pdfium_render::prelude::*;
use std::fs::{self, File};
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use crate::constants::{MAX_RASTER_PIXELS, resolve_bundled_dll};

#[derive(Debug, Error)]
pub enum PipelineError {
    #[error("File preflight failed: {0}")]
    Preflight(String),
    #[error("Unsupported format: {0}")]
    UnsupportedFormat(String),
    #[error("Corrupt document: {0}")]
    CorruptDocument(String),
    #[error("Oversized image: {0}")]
    OversizedImage(String),
    #[error("Encrypted document: {0}")]
    EncryptedDocument(String),
    #[error("Empty document: {0}")]
    EmptyDocument(String),
    #[error("PDFium library unavailable: {0}")]
    PdfiumUnavailable(String),
    #[error("Document ingestion cancelled by user")]
    Cancelled,
}

#[derive(Debug, Clone)]
pub struct ExtractedPage {
    pub page_num: u32,
    pub total_pages: u32,
    pub width: u32,
    pub height: u32,
    pub error: Option<String>,
    pub rgb_image: Option<RgbImage>,
}

impl ExtractedPage {
    pub fn is_success(&self) -> bool {
        self.error.is_none() && self.rgb_image.is_some()
    }
}

pub fn check_preflight(path: &Path) -> Result<(), PipelineError> {
    if !path.exists() {
        return Err(PipelineError::Preflight(format!(
            "File not found: '{}'",
            path.display()
        )));
    }
    if !path.is_file() {
        return Err(PipelineError::Preflight(format!(
            "Target is not a regular file: '{}'",
            path.display()
        )));
    }
    let meta = fs::metadata(path).map_err(|e| {
        PipelineError::Preflight(format!(
            "Cannot read metadata for '{}': {e}",
            path.display()
        ))
    })?;
    if meta.len() == 0 {
        return Err(PipelineError::Preflight(format!(
            "File is empty (0 bytes): '{}'",
            path.display()
        )));
    }
    File::open(path).map_err(|e| {
        PipelineError::Preflight(format!(
            "Permission denied: cannot read '{}': {e}",
            path.display()
        ))
    })?;
    Ok(())
}

pub fn is_pdf(path: &Path) -> bool {
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
    {
        return true;
    }
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut header = [0u8; 1024];
    let Ok(n) = f.read(&mut header) else {
        return false;
    };
    header[..n].windows(4).any(|w| w == b"%PDF")
}

static PDFIUM_INSTANCE: OnceLock<Result<Pdfium, String>> = OnceLock::new();

pub fn bind_pdfium(dll_override: Option<&Path>) -> Result<&'static Pdfium, PipelineError> {
    let res = PDFIUM_INSTANCE.get_or_init(|| {
        let dll_path: PathBuf = if let Some(p) = dll_override {
            p.to_path_buf()
        } else {
            resolve_bundled_dll("pdfium.dll")
                .ok_or_else(|| "Bundled pdfium.dll not found".to_string())?
        };
        let bindings = Pdfium::bind_to_library(&dll_path)
            .map_err(|e| format!("Failed to load pdfium.dll at '{}': {e}", dll_path.display()))?;
        Ok(Pdfium::new(bindings))
    });
    res.as_ref()
        .map_err(|e| PipelineError::PdfiumUnavailable(e.clone()))
}

fn downscale_rgb_buffer(
    w: u32,
    h: u32,
    raw: Vec<u8>,
    max_dim: u32,
) -> Result<RgbImage, PipelineError> {
    let longest = w.max(h);
    let scale = f64::from(max_dim) / f64::from(longest);
    let new_w = ((f64::from(w) * scale) as u32).max(1);
    let new_h = ((f64::from(h) * scale) as u32).max(1);

    let src = FirImage::from_vec_u8(w, h, raw, PixelType::U8x3)
        .map_err(|e| PipelineError::CorruptDocument(format!("Image downscale input error: {e}")))?;
    let mut dst = FirImage::new(new_w, new_h, PixelType::U8x3);
    let mut resizer = Resizer::new();
    let opts = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3));
    resizer.resize(&src, &mut dst, &opts).map_err(|e| {
        PipelineError::CorruptDocument(format!("Image downscale resize failed: {e}"))
    })?;
    RgbImage::from_raw(new_w, new_h, dst.into_vec()).ok_or_else(|| {
        PipelineError::CorruptDocument("Image downscale output buffer size mismatch".into())
    })
}

pub fn downscale_if_needed(img: RgbImage, max_dim: u32) -> Result<RgbImage, PipelineError> {
    let (w, h) = img.dimensions();
    let longest = w.max(h);
    if longest <= max_dim || max_dim == 0 || w == 0 || h == 0 {
        return Ok(img);
    }
    downscale_rgb_buffer(w, h, img.into_raw(), max_dim)
}

pub fn rgb_to_jpeg_bytes(img: &RgbImage, quality: u8) -> Result<Vec<u8>, PipelineError> {
    let mut buf = Cursor::new(Vec::new());
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality);
    encoder
        .encode(
            img.as_raw(),
            img.width(),
            img.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| PipelineError::CorruptDocument(format!("JPEG encode failed: {e}")))?;
    Ok(buf.into_inner())
}

pub fn rgb_to_jpeg_data_url(img: &RgbImage, quality: u8) -> Result<String, PipelineError> {
    let bytes = rgb_to_jpeg_bytes(img, quality)?;
    Ok(format!("data:image/jpeg;base64,{}", B64.encode(bytes)))
}

pub fn rgb_to_png_bytes(img: &RgbImage) -> Result<Vec<u8>, PipelineError> {
    let mut buf = Vec::new();
    image::codecs::png::PngEncoder::new(&mut buf)
        .write_image(
            img.as_raw(),
            img.width(),
            img.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| PipelineError::CorruptDocument(format!("PNG encode failed: {e}")))?;
    Ok(buf)
}

pub fn compute_clamped_render_size(
    page_w_pts: f32,
    page_h_pts: f32,
    scale: f32,
    max_dim: Option<u32>,
) -> (u32, u32) {
    let raw_w = (f64::from(page_w_pts) * f64::from(scale)).round().max(1.0);
    let raw_h = (f64::from(page_h_pts) * f64::from(scale)).round().max(1.0);
    if let Some(max_d) = max_dim
        && max_d > 0
    {
        let longest = raw_w.max(raw_h);
        if longest > f64::from(max_d) {
            let factor = f64::from(max_d) / longest;
            let w = ((raw_w * factor).round() as u32).clamp(1, max_d);
            let h = ((raw_h * factor).round() as u32).clamp(1, max_d);
            return (w, h);
        }
    }
    (raw_w as u32, raw_h as u32)
}

pub fn preview_max_dimension_for_dpi(dpi: u16) -> u32 {
    u32::from(dpi.clamp(72, 300)) * 11
}

fn check_pixel_budget(w: u32, h: u32, label: &str) -> Result<(), PipelineError> {
    let area = u64::from(w) * u64::from(h);
    if area > MAX_RASTER_PIXELS {
        return Err(PipelineError::OversizedImage(format!(
            "{label} dimensions ({w}x{h} = {area} pixels) exceed safety threshold of {MAX_RASTER_PIXELS} pixels"
        )));
    }
    Ok(())
}

fn map_pdf_load_error(err: PdfiumError) -> PipelineError {
    let msg = err.to_string();
    let lower = msg.to_ascii_lowercase();
    if lower.contains("password") {
        PipelineError::EncryptedDocument(
            "Password-protected PDF: decryption password required".to_string(),
        )
    } else if lower.contains("security") {
        PipelineError::EncryptedDocument(
            "Encrypted PDF: unsupported security scheme or DRM handler".to_string(),
        )
    } else if lower.contains("format") {
        PipelineError::CorruptDocument(format!("Data format error: {msg}"))
    } else {
        PipelineError::CorruptDocument(format!("Failed to load PDF document: {msg}"))
    }
}

fn reject_multipage_tiff(file: &mut File) -> Result<(), PipelineError> {
    let mut hdr = [0u8; 8];
    if file.read_exact(&mut hdr).is_err() {
        let _ = file.seek(SeekFrom::Start(0));
        return Ok(());
    }
    let little_endian = match &hdr[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => {
            let _ = file.seek(SeekFrom::Start(0));
            return Ok(());
        }
    };
    let read_u16 = |b: [u8; 2]| {
        if little_endian {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        }
    };
    let read_u32 = |b: [u8; 4]| {
        if little_endian {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        }
    };
    let read_u64 = |b: [u8; 8]| {
        if little_endian {
            u64::from_le_bytes(b)
        } else {
            u64::from_be_bytes(b)
        }
    };

    let version = read_u16([hdr[2], hdr[3]]);
    let is_multipage = match version {
        42 => {
            let ifd0 = u64::from(read_u32([hdr[4], hdr[5], hdr[6], hdr[7]]));
            let mut cnt_buf = [0u8; 2];
            let mut next_buf = [0u8; 4];
            if file.seek(SeekFrom::Start(ifd0)).is_ok()
                && file.read_exact(&mut cnt_buf).is_ok()
                && let Some(skip) = u64::from(read_u16(cnt_buf)).checked_mul(12)
                && let Some(next_pos) = ifd0.checked_add(2).and_then(|p| p.checked_add(skip))
                && file.seek(SeekFrom::Start(next_pos)).is_ok()
                && file.read_exact(&mut next_buf).is_ok()
            {
                read_u32(next_buf) != 0
            } else {
                false
            }
        }
        43 => {
            let mut big_tail = [0u8; 8];
            let offset_size = read_u16([hdr[4], hdr[5]]);
            let reserved = read_u16([hdr[6], hdr[7]]);
            let mut cnt_buf = [0u8; 8];
            let mut next_buf = [0u8; 8];
            if offset_size == 8
                && reserved == 0
                && file.read_exact(&mut big_tail).is_ok()
                && let ifd0 = read_u64(big_tail)
                && file.seek(SeekFrom::Start(ifd0)).is_ok()
                && file.read_exact(&mut cnt_buf).is_ok()
                && let Some(skip) = read_u64(cnt_buf).checked_mul(20)
                && let Some(next_pos) = ifd0.checked_add(8).and_then(|p| p.checked_add(skip))
                && file.seek(SeekFrom::Start(next_pos)).is_ok()
                && file.read_exact(&mut next_buf).is_ok()
            {
                read_u64(next_buf) != 0
            } else {
                false
            }
        }
        _ => false,
    };

    let _ = file.seek(SeekFrom::Start(0));
    if is_multipage {
        return Err(PipelineError::UnsupportedFormat(
            "Multi-page TIFF is not supported; convert to PDF".into(),
        ));
    }
    Ok(())
}

fn decode_image_frames(path: &Path) -> Result<Vec<RgbImage>, PipelineError> {
    let reader = ImageReader::open(path)
        .map_err(|e| PipelineError::CorruptDocument(format!("Failed to open image: {e}")))?
        .with_guessed_format()
        .map_err(|e| {
            PipelineError::CorruptDocument(format!("Failed to probe image format: {e}"))
        })?;

    let format = reader.format().ok_or_else(|| {
        PipelineError::UnsupportedFormat(format!(
            "Unsupported file format for '{}': neither a recognized image nor a PDF",
            path.display()
        ))
    })?;

    if format == ImageFormat::Tiff {
        let mut file = File::open(path)
            .map_err(|e| PipelineError::CorruptDocument(format!("Failed to open TIFF: {e}")))?;
        reject_multipage_tiff(&mut file)?;
        let decoder = image::codecs::tiff::TiffDecoder::new(BufReader::new(file))
            .map_err(|e| PipelineError::CorruptDocument(format!("Corrupt TIFF header: {e}")))?;
        let (w, h) = decoder.dimensions();
        check_pixel_budget(w, h, "TIFF frame")?;
        let dyn_img = DynamicImage::from_decoder(decoder)
            .map_err(|e| PipelineError::CorruptDocument(format!("Corrupt TIFF frame: {e}")))?;
        return Ok(vec![dyn_img.to_rgb8()]);
    }

    let (w, h) = reader
        .into_dimensions()
        .map_err(|e| PipelineError::CorruptDocument(format!("Corrupt image dimensions: {e}")))?;
    check_pixel_budget(w, h, "Image")?;

    let decoded = ImageReader::open(path)
        .map_err(|e| PipelineError::CorruptDocument(format!("Failed to reopen image: {e}")))?
        .with_guessed_format()
        .map_err(|e| PipelineError::CorruptDocument(format!("Failed to probe format: {e}")))?
        .decode()
        .map_err(|e| PipelineError::CorruptDocument(format!("Corrupt or truncated image: {e}")))?;

    Ok(vec![decoded.to_rgb8()])
}

fn inspect_image_page_count(path: &Path) -> Result<u32, PipelineError> {
    let reader = ImageReader::open(path)
        .map_err(|e| PipelineError::CorruptDocument(format!("Failed to open image: {e}")))?
        .with_guessed_format()
        .map_err(|e| {
            PipelineError::CorruptDocument(format!("Failed to probe image format: {e}"))
        })?;

    let format = reader.format().ok_or_else(|| {
        PipelineError::UnsupportedFormat(format!(
            "Unsupported file format for '{}': neither a recognized image nor a PDF",
            path.display()
        ))
    })?;

    if format == ImageFormat::Tiff {
        let mut file = File::open(path)
            .map_err(|e| PipelineError::CorruptDocument(format!("Failed to open TIFF: {e}")))?;
        reject_multipage_tiff(&mut file)?;
        let decoder = image::codecs::tiff::TiffDecoder::new(BufReader::new(file))
            .map_err(|e| PipelineError::CorruptDocument(format!("Corrupt TIFF header: {e}")))?;
        let (w, h) = decoder.dimensions();
        check_pixel_budget(w, h, "TIFF frame")?;
        return Ok(1);
    }

    let (w, h) = reader
        .into_dimensions()
        .map_err(|e| PipelineError::CorruptDocument(format!("Corrupt image dimensions: {e}")))?;
    check_pixel_budget(w, h, "Image")?;
    Ok(1)
}

pub fn get_page_count(path: &Path, pdfium_dll: Option<&Path>) -> Result<u32, PipelineError> {
    check_preflight(path)?;
    if is_pdf(path) {
        let pdfium = bind_pdfium(pdfium_dll)?;
        match pdfium.load_pdf_from_file(path, None) {
            Ok(doc) => {
                let count = u32::try_from(doc.pages().len()).unwrap_or(0);
                if count == 0 {
                    return Err(PipelineError::EmptyDocument(format!(
                        "PDF contains 0 pages: {}",
                        path.display()
                    )));
                }
                Ok(count)
            }
            Err(err) => {
                let mapped = map_pdf_load_error(err);
                if matches!(mapped, PipelineError::CorruptDocument(_))
                    && let Ok(count) = inspect_image_page_count(path)
                {
                    return Ok(count);
                }
                Err(mapped)
            }
        }
    } else {
        inspect_image_page_count(path)
    }
}

fn render_pdf_page_rgb(
    doc: &PdfDocument<'_>,
    page_idx: u32,
    scale: f32,
    max_dim: Option<u32>,
) -> Result<RgbImage, PipelineError> {
    let page_num = page_idx + 1;
    let page = doc.pages().get(page_idx as PdfPageIndex).map_err(|e| {
        PipelineError::CorruptDocument(format!("Failed to access page {page_num}: {e}"))
    })?;
    let (pw, ph) =
        compute_clamped_render_size(page.width().value, page.height().value, scale, max_dim);
    check_pixel_budget(pw, ph, &format!("Page {page_num}"))?;

    let cfg = PdfRenderConfig::new()
        .set_target_width(pw as i32)
        .set_maximum_height(ph as i32);
    let bitmap = page.render_with_config(&cfg).map_err(|e| {
        PipelineError::CorruptDocument(format!("Failed to render PDF page {page_num}: {e}"))
    })?;
    let dyn_img = bitmap
        .as_image()
        .map_err(|e| PipelineError::CorruptDocument(format!("Failed to convert bitmap: {e}")))?;
    Ok(dyn_img.to_rgb8())
}

fn take_frame(mut frames: Vec<RgbImage>, page_idx: u32) -> Option<RgbImage> {
    let idx = page_idx as usize;
    if idx < frames.len() {
        Some(frames.swap_remove(idx))
    } else {
        frames.into_iter().next()
    }
}

pub fn rasterize_page_png(
    path: &Path,
    page_idx: u32,
    dpi: u16,
    pdfium_dll: Option<&Path>,
) -> Result<Vec<u8>, PipelineError> {
    check_preflight(path)?;
    let scale = (f32::from(dpi) / 72.0).max(0.1);
    let preview_max_dim = preview_max_dimension_for_dpi(dpi);

    if is_pdf(path) {
        let pdfium = bind_pdfium(pdfium_dll)?;
        match pdfium.load_pdf_from_file(path, None) {
            Ok(doc) => {
                let total = u32::try_from(doc.pages().len()).unwrap_or(0);
                if total == 0 {
                    return Err(PipelineError::EmptyDocument(format!(
                        "PDF contains 0 pages: {}",
                        path.display()
                    )));
                }
                let clamped = page_idx.min(total - 1);
                let rgb = render_pdf_page_rgb(&doc, clamped, scale, None)?;
                return rgb_to_png_bytes(&rgb);
            }
            Err(err) => {
                let mapped = map_pdf_load_error(err);
                if matches!(mapped, PipelineError::CorruptDocument(_))
                    && let Ok(frames) = decode_image_frames(path)
                    && let Some(frame) = take_frame(frames, page_idx)
                {
                    let scaled = downscale_if_needed(frame, preview_max_dim)?;
                    return rgb_to_png_bytes(&scaled);
                }
                return Err(mapped);
            }
        }
    }

    let frames = decode_image_frames(path)?;
    let frame = take_frame(frames, page_idx)
        .ok_or_else(|| PipelineError::EmptyDocument("Image contains 0 frames".into()))?;
    let scaled = downscale_if_needed(frame, preview_max_dim)?;
    rgb_to_png_bytes(&scaled)
}

pub fn spawn_document_stream(
    path: PathBuf,
    dpi: u16,
    max_image_dimension: u32,
    max_pages: Option<u32>,
    pdfium_dll: Option<PathBuf>,
    cancel: CancellationToken,
) -> (
    tokio::sync::mpsc::Receiver<Result<ExtractedPage, PipelineError>>,
    tokio::task::JoinHandle<()>,
) {
    // Bounded capacity 1 keeps peak rasterized RAM to O(1) page while overlapping I/O and OCR.
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    let handle = tokio::task::spawn_blocking(move || {
        let res = stream_document_pages(
            &path,
            dpi,
            max_image_dimension,
            max_pages,
            pdfium_dll.as_deref(),
            &cancel,
            |page| tx.blocking_send(Ok(page)).is_ok(),
        );
        if let Err(err) = res {
            let _ = tx.blocking_send(Err(err));
        }
    });
    (rx, handle)
}

pub fn stream_document_pages<F>(
    path: &Path,
    dpi: u16,
    max_image_dimension: u32,
    max_pages: Option<u32>,
    pdfium_dll: Option<&Path>,
    cancel: &CancellationToken,
    mut on_page: F,
) -> Result<(), PipelineError>
where
    F: FnMut(ExtractedPage) -> bool,
{
    if cancel.is_cancelled() {
        return Err(PipelineError::Cancelled);
    }
    check_preflight(path)?;
    let scale = (f32::from(dpi) / 72.0).max(0.1);

    if is_pdf(path) {
        let pdfium = bind_pdfium(pdfium_dll)?;
        match pdfium.load_pdf_from_file(path, None) {
            Ok(doc) => {
                let total = u32::try_from(doc.pages().len()).unwrap_or(0);
                if total == 0 {
                    return Err(PipelineError::EmptyDocument(
                        "PDF document contains 0 pages".to_string(),
                    ));
                }
                let limit = max_pages.map(|m| m.min(total)).unwrap_or(total);
                for idx in 0..limit {
                    if cancel.is_cancelled() {
                        return Err(PipelineError::Cancelled);
                    }
                    let page_num = idx + 1;
                    let page_res = (|| -> Result<RgbImage, String> {
                        let rendered =
                            render_pdf_page_rgb(&doc, idx, scale, Some(max_image_dimension))
                                .map_err(|e| e.to_string())?;
                        downscale_if_needed(rendered, max_image_dimension)
                            .map_err(|e| e.to_string())
                    })();

                    let extracted = match page_res {
                        Ok(rgb) => ExtractedPage {
                            page_num,
                            total_pages: total,
                            width: rgb.width(),
                            height: rgb.height(),
                            error: None,
                            rgb_image: Some(rgb),
                        },
                        Err(err_msg) => ExtractedPage {
                            page_num,
                            total_pages: total,
                            width: 0,
                            height: 0,
                            error: Some(err_msg),
                            rgb_image: None,
                        },
                    };
                    if !on_page(extracted) {
                        return Ok(());
                    }
                }
                return Ok(());
            }
            Err(err) => {
                let mapped = map_pdf_load_error(err);
                if !matches!(mapped, PipelineError::CorruptDocument(_)) {
                    return Err(mapped);
                }
                return stream_image_frames(
                    path,
                    max_image_dimension,
                    max_pages,
                    cancel,
                    &mut on_page,
                )
                .map_err(|e| match e {
                    PipelineError::Cancelled => PipelineError::Cancelled,
                    _ => mapped,
                });
            }
        }
    }

    stream_image_frames(path, max_image_dimension, max_pages, cancel, &mut on_page)
}

fn stream_image_frames<F>(
    path: &Path,
    max_image_dimension: u32,
    max_pages: Option<u32>,
    cancel: &CancellationToken,
    on_page: &mut F,
) -> Result<(), PipelineError>
where
    F: FnMut(ExtractedPage) -> bool,
{
    if cancel.is_cancelled() {
        return Err(PipelineError::Cancelled);
    }
    let frames = decode_image_frames(path)?;
    let total = frames.len() as u32;
    let limit = max_pages.map(|m| m.min(total)).unwrap_or(total);
    for (idx, frame) in frames.into_iter().take(limit as usize).enumerate() {
        if cancel.is_cancelled() {
            return Err(PipelineError::Cancelled);
        }
        let scaled = downscale_if_needed(frame, max_image_dimension)?;
        let extracted = ExtractedPage {
            page_num: (idx + 1) as u32,
            total_pages: total,
            width: scaled.width(),
            height: scaled.height(),
            error: None,
            rgb_image: Some(scaled),
        };
        if !on_page(extracted) {
            return Ok(());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;
    use tempfile::tempdir;

    fn build_minimal_single_page_pdf() -> Vec<u8> {
        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.4\n");
        let o1 = pdf.len();
        pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
        let o2 = pdf.len();
        pdf.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");
        let o3 = pdf.len();
        pdf.extend_from_slice(
            b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>\nendobj\n",
        );
        let xref = pdf.len();
        pdf.extend_from_slice(b"xref\n0 4\n0000000000 65535 f \n");
        pdf.extend_from_slice(format!("{o1:010} 00000 n \n").as_bytes());
        pdf.extend_from_slice(format!("{o2:010} 00000 n \n").as_bytes());
        pdf.extend_from_slice(format!("{o3:010} 00000 n \n").as_bytes());
        pdf.extend_from_slice(
            format!("trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
        );
        pdf
    }

    #[test]
    fn preflight_rejects_missing_and_empty_files() {
        let dir = tempdir().unwrap();
        let missing = dir.path().join("nope.png");
        assert!(matches!(
            check_preflight(&missing),
            Err(PipelineError::Preflight(_))
        ));

        let empty = dir.path().join("empty.png");
        fs::write(&empty, b"").unwrap();
        assert!(matches!(
            check_preflight(&empty),
            Err(PipelineError::Preflight(_))
        ));
    }

    #[test]
    fn pixel_budget_rejects_decompression_bomb_dimensions() {
        let err = check_pixel_budget(10_000, 10_000, "Test").unwrap_err();
        assert!(matches!(err, PipelineError::OversizedImage(_)));
    }

    #[test]
    fn ingests_png_and_mislabeled_png_as_pdf_fallback() {
        let dir = tempdir().unwrap();
        let png_path = dir.path().join("sample.png");
        let mut img = RgbImage::new(64, 32);
        for p in img.pixels_mut() {
            *p = Rgb([200, 210, 220]);
        }
        img.save(&png_path).unwrap();

        let cancel = CancellationToken::new();
        let mut pages = Vec::new();
        stream_document_pages(&png_path, 100, 2048, None, None, &cancel, |p| {
            pages.push(p);
            true
        })
        .unwrap();
        assert_eq!(pages.len(), 1);
        assert!(pages[0].is_success());
        assert_eq!(pages[0].width, 64);

        let fake_pdf = dir.path().join("mislabeled.pdf");
        fs::copy(&png_path, &fake_pdf).unwrap();
        let mut fallback_pages = Vec::new();
        stream_document_pages(&fake_pdf, 100, 2048, None, None, &cancel, |p| {
            fallback_pages.push(p);
            true
        })
        .unwrap();
        assert_eq!(fallback_pages.len(), 1);
        assert!(fallback_pages[0].is_success());
    }

    #[test]
    fn real_pdfium_dll_rasterizes_minimal_pdf() {
        let dir = tempdir().unwrap();
        let pdf_path = dir.path().join("minimal.pdf");
        fs::write(&pdf_path, build_minimal_single_page_pdf()).unwrap();

        let count = get_page_count(&pdf_path, None).expect("pdfium page count");
        assert_eq!(count, 1);

        let png = rasterize_page_png(&pdf_path, 0, 100, None).expect("pdfium rasterize");
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    }

    #[test]
    fn downscale_returns_err_instead_of_black_image() {
        let err = downscale_rgb_buffer(100, 100, vec![0u8; 3], 50);
        assert!(
            matches!(err, Err(PipelineError::CorruptDocument(_))),
            "expected CorruptDocument error, got {err:?}"
        );
    }

    fn build_minimal_tiff(pages: usize) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"II");
        buf.extend_from_slice(&42u16.to_le_bytes());
        buf.extend_from_slice(&8u32.to_le_bytes());

        // Each page: 2x2 RGB (12 bytes pixel data) + 6 bytes BitsPerSample + IFD (2 + 8*12 + 4 = 102 bytes) = 120 bytes
        for page_idx in 0..pages {
            let ifd_start = buf.len();
            let bps_offset = (ifd_start + 2 + 8 * 12 + 4) as u32;
            let pixel_offset = bps_offset + 6;
            let next_ifd = if page_idx + 1 < pages {
                pixel_offset + 12
            } else {
                0u32
            };

            buf.extend_from_slice(&8u16.to_le_bytes());
            let mut push_entry = |tag: u16, typ: u16, count: u32, val: u32| {
                buf.extend_from_slice(&tag.to_le_bytes());
                buf.extend_from_slice(&typ.to_le_bytes());
                buf.extend_from_slice(&count.to_le_bytes());
                buf.extend_from_slice(&val.to_le_bytes());
            };
            push_entry(256, 4, 1, 2); // ImageWidth = 2
            push_entry(257, 4, 1, 2); // ImageLength = 2
            push_entry(258, 3, 3, bps_offset); // BitsPerSample = [8, 8, 8]
            push_entry(259, 3, 1, 1); // Compression = None
            push_entry(262, 3, 1, 2); // PhotometricInterpretation = RGB
            push_entry(273, 4, 1, pixel_offset); // StripOffsets
            push_entry(277, 3, 1, 3); // SamplesPerPixel = 3
            push_entry(279, 4, 1, 12); // StripByteCounts = 12
            buf.extend_from_slice(&next_ifd.to_le_bytes());

            buf.extend_from_slice(&8u16.to_le_bytes());
            buf.extend_from_slice(&8u16.to_le_bytes());
            buf.extend_from_slice(&8u16.to_le_bytes());
            buf.extend_from_slice(&[200u8; 12]);
        }
        buf
    }

    #[test]
    fn multipage_tiff_fails_loud_instead_of_truncating() {
        let dir = tempdir().unwrap();
        let single_path = dir.path().join("single.tiff");
        fs::write(&single_path, build_minimal_tiff(1)).unwrap();
        let single = decode_image_frames(&single_path).expect("single-page TIFF should decode");
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].dimensions(), (2, 2));

        let multi_path = dir.path().join("multi.tiff");
        fs::write(&multi_path, build_minimal_tiff(2)).unwrap();
        let err = decode_image_frames(&multi_path).unwrap_err();
        assert!(
            matches!(err, PipelineError::UnsupportedFormat(_)),
            "expected UnsupportedFormat for multi-page TIFF, got {err:?}"
        );
    }

    fn crc32_ieee(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    fn build_png_header_only(width: u32, height: u32) -> Vec<u8> {
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        let mut chunk = Vec::with_capacity(17);
        chunk.extend_from_slice(b"IHDR");
        chunk.extend_from_slice(&width.to_be_bytes());
        chunk.extend_from_slice(&height.to_be_bytes());
        chunk.push(8);
        chunk.push(2);
        chunk.push(0);
        chunk.push(0);
        chunk.push(0);
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(&chunk);
        png.extend_from_slice(&crc32_ieee(&chunk).to_be_bytes());
        // Include an IDAT header with invalid zlib bytes so header-only readers stop before pixel decode
        let idat = [b'I', b'D', b'A', b'T', 0xFF, 0xFF, 0xFF, 0xFF];
        png.extend_from_slice(&4u32.to_be_bytes());
        png.extend_from_slice(&idat);
        png.extend_from_slice(&crc32_ieee(&idat).to_be_bytes());
        png
    }

    fn build_minimal_multipage_pdf(page_count: usize) -> Vec<u8> {
        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.4\n");
        let mut offsets = Vec::new();

        offsets.push(pdf.len());
        pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

        let kids: Vec<String> = (0..page_count).map(|i| format!("{} 0 R", i + 3)).collect();
        offsets.push(pdf.len());
        pdf.extend_from_slice(
            format!(
                "2 0 obj\n<< /Type /Pages /Kids [{}] /Count {} >>\nendobj\n",
                kids.join(" "),
                page_count
            )
            .as_bytes(),
        );

        for i in 0..page_count {
            offsets.push(pdf.len());
            pdf.extend_from_slice(
                format!(
                    "{} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>\nendobj\n",
                    i + 3
                )
                .as_bytes(),
            );
        }

        let xref = pdf.len();
        let size = offsets.len() + 1;
        pdf.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
        for off in offsets {
            pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n")
                .as_bytes(),
        );
        pdf
    }

    #[test]
    fn clamped_render_size_respects_max_dim_and_aspect_ratio() {
        // Portrait US Letter (612x792 pt) at 300 DPI -> 2550x3300 -> clamped to 2048
        let (w, h) = compute_clamped_render_size(612.0, 792.0, 300.0 / 72.0, Some(2048));
        assert_eq!(h, 2048);
        assert_eq!(w, 1583);

        // Landscape clamped by width
        let (lw, lh) = compute_clamped_render_size(800.0, 400.0, 4.0, Some(1000));
        assert_eq!((lw, lh), (1000, 500));

        // Within limit stays unclamped
        assert_eq!(
            compute_clamped_render_size(200.0, 100.0, 2.0, Some(2048)),
            (400, 200)
        );
        // None max_dim leaves dimensions unclamped
        assert_eq!(
            compute_clamped_render_size(612.0, 792.0, 300.0 / 72.0, None),
            (2550, 3300)
        );
    }

    #[tokio::test]
    async fn streaming_document_pages_yields_incrementally_and_honors_cancellation() {
        let dir = tempdir().unwrap();
        let pdf_path = dir.path().join("six_pages.pdf");
        fs::write(&pdf_path, build_minimal_multipage_pdf(6)).unwrap();

        let cancel = CancellationToken::new();
        let (mut rx, handle) =
            spawn_document_stream(pdf_path.clone(), 72, 1024, None, None, cancel.clone());

        let first = rx.recv().await.expect("first page").expect("page 1 ok");
        assert_eq!(first.page_num, 1);
        assert_eq!(first.total_pages, 6);
        assert!(first.is_success());

        // Cancel mid-stream: with channel(1), at most 1 popped + 1 buffered + 1 in-flight can proceed
        cancel.cancel();
        let mut saw_page_6 = false;
        while let Some(item) = rx.recv().await {
            match item {
                Ok(p) if p.page_num == 6 => saw_page_6 = true,
                Ok(_) => {}
                Err(PipelineError::Cancelled) => break,
                Err(other) => panic!("unexpected stream error: {other:?}"),
            }
        }
        drop(rx);
        handle.await.expect("producer task should not panic");
        assert!(!saw_page_6, "cancelled stream should abort before page 6");
    }

    #[test]
    fn get_page_count_uses_header_only_and_rejects_oversized_png() {
        let dir = tempdir().unwrap();

        let small_valid = dir.path().join("small.png");
        RgbImage::from_pixel(32, 16, Rgb([100, 150, 200]))
            .save(&small_valid)
            .unwrap();
        assert_eq!(get_page_count(&small_valid, None).unwrap(), 1);

        // Valid IHDR with no IDAT pixel data: header-only reader succeeds without full decode
        let header_only = dir.path().join("header_only.png");
        fs::write(&header_only, build_png_header_only(64, 32)).unwrap();
        assert_eq!(
            get_page_count(&header_only, None).expect("header-only PNG should report 1 page"),
            1
        );

        // Oversized IHDR (10_000 x 10_000 = 100M px > MAX_RASTER_PIXELS) must fail with OversizedImage
        let bomb = dir.path().join("bomb.png");
        fs::write(&bomb, build_png_header_only(10_000, 10_000)).unwrap();
        let err = get_page_count(&bomb, None).unwrap_err();
        assert!(
            matches!(err, PipelineError::OversizedImage(_)),
            "expected OversizedImage, got {err:?}"
        );
    }

    #[test]
    fn rasterize_page_png_downscales_oversized_non_pdf_image_by_dpi() {
        let dir = tempdir().unwrap();
        let big_png = dir.path().join("big.png");
        RgbImage::from_pixel(1600, 800, Rgb([180, 190, 200]))
            .save(&big_png)
            .unwrap();

        let png_bytes = rasterize_page_png(&big_png, 0, 72, None).expect("rasterize at 72 dpi");
        let decoded = image::load_from_memory(&png_bytes).expect("valid PNG bytes");
        assert!(
            decoded.width().max(decoded.height()) <= 792,
            "expected longest edge <= 792 at 72 DPI, got {}x{}",
            decoded.width(),
            decoded.height()
        );
        assert_eq!(decoded.width(), 792);
        assert_eq!(decoded.height(), 396);
    }
}
