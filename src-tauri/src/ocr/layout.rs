use fast_image_resize::{
    FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer,
    images::{Image as FirImage, ImageRef as FirImageRef},
};
use image::RgbImage;
use ndarray::{Array2, Array4};
use ort::session::Session;
use ort::value::TensorRef;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use thiserror::Error;

use crate::constants::resolve_bundled_dll;
use crate::settings::PromptMode;

pub const MAX_REGIONS_PER_PAGE: usize = 40;
const INPUT_SIZE: u32 = 800;
const MIN_BOX_EDGE_PX: i32 = 6;
const NMS_IOU_SAME: f64 = 0.6;
const NMS_IOU_DIFF: f64 = 0.98;

/// Exact 25-class label map from PP-DocLayoutV3 inference.yml (indices 0..24).
pub const LAYOUT_LABELS: [&str; 25] = [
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
];

#[derive(Debug, Error)]
pub enum LayoutError {
    #[error("ONNX Runtime unavailable: {0}")]
    Unavailable(String),
    #[error("Layout model '{0}' is missing or corrupt: {1}")]
    CorruptModel(PathBuf, String),
    #[error("Invalid crop bbox {0:?} for image size {1}x{2}")]
    InvalidCrop([i32; 4], u32, u32),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayoutBox {
    pub index: usize,
    pub label: String,
    pub category: String,
    pub bbox: [i32; 4],
    pub confidence: f32,
    pub reading_order: i32,
    pub prompt: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RegionStatus {
    Success,
    Partial,
    Failed,
}

#[derive(Debug, Clone)]
pub struct RegionResult {
    pub box_info: LayoutBox,
    pub markdown: String,
    pub latency: f64,
    pub status: RegionStatus,
    pub truncated: bool,
    pub error: Option<String>,
}

pub fn prompt_for_label(label: &str) -> &'static str {
    match label {
        "table" => "Table Recognition:",
        "display_formula" | "inline_formula" => "Formula Recognition:",
        "chart" => "Chart Recognition:",
        "seal" => "Seal Recognition:",
        _ => "OCR:",
    }
}

pub fn category_for_label(label: &str) -> &'static str {
    match label {
        "table" => "table",
        "display_formula" | "inline_formula" => "formula",
        "chart" | "seal" | "image" => match label {
            "chart" => "chart",
            "seal" => "seal",
            _ => "image",
        },
        _ => "text",
    }
}

fn is_protected_overlap(label: &str) -> bool {
    matches!(label, "table" | "image" | "seal" | "chart")
}

fn box_area(b: [i32; 4]) -> i64 {
    i64::from((b[2] - b[0]).max(0)) * i64::from((b[3] - b[1]).max(0))
}

fn intersection_area(a: [i32; 4], b: [i32; 4]) -> i64 {
    let ix1 = a[0].max(b[0]);
    let iy1 = a[1].max(b[1]);
    let ix2 = a[2].min(b[2]);
    let iy2 = a[3].min(b[3]);
    if ix2 <= ix1 || iy2 <= iy1 {
        0
    } else {
        i64::from(ix2 - ix1) * i64::from(iy2 - iy1)
    }
}

fn compute_iou(a: [i32; 4], b: [i32; 4]) -> f64 {
    let inter = intersection_area(a, b);
    if inter <= 0 {
        return 0.0;
    }
    let union = box_area(a) + box_area(b) - inter;
    if union > 0 {
        inter as f64 / union as f64
    } else {
        0.0
    }
}

pub fn crop_region(img: &RgbImage, bbox: [i32; 4], pad_px: i32) -> Result<RgbImage, LayoutError> {
    let w = img.width() as i32;
    let h = img.height() as i32;
    let [x1, y1, x2, y2] = bbox;
    if x2 <= x1 || y2 <= y1 {
        return Err(LayoutError::InvalidCrop(bbox, img.width(), img.height()));
    }
    let pad = pad_px.max(0);
    let cx1 = (x1 - pad).clamp(0, w);
    let cy1 = (y1 - pad).clamp(0, h);
    let cx2 = (x2 + pad).clamp(0, w);
    let cy2 = (y2 + pad).clamp(0, h);
    if cx2 <= cx1 || cy2 <= cy1 {
        return Err(LayoutError::InvalidCrop(bbox, img.width(), img.height()));
    }
    Ok(image::imageops::crop_imm(
        img,
        cx1 as u32,
        cy1 as u32,
        (cx2 - cx1) as u32,
        (cy2 - cy1) as u32,
    )
    .to_image())
}

