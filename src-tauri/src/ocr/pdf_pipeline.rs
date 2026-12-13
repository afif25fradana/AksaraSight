use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer, images::Image as FirImage};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbImage};
use pdfium_render::prelude::*;
use std::fs::{self, File};
use std::io::{BufReader, Cursor, Read};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use thiserror::Error;

use crate::constants::{DEFAULT_JPEG_QUALITY, MAX_RASTER_PIXELS, resolve_bundled_dll};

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
}

#[derive(Debug, Clone)]
pub struct ExtractedPage {
    pub page_num: u32,
    pub total_pages: u32,
    pub image_b64: Option<String>,
    pub width: u32,
    pub height: u32,
    pub error: Option<String>,
    pub rgb_image: Option<RgbImage>,
}

impl ExtractedPage {
    pub fn is_success(&self) -> bool {
        self.error.is_none() && self.image_b64.is_some()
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
        PipelineError::Preflight(format!("Cannot read metadata for '{}': {e}", path.display()))
    })?;
    if meta.len() == 0 {
        return Err(PipelineError::Preflight(format!(
            "File is empty (0 bytes): '{}'",
            path.display()
        )));
    }
    File::open(path).map_err(|e| {
        PipelineError::Preflight(format!("Permission denied: cannot read '{}': {e}", path.display()))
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
        let bindings = Pdfium::bind_to_library(&dll_path).map_err(|e| {
            format!("Failed to load pdfium.dll at '{}': {e}", dll_path.display())
        })?;
        Ok(Pdfium::new(bindings))
    });
    res.as_ref()
        .map_err(|e| PipelineError::PdfiumUnavailable(e.clone()))
}

pub fn downscale_if_needed(img: RgbImage, max_dim: u32) -> RgbImage {
    let (w, h) = img.dimensions();
    let longest = w.max(h);
    if longest <= max_dim || max_dim == 0 || w == 0 || h == 0 {
        return img;
    }
    let scale = f64::from(max_dim) / f64::from(longest);
    let new_w = ((f64::from(w) * scale) as u32).max(1);
    let new_h = ((f64::from(h) * scale) as u32).max(1);

    let Ok(src) = FirImage::from_vec_u8(w, h, img.into_raw(), PixelType::U8x3) else {
        return RgbImage::new(new_w, new_h);
    };
    let mut dst = FirImage::new(new_w, new_h, PixelType::U8x3);
    let mut resizer = Resizer::new();
    let opts = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3));
    if resizer.resize(&src, &mut dst, &opts).is_ok()
        && let Some(out) = RgbImage::from_raw(new_w, new_h, dst.into_vec())
    {
        return out;
    }
    RgbImage::new(new_w, new_h)
}

pub fn rgb_to_jpeg_data_url(img: &RgbImage, quality: u8) -> Result<String, PipelineError> {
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
    Ok(format!(
        "data:image/jpeg;base64,{}",
        B64.encode(buf.into_inner())
    ))
}

