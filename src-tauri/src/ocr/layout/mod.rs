mod crop;
mod decoder;
#[cfg(test)]
mod tests;

use fast_image_resize::{
    FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer,
    images::{Image as FirImage, ImageRef as FirImageRef},
};
use image::RgbImage;
use ndarray::{Array2, Array4};
use ort::session::Session;
use ort::value::TensorRef;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use thiserror::Error;

use crate::constants::resolve_bundled_dll;
use crate::ocr::engine::BlockAlignment;
use crate::settings::PromptMode;

pub use crop::{crop_layout_region, crop_region, is_blank_page};

pub const MAX_REGIONS_PER_PAGE: usize = 40;
const INPUT_SIZE: u32 = 800;

const EXPECTED_INPUT_NAMES: [&str; 3] = ["im_shape", "image", "scale_factor"];
const EXPECTED_OUTPUT_NAMES: [&str; 6] = [
    "fetch_name_0",
    "fetch_name_1",
    "fetch_name_2",
    "fetch_name_3",
    "fetch_name_4",
    "fetch_name_5",
];

/// Exact 25-class label map from PP-DocLayoutV4 (indices 0..24).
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
    pub label: String,
    pub class_id: usize,
    pub score: f32,
    pub bbox: [i32; 4],
    pub quad: [[f32; 2]; 4],
    pub reading_order: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PageWarpParams {
    pub roll_deg: f32,
    pub quadrant_conf: f32,
    pub shear_deg: f32,
    pub kx: f32,
    pub ky: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageLayout {
    pub boxes: Vec<LayoutBox>,
    pub warp: Option<PageWarpParams>,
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

fn is_formula_label(label: &str) -> bool {
    matches!(label, "display_formula" | "inline_formula")
}

pub fn is_qualifying_embedded_image(b: &LayoutBox) -> bool {
    if b.label != "image" || !b.score.is_finite() || b.score < 0.5 {
        return false;
    }
    let [x1, y1, x2, y2] = b.bbox;
    let width = i64::from(x2).saturating_sub(i64::from(x1));
    let height = i64::from(y2).saturating_sub(i64::from(y1));
    width >= 48 && height >= 48
}

pub fn infer_block_alignment(
    target: &LayoutBox,
    all_boxes: &[LayoutBox],
    page_w: u32,
    warp: Option<&PageWarpParams>,
) -> Option<BlockAlignment> {
    if !matches!(target.label.as_str(), "doc_title" | "figure_title") {
        return None;
    }
    if !warp.is_none_or(|w| w.roll_deg.is_finite() && w.roll_deg.abs() < 2.0) || page_w == 0 {
        return None;
    }
    let page_wf = f64::from(page_w);
    let box_bounds = |b: &LayoutBox| -> Option<(f64, f64, f64, f64)> {
        let [x1, y1, x2, y2] = b.bbox;
        let (x1, y1, x2, y2) = (f64::from(x1), f64::from(y1), f64::from(x2), f64::from(y2));
        (x2 > x1 && y2 > y1).then_some((x1, y1, x2, y2))
    };

    let (tx1, _ty1, tx2, _ty2) = box_bounds(target)?;
    let target_w = tx2 - tx1;
    if target_w <= 0.0 || !target_w.is_finite() {
        return None;
    }

    let body_bounds: Vec<(f64, f64, f64, f64)> = all_boxes
        .iter()
        .filter(|b| {
            !matches!(
                b.label.as_str(),
                "header"
                    | "footer"
                    | "header_image"
                    | "footer_image"
                    | "number"
                    | "aside_text"
                    | "formula_number"
            )
        })
        .filter_map(box_bounds)
        .collect();

    for i in 0..body_bounds.len() {
        let (ax1, ay1, ax2, ay2) = body_bounds[i];
        let wa = ax2 - ax1;
        let ha = ay2 - ay1;
        if wa >= 0.60 * page_wf {
            continue;
        }
        for &(bx1, by1, bx2, by2) in &body_bounds[i + 1..] {
            let wb = bx2 - bx1;
            let hb = by2 - by1;
            if wb >= 0.60 * page_wf {
                continue;
            }
            let v_overlap = ay2.min(by2) - ay1.max(by1);
            let h_gap = (ax1.max(bx1) - ax2.min(bx2)).max(0.0);
            if v_overlap >= 0.30 * ha.min(hb) && h_gap > 0.02 * page_wf {
                return None;
            }
        }
    }

    let (frame_x1, frame_x2) = if body_bounds.len() >= 2 {
        let min_x1 = body_bounds
            .iter()
            .map(|b| b.0)
            .fold(f64::INFINITY, f64::min);
        let max_x2 = body_bounds
            .iter()
            .map(|b| b.2)
            .fold(f64::NEG_INFINITY, f64::max);
        let cw = max_x2 - min_x1;
        if cw.is_finite() && cw >= 0.30 * page_wf {
            (min_x1, max_x2)
        } else {
            (0.0, page_wf)
        }
    } else {
        (0.0, page_wf)
    };

    let content_w = frame_x2 - frame_x1;
    if content_w <= 0.0 || !content_w.is_finite() {
        return None;
    }
    let content_center = (frame_x1 + frame_x2) * 0.5;
    let target_center = (tx1 + tx2) * 0.5;
    (target_w < 0.75 * content_w && (target_center - content_center).abs() <= 0.04 * content_w)
        .then_some(BlockAlignment::Center)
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
            .filter(|b| is_formula_label(&b.label))
            .cloned()
            .collect(),
        PromptMode::Text => {
            let candidates: Vec<&LayoutBox> = boxes.iter().filter(|b| b.label != "image").collect();
            let areas: Vec<f64> = candidates
                .iter()
                .map(|b| decoder::quad_area(&b.quad, b.bbox))
                .collect();

            candidates
                .iter()
                .enumerate()
                .filter(|&(i, b)| {
                    if !is_formula_label(&b.label) || areas[i] <= 1e-9 {
                        return true;
                    }
                    let contained_in_larger = candidates.iter().enumerate().any(|(j, other)| {
                        i != j
                            && !is_formula_label(&other.label)
                            && areas[j] > areas[i]
                            && decoder::quad_intersection(&b.quad, b.bbox, &other.quad, other.bbox)
                                / areas[i]
                                >= decoder::MERGE_LARGE_IOA
                    });
                    !contained_in_larger
                })
                .map(|(_, b)| (*b).clone())
                .collect()
        }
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

fn has_unescaped_dollar(s: &str) -> bool {
    let mut escaped = false;
    for b in s.bytes() {
        if escaped {
            escaped = false;
            continue;
        }
        if b == b'\\' {
            escaped = true;
        } else if b == b'$' {
            return true;
        }
    }
    false
}

fn has_math_delimiters(trimmed: &str) -> bool {
    let outer_delimited =
        (trimmed.starts_with("$$") && trimmed.ends_with("$$") && trimmed.len() >= 4)
            || (trimmed.starts_with(r"\[") && trimmed.ends_with(r"\]") && trimmed.len() >= 4)
            || (trimmed.starts_with(r"\(") && trimmed.ends_with(r"\)") && trimmed.len() >= 4)
            || (trimmed.len() >= 3
                && trimmed.starts_with('$')
                && trimmed.ends_with('$')
                && !trimmed.starts_with("$$"));
    outer_delimited
        || trimmed.contains(r"\(")
        || trimmed.contains(r"\[")
        || trimmed.contains("$$")
        || has_unescaped_dollar(trimmed)
        || trimmed
            .as_bytes()
            .get(..6)
            .is_some_and(|p| p.eq_ignore_ascii_case(b"<table"))
        || trimmed.starts_with("```")
}

fn format_formula_region(label: &str, trimmed: &str) -> String {
    if has_math_delimiters(trimmed) {
        return trimmed.to_string();
    }
    if label == "inline_formula" && !trimmed.contains('\n') {
        format!("${trimmed}$")
    } else if trimmed.contains('\n') {
        format!("$$\n{trimmed}\n$$")
    } else {
        format!("$${trimmed}$$")
    }
}

pub fn format_region_markdown(region: &RegionResult, idx: usize) -> Option<String> {
    let trimmed = region.markdown.trim();
    if region.status == RegionStatus::Failed {
        if !trimmed.is_empty() {
            Some(trimmed.to_string())
        } else {
            region.error.as_ref().map(|err| {
                format!(
                    "[Region {} ({}) failed: {}]",
                    idx + 1,
                    region.box_info.label,
                    err
                )
            })
        }
    } else if !trimmed.is_empty() {
        let text = match region.box_info.label.as_str() {
            "doc_title" | "paragraph_title" => {
                format_heading_region(&region.box_info.label, trimmed)
            }
            "display_formula" | "inline_formula" => {
                format_formula_region(&region.box_info.label, trimmed)
            }
            _ => trimmed.to_string(),
        };
        Some(text)
    } else {
        None
    }
}

pub fn stitch_regions(regions: &[RegionResult]) -> String {
    regions
        .iter()
        .enumerate()
        .filter_map(|(idx, r)| format_region_markdown(r, idx))
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub type PreprocessedTensors = (Array4<f32>, Array2<f32>, Array2<f32>);

/// Preprocesses an RGB image into PP-DocLayoutV4 `(image [1,3,800,800], im_shape [1,2], scale_factor [1,2])`.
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

pub(crate) fn validate_session_io(
    input_names: &[&str],
    output_names: &[&str],
    model_path: &Path,
) -> Result<(), LayoutError> {
    if input_names.len() != EXPECTED_INPUT_NAMES.len()
        || !EXPECTED_INPUT_NAMES
            .iter()
            .all(|req| input_names.contains(req))
    {
        return Err(LayoutError::CorruptModel(
            model_path.to_path_buf(),
            format!("Expected 3 inputs {EXPECTED_INPUT_NAMES:?}, got {input_names:?}"),
        ));
    }
    if output_names.len() != EXPECTED_OUTPUT_NAMES.len()
        || !EXPECTED_OUTPUT_NAMES
            .iter()
            .all(|req| output_names.contains(req))
    {
        return Err(LayoutError::CorruptModel(
            model_path.to_path_buf(),
            format!("Expected 6 outputs {EXPECTED_OUTPUT_NAMES:?}, got {output_names:?}"),
        ));
    }
    Ok(())
}

pub trait LayoutBackend: Send + Sync {
    fn detect(&self, img: &RgbImage) -> Result<PageLayout, LayoutError>;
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

            let in_names: Vec<&str> = session.inputs().iter().map(|o| o.name()).collect();
            let out_names: Vec<&str> = session.outputs().iter().map(|o| o.name()).collect();
            validate_session_io(&in_names, &out_names, &self.model_path)?;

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

impl LayoutBackend for LayoutDetector {
    fn detect(&self, img: &RgbImage) -> Result<PageLayout, LayoutError> {
        let (orig_w, orig_h) = img.dimensions();
        if orig_w == 0 || orig_h == 0 {
            return Ok(PageLayout {
                boxes: Vec::new(),
                warp: None,
            });
        }
        let (image_tensor, im_shape, scale_factor) = preprocess_image(img)?;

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

        decoder::decode_ort_outputs(
            &outputs,
            orig_w,
            orig_h,
            self.score_threshold,
            &self.model_path,
        )
    }
}