pub fn is_blank_page(img: &RgbImage, std_threshold: f64) -> bool {
    let total = (img.width() as usize) * (img.height() as usize);
    if total == 0 {
        return true;
    }
    let mut sum = 0.0_f64;
    let mut sum_sq = 0.0_f64;
    for p in img.pixels() {
        // Standard ITU-R BT.601 luma matching Pillow's convert("L")
        let luma = 0.299 * f64::from(p[0]) + 0.587 * f64::from(p[1]) + 0.114 * f64::from(p[2]);
        sum += luma;
        sum_sq += luma * luma;
    }
    let n = total as f64;
    let mean = sum / n;
    let var = (sum_sq / n - mean * mean).max(0.0);
    var.sqrt() < std_threshold
}

pub fn select_regions_for_mode(boxes: &[LayoutBox], mode: PromptMode) -> Vec<LayoutBox> {
    match mode {
        PromptMode::Table => boxes
            .iter()
            .filter(|b| b.label == "table")
            .cloned()
            .collect(),
        PromptMode::Formula => boxes
            .iter()
            .filter(|b| matches!(b.label.as_str(), "display_formula" | "inline_formula"))
            .cloned()
            .collect(),
        PromptMode::Text => boxes
            .iter()
            .filter(|b| b.label != "image")
            .cloned()
            .collect(),
    }
}

fn format_heading_region(label: &str, trimmed: &str) -> String {
    let is_block = trimmed
        .as_bytes()
        .get(..6)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"<table"))
        || trimmed.starts_with("$$")
        || trimmed.starts_with(r"\[")
        || trimmed.starts_with("```")
        || trimmed.starts_with('>')
        || trimmed.contains("\n\n")
        || trimmed.contains("\r\n\r\n");
    if is_block {
        return trimmed.to_string();
    }

    let collapsed = trimmed
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");

    let hashes = collapsed.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) {
        let rest = &collapsed[hashes..];
        if let Some(&next) = rest.as_bytes().first() {
            if next.is_ascii_whitespace() {
                return collapsed;
            }
            return format!("{} {}", &collapsed[..hashes], rest);
        }
    }

    let prefix = if label == "doc_title" { "# " } else { "## " };
    format!("{prefix}{collapsed}")
}

pub fn stitch_regions(regions: &[RegionResult]) -> String {
    let mut parts = Vec::new();
    for r in regions {
        let trimmed = r.markdown.trim();
        if r.status == RegionStatus::Failed {
            if !trimmed.is_empty() {
                parts.push(trimmed.to_string());
            } else if let Some(ref err) = r.error {
                parts.push(format!(
                    "[Region {} ({}) failed: {}]",
                    r.box_info.index + 1,
                    r.box_info.label,
                    err
                ));
            }
        } else if !trimmed.is_empty() {
            let text = match r.box_info.label.as_str() {
                "doc_title" | "paragraph_title" => {
                    format_heading_region(&r.box_info.label, trimmed)
                }
                _ => trimmed.to_string(),
            };
            parts.push(text);
        }
    }
    parts.join("\n\n")
}

pub type PreprocessedTensors = (Array4<f32>, Array2<f32>, Array2<f32>);