pub fn rgb_to_png_bytes(img: &RgbImage) -> Result<Vec<u8>, PipelineError> {
    let mut buf = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(img.clone())
        .write_to(&mut buf, ImageFormat::Png)
        .map_err(|e| PipelineError::CorruptDocument(format!("PNG encode failed: {e}")))?;
    Ok(buf.into_inner())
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

fn decode_image_frames(path: &Path) -> Result<Vec<RgbImage>, PipelineError> {
    let reader = ImageReader::open(path)
        .map_err(|e| PipelineError::CorruptDocument(format!("Failed to open image: {e}")))?
        .with_guessed_format()
        .map_err(|e| PipelineError::CorruptDocument(format!("Failed to probe image format: {e}")))?;

    let format = reader.format().ok_or_else(|| {
        PipelineError::UnsupportedFormat(format!(
            "Unsupported file format for '{}': neither a recognized image nor a PDF",
            path.display()
        ))
    })?;

    if format == ImageFormat::Tiff {
        let file = File::open(path)
            .map_err(|e| PipelineError::CorruptDocument(format!("Failed to open TIFF: {e}")))?;
        let decoder = image::codecs::tiff::TiffDecoder::new(BufReader::new(file))
            .map_err(|e| PipelineError::CorruptDocument(format!("Corrupt TIFF header: {e}")))?;
        let (w, h) = decoder.dimensions();
        check_pixel_budget(w, h, "TIFF frame")?;
        let dyn_img = DynamicImage::from_decoder(decoder)
            .map_err(|e| PipelineError::CorruptDocument(format!("Corrupt TIFF frame: {e}")))?;
        return Ok(vec![dyn_img.to_rgb8()]);
    }

    let (w, h) = reader.into_dimensions().map_err(|e| {
        PipelineError::CorruptDocument(format!("Corrupt image dimensions: {e}"))
    })?;
    check_pixel_budget(w, h, "Image")?;

    let decoded = ImageReader::open(path)
        .map_err(|e| PipelineError::CorruptDocument(format!("Failed to reopen image: {e}")))?
        .with_guessed_format()
        .map_err(|e| PipelineError::CorruptDocument(format!("Failed to probe format: {e}")))?
        .decode()
        .map_err(|e| PipelineError::CorruptDocument(format!("Corrupt or truncated image: {e}")))?;

    Ok(vec![decoded.to_rgb8()])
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
                    && let Ok(frames) = decode_image_frames(path)
                {
                    return Ok(frames.len() as u32);
                }
                Err(mapped)
            }
        }
    } else {
        let frames = decode_image_frames(path)?;
        if frames.is_empty() {
            return Err(PipelineError::EmptyDocument(
                "Document contains 0 pages".to_string(),
            ));
        }
        Ok(frames.len() as u32)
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

    if is_pdf(path) {
        let pdfium = bind_pdfium(pdfium_dll)?;
        match pdfium.load_pdf_from_file(path, None) {
            Ok(doc) => {
                let total = doc.pages().len();
                if total <= 0 {
                    return Err(PipelineError::EmptyDocument(format!(
                        "PDF contains 0 pages: {}",
                        path.display()
                    )));
                }
                let clamped = (page_idx as i32).min(total - 1);
                let page = doc.pages().get(clamped as PdfPageIndex).map_err(|e| {
                    PipelineError::CorruptDocument(format!("Failed to access page {clamped}: {e}"))
                })?;
                let pw = (page.width().value * scale).round().max(1.0) as u32;
                let ph = (page.height().value * scale).round().max(1.0) as u32;
                check_pixel_budget(pw, ph, &format!("Page {}", clamped + 1))?;

                let cfg = PdfRenderConfig::new()
                    .set_target_width(pw as i32)
                    .set_maximum_height(ph as i32);
                let bitmap = page.render_with_config(&cfg).map_err(|e| {
                    PipelineError::CorruptDocument(format!("Failed to render PDF page: {e}"))
                })?;
                let dyn_img = bitmap.as_image().map_err(|e| {
                    PipelineError::CorruptDocument(format!("Failed to convert bitmap: {e}"))
                })?;
                return rgb_to_png_bytes(&dyn_img.to_rgb8());
            }
            Err(err) => {
                let mapped = map_pdf_load_error(err);
                if matches!(mapped, PipelineError::CorruptDocument(_))
                    && let Ok(frames) = decode_image_frames(path)
                    && let Some(frame) = frames.get(page_idx as usize).or_else(|| frames.first())
                {
                    return rgb_to_png_bytes(frame);
                }
                return Err(mapped);
            }
        }
    }

    let frames = decode_image_frames(path)?;
    let frame = frames
        .get(page_idx as usize)
        .or_else(|| frames.first())
        .ok_or_else(|| PipelineError::EmptyDocument("Image contains 0 frames".into()))?;
    rgb_to_png_bytes(frame)
}

