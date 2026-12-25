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

pub fn stitch_regions(regions: &[RegionResult]) -> String {
    let mut parts = Vec::new();
    for (idx, r) in regions.iter().enumerate() {
        let trimmed = r.markdown.trim();
        if r.status == RegionStatus::Failed {
            if !trimmed.is_empty() {
                parts.push(trimmed.to_string());
            } else if let Some(ref err) = r.error {
                parts.push(format!(
                    "[Region {} ({}) failed: {}]",
                    idx + 1,
                    r.box_info.label,
                    err
                ));
            }
        } else if !trimmed.is_empty() {
            let text = match r.box_info.label.as_str() {
                "doc_title" | "paragraph_title" => {
                    format_heading_region(&r.box_info.label, trimmed)
                }
                "display_formula" | "inline_formula" => {
                    format_formula_region(&r.box_info.label, trimmed)
                }
                _ => trimmed.to_string(),
            };
            parts.push(text);
        }
    }
    parts.join("\n\n")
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