/// Preprocesses an RGB image into PP-DocLayoutV3 `(image [1,3,800,800], im_shape [1,2], scale_factor [1,2])`.
pub fn preprocess_image(img: &RgbImage) -> Result<PreprocessedTensors, LayoutError> {
    let (orig_w, orig_h) = img.dimensions();
    if orig_w == 0 || orig_h == 0 {
        return Err(LayoutError::Unavailable("Zero-sized image".into()));
    }

    let src = FirImageRef::new(orig_w, orig_h, img.as_raw(), PixelType::U8x3)
        .map_err(|e| LayoutError::Unavailable(format!("Resize input error: {e}")))?;
    let mut dst = FirImage::new(INPUT_SIZE, INPUT_SIZE, PixelType::U8x3);
    let mut resizer = Resizer::new();
    let opts = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::CatmullRom));
    resizer
        .resize(&src, &mut dst, &opts)
        .map_err(|e| LayoutError::Unavailable(format!("Bicubic resize failed: {e}")))?;

    let raw = dst.into_vec();
    let plane_len = (INPUT_SIZE as usize) * (INPUT_SIZE as usize);
    let mut nchw = vec![0.0_f32; 3 * plane_len];
    for (idx, chunk) in raw.as_chunks::<3>().0.iter().enumerate() {
        nchw[idx] = f32::from(chunk[0]) / 255.0;
        nchw[plane_len + idx] = f32::from(chunk[1]) / 255.0;
        nchw[2 * plane_len + idx] = f32::from(chunk[2]) / 255.0;
    }

    let image_tensor =
        Array4::from_shape_vec((1, 3, INPUT_SIZE as usize, INPUT_SIZE as usize), nchw)
            .map_err(|e| LayoutError::Unavailable(format!("Tensor shape error: {e}")))?;
    let im_shape = Array2::from_shape_vec((1, 2), vec![INPUT_SIZE as f32, INPUT_SIZE as f32])
        .map_err(|e| LayoutError::Unavailable(e.to_string()))?;
    let scale_factor = Array2::from_shape_vec(
        (1, 2),
        vec![
            INPUT_SIZE as f32 / orig_h as f32,
            INPUT_SIZE as f32 / orig_w as f32,
        ],
    )
    .map_err(|e| LayoutError::Unavailable(e.to_string()))?;

    Ok((image_tensor, im_shape, scale_factor))
}

#[derive(Clone)]
struct Candidate<'a> {
    label: &'a str,
    score: f32,
    bbox: [i32; 4],
    order_val: f32,
    orig_idx: usize,
}

/// Applies threshold filtering, pre-sliver clamping, class-aware NMS, full-page image suppression,
/// overlap suppression, and column-6 reading-order sorting.
pub fn postprocess_raw_boxes(
    raw_boxes: &[[f32; 7]],
    orig_w: u32,
    orig_h: u32,
    score_threshold: f32,
) -> Vec<LayoutBox> {
    let ow = orig_w as i32;
    let oh = orig_h as i32;
    let mut candidates: Vec<Candidate<'static>> = Vec::new();

    for (idx, row) in raw_boxes.iter().enumerate() {
        let score = row[1];
        if !row[0..6].iter().all(|v| v.is_finite())
            || score.partial_cmp(&score_threshold) != Some(std::cmp::Ordering::Greater)
        {
            continue;
        }
        let cls_id = row[0].round() as isize;
        if cls_id < 0 || (cls_id as usize) >= LAYOUT_LABELS.len() {
            continue;
        }
        let x1 = (row[2].round() as i32).clamp(0, ow);
        let y1 = (row[3].round() as i32).clamp(0, oh);
        let x2 = (row[4].round() as i32).clamp(0, ow);
        let y2 = (row[5].round() as i32).clamp(0, oh);
        if (x2 - x1) < MIN_BOX_EDGE_PX || (y2 - y1) < MIN_BOX_EDGE_PX {
            continue;
        }
        let order_val = if row[6].is_finite() {
            row[6]
        } else {
            idx as f32
        };
        candidates.push(Candidate {
            label: LAYOUT_LABELS[cls_id as usize],
            score,
            bbox: [x1, y1, x2, y2],
            order_val,
            orig_idx: idx,
        });
    }

    if candidates.is_empty() {
        return Vec::new();
    }

    // Class-aware NMS descending by score
    candidates.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut kept: Vec<Candidate<'static>> = Vec::with_capacity(candidates.len());
    for cand in candidates {
        let suppressed = kept.iter().any(|prev| {
            let thresh = if cand.label == prev.label {
                NMS_IOU_SAME
            } else {
                NMS_IOU_DIFF
            };
            compute_iou(cand.bbox, prev.bbox) > thresh
        });
        if !suppressed {
            kept.push(cand);
        }
    }

    // Suppress full-page 'image' wrapper boxes when other regions exist
    if kept.len() > 1 {
        let img_area = f64::from(orig_w) * f64::from(orig_h);
        let full_ratio = if orig_w > orig_h { 0.82 } else { 0.93 };
        let filtered: Vec<Candidate<'static>> = kept
            .iter()
            .filter(|c| !(c.label == "image" && (box_area(c.bbox) as f64) > full_ratio * img_area))
            .cloned()
            .collect();
        if !filtered.is_empty() {
            kept = filtered;
        }
    }

    // Overlap suppression (prefer larger area; protect table/image/seal/chart)
    if kept.len() > 1 {
        let mut drop_indices: HashSet<usize> = HashSet::new();
        for i in 0..kept.len() {
            if drop_indices.contains(&i) {
                continue;
            }
            for j in (i + 1)..kept.len() {
                if drop_indices.contains(&j) {
                    continue;
                }
                let inter = intersection_area(kept[i].bbox, kept[j].bbox);
                if inter <= 0 {
                    continue;
                }
                let area_i = box_area(kept[i].bbox);
                let area_j = box_area(kept[j].bbox);
                let (small_idx, small_item, small_area, large_item) =
                    if area_i < area_j || (area_i == area_j && kept[i].score < kept[j].score) {
                        (i, &kept[i], area_i, &kept[j])
                    } else {
                        (j, &kept[j], area_j, &kept[i])
                    };
                let ratio = inter as f64 / small_area as f64;
                if (small_item.label == "inline_formula" && ratio > 0.5)
                    || (!is_protected_overlap(small_item.label)
                        && !matches!(large_item.label, "image" | "seal" | "chart")
                        && ratio > 0.7)
                {
                    drop_indices.insert(small_idx);
                }
                if drop_indices.contains(&i) {
                    break;
                }
            }
        }
        kept = kept
            .into_iter()
            .enumerate()
            .filter_map(|(idx, c)| (!drop_indices.contains(&idx)).then_some(c))
            .collect();
    }

    // Sort ascending by ONNX col 6 reading order
    kept.sort_by(|a, b| {
        a.order_val
            .total_cmp(&b.order_val)
            .then_with(|| a.orig_idx.cmp(&b.orig_idx))
    });

    kept.into_iter()
        .enumerate()
        .map(|(i, c)| LayoutBox {
            index: i,
            label: c.label.to_string(),
            category: category_for_label(c.label).to_string(),
            bbox: c.bbox,
            confidence: c.score,
            reading_order: c.order_val.round() as i32,
            prompt: prompt_for_label(c.label).to_string(),
        })
        .collect()
}