pub fn ingest_document(
    path: &Path,
    dpi: u16,
    max_image_dimension: u32,
    include_rgb: bool,
    max_pages: Option<u32>,
    pdfium_dll: Option<&Path>,
) -> Result<Vec<ExtractedPage>, PipelineError> {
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
                let mut pages = Vec::with_capacity(limit as usize);
                for idx in 0..limit {
                    let page_num = idx + 1;
                    let page_res = (|| -> Result<(RgbImage, String), String> {
                        let page = doc
                            .pages()
                            .get(idx as PdfPageIndex)
                            .map_err(|e| format!("Failed to open page {page_num}: {e}"))?;
                        let pw = (page.width().value * scale).round().max(1.0) as u32;
                        let ph = (page.height().value * scale).round().max(1.0) as u32;
                        check_pixel_budget(pw, ph, &format!("Page {page_num}"))
                            .map_err(|e| e.to_string())?;
                        let cfg = PdfRenderConfig::new()
                            .set_target_width(pw as i32)
                            .set_maximum_height(ph as i32);
                        let bitmap = page
                            .render_with_config(&cfg)
                            .map_err(|e| format!("Failed to rasterize page {page_num}: {e}"))?;
                        let dyn_img = bitmap
                            .as_image()
                            .map_err(|e| format!("Failed to convert bitmap: {e}"))?;
                        let rgb = downscale_if_needed(dyn_img.to_rgb8(), max_image_dimension);
                        let b64 = rgb_to_jpeg_data_url(&rgb, DEFAULT_JPEG_QUALITY)
                            .map_err(|e| e.to_string())?;
                        Ok((rgb, b64))
                    })();

                    match page_res {
                        Ok((rgb, b64)) => pages.push(ExtractedPage {
                            page_num,
                            total_pages: total,
                            image_b64: Some(b64),
                            width: rgb.width(),
                            height: rgb.height(),
                            error: None,
                            rgb_image: if include_rgb { Some(rgb) } else { None },
                        }),
                        Err(err_msg) => pages.push(ExtractedPage {
                            page_num,
                            total_pages: total,
                            image_b64: None,
                            width: 0,
                            height: 0,
                            error: Some(err_msg),
                            rgb_image: None,
                        }),
                    }
                }
                return Ok(pages);
            }
            Err(err) => {
                let mapped = map_pdf_load_error(err);
                if !matches!(mapped, PipelineError::CorruptDocument(_)) {
                    return Err(mapped);
                }
                // Fallback for mislabeled image renamed to .pdf
                return ingest_image_frames(path, max_image_dimension, include_rgb, max_pages)
                    .map_err(|_| mapped);
            }
        }
    }

    ingest_image_frames(path, max_image_dimension, include_rgb, max_pages)
}

fn ingest_image_frames(
    path: &Path,
    max_image_dimension: u32,
    include_rgb: bool,
    max_pages: Option<u32>,
) -> Result<Vec<ExtractedPage>, PipelineError> {
    let frames = decode_image_frames(path)?;
    let total = frames.len() as u32;
    let limit = max_pages.map(|m| m.min(total)).unwrap_or(total);
    let mut pages = Vec::with_capacity(limit as usize);
    for (idx, frame) in frames.into_iter().take(limit as usize).enumerate() {
        let scaled = downscale_if_needed(frame, max_image_dimension);
        let b64 = rgb_to_jpeg_data_url(&scaled, DEFAULT_JPEG_QUALITY)?;
        pages.push(ExtractedPage {
            page_num: (idx + 1) as u32,
            total_pages: total,
            image_b64: Some(b64),
            width: scaled.width(),
            height: scaled.height(),
            error: None,
            rgb_image: if include_rgb { Some(scaled) } else { None },
        });
    }
    Ok(pages)
}

#[allow(dead_code)]
fn _nonzero_u32(v: u32) -> Option<NonZeroU32> {
    NonZeroU32::new(v)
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

        let pages = ingest_document(&png_path, 100, 2048, true, None, None).unwrap();
        assert_eq!(pages.len(), 1);
        assert!(pages[0].is_success());
        assert_eq!(pages[0].width, 64);

        // Copy same PNG bytes to .pdf to verify mislabeled fallback
        let fake_pdf = dir.path().join("mislabeled.pdf");
        fs::copy(&png_path, &fake_pdf).unwrap();
        let fallback_pages = ingest_document(&fake_pdf, 100, 2048, false, None, None).unwrap();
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
}