static ORT_ENV_INIT: OnceLock<Result<ort::environment::Environment, String>> = OnceLock::new();

pub fn ensure_ort_environment(
    dll_override: Option<&Path>,
) -> Result<&'static ort::environment::Environment, LayoutError> {
    let res = ORT_ENV_INIT.get_or_init(|| {
        let dll_path = dll_override
            .map(Path::to_path_buf)
            .or_else(|| resolve_bundled_dll("onnxruntime.dll"))
            .ok_or_else(|| "Bundled onnxruntime.dll not found".to_string())?;
        let builder = ort::init_from(&dll_path).map_err(|e| e.to_string())?;
        builder.build().map_err(|e| e.to_string())
    });
    res.as_ref()
        .map_err(|e| LayoutError::Unavailable(e.clone()))
}

pub trait LayoutBackend: Send + Sync {
    fn detect(&self, img: &RgbImage) -> Result<Vec<LayoutBox>, LayoutError>;
}

pub struct LayoutDetector {
    model_path: PathBuf,
    score_threshold: f32,
    session: Mutex<Option<Session>>,
}

impl LayoutDetector {
    pub fn new(model_path: PathBuf, score_threshold: f32) -> Self {
        Self {
            model_path,
            score_threshold,
            session: Mutex::new(None),
        }
    }

    fn ensure_session_locked<'a>(
        &self,
        guard: &'a mut Option<Session>,
    ) -> Result<&'a mut Session, LayoutError> {
        if guard.is_none() {
            let env = ensure_ort_environment(None)?;
            if !self.model_path.is_file() {
                return Err(LayoutError::CorruptModel(
                    self.model_path.clone(),
                    "Layout model file not found".to_string(),
                ));
            }
            let intra = std::thread::available_parallelism()
                .map(|n| n.get().min(4))
                .unwrap_or(1);
            let session = Session::builder(env)
                .map_err(|e| LayoutError::Unavailable(e.to_string()))?
                .with_intra_threads(intra)
                .map_err(|e| LayoutError::Unavailable(e.to_string()))?
                .with_inter_threads(1)
                .map_err(|e| LayoutError::Unavailable(e.to_string()))?
                .commit_from_file(&self.model_path)
                .map_err(|e| LayoutError::CorruptModel(self.model_path.clone(), e.to_string()))?;
            *guard = Some(session);
        }
        guard
            .as_mut()
            .ok_or_else(|| LayoutError::Unavailable("Session uninitialized".into()))
    }

    pub fn ensure_session(&self) -> Result<(), LayoutError> {
        let mut guard = self
            .session
            .lock()
            .map_err(|_| LayoutError::Unavailable("Layout session lock poisoned".into()))?;
        self.ensure_session_locked(&mut guard)?;
        Ok(())
    }
}

fn extract_raw_box_rows(
    raw_arr: Option<ndarray::ArrayViewD<'_, f32>>,
    n_valid_override: Option<usize>,
    model_path: &Path,
) -> Result<Vec<[f32; 7]>, LayoutError> {
    let raw_arr = raw_arr.ok_or_else(|| {
        LayoutError::CorruptModel(
            model_path.to_path_buf(),
            "Layout model output missing 'fetch_name_0'".to_string(),
        )
    })?;
    if raw_arr.ndim() != 2 {
        return Err(LayoutError::CorruptModel(
            model_path.to_path_buf(),
            format!(
                "Expected 2D layout output tensor, got {}D shape {:?}",
                raw_arr.ndim(),
                raw_arr.shape()
            ),
        ));
    }
    let n_valid = n_valid_override.unwrap_or_else(|| raw_arr.shape()[0]);
    if n_valid == 0 || raw_arr.shape()[1] < 6 {
        return Ok(Vec::new());
    }
    let cols = raw_arr.shape()[1];
    let take_rows = n_valid.min(raw_arr.shape()[0]);
    let mut raw_rows = Vec::with_capacity(take_rows);
    for r in 0..take_rows {
        let order = if cols > 6 { raw_arr[[r, 6]] } else { r as f32 };
        raw_rows.push([
            raw_arr[[r, 0]],
            raw_arr[[r, 1]],
            raw_arr[[r, 2]],
            raw_arr[[r, 3]],
            raw_arr[[r, 4]],
            raw_arr[[r, 5]],
            order,
        ]);
    }
    Ok(raw_rows)
}

impl LayoutBackend for LayoutDetector {
    fn detect(&self, img: &RgbImage) -> Result<Vec<LayoutBox>, LayoutError> {
        let (orig_w, orig_h) = img.dimensions();
        if orig_w == 0 || orig_h == 0 {
            return Ok(Vec::new());
        }
        let (image_tensor, im_shape, scale_factor) = preprocess_image(img)?;

        // Single lock acquisition; drop ORT outputs and mutex guard before CPU postprocessing.
        let raw_rows = {
            let mut guard = self
                .session
                .lock()
                .map_err(|_| LayoutError::Unavailable("Layout session lock poisoned".into()))?;
            let session = self.ensure_session_locked(&mut guard)?;

            let im_shape_t = TensorRef::from_array_view(&im_shape)
                .map_err(|e| LayoutError::Unavailable(e.to_string()))?;
            let image_t = TensorRef::from_array_view(&image_tensor)
                .map_err(|e| LayoutError::Unavailable(e.to_string()))?;
            let scale_t = TensorRef::from_array_view(&scale_factor)
                .map_err(|e| LayoutError::Unavailable(e.to_string()))?;

            let outputs = session
                .run(ort::inputs![
                    "im_shape" => im_shape_t,
                    "image" => image_t,
                    "scale_factor" => scale_t,
                ])
                .map_err(|e| LayoutError::Unavailable(format!("Layout inference failed: {e}")))?;

            let raw_arr = match outputs.get("fetch_name_0") {
                Some(val) => Some(
                    val.try_extract_array::<f32>()
                        .map_err(|e| LayoutError::Unavailable(e.to_string()))?,
                ),
                None => None,
            };

            let n_valid_override = outputs
                .get("fetch_name_1")
                .and_then(|v| v.try_extract_array::<i32>().ok())
                .and_then(|a| a.iter().next().copied())
                .map(|first| first.max(0) as usize);

            extract_raw_box_rows(raw_arr, n_valid_override, &self.model_path)?
        };

        Ok(postprocess_raw_boxes(
            &raw_rows,
            orig_w,
            orig_h,
            self.score_threshold,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    #[test]
    fn layout_constants_and_prompts_contract() {
        assert_eq!(LAYOUT_LABELS.len(), 25);
        assert_eq!(LAYOUT_LABELS[0], "abstract");
        assert_eq!(LAYOUT_LABELS[21], "table");
        assert_eq!(LAYOUT_LABELS[24], "vision_footnote");
        assert_eq!(MAX_REGIONS_PER_PAGE, 40);
        assert_eq!(prompt_for_label("table"), "Table Recognition:");
        assert_eq!(prompt_for_label("display_formula"), "Formula Recognition:");
        assert_eq!(prompt_for_label("inline_formula"), "Formula Recognition:");
        assert_eq!(prompt_for_label("chart"), "Chart Recognition:");
        assert_eq!(prompt_for_label("seal"), "Seal Recognition:");
        assert_eq!(prompt_for_label("text"), "OCR:");
    }

    #[test]
    fn preprocessing_tensors_match_exact_shapes_and_normalization() {
        let mut img = RgbImage::new(1000, 700);
        for p in img.pixels_mut() {
            *p = Rgb([255, 128, 0]);
        }
        let (image_t, im_shape, scale_factor) = preprocess_image(&img).unwrap();
        assert_eq!(image_t.shape(), &[1, 3, 800, 800]);
        assert_eq!(im_shape.shape(), &[1, 2]);
        assert!((im_shape[[0, 0]] - 800.0).abs() < 1e-4);
        assert!((scale_factor[[0, 0]] - (800.0 / 700.0)).abs() < 1e-4);
        assert!((scale_factor[[0, 1]] - (800.0 / 1000.0)).abs() < 1e-4);
        assert!((image_t[[0, 0, 100, 100]] - 1.0).abs() < 1e-4);
        assert!((image_t[[0, 1, 100, 100]] - (128.0 / 255.0)).abs() < 1e-2);
        assert!(image_t[[0, 2, 100, 100]].abs() < 1e-4);

        // Non-uniform split image verifies zero-copy ImageRef preserves spatial layout
        let mut split = RgbImage::new(200, 100);
        for y in 0..100 {
            for x in 0..200 {
                let px = if x < 100 {
                    Rgb([255, 0, 0])
                } else {
                    Rgb([0, 0, 255])
                };
                split.put_pixel(x, y, px);
            }
        }
        let (split_t, _, _) = preprocess_image(&split).unwrap();
        assert!((split_t[[0, 0, 400, 100]] - 1.0).abs() < 1e-3);
        assert!(split_t[[0, 2, 400, 100]].abs() < 1e-3);
        assert!(split_t[[0, 0, 400, 700]].abs() < 1e-3);
        assert!((split_t[[0, 2, 400, 700]] - 1.0).abs() < 1e-3);
    }

    #[test]
    fn postprocess_clamps_before_sliver_check_and_sorts_by_reading_order() {
        let raw = [
            [22.0, 0.91, -10.0, 500.0, 300.0, 650.0, 0.0],
            [21.0, 0.88, 50.0, 50.0, 1200.0, 250.0, 3.0],
            [5.0, 0.75, 400.0, 300.0, 700.0, 400.0, 1.0],
            [17.0, 0.47, 50.0, 300.0, 350.0, 340.0, 2.0],
            [22.0, 0.29, 10.0, 10.0, 100.0, 100.0, 4.0], // <= 0.3 dropped
            [22.0, 0.95, 100.0, 100.0, 105.0, 200.0, 5.0], // 5px sliver dropped
            [22.0, 0.95, 10.0, 695.0, 300.0, 800.0, 6.0], // clamped height 5px dropped
            [16.0, 0.85, 800.0, 400.0, 806.0, 420.0, 7.0], // 6px kept
        ];
        let out = postprocess_raw_boxes(&raw, 1000, 700, 0.3);
        let labels: Vec<&str> = out.iter().map(|b| b.label.as_str()).collect();
        assert_eq!(
            labels,
            vec![
                "text",
                "display_formula",
                "paragraph_title",
                "table",
                "number"
            ]
        );
        assert_eq!(out[0].bbox, [0, 500, 300, 650]);
        assert_eq!(out[3].bbox, [50, 50, 1000, 250]);
    }

    #[test]
    fn nms_fullpage_image_and_overlap_suppression_match_legacy() {
        let raw = [
            [14.0, 0.90, 20.0, 20.0, 320.0, 220.0, 0.0],   // image
            [22.0, 0.80, 40.0, 40.0, 200.0, 120.0, 1.0],   // text inside image -> kept
            [20.0, 0.90, 360.0, 20.0, 660.0, 220.0, 2.0],  // seal
            [22.0, 0.80, 380.0, 40.0, 540.0, 120.0, 3.0],  // text inside seal -> kept
            [3.0, 0.90, 700.0, 20.0, 980.0, 220.0, 4.0],   // chart
            [22.0, 0.80, 720.0, 40.0, 880.0, 120.0, 5.0],  // text inside chart -> kept
            [21.0, 0.95, 20.0, 300.0, 500.0, 600.0, 6.0],  // table
            [22.0, 0.85, 40.0, 320.0, 300.0, 380.0, 7.0],  // text inside table -> dropped
            [22.0, 0.92, 550.0, 300.0, 950.0, 400.0, 8.0], // large text
            [22.0, 0.45, 560.0, 310.0, 720.0, 390.0, 9.0], // small text inside -> dropped
        ];
        let out = postprocess_raw_boxes(&raw, 1000, 1000, 0.3);
        let pairs: Vec<(&str, i32)> = out
            .iter()
            .map(|b| (b.label.as_str(), b.reading_order))
            .collect();
        assert_eq!(
            pairs,
            vec![
                ("image", 0),
                ("text", 1),
                ("seal", 2),
                ("text", 3),
                ("chart", 4),
                ("text", 5),
                ("table", 6),
                ("text", 8),
            ]
        );
    }

    #[test]
    fn crop_blank_select_and_stitch_work_correctly() {
        let mut img = RgbImage::from_pixel(200, 100, Rgb([255, 255, 255]));
        assert!(is_blank_page(&img, 2.0));
        for x in 50..100 {
            for y in 20..40 {
                img.put_pixel(x, y, Rgb([0, 0, 0]));
            }
        }
        assert!(!is_blank_page(&img, 2.0));

        let cropped = crop_region(&img, [2, 3, 50, 40], 4).unwrap();
        assert_eq!(cropped.dimensions(), (54, 44));
        assert!(crop_region(&img, [50, 50, 50, 60], 0).is_err());

        let boxes = vec![
            LayoutBox {
                index: 0,
                label: "doc_title".into(),
                category: "text".into(),
                bbox: [0, 0, 100, 30],
                confidence: 0.9,
                reading_order: 0,
                prompt: "OCR:".into(),
            },
            LayoutBox {
                index: 1,
                label: "image".into(),
                category: "image".into(),
                bbox: [0, 40, 100, 100],
                confidence: 0.9,
                reading_order: 1,
                prompt: "OCR:".into(),
            },
            LayoutBox {
                index: 2,
                label: "table".into(),
                category: "table".into(),
                bbox: [0, 110, 100, 200],
                confidence: 0.9,
                reading_order: 2,
                prompt: "Table Recognition:".into(),
            },
        ];
        assert_eq!(select_regions_for_mode(&boxes, PromptMode::Text).len(), 2);
        assert_eq!(select_regions_for_mode(&boxes, PromptMode::Table).len(), 1);
    }

    #[test]
    fn real_onnxruntime_dll_initializes_cleanly() {
        ensure_ort_environment(None).expect("staged onnxruntime.dll should initialize ort");
    }

    #[test]
    fn postprocess_rejects_nan_scores_and_class_ids() {
        let raw = [
            [22.0, f32::NAN, 10.0, 10.0, 100.0, 100.0, 0.0],
            [f32::NAN, 0.95, 10.0, 10.0, 100.0, 100.0, 1.0],
            [22.0, 0.95, f32::NAN, 10.0, 100.0, 100.0, 2.0],
            [22.0, f32::INFINITY, 10.0, 10.0, 100.0, 100.0, 3.0],
        ];
        let out = postprocess_raw_boxes(&raw, 1000, 1000, 0.3);
        assert!(
            out.is_empty(),
            "non-finite rows must be dropped, got {out:?}"
        );
    }

    #[test]
    fn missing_or_3d_output_tensor_returns_err_without_panic() {
        let missing = extract_raw_box_rows(None, None, Path::new("inference.onnx"));
        assert!(
            matches!(missing, Err(LayoutError::CorruptModel(_, _))),
            "expected CorruptModel for missing tensor, got {missing:?}"
        );

        let arr_3d = ndarray::Array3::<f32>::zeros((1, 2, 7)).into_dyn();
        let bad_ndim = extract_raw_box_rows(Some(arr_3d.view()), None, Path::new("inference.onnx"));
        assert!(
            matches!(bad_ndim, Err(LayoutError::CorruptModel(_, _))),
            "expected CorruptModel for 3D tensor, got {bad_ndim:?}"
        );
    }

    fn make_region(index: usize, label: &str, markdown: &str) -> RegionResult {
        RegionResult {
            box_info: LayoutBox {
                index,
                label: label.to_string(),
                category: category_for_label(label).to_string(),
                bbox: [0, 0, 100, 30],
                confidence: 0.95,
                reading_order: index as i32,
                prompt: prompt_for_label(label).to_string(),
            },
            markdown: markdown.to_string(),
            latency: 0.1,
            status: RegionStatus::Success,
            truncated: false,
            error: None,
        }
    }

    #[test]
    fn stitch_regions_formats_heading_labels_and_preserves_other_regions() {
        assert_eq!(
            stitch_regions(&[make_region(0, "doc_title", "Annual Report")]),
            "# Annual Report"
        );
        assert_eq!(
            stitch_regions(&[make_region(0, "paragraph_title", "Methods")]),
            "## Methods"
        );
        assert_eq!(
            stitch_regions(&[make_region(0, "paragraph_title", "## Methods")]),
            "## Methods"
        );
        assert_eq!(
            stitch_regions(&[make_region(0, "paragraph_title", "##1. Introduction")]),
            "## 1. Introduction"
        );
        assert_eq!(
            stitch_regions(&[make_region(0, "doc_title", "#1. Overview")]),
            "# 1. Overview"
        );
        assert_eq!(
            stitch_regions(&[make_region(0, "doc_title", "Line One\nLine Two")]),
            "# Line One Line Two"
        );
        assert_eq!(
            stitch_regions(&[make_region(0, "doc_title", "Line One \r\n Line Two")]),
            "# Line One Line Two"
        );
        assert_eq!(stitch_regions(&[make_region(0, "doc_title", "#")]), "# #");
        assert_eq!(
            stitch_regions(&[make_region(0, "paragraph_title", "####### Overflow")]),
            "## ####### Overflow"
        );

        let table_html = "<TABLE><tr><td>Cell</td></tr></TABLE>";
        assert_eq!(
            stitch_regions(&[make_region(0, "paragraph_title", table_html)]),
            table_html
        );
        let display_math = "$$E = mc^2$$";
        assert_eq!(
            stitch_regions(&[make_region(0, "paragraph_title", display_math)]),
            display_math
        );
        let bracket_math = "\\[a^2 + b^2\\]";
        assert_eq!(
            stitch_regions(&[make_region(0, "paragraph_title", bracket_math)]),
            bracket_math
        );
        let fenced_code = "```rust\nfn main() {}\n```";
        assert_eq!(
            stitch_regions(&[make_region(0, "paragraph_title", fenced_code)]),
            fenced_code
        );
        let blockquote = "> Quoted title";
        assert_eq!(
            stitch_regions(&[make_region(0, "paragraph_title", blockquote)]),
            blockquote
        );
        let multi_para = "First paragraph\n\nSecond paragraph";
        assert_eq!(
            stitch_regions(&[make_region(0, "paragraph_title", multi_para)]),
            multi_para
        );

        let plain_text = "#1. Best Seller\n#FFFFFF\n#include\n#N/A";
        assert_eq!(
            stitch_regions(&[make_region(0, "text", plain_text)]),
            plain_text
        );
    }
}
