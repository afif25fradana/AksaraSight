use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use tokio_util::sync::CancellationToken;

use crate::constants::DEFAULT_JPEG_QUALITY;
use crate::ocr::formatter::{convert_otsl_to_html, has_otsl_tags, trim_repetition_loop};
use crate::ocr::layout::{
    LayoutBackend, LayoutBox, LayoutDetector, LayoutError, MAX_REGIONS_PER_PAGE, RegionResult,
    RegionStatus, crop_layout_region, crop_region, format_region_markdown, infer_block_alignment,
    is_blank_page, is_qualifying_embedded_image, prompt_for_label, select_regions_for_mode,
    stitch_regions,
};
use crate::ocr::pdf_pipeline::{
    PipelineError, downscale_if_needed, rgb_to_jpeg_bytes, rgb_to_jpeg_data_url,
    spawn_document_stream,
};
use crate::ocr::vlm_client::{SamplingOptions, VlmClient, VlmError};
use crate::runtime::downloader::{DownloaderError, get_local_layout_model_path};
use crate::settings::{AppSettings, PromptMode};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum JobStatus {
    Success,
    Failed,
    Partial,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockAlignment {
    Center,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmbeddedImageFormat {
    Jpeg,
    Png,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageBlock {
    Markdown {
        text: String,
        alignment: Option<BlockAlignment>,
    },
    Image {
        bytes: Vec<u8>,
        format: EmbeddedImageFormat,
        width_px: u32,
        height_px: u32,
        alt: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageResult {
    pub page_num: u32,
    pub markdown: String,
    pub latency: f64,
    pub status: JobStatus,
    pub error: Option<String>,
    pub truncated: bool,
    pub tokens: Option<u64>,
    #[serde(skip)]
    pub blocks: Vec<PageBlock>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OcrResult {
    pub file_path: String,
    pub pages: Vec<PageResult>,
    pub total_duration: f64,
    pub status: JobStatus,
    pub error: Option<String>,
    pub aborted: bool,
    pub cancelled: bool,
    pub layout_fallback_reason: Option<String>,
}

impl OcrResult {
    pub fn new(file_path: String) -> Self {
        Self {
            file_path,
            pages: Vec::new(),
            total_duration: 0.0,
            status: JobStatus::Success,
            error: None,
            aborted: false,
            cancelled: false,
            layout_fallback_reason: None,
        }
    }

    pub fn resolve_status(&mut self) -> JobStatus {
        if self.cancelled {
            self.status = JobStatus::Cancelled;
            return self.status;
        }
        if self.error.is_some() {
            self.status = JobStatus::Failed;
            return self.status;
        }
        if self.pages.is_empty() {
            self.status = JobStatus::Failed;
            return self.status;
        }
        let success_count = self
            .pages
            .iter()
            .filter(|p| p.status == JobStatus::Success)
            .count();
        if self
            .pages
            .iter()
            .any(|p| p.truncated || p.status == JobStatus::Partial)
        {
            self.status = JobStatus::Partial;
        } else if success_count == self.pages.len() {
            self.status = JobStatus::Success;
        } else if success_count == 0 {
            self.status = JobStatus::Failed;
        } else {
            self.status = JobStatus::Partial;
        }
        self.status
    }

    pub fn markdown(&self) -> String {
        let parts: Vec<&str> = self
            .pages
            .iter()
            .filter(|p| {
                matches!(p.status, JobStatus::Success | JobStatus::Partial)
                    && !p.markdown.trim().is_empty()
            })
            .map(|p| p.markdown.as_str())
            .collect();
        parts.join("\n\n---\n\n")
    }
}

#[derive(Debug, Clone)]
pub struct JobConfig {
    pub prompt_mode: PromptMode,
    pub dpi: u16,
    pub max_image_dimension: u32,
    pub two_stage_layout: bool,
    pub max_pages: Option<u32>,
}

impl JobConfig {
    pub fn from_settings(settings: &AppSettings) -> Self {
        Self {
            prompt_mode: settings.prompt_mode,
            dpi: settings.dpi,
            max_image_dimension: settings.max_image_dimension.clamp(512, 8192),
            two_stage_layout: settings.two_stage_layout,
            max_pages: None,
        }
    }
}

const MIN_RETRY_HEADROOM_SECS: f64 = 10.0;
const TRUNCATION_BANNER: &str = "\n\n[...output truncated at token limit...]";
const MAX_DOC_IMAGE_BYTES: usize = 15 * 1024 * 1024;
const MAX_SINGLE_CROP_BYTES: usize = 4 * 1024 * 1024;
const MAX_EMBED_CROP_EDGE: u32 = 1200;
const EMBED_JPEG_QUALITY: u8 = 85;

fn accept_crop_within_budget(
    doc_bytes_used: &mut usize,
    crop_len: usize,
    max_single_bytes: usize,
    max_doc_bytes: usize,
) -> bool {
    if *doc_bytes_used >= max_doc_bytes
        || crop_len > max_single_bytes
        || doc_bytes_used.saturating_add(crop_len) > max_doc_bytes
    {
        return false;
    }
    *doc_bytes_used = doc_bytes_used.saturating_add(crop_len);
    true
}

async fn encode_embedded_image_crop(
    rgb: Arc<image::RgbImage>,
    rbox: &LayoutBox,
    figure_num: usize,
    doc_bytes_used: &mut usize,
    max_single_bytes: usize,
    max_doc_bytes: usize,
) -> Option<PageBlock> {
    if *doc_bytes_used >= max_doc_bytes {
        tracing::warn!(
            "Skipping embedded image crop (figure {}): document image budget ({max_doc_bytes} bytes) exhausted",
            figure_num
        );
        return None;
    }
    let bbox = rbox.bbox;
    let (bytes, width_px, height_px) = match tokio::task::spawn_blocking(move || {
        let cropped = crop_region(&rgb, bbox, 0).map_err(|err| format!("{err}"))?;
        let scaled = downscale_if_needed(cropped, MAX_EMBED_CROP_EDGE)
            .map_err(|err| format!("resize: {err}"))?;
        let (width_px, height_px) = scaled.dimensions();
        let bytes = rgb_to_jpeg_bytes(&scaled, EMBED_JPEG_QUALITY)
            .map_err(|err| format!("encode: {err}"))?;
        Ok::<_, String>((bytes, width_px, height_px))
    })
    .await
    {
        Ok(Ok(encoded)) => encoded,
        Ok(Err(err)) => {
            tracing::warn!(
                "Skipping embedded image crop (figure {}): {err}",
                figure_num
            );
            return None;
        }
        Err(err) => {
            tracing::warn!(
                "Skipping embedded image crop task (figure {}): {err}",
                figure_num
            );
            return None;
        }
    };
    if !accept_crop_within_budget(doc_bytes_used, bytes.len(), max_single_bytes, max_doc_bytes) {
        tracing::warn!(
            "Skipping embedded image crop (figure {}): {} bytes exceeds remaining budget (used {}/{}, single cap {})",
            figure_num,
            bytes.len(),
            *doc_bytes_used,
            max_doc_bytes,
            max_single_bytes
        );
        return None;
    }
    Some(PageBlock::Image {
        bytes,
        format: EmbeddedImageFormat::Jpeg,
        width_px,
        height_px,
        alt: format!("Figure {figure_num}"),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PostprocessedText {
    text: String,
    truncated: bool,
    loop_trimmed: bool,
}

fn sampling_for_prompt(prompt: &str) -> SamplingOptions {
    if prompt == "Formula Recognition:" {
        SamplingOptions {
            repeat_penalty: Some(1.1),
            ..Default::default()
        }
    } else if matches!(
        prompt,
        "OCR:" | "Table Recognition:" | "Chart Recognition:" | "Seal Recognition:"
    ) {
        SamplingOptions {
            dry_multiplier: Some(0.5),
            dry_base: Some(1.75),
            dry_allowed_length: Some(3),
            dry_penalty_last_n: Some(256),
            ..Default::default()
        }
    } else {
        SamplingOptions::default()
    }
}

fn retry_sampling_for_prompt(prompt: &str) -> SamplingOptions {
    if prompt == "Formula Recognition:" {
        SamplingOptions {
            temperature: Some(0.2),
            repeat_penalty: Some(1.15),
            dry_multiplier: Some(0.3),
            dry_base: Some(1.75),
            dry_allowed_length: Some(4),
            dry_penalty_last_n: Some(256),
        }
    } else if matches!(
        prompt,
        "OCR:" | "Table Recognition:" | "Chart Recognition:" | "Seal Recognition:"
    ) {
        SamplingOptions {
            temperature: Some(0.2),
            repeat_penalty: Some(1.05),
            dry_multiplier: Some(0.8),
            dry_base: Some(1.75),
            dry_allowed_length: Some(2),
            dry_penalty_last_n: Some(512),
        }
    } else {
        SamplingOptions {
            temperature: Some(0.2),
            ..Default::default()
        }
    }
}

fn content_char_len(text: &str) -> usize {
    text.strip_suffix(TRUNCATION_BANNER)
        .unwrap_or(text)
        .trim()
        .chars()
        .count()
}

fn should_prefer_retry(pp1: &PostprocessedText, pp2: &PostprocessedText) -> bool {
    let len1 = content_char_len(&pp1.text);
    let len2 = content_char_len(&pp2.text);
    if len2 == 0 {
        return false;
    }
    if !pp2.loop_trimmed {
        len1 == 0 || len2 * 2 >= len1
    } else {
        len2 > len1
    }
}

fn postprocess_text(raw: &str, raw_truncated: bool, is_table: bool) -> PostprocessedText {
    let (trimmed, loop_trimmed) = trim_repetition_loop(raw, raw_truncated);
    let truncated = raw_truncated || loop_trimmed;
    let text = if is_table || has_otsl_tags(&trimmed) {
        convert_otsl_to_html(&trimmed)
    } else {
        trimmed
    };
    PostprocessedText {
        text,
        truncated,
        loop_trimmed,
    }
}

#[allow(clippy::too_many_arguments)]
async fn complete_with_loop_retry(
    vlm: &VlmClient,
    endpoint: &str,
    image_data_url: &str,
    prompt: &str,
    is_table: bool,
    max_tokens: u32,
    timeout_secs: f64,
    max_retries: u32,
    page_deadline: Instant,
    cancel: &CancellationToken,
) -> Result<(PostprocessedText, f64, Option<u64>), VlmError> {
    let sampling = sampling_for_prompt(prompt);
    let rem1 = page_deadline
        .saturating_duration_since(Instant::now())
        .as_secs_f64();
    let attempt1_timeout = timeout_secs.min(rem1.max(1.0));
    let t1 = Instant::now();
    let comp1 = vlm
        .complete(
            endpoint,
            image_data_url,
            prompt,
            max_tokens,
            attempt1_timeout,
            max_retries,
            &sampling,
            cancel,
        )
        .await?;
    let attempt1_elapsed = t1.elapsed().as_secs_f64();
    let pp1 = postprocess_text(&comp1.text, comp1.truncated, is_table);
    let mut total_latency = comp1.latency_secs;
    let mut total_tokens = comp1.completion_tokens;

    let remaining = page_deadline
        .saturating_duration_since(Instant::now())
        .as_secs_f64();
    if pp1.loop_trimmed
        && !cancel.is_cancelled()
        && remaining >= MIN_RETRY_HEADROOM_SECS
        && remaining >= attempt1_elapsed
    {
        let retry_sampling = retry_sampling_for_prompt(prompt);
        let retry_timeout = timeout_secs.min(remaining);
        match vlm
            .complete(
                endpoint,
                image_data_url,
                prompt,
                max_tokens,
                retry_timeout,
                max_retries,
                &retry_sampling,
                cancel,
            )
            .await
        {
            Ok(comp2) => {
                total_latency += comp2.latency_secs;
                total_tokens = match (total_tokens, comp2.completion_tokens) {
                    (Some(a), Some(b)) => Some(a.saturating_add(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                };
                let pp2 = postprocess_text(&comp2.text, comp2.truncated, is_table);
                if should_prefer_retry(&pp1, &pp2) {
                    return Ok((pp2, total_latency, total_tokens));
                }
            }
            Err(err @ (VlmError::Cancelled | VlmError::ServerOffline(_))) => {
                return Err(err);
            }
            Err(err) => {
                tracing::warn!(
                    "Repetition-loop auto-retry failed; keeping attempt 1 output: {err}"
                );
            }
        }
    }

    Ok((pp1, total_latency, total_tokens))
}

#[derive(Clone)]
struct CachedLayoutEntry {
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
    detector: Arc<LayoutDetector>,
}

impl CachedLayoutEntry {
    fn matches(&self, path: &Path, len: u64, modified: Option<SystemTime>) -> bool {
        self.path == path && self.len == len && self.modified.is_some() && self.modified == modified
    }
}

#[derive(Default)]
struct CachedLayoutState {
    epoch: u64,
    entry: Option<CachedLayoutEntry>,
}

enum LayoutResolveOutcome {
    Ready(Arc<dyn LayoutBackend>),
    Missing,
    CorruptAbort(String),
    Fallback(String),
}

pub struct OcrEngine {
    vlm: VlmClient,
    layout_override: Option<Arc<dyn LayoutBackend>>,
    layout_models_dir_override: Option<PathBuf>,
    pdfium_dll_override: Option<PathBuf>,
    cached_layout: std::sync::Mutex<CachedLayoutState>,
}

impl Default for OcrEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl OcrEngine {
    pub fn new() -> Self {
        Self {
            vlm: VlmClient::new(0.5),
            layout_override: None,
            layout_models_dir_override: None,
            pdfium_dll_override: None,
            cached_layout: std::sync::Mutex::new(CachedLayoutState::default()),
        }
    }

    pub fn with_overrides(
        vlm: VlmClient,
        layout_override: Option<Arc<dyn LayoutBackend>>,
        layout_models_dir_override: Option<PathBuf>,
        pdfium_dll_override: Option<PathBuf>,
    ) -> Self {
        Self {
            vlm,
            layout_override,
            layout_models_dir_override,
            pdfium_dll_override,
            cached_layout: std::sync::Mutex::new(CachedLayoutState::default()),
        }
    }

    pub fn invalidate_layout_cache(&self) {
        let mut guard = self.cached_layout.lock().unwrap_or_else(|p| p.into_inner());
        guard.epoch = guard.epoch.wrapping_add(1);
        guard.entry = None;
    }

    async fn resolve_layout_detector_with<FFast, FVerify>(
        &self,
        fast_check: FFast,
        verify_and_build: FVerify,
    ) -> LayoutResolveOutcome
    where
        FFast: FnOnce(Option<&Path>) -> Result<Option<PathBuf>, DownloaderError> + Send + 'static,
        FVerify: FnOnce(Option<&Path>) -> Result<Arc<LayoutDetector>, LayoutResolveOutcome>
            + Send
            + 'static,
    {
        let models_dir = self.layout_models_dir_override.clone();
        let (start_epoch, cached_snapshot) = {
            let guard = self.cached_layout.lock().unwrap_or_else(|p| p.into_inner());
            (guard.epoch, guard.entry.clone())
        };

        let join_res = tokio::task::spawn_blocking(move || {
            let fast_path = match fast_check(models_dir.as_deref()) {
                Ok(Some(p)) => p,
                Ok(None) => return (None, LayoutResolveOutcome::Missing),
                Err(DownloaderError::CorruptLayoutModel { reason, .. }) => {
                    return (None, LayoutResolveOutcome::CorruptAbort(reason));
                }
                Err(err) => return (None, LayoutResolveOutcome::Fallback(err.to_string())),
            };

            let meta = match std::fs::metadata(&fast_path) {
                Ok(m) => m,
                Err(err) => return (None, LayoutResolveOutcome::Fallback(err.to_string())),
            };
            let len = meta.len();
            let modified = meta.modified().ok();

            if let Some(entry) = cached_snapshot
                && entry.matches(&fast_path, len, modified)
            {
                return (
                    Some(entry.clone()),
                    LayoutResolveOutcome::Ready(entry.detector),
                );
            }

            match verify_and_build(models_dir.as_deref()) {
                Ok(detector) => {
                    let entry = CachedLayoutEntry {
                        path: fast_path,
                        len,
                        modified,
                        detector: Arc::clone(&detector),
                    };
                    (Some(entry), LayoutResolveOutcome::Ready(detector))
                }
                Err(outcome) => (None, outcome),
            }
        })
        .await;

        match join_res {
            Ok((maybe_entry, outcome)) => {
                let mut guard = self.cached_layout.lock().unwrap_or_else(|p| p.into_inner());
                if guard.epoch == start_epoch {
                    guard.entry = maybe_entry;
                }
                outcome
            }
            Err(err) => {
                self.invalidate_layout_cache();
                LayoutResolveOutcome::Fallback(format!("Layout initialization task failed: {err}"))
            }
        }
    }

    pub async fn verify_multimodal_support(
        &self,
        endpoint: &str,
        cancel: &CancellationToken,
    ) -> Result<(), VlmError> {
        self.vlm.verify_multimodal_support(endpoint, cancel).await
    }

    pub async fn process_document<F>(
        &self,
        source: &Path,
        settings: &AppSettings,
        config: &JobConfig,
        cancel: &CancellationToken,
        mut on_page: F,
    ) -> OcrResult
    where
        F: FnMut(u32, u32, &PageResult),
    {
        let start_time = Instant::now();
        let mut result = OcrResult::new(source.to_string_lossy().to_string());
        if cancel.is_cancelled() {
            result.cancelled = true;
            result.error = Some("Processing cancelled by user".to_string());
            result.total_duration = start_time.elapsed().as_secs_f64();
            result.resolve_status();
            return result;
        }
        let endpoint = settings.local_endpoint();
        let timeout_secs = if settings.timeout_secs.is_finite() {
            settings.timeout_secs.clamp(1.0, 600.0)
        } else {
            60.0
        };
        let max_retries = settings.max_retries;
        let max_tokens = settings.max_tokens;

        let mut detector: Option<Arc<dyn LayoutBackend>> = None;
        if config.two_stage_layout {
            if let Some(ref injected) = self.layout_override {
                detector = Some(Arc::clone(injected));
            } else {
                let outcome = self
                    .resolve_layout_detector_with(
                        |dir| get_local_layout_model_path(dir, false),
                        |dir| match get_local_layout_model_path(dir, true) {
                            Ok(Some(path)) => {
                                let det = Arc::new(LayoutDetector::new(path, 0.3));
                                match det.ensure_session() {
                                    Ok(()) => Ok(det),
                                    Err(LayoutError::CorruptModel(_, reason)) => {
                                        Err(LayoutResolveOutcome::CorruptAbort(format!(
                                            "Layout model corrupt: {reason}"
                                        )))
                                    }
                                    Err(err) => {
                                        Err(LayoutResolveOutcome::Fallback(err.to_string()))
                                    }
                                }
                            }
                            Ok(None) => Err(LayoutResolveOutcome::Missing),
                            Err(DownloaderError::CorruptLayoutModel { reason, .. }) => {
                                Err(LayoutResolveOutcome::CorruptAbort(reason))
                            }
                            Err(err) => Err(LayoutResolveOutcome::Fallback(err.to_string())),
                        },
                    )
                    .await;

                match outcome {
                    LayoutResolveOutcome::Ready(det) => {
                        detector = Some(det);
                    }
                    LayoutResolveOutcome::Missing => {
                        result.layout_fallback_reason = Some(
                            "Layout model not cached; fell back to single-stage OCR".to_string(),
                        );
                    }
                    LayoutResolveOutcome::CorruptAbort(reason) => {
                        result.aborted = true;
                        result.error = Some(reason);
                        result.total_duration = start_time.elapsed().as_secs_f64();
                        result.resolve_status();
                        return result;
                    }
                    LayoutResolveOutcome::Fallback(reason) => {
                        result.layout_fallback_reason = Some(reason);
                    }
                }
            }
        }

        if cancel.is_cancelled() {
            result.cancelled = true;
            result.error = Some("Processing cancelled by user".to_string());
            result.total_duration = start_time.elapsed().as_secs_f64();
            result.resolve_status();
            return result;
        }

        let (mut page_rx, producer_handle) = spawn_document_stream(
            source.to_path_buf(),
            config.dpi,
            config.max_image_dimension.clamp(512, 8192),
            config.max_pages,
            self.pdfium_dll_override.clone(),
            cancel.clone(),
        );

        let mut doc_crop_bytes_used = 0usize;

        while let Some(item) = page_rx.recv().await {
            if cancel.is_cancelled() {
                result.cancelled = true;
                result.error = Some(if result.pages.is_empty() {
                    "Processing cancelled by user".to_string()
                } else {
                    format!(
                        "Processing cancelled by user after page {}",
                        result.pages.len()
                    )
                });
                break;
            }

            let mut page = match item {
                Ok(p) => p,
                Err(PipelineError::Cancelled) => {
                    result.cancelled = true;
                    result.error = Some(if result.pages.is_empty() {
                        "Processing cancelled by user".to_string()
                    } else {
                        format!(
                            "Processing cancelled by user after page {}",
                            result.pages.len()
                        )
                    });
                    break;
                }
                Err(err) => {
                    result.error = Some(err.to_string());
                    break;
                }
            };

            let mut page_res: Option<PageResult> = None;
            if !page.is_success() {
                page_res = Some(PageResult {
                    page_num: page.page_num,
                    markdown: String::new(),
                    latency: 0.0,
                    status: JobStatus::Failed,
                    error: page
                        .error
                        .clone()
                        .or_else(|| Some("Unknown rasterization failure".to_string())),
                    truncated: false,
                    tokens: None,
                    blocks: Vec::new(),
                });
            } else if let Some(rgb_raw) = page.rgb_image.take() {
                let rgb = Arc::new(rgb_raw);
                if let Some(det) = detector.as_ref().map(Arc::clone) {
                    let t_lay = Instant::now();
                    let det_for_task = Arc::clone(&det);
                    let rgb_for_task = Arc::clone(&rgb);
                    let detect_res = match tokio::task::spawn_blocking(move || {
                        det_for_task.detect(&rgb_for_task)
                    })
                    .await
                    {
                        Ok(res) => res,
                        Err(e) => {
                            self.invalidate_layout_cache();
                            Err(LayoutError::Unavailable(format!(
                                "Layout detection task failed: {e}"
                            )))
                        }
                    };
                    match detect_res {
                        Ok(page_layout) => {
                            let layout_latency = t_lay.elapsed().as_secs_f64();
                            if page_layout.boxes.is_empty() {
                                let rgb_for_blank = Arc::clone(&rgb);
                                let is_blank = match tokio::task::spawn_blocking(move || {
                                    is_blank_page(&rgb_for_blank, 2.0)
                                })
                                .await
                                {
                                    Ok(b) => b,
                                    Err(err) => {
                                        tracing::warn!(
                                            "Blank-page check task failed on page {}: {err}",
                                            page.page_num
                                        );
                                        false
                                    }
                                };
                                if is_blank {
                                    page_res = Some(PageResult {
                                        page_num: page.page_num,
                                        markdown: String::new(),
                                        latency: layout_latency,
                                        status: JobStatus::Success,
                                        error: None,
                                        truncated: false,
                                        tokens: None,
                                        blocks: Vec::new(),
                                    });
                                } else {
                                    tracing::warn!(
                                        "Layout detector returned 0 regions on non-blank page {}; falling back to full-page OCR",
                                        page.page_num
                                    );
                                }
                            } else {
                                let mut matching =
                                    select_regions_for_mode(&page_layout.boxes, config.prompt_mode);
                                let qualifying_images: Vec<(usize, LayoutBox)> =
                                    if config.prompt_mode == PromptMode::Text {
                                        page_layout
                                            .boxes
                                            .iter()
                                            .enumerate()
                                            .filter(|(_, b)| is_qualifying_embedded_image(b))
                                            .map(|(orig_idx, b)| (orig_idx, b.clone()))
                                            .collect()
                                    } else {
                                        Vec::new()
                                    };
                                if matching.is_empty() && !qualifying_images.is_empty() {
                                    let mut ordered_imgs = qualifying_images;
                                    ordered_imgs
                                        .sort_by_key(|(orig_idx, b)| (b.reading_order, *orig_idx));
                                    let mut blocks = Vec::with_capacity(ordered_imgs.len());
                                    for (img_idx, (_, img_box)) in
                                        ordered_imgs.into_iter().enumerate()
                                    {
                                        if let Some(block) = encode_embedded_image_crop(
                                            Arc::clone(&rgb),
                                            &img_box,
                                            img_idx + 1,
                                            &mut doc_crop_bytes_used,
                                            MAX_SINGLE_CROP_BYTES,
                                            MAX_DOC_IMAGE_BYTES,
                                        )
                                        .await
                                        {
                                            blocks.push(block);
                                        }
                                    }
                                    page_res = Some(PageResult {
                                        page_num: page.page_num,
                                        markdown: String::new(),
                                        latency: layout_latency,
                                        status: JobStatus::Success,
                                        error: None,
                                        truncated: false,
                                        tokens: Some(0),
                                        blocks,
                                    });
                                } else if matching.is_empty()
                                    && config.prompt_mode != PromptMode::Text
                                {
                                    page_res = Some(PageResult {
                                        page_num: page.page_num,
                                        markdown: String::new(),
                                        latency: layout_latency,
                                        status: JobStatus::Success,
                                        error: None,
                                        truncated: false,
                                        tokens: None,
                                        blocks: Vec::new(),
                                    });
                                } else if !matching.is_empty() {
                                    let mut omitted_regions = 0usize;
                                    if matching.len() > MAX_REGIONS_PER_PAGE {
                                        omitted_regions = matching.len() - MAX_REGIONS_PER_PAGE;
                                        matching.truncate(MAX_REGIONS_PER_PAGE);
                                    }

                                    let page_budget_secs = (timeout_secs * 4.0).min(600.0);
                                    let page_deadline =
                                        Instant::now() + Duration::from_secs_f64(page_budget_secs);
                                    let mut region_results = Vec::with_capacity(matching.len());
                                    let mut total_tokens = 0u64;

                                    for (idx, rbox) in matching.iter().enumerate() {
                                        if cancel.is_cancelled() {
                                            result.cancelled = true;
                                            result.error = Some(format!(
                                                "Processing cancelled by user after page {}",
                                                result.pages.len()
                                            ));
                                            break;
                                        }
                                        let now = Instant::now();
                                        if now >= page_deadline {
                                            for (rem_i, rem_box) in
                                                matching[idx..].iter().enumerate()
                                            {
                                                let msg = "Page processing deadline exceeded";
                                                region_results.push(RegionResult {
                                                    box_info: rem_box.clone(),
                                                    markdown: format!(
                                                        "> [Region {} ({}) failed: {msg}]",
                                                        idx + rem_i + 1,
                                                        rem_box.label
                                                    ),
                                                    latency: 0.0,
                                                    status: RegionStatus::Failed,
                                                    truncated: false,
                                                    error: Some(msg.to_string()),
                                                });
                                            }
                                            break;
                                        }

                                        let remaining =
                                            page_deadline.duration_since(now).as_secs_f64();
                                        let reg_timeout = timeout_secs.min(remaining.max(1.0));
                                        let rgb_for_crop = Arc::clone(&rgb);
                                        let region_for_crop = rbox.clone();
                                        let warp = page_layout.warp;
                                        let reg_b64 =
                                            match tokio::task::spawn_blocking(move || {
                                                crop_layout_region(
                                                    &rgb_for_crop,
                                                    &region_for_crop,
                                                    warp.as_ref(),
                                                    4,
                                                )
                                                .and_then(|c| {
                                                    rgb_to_jpeg_data_url(&c, DEFAULT_JPEG_QUALITY)
                                                        .map_err(|e| {
                                                            LayoutError::Unavailable(e.to_string())
                                                        })
                                                })
                                            })
                                            .await
                                            {
                                                Ok(Ok(s)) => s,
                                                Ok(Err(err)) => {
                                                    region_results.push(RegionResult {
                                                        box_info: rbox.clone(),
                                                        markdown: format!(
                                                            "> [Region {} ({}) failed: {err}]",
                                                            idx + 1,
                                                            rbox.label
                                                        ),
                                                        latency: 0.0,
                                                        status: RegionStatus::Failed,
                                                        truncated: false,
                                                        error: Some(err.to_string()),
                                                    });
                                                    continue;
                                                }
                                                Err(join_err) => {
                                                    let msg = format!(
                                                        "Region encode task failed: {join_err}"
                                                    );
                                                    region_results.push(RegionResult {
                                                        box_info: rbox.clone(),
                                                        markdown: format!(
                                                            "> [Region {} ({}) failed: {msg}]",
                                                            idx + 1,
                                                            rbox.label
                                                        ),
                                                        latency: 0.0,
                                                        status: RegionStatus::Failed,
                                                        truncated: false,
                                                        error: Some(msg),
                                                    });
                                                    continue;
                                                }
                                            };

                                        let prompt = prompt_for_label(&rbox.label);
                                        let is_tbl = rbox.label == "table";
                                        match complete_with_loop_retry(
                                            &self.vlm,
                                            &endpoint,
                                            &reg_b64,
                                            prompt,
                                            is_tbl,
                                            max_tokens,
                                            reg_timeout,
                                            max_retries,
                                            page_deadline,
                                            cancel,
                                        )
                                        .await
                                        {
                                            Ok((pp, latency, tokens)) => {
                                                total_tokens += tokens.unwrap_or(0);
                                                region_results.push(RegionResult {
                                                    box_info: rbox.clone(),
                                                    markdown: pp.text,
                                                    latency,
                                                    status: if pp.truncated {
                                                        RegionStatus::Partial
                                                    } else {
                                                        RegionStatus::Success
                                                    },
                                                    truncated: pp.truncated,
                                                    error: None,
                                                });
                                            }
                                            Err(VlmError::Cancelled) => {
                                                result.cancelled = true;
                                                result.error = Some(format!(
                                                    "Processing cancelled by user on page {}",
                                                    page.page_num
                                                ));
                                                break;
                                            }
                                            Err(VlmError::ServerOffline(u)) => {
                                                result.aborted = true;
                                                result.error = Some(format!(
                                                    "Inference backend offline on page {}: {u}",
                                                    page.page_num
                                                ));
                                                page_res = Some(PageResult {
                                                    page_num: page.page_num,
                                                    markdown: String::new(),
                                                    latency: layout_latency,
                                                    status: JobStatus::Failed,
                                                    error: result.error.clone(),
                                                    truncated: false,
                                                    tokens: None,
                                                    blocks: Vec::new(),
                                                });
                                                break;
                                            }
                                            Err(err) => {
                                                region_results.push(RegionResult {
                                                    box_info: rbox.clone(),
                                                    markdown: format!(
                                                        "> [Region {} ({}) failed: {err}]",
                                                        idx + 1,
                                                        rbox.label
                                                    ),
                                                    latency: 0.0,
                                                    status: RegionStatus::Failed,
                                                    truncated: false,
                                                    error: Some(err.to_string()),
                                                });
                                            }
                                        }
                                    }

                                    if result.cancelled || result.aborted {
                                        if let Some(pr) = page_res {
                                            result.pages.push(pr);
                                            on_page(
                                                page.page_num,
                                                page.total_pages,
                                                result.pages.last().unwrap(),
                                            );
                                        }
                                        break;
                                    }

                                    let mut stitched = stitch_regions(&region_results);
                                    let omitted_note = if omitted_regions > 0 {
                                        let note = format!(
                                            "> [Layout warning: omitted {omitted_regions} additional region(s) beyond MAX_REGIONS_PER_PAGE={MAX_REGIONS_PER_PAGE}]"
                                        );
                                        if stitched.is_empty() {
                                            stitched = note.clone();
                                        } else {
                                            stitched = format!("{stitched}\n\n{note}");
                                        }
                                        Some(note)
                                    } else {
                                        None
                                    };
                                    let mut blocks = Vec::new();
                                    if config.prompt_mode == PromptMode::Text {
                                        enum PendingBlock<'a> {
                                            Text(usize, &'a RegionResult),
                                            Img(&'a LayoutBox),
                                        }
                                        let mut pending: Vec<(usize, usize, PendingBlock<'_>)> =
                                            Vec::with_capacity(
                                                region_results.len() + qualifying_images.len(),
                                            );
                                        for (idx, r) in region_results.iter().enumerate() {
                                            let orig_idx = page_layout
                                                .boxes
                                                .iter()
                                                .position(|b| b == &r.box_info)
                                                .unwrap_or(idx);
                                            pending.push((
                                                r.box_info.reading_order,
                                                orig_idx,
                                                PendingBlock::Text(idx, r),
                                            ));
                                        }
                                        for (orig_idx, img_box) in &qualifying_images {
                                            pending.push((
                                                img_box.reading_order,
                                                *orig_idx,
                                                PendingBlock::Img(img_box),
                                            ));
                                        }
                                        pending.sort_by_key(|(ro, orig_idx, _)| (*ro, *orig_idx));
                                        let mut figure_num = 0usize;
                                        for (_, _, item) in pending {
                                            match item {
                                                PendingBlock::Text(idx, r) => {
                                                    if let Some(text) =
                                                        format_region_markdown(r, idx)
                                                    {
                                                        let alignment = (r.status
                                                            != RegionStatus::Failed)
                                                            .then(|| {
                                                                infer_block_alignment(
                                                                    &r.box_info,
                                                                    &page_layout.boxes,
                                                                    rgb.width(),
                                                                    page_layout.warp.as_ref(),
                                                                )
                                                            })
                                                            .flatten();
                                                        blocks.push(PageBlock::Markdown {
                                                            text,
                                                            alignment,
                                                        });
                                                    }
                                                }
                                                PendingBlock::Img(img_box) => {
                                                    figure_num += 1;
                                                    if let Some(block) = encode_embedded_image_crop(
                                                        Arc::clone(&rgb),
                                                        img_box,
                                                        figure_num,
                                                        &mut doc_crop_bytes_used,
                                                        MAX_SINGLE_CROP_BYTES,
                                                        MAX_DOC_IMAGE_BYTES,
                                                    )
                                                    .await
                                                    {
                                                        blocks.push(block);
                                                    }
                                                }
                                            }
                                        }
                                        if let Some(note) = omitted_note {
                                            blocks.push(PageBlock::Markdown {
                                                text: note,
                                                alignment: None,
                                            });
                                        }
                                    }
                                    let failed_count = region_results
                                        .iter()
                                        .filter(|r| r.status == RegionStatus::Failed)
                                        .count();
                                    let any_trunc = region_results.iter().any(|r| r.truncated);
                                    let p_status = if failed_count == matching.len() {
                                        JobStatus::Failed
                                    } else if failed_count > 0 || any_trunc || omitted_regions > 0 {
                                        JobStatus::Partial
                                    } else {
                                        JobStatus::Success
                                    };
                                    let page_error = if p_status == JobStatus::Failed {
                                        let first_err = region_results
                                            .iter()
                                            .find_map(|r| r.error.as_deref())
                                            .unwrap_or("Unknown region inference error");
                                        Some(format!(
                                            "All {} region(s) failed on page {}: {first_err}",
                                            matching.len(),
                                            page.page_num
                                        ))
                                    } else {
                                        None
                                    };
                                    let sum_lat: f64 = layout_latency
                                        + region_results.iter().map(|r| r.latency).sum::<f64>();
                                    page_res = Some(PageResult {
                                        page_num: page.page_num,
                                        markdown: stitched,
                                        latency: sum_lat,
                                        status: p_status,
                                        error: page_error,
                                        truncated: any_trunc,
                                        tokens: Some(total_tokens),
                                        blocks,
                                    });
                                }
                            }
                        }
                        Err(LayoutError::CorruptModel(_, reason)) => {
                            self.invalidate_layout_cache();
                            result.aborted = true;
                            result.error = Some(reason);
                            page_res = Some(PageResult {
                                page_num: page.page_num,
                                markdown: String::new(),
                                latency: 0.0,
                                status: JobStatus::Failed,
                                error: result.error.clone(),
                                truncated: false,
                                tokens: None,
                                blocks: Vec::new(),
                            });
                        }
                        Err(err) => {
                            self.invalidate_layout_cache();
                            if result.layout_fallback_reason.is_none() {
                                result.layout_fallback_reason = Some(err.to_string());
                            }
                            detector = None;
                        }
                    }
                }

                if result.aborted {
                    if let Some(pr) = page_res {
                        result.pages.push(pr);
                        on_page(
                            page.page_num,
                            page.total_pages,
                            result.pages.last().unwrap(),
                        );
                    }
                    break;
                }

                // Single-stage fallback or full-page VLM path: encode JPEG lazily off the async thread
                if page_res.is_none() {
                    let rgb_for_encode = Arc::clone(&rgb);
                    let encoded_b64 = match tokio::task::spawn_blocking(move || {
                        rgb_to_jpeg_data_url(&rgb_for_encode, DEFAULT_JPEG_QUALITY)
                    })
                    .await
                    {
                        Ok(Ok(s)) => Some(s),
                        Ok(Err(err)) => {
                            page_res = Some(PageResult {
                                page_num: page.page_num,
                                markdown: String::new(),
                                latency: 0.0,
                                status: JobStatus::Failed,
                                error: Some(err.to_string()),
                                truncated: false,
                                tokens: None,
                                blocks: Vec::new(),
                            });
                            None
                        }
                        Err(join_err) => {
                            page_res = Some(PageResult {
                                page_num: page.page_num,
                                markdown: String::new(),
                                latency: 0.0,
                                status: JobStatus::Failed,
                                error: Some(format!(
                                    "Full-page JPEG encode task failed: {join_err}"
                                )),
                                truncated: false,
                                tokens: None,
                                blocks: Vec::new(),
                            });
                            None
                        }
                    };

                    if let Some(ref b64) = encoded_b64 {
                        let prompt = config.prompt_mode.preset_prompt();
                        let page_budget_secs = (timeout_secs * 2.0).min(600.0);
                        let page_deadline =
                            Instant::now() + Duration::from_secs_f64(page_budget_secs);
                        match complete_with_loop_retry(
                            &self.vlm,
                            &endpoint,
                            b64,
                            prompt,
                            config.prompt_mode == PromptMode::Table,
                            max_tokens,
                            timeout_secs,
                            max_retries,
                            page_deadline,
                            cancel,
                        )
                        .await
                        {
                            Ok((pp, latency, tokens)) => {
                                page_res = Some(PageResult {
                                    page_num: page.page_num,
                                    markdown: pp.text,
                                    latency,
                                    status: if pp.truncated {
                                        JobStatus::Partial
                                    } else {
                                        JobStatus::Success
                                    },
                                    error: None,
                                    truncated: pp.truncated,
                                    tokens,
                                    blocks: Vec::new(),
                                });
                            }
                            Err(VlmError::Cancelled) => {
                                result.cancelled = true;
                                result.error = Some(format!(
                                    "Processing cancelled by user on page {}",
                                    page.page_num
                                ));
                                break;
                            }
                            Err(VlmError::ServerOffline(u)) => {
                                result.aborted = true;
                                result.error = Some(format!(
                                    "Inference backend offline on page {}: {u}",
                                    page.page_num
                                ));
                                let pr = PageResult {
                                    page_num: page.page_num,
                                    markdown: String::new(),
                                    latency: 0.0,
                                    status: JobStatus::Failed,
                                    error: result.error.clone(),
                                    truncated: false,
                                    tokens: None,
                                    blocks: Vec::new(),
                                };
                                result.pages.push(pr);
                                on_page(
                                    page.page_num,
                                    page.total_pages,
                                    result.pages.last().unwrap(),
                                );
                                break;
                            }
                            Err(err) => {
                                page_res = Some(PageResult {
                                    page_num: page.page_num,
                                    markdown: String::new(),
                                    latency: 0.0,
                                    status: JobStatus::Failed,
                                    error: Some(err.to_string()),
                                    truncated: false,
                                    tokens: None,
                                    blocks: Vec::new(),
                                });
                            }
                        }
                    }
                }
            }

            if let Some(pr) = page_res {
                result.pages.push(pr);
                on_page(
                    page.page_num,
                    page.total_pages,
                    result.pages.last().unwrap(),
                );
            }
        }

        drop(page_rx);
        if result.error.is_none()
            && !result.cancelled
            && !result.aborted
            && let Err(join_err) = producer_handle.await
        {
            result.error = Some(format!("Document ingestion task failed: {join_err}"));
        }

        if result.pages.is_empty() && result.error.is_none() {
            result.error = Some("Document produced 0 extractable pages".to_string());
        }
        result.total_duration = start_time.elapsed().as_secs_f64();
        result.resolve_status();
        if result.status == JobStatus::Failed && result.error.is_none() {
            result.error = result.pages.iter().find_map(|p| p.error.clone());
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ocr::layout::{LayoutBox, PageLayout};
    use image::{Rgb, RgbImage};
    use std::fs;
    use tempfile::tempdir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    struct MockLayout(Vec<LayoutBox>);
    impl LayoutBackend for MockLayout {
        fn detect(&self, _img: &RgbImage) -> Result<PageLayout, LayoutError> {
            Ok(PageLayout {
                boxes: self.0.clone(),
                warp: None,
            })
        }
    }

    fn mock_text_box(bbox: [i32; 4], reading_order: usize) -> LayoutBox {
        let [x1, y1, x2, y2] = bbox;
        LayoutBox {
            label: "text".into(),
            class_id: 22,
            score: 0.9,
            bbox,
            quad: [
                [x1 as f32, y1 as f32],
                [x2 as f32, y1 as f32],
                [x2 as f32, y2 as f32],
                [x1 as f32, y2 as f32],
            ],
            reading_order,
        }
    }

    async fn spawn_mock_vlm(
        count: usize,
        content: &'static str,
    ) -> (u16, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let h = tokio::spawn(async move {
            for _ in 0..count {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 65536];
                let _ = sock.read(&mut buf).await;
                let body = format!(
                    r#"{{"choices":[{{"finish_reason":"stop","message":{{"role":"assistant","content":"{content}"}}}}],"usage":{{"completion_tokens":10}}}}"#
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
        });
        (port, h)
    }

    #[tokio::test]
    async fn missing_layout_model_falls_back_gracefully_to_single_stage() {
        let dir = tempdir().unwrap();
        let img_path = dir.path().join("page.png");
        RgbImage::from_pixel(100, 100, Rgb([200, 200, 200]))
            .save(&img_path)
            .unwrap();

        let (port, srv) = spawn_mock_vlm(1, "# Single Stage").await;
        let settings = AppSettings {
            port,
            two_stage_layout: true,
            ..Default::default()
        };
        let empty_layout_dir = dir.path().join("no_layout");
        fs::create_dir_all(&empty_layout_dir).unwrap();

        let engine =
            OcrEngine::with_overrides(VlmClient::new(0.01), None, Some(empty_layout_dir), None);
        let cfg = JobConfig::from_settings(&settings);
        let cancel = CancellationToken::new();
        let res = engine
            .process_document(&img_path, &settings, &cfg, &cancel, |_, _, _| {})
            .await;

        srv.await.unwrap();
        assert_eq!(res.status, JobStatus::Success);
        assert!(res.layout_fallback_reason.is_some());
        assert_eq!(res.markdown(), "# Single Stage");
    }

    #[tokio::test]
    async fn corrupt_layout_model_aborts_loudly() {
        let dir = tempdir().unwrap();
        let img_path = dir.path().join("page.png");
        RgbImage::from_pixel(100, 100, Rgb([255, 255, 255]))
            .save(&img_path)
            .unwrap();
        let layout_dir = dir.path().join("layout");
        fs::create_dir_all(&layout_dir).unwrap();
        fs::write(layout_dir.join("inference.onnx"), b"corrupt-bytes").unwrap();

        let settings = AppSettings {
            two_stage_layout: true,
            ..Default::default()
        };
        let engine = OcrEngine::with_overrides(VlmClient::new(0.01), None, Some(layout_dir), None);
        let cfg = JobConfig::from_settings(&settings);
        let cancel = CancellationToken::new();
        let res = engine
            .process_document(&img_path, &settings, &cfg, &cancel, |_, _, _| {})
            .await;

        assert!(res.aborted);
        assert_eq!(res.status, JobStatus::Failed);
        assert!(res.error.unwrap().contains("Size mismatch"));
    }

    #[tokio::test]
    async fn two_stage_caps_at_40_regions_and_skips_blank_pages() {
        let dir = tempdir().unwrap();
        let blank_path = dir.path().join("blank.png");
        RgbImage::from_pixel(200, 200, Rgb([255, 255, 255]))
            .save(&blank_path)
            .unwrap();

        let settings = AppSettings {
            two_stage_layout: true,
            ..Default::default()
        };
        let cfg = JobConfig::from_settings(&settings);
        let cancel = CancellationToken::new();

        // 1. Blank page with 0 detected boxes skips VLM completely
        let blank_engine = OcrEngine::with_overrides(
            VlmClient::new(0.01),
            Some(Arc::new(MockLayout(vec![]))),
            None,
            None,
        );
        let blank_res = blank_engine
            .process_document(&blank_path, &settings, &cfg, &cancel, |_, _, _| {})
            .await;
        assert_eq!(blank_res.status, JobStatus::Success);
        assert_eq!(blank_res.markdown(), "");

        // 2. 45 detected boxes capped to MAX_REGIONS_PER_PAGE = 40
        let boxes: Vec<LayoutBox> = (0..45)
            .map(|i| mock_text_box([10, 10, 50, 50], i))
            .collect();
        let (port, srv) = spawn_mock_vlm(40, "region").await;
        let cap_settings = AppSettings {
            port,
            two_stage_layout: true,
            ..Default::default()
        };
        let cap_engine = OcrEngine::with_overrides(
            VlmClient::new(0.01),
            Some(Arc::new(MockLayout(boxes))),
            None,
            None,
        );
        let cap_res = cap_engine
            .process_document(&blank_path, &cap_settings, &cfg, &cancel, |_, _, _| {})
            .await;
        srv.await.unwrap();
        assert_eq!(cap_res.status, JobStatus::Partial);
        assert!(
            cap_res
                .markdown()
                .contains("omitted 5 additional region(s)")
        );
    }

    async fn spawn_mock_vlm_status(
        count: usize,
        status_line: &'static str,
        body: &'static str,
    ) -> (u16, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let h = tokio::spawn(async move {
            for _ in 0..count {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 65536];
                let _ = sock.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 {status_line}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
        });
        (port, h)
    }

    #[tokio::test]
    async fn all_region_page_failure_preserves_concrete_error_and_clamps_invalid_timeout() {
        let dir = tempdir().unwrap();
        let img_path = dir.path().join("page.png");
        RgbImage::from_pixel(200, 200, Rgb([220, 220, 220]))
            .save(&img_path)
            .unwrap();

        let boxes: Vec<LayoutBox> = (0..2).map(|i| mock_text_box([10, 10, 80, 80], i)).collect();
        let (port, srv) =
            spawn_mock_vlm_status(2, "500 Internal Server Error", "backend failure").await;
        let settings = AppSettings {
            port,
            two_stage_layout: true,
            timeout_secs: -5.0,
            max_retries: 0,
            ..Default::default()
        };
        let cfg = JobConfig::from_settings(&settings);
        let cancel = CancellationToken::new();
        let engine = OcrEngine::with_overrides(
            VlmClient::new(0.01),
            Some(Arc::new(MockLayout(boxes))),
            None,
            None,
        );
        let res = engine
            .process_document(&img_path, &settings, &cfg, &cancel, |_, _, _| {})
            .await;
        srv.await.unwrap();

        assert_eq!(res.status, JobStatus::Failed);
        assert_eq!(res.pages.len(), 1);
        assert_eq!(res.pages[0].status, JobStatus::Failed);
        let page_err = res.pages[0].error.as_deref().unwrap_or("");
        assert!(
            page_err.contains("All 2 region(s) failed"),
            "unexpected page error: {page_err}"
        );
        let doc_err = res.error.as_deref().unwrap_or("");
        assert!(
            doc_err.contains("All 2 region(s) failed"),
            "unexpected doc error: {doc_err}"
        );
    }

    #[tokio::test]
    async fn layout_detector_cache_reuses_session_and_invalidates_explicitly_and_on_file_change() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = tempdir().unwrap();
        let model_path = dir.path().join("inference.onnx");
        fs::write(&model_path, b"model-v1").unwrap();

        let engine = OcrEngine::with_overrides(
            VlmClient::new(0.01),
            None,
            Some(dir.path().to_path_buf()),
            None,
        );

        let verify_calls = Arc::new(AtomicUsize::new(0));
        let caller_tid = std::thread::current().id();
        let fast_ok = {
            let p = model_path.clone();
            move |_dir: Option<&Path>| Ok(Some(p))
        };
        let run_prep = |calls: &Arc<AtomicUsize>, fail_corrupt: bool| {
            let calls = Arc::clone(calls);
            let p = model_path.clone();
            move |_dir: Option<&Path>| -> Result<Arc<LayoutDetector>, LayoutResolveOutcome> {
                assert_ne!(
                    std::thread::current().id(),
                    caller_tid,
                    "layout prep must run on spawn_blocking thread"
                );
                calls.fetch_add(1, Ordering::SeqCst);
                if fail_corrupt {
                    return Err(LayoutResolveOutcome::CorruptAbort(
                        "SHA-256 mismatch".to_string(),
                    ));
                }
                Ok(Arc::new(LayoutDetector::new(p, 0.3)))
            }
        };

        // 1. Initial load populates cache
        let first = match engine
            .resolve_layout_detector_with(fast_ok.clone(), run_prep(&verify_calls, false))
            .await
        {
            LayoutResolveOutcome::Ready(d) => d,
            _ => panic!("expected ready"),
        };
        assert_eq!(verify_calls.load(Ordering::SeqCst), 1);

        // 2. Second call with unchanged file hits cache (zero re-verification)
        let second = match engine
            .resolve_layout_detector_with(fast_ok.clone(), run_prep(&verify_calls, false))
            .await
        {
            LayoutResolveOutcome::Ready(d) => d,
            _ => panic!("expected cached ready"),
        };
        assert_eq!(verify_calls.load(Ordering::SeqCst), 1);
        assert!(Arc::ptr_eq(&first, &second));

        // 3. Explicit invalidation forces rebuild
        engine.invalidate_layout_cache();
        let third = match engine
            .resolve_layout_detector_with(fast_ok.clone(), run_prep(&verify_calls, false))
            .await
        {
            LayoutResolveOutcome::Ready(d) => d,
            _ => panic!("expected rebuilt ready"),
        };
        assert_eq!(verify_calls.load(Ordering::SeqCst), 2);
        assert!(!Arc::ptr_eq(&first, &third));

        // 4. File change invalidates cache and fails loud on corrupt SHA-256
        fs::write(&model_path, b"corrupt-model-v2-changed-len").unwrap();
        let fourth = engine
            .resolve_layout_detector_with(fast_ok, run_prep(&verify_calls, true))
            .await;
        assert_eq!(verify_calls.load(Ordering::SeqCst), 3);
        assert!(
            matches!(fourth, LayoutResolveOutcome::CorruptAbort(msg) if msg.contains("SHA-256"))
        );
        assert!(engine.cached_layout.lock().unwrap().entry.is_none());
    }

    #[tokio::test]
    async fn process_document_offloads_layout_detect_to_spawn_blocking_thread() {
        let dir = tempdir().unwrap();
        let blank_path = dir.path().join("blank.png");
        RgbImage::from_pixel(100, 100, Rgb([255, 255, 255]))
            .save(&blank_path)
            .unwrap();

        let caller_tid = std::thread::current().id();
        let detected_tid = Arc::new(std::sync::Mutex::new(None));

        struct ThreadCheckLayout(Arc<std::sync::Mutex<Option<std::thread::ThreadId>>>);
        impl LayoutBackend for ThreadCheckLayout {
            fn detect(&self, _img: &RgbImage) -> Result<PageLayout, LayoutError> {
                *self.0.lock().unwrap() = Some(std::thread::current().id());
                Ok(PageLayout {
                    boxes: vec![],
                    warp: None,
                })
            }
        }

        let settings = AppSettings {
            two_stage_layout: true,
            ..Default::default()
        };
        let cfg = JobConfig::from_settings(&settings);
        let cancel = CancellationToken::new();
        let engine = OcrEngine::with_overrides(
            VlmClient::new(0.01),
            Some(Arc::new(ThreadCheckLayout(Arc::clone(&detected_tid)))),
            None,
            None,
        );

        let res = engine
            .process_document(&blank_path, &settings, &cfg, &cancel, |_, _, _| {})
            .await;
        assert_eq!(res.status, JobStatus::Success);
        let worker_tid = detected_tid.lock().unwrap().expect("detect called");
        assert_ne!(
            worker_tid, caller_tid,
            "det.detect must run on spawn_blocking worker thread"
        );
    }

    #[test]
    fn layout_cache_entry_rejects_missing_mtime() {
        let path = PathBuf::from("inference.onnx");
        let entry_no_mtime = CachedLayoutEntry {
            path: path.clone(),
            len: 100,
            modified: None,
            detector: Arc::new(LayoutDetector::new(path.clone(), 0.3)),
        };
        assert!(
            !entry_no_mtime.matches(&path, 100, None),
            "None == None mtime must never false-hit"
        );

        let now = SystemTime::now();
        let entry_with_mtime = CachedLayoutEntry {
            path: path.clone(),
            len: 100,
            modified: Some(now),
            detector: Arc::new(LayoutDetector::new(path.clone(), 0.3)),
        };
        assert!(entry_with_mtime.matches(&path, 100, Some(now)));
        assert!(!entry_with_mtime.matches(&path, 100, None));
    }

    #[tokio::test]
    async fn process_document_aborts_before_ingest_when_precancelled() {
        let settings = AppSettings {
            two_stage_layout: false,
            ..Default::default()
        };
        let cfg = JobConfig::from_settings(&settings);
        let cancel = CancellationToken::new();
        cancel.cancel();

        let engine = OcrEngine::new();
        let res = engine
            .process_document(
                Path::new("nonexistent_precancelled_file.pdf"),
                &settings,
                &cfg,
                &cancel,
                |_, _, _| {},
            )
            .await;

        assert!(res.cancelled, "expected cancelled=true, got {res:?}");
        assert_eq!(res.status, JobStatus::Cancelled);
        assert!(res.pages.is_empty());
    }

    #[test]
    fn job_config_clamps_image_dimension_and_resolve_status_handles_boundaries() {
        let low = JobConfig::from_settings(&AppSettings {
            max_image_dimension: 128,
            ..Default::default()
        });
        assert_eq!(low.max_image_dimension, 512);

        let high = JobConfig::from_settings(&AppSettings {
            max_image_dimension: 16384,
            ..Default::default()
        });
        assert_eq!(high.max_image_dimension, 8192);

        let mut empty = OcrResult::new("a.pdf".into());
        assert_eq!(empty.resolve_status(), JobStatus::Failed);

        let mut cancelled_with_err = OcrResult::new("a.pdf".into());
        cancelled_with_err.cancelled = true;
        cancelled_with_err.error = Some("boom".into());
        assert_eq!(cancelled_with_err.resolve_status(), JobStatus::Cancelled);

        let mut mixed = OcrResult::new("a.pdf".into());
        mixed.pages.push(PageResult {
            page_num: 1,
            markdown: "ok".into(),
            latency: 0.1,
            status: JobStatus::Success,
            error: None,
            truncated: false,
            tokens: None,
            blocks: Vec::new(),
        });
        mixed.pages.push(PageResult {
            page_num: 2,
            markdown: String::new(),
            latency: 0.1,
            status: JobStatus::Failed,
            error: Some("err".into()),
            truncated: false,
            tokens: None,
            blocks: Vec::new(),
        });
        assert_eq!(mixed.resolve_status(), JobStatus::Partial);
    }

    #[test]
    fn sampling_for_prompt_selects_expected_penalties() {
        let formula = sampling_for_prompt("Formula Recognition:");
        assert_eq!(formula.repeat_penalty, Some(1.1));
        assert_eq!(formula.dry_multiplier, None);

        for prompt in [
            "OCR:",
            "Table Recognition:",
            "Chart Recognition:",
            "Seal Recognition:",
        ] {
            let s = sampling_for_prompt(prompt);
            assert_eq!(s.dry_multiplier, Some(0.5));
            assert_eq!(s.dry_base, Some(1.75));
            assert_eq!(s.dry_allowed_length, Some(3));
            assert_eq!(s.dry_penalty_last_n, Some(256));
        }

        let unknown = sampling_for_prompt("Custom:");
        assert_eq!(unknown.repeat_penalty, None);
        assert_eq!(unknown.dry_multiplier, None);
    }

    #[tokio::test]
    async fn engine_vlm_request_sends_aligned_model_alias() {
        let dir = tempdir().unwrap();
        let img_path = dir.path().join("page.png");
        RgbImage::from_pixel(64, 64, Rgb([200, 200, 200]))
            .save(&img_path)
            .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 65536];
            let n = sock.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let body = r#"{"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"ok"}}],"usage":{"completion_tokens":2}}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
            req
        });

        let settings = AppSettings {
            port,
            two_stage_layout: false,
            ..Default::default()
        };
        let cfg = JobConfig::from_settings(&settings);
        let cancel = CancellationToken::new();
        let engine = OcrEngine::with_overrides(VlmClient::new(0.01), None, None, None);
        let res = engine
            .process_document(&img_path, &settings, &cfg, &cancel, |_, _, _| {})
            .await;

        let raw_req = srv.await.unwrap();
        assert_eq!(res.status, JobStatus::Success);
        assert!(
            raw_req.contains("\"model\":\"paddleocr-vl\""),
            "expected model alias 'paddleocr-vl' in ChatPayload, got: {raw_req}"
        );
    }

    #[tokio::test]
    async fn resolve_layout_detector_discards_stale_build_after_concurrent_invalidation() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = tempdir().unwrap();
        let model_path = dir.path().join("inference.onnx");
        fs::write(&model_path, b"model-v1").unwrap();

        let engine = Arc::new(OcrEngine::with_overrides(
            VlmClient::new(0.01),
            None,
            Some(dir.path().to_path_buf()),
            None,
        ));

        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let p1 = model_path.clone();
        let p2 = model_path.clone();

        let eng_clone = Arc::clone(&engine);
        let first_task = tokio::spawn(async move {
            eng_clone
                .resolve_layout_detector_with(
                    move |_| Ok(Some(p1)),
                    move |_| {
                        let _ = entered_tx.send(());
                        let _ = release_rx.recv_timeout(Duration::from_secs(5));
                        Ok(Arc::new(LayoutDetector::new(p2, 0.3)))
                    },
                )
                .await
        });

        entered_rx.await.expect("builder should enter");
        engine.invalidate_layout_cache();
        let _ = release_tx.send(());

        let first = match first_task.await.unwrap() {
            LayoutResolveOutcome::Ready(d) => d,
            _ => panic!("expected first build ready"),
        };

        let verify_calls = Arc::new(AtomicUsize::new(0));
        let calls_ref = Arc::clone(&verify_calls);
        let p3 = model_path.clone();
        let p4 = model_path.clone();
        let second = match engine
            .resolve_layout_detector_with(
                move |_| Ok(Some(p3)),
                move |_| {
                    calls_ref.fetch_add(1, Ordering::SeqCst);
                    Ok(Arc::new(LayoutDetector::new(p4, 0.3)))
                },
            )
            .await
        {
            LayoutResolveOutcome::Ready(d) => d,
            _ => panic!("expected second build ready"),
        };

        assert_eq!(
            verify_calls.load(Ordering::SeqCst),
            1,
            "stale build completed after invalidation must not populate cache"
        );
        assert!(!Arc::ptr_eq(&first, &second));
    }

    #[tokio::test]
    async fn process_document_invalidates_layout_cache_on_detect_error() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct FailingLayout(bool);
        impl LayoutBackend for FailingLayout {
            fn detect(&self, _img: &RgbImage) -> Result<PageLayout, LayoutError> {
                if self.0 {
                    Err(LayoutError::CorruptModel(
                        PathBuf::from("inference.onnx"),
                        "corrupt runtime".into(),
                    ))
                } else {
                    Err(LayoutError::Unavailable("ort session error".into()))
                }
            }
        }

        let dir = tempdir().unwrap();
        let img_path = dir.path().join("page.png");
        RgbImage::from_pixel(100, 100, Rgb([200, 200, 200]))
            .save(&img_path)
            .unwrap();
        let model_path = dir.path().join("inference.onnx");
        fs::write(&model_path, b"model-v1").unwrap();

        // Case 1: LayoutError::Unavailable invalidates cached layout session
        let (port, srv) = spawn_mock_vlm(1, "fallback").await;
        let settings = AppSettings {
            port,
            two_stage_layout: true,
            ..Default::default()
        };
        let cfg = JobConfig::from_settings(&settings);
        let cancel = CancellationToken::new();

        let engine_unavail = OcrEngine::with_overrides(
            VlmClient::new(0.01),
            Some(Arc::new(FailingLayout(false))),
            Some(dir.path().to_path_buf()),
            None,
        );
        let calls_unavail = Arc::new(AtomicUsize::new(0));
        let p = model_path.clone();
        let c = Arc::clone(&calls_unavail);
        let _ = engine_unavail
            .resolve_layout_detector_with(
                {
                    let p = p.clone();
                    move |_| Ok(Some(p))
                },
                move |_| {
                    c.fetch_add(1, Ordering::SeqCst);
                    Ok(Arc::new(LayoutDetector::new(p, 0.3)))
                },
            )
            .await;
        assert_eq!(calls_unavail.load(Ordering::SeqCst), 1);

        let res_unavail = engine_unavail
            .process_document(&img_path, &settings, &cfg, &cancel, |_, _, _| {})
            .await;
        srv.await.unwrap();
        assert!(res_unavail.layout_fallback_reason.is_some());

        let p = model_path.clone();
        let c = Arc::clone(&calls_unavail);
        let _ = engine_unavail
            .resolve_layout_detector_with(
                {
                    let p = p.clone();
                    move |_| Ok(Some(p))
                },
                move |_| {
                    c.fetch_add(1, Ordering::SeqCst);
                    Ok(Arc::new(LayoutDetector::new(p, 0.3)))
                },
            )
            .await;
        assert_eq!(
            calls_unavail.load(Ordering::SeqCst),
            2,
            "LayoutError::Unavailable during detect must invalidate layout cache"
        );

        // Case 2: LayoutError::CorruptModel invalidates cached layout session
        let engine_corrupt = OcrEngine::with_overrides(
            VlmClient::new(0.01),
            Some(Arc::new(FailingLayout(true))),
            Some(dir.path().to_path_buf()),
            None,
        );
        let calls_corrupt = Arc::new(AtomicUsize::new(0));
        let p = model_path.clone();
        let c = Arc::clone(&calls_corrupt);
        let _ = engine_corrupt
            .resolve_layout_detector_with(
                {
                    let p = p.clone();
                    move |_| Ok(Some(p))
                },
                move |_| {
                    c.fetch_add(1, Ordering::SeqCst);
                    Ok(Arc::new(LayoutDetector::new(p, 0.3)))
                },
            )
            .await;
        assert_eq!(calls_corrupt.load(Ordering::SeqCst), 1);

        let res_corrupt = engine_corrupt
            .process_document(&img_path, &settings, &cfg, &cancel, |_, _, _| {})
            .await;
        assert!(res_corrupt.aborted);

        let p = model_path.clone();
        let c = Arc::clone(&calls_corrupt);
        let _ = engine_corrupt
            .resolve_layout_detector_with(
                {
                    let p = p.clone();
                    move |_| Ok(Some(p))
                },
                move |_| {
                    c.fetch_add(1, Ordering::SeqCst);
                    Ok(Arc::new(LayoutDetector::new(p, 0.3)))
                },
            )
            .await;
        assert_eq!(
            calls_corrupt.load(Ordering::SeqCst),
            2,
            "LayoutError::CorruptModel during detect must invalidate layout cache"
        );
    }

    #[test]
    fn retry_sampling_and_selection_rules_enforce_non_regression() {
        let formula = retry_sampling_for_prompt("Formula Recognition:");
        assert_eq!(formula.temperature, Some(0.2));
        assert_eq!(formula.repeat_penalty, Some(1.15));
        assert_eq!(formula.dry_multiplier, Some(0.3));
        assert_eq!(formula.dry_base, Some(1.75));
        assert_eq!(formula.dry_allowed_length, Some(4));
        assert_eq!(formula.dry_penalty_last_n, Some(256));

        for prompt in [
            "OCR:",
            "Table Recognition:",
            "Chart Recognition:",
            "Seal Recognition:",
        ] {
            let s = retry_sampling_for_prompt(prompt);
            assert_eq!(s.temperature, Some(0.2));
            assert_eq!(s.repeat_penalty, Some(1.05));
            assert_eq!(s.dry_multiplier, Some(0.8));
            assert_eq!(s.dry_base, Some(1.75));
            assert_eq!(s.dry_allowed_length, Some(2));
            assert_eq!(s.dry_penalty_last_n, Some(512));
        }

        let pp1 = PostprocessedText {
            text: "abcdefghij".to_string(),
            truncated: true,
            loop_trimmed: true,
        };
        let empty = PostprocessedText {
            text: "   ".to_string(),
            truncated: false,
            loop_trimmed: false,
        };
        assert!(!should_prefer_retry(&pp1, &empty));

        let collapsed = PostprocessedText {
            text: "abcd".to_string(),
            truncated: false,
            loop_trimmed: false,
        };
        assert!(!should_prefer_retry(&pp1, &collapsed));

        let clean_half = PostprocessedText {
            text: "abcde".to_string(),
            truncated: false,
            loop_trimmed: false,
        };
        assert!(should_prefer_retry(&pp1, &clean_half));

        let looped_shorter = PostprocessedText {
            text: "abcdefghij".to_string(),
            truncated: true,
            loop_trimmed: true,
        };
        assert!(!should_prefer_retry(&pp1, &looped_shorter));

        let looped_longer = PostprocessedText {
            text: "abcdefghijk".to_string(),
            truncated: true,
            loop_trimmed: true,
        };
        assert!(should_prefer_retry(&pp1, &looped_longer));

        let pp1_empty = PostprocessedText {
            text: String::new(),
            truncated: true,
            loop_trimmed: true,
        };
        let clean_short = PostprocessedText {
            text: "a".to_string(),
            truncated: false,
            loop_trimmed: false,
        };
        assert!(should_prefer_retry(&pp1_empty, &clean_short));
    }

    async fn spawn_mock_vlm_capture(
        responses: Vec<(u16, String)>,
    ) -> (u16, tokio::task::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let h = tokio::spawn(async move {
            let mut reqs = Vec::new();
            for (code, body) in responses {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 65536];
                let n = sock.read(&mut buf).await.unwrap();
                reqs.push(String::from_utf8_lossy(&buf[..n]).to_string());
                let resp = format!(
                    "HTTP/1.1 {code} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
            reqs
        });
        (port, h)
    }

    #[tokio::test]
    async fn loop_trimmed_triggers_single_retry_with_temperature_in_both_single_and_two_stage() {
        let dir = tempdir().unwrap();
        let img_path = dir.path().join("page.png");
        RgbImage::from_pixel(100, 100, Rgb([200, 200, 200]))
            .save(&img_path)
            .unwrap();

        let looped_content = format!("Intro text. {}", "loop unit line. ".repeat(12));
        let clean_content = "Intro text. Clean recovered content.";
        let looped_body = serde_json::json!({
            "choices": [{"finish_reason": "length", "message": {"role": "assistant", "content": looped_content}}],
            "usage": {"completion_tokens": 50}
        })
        .to_string();
        let clean_body = serde_json::json!({
            "choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": clean_content}}],
            "usage": {"completion_tokens": 12}
        })
        .to_string();

        // Single-stage
        let (port1, srv1) =
            spawn_mock_vlm_capture(vec![(200, looped_body.clone()), (200, clean_body.clone())])
                .await;
        let settings1 = AppSettings {
            port: port1,
            two_stage_layout: false,
            timeout_secs: 30.0,
            max_retries: 0,
            ..Default::default()
        };
        let cfg1 = JobConfig::from_settings(&settings1);
        let cancel = CancellationToken::new();
        let engine1 = OcrEngine::with_overrides(VlmClient::new(0.01), None, None, None);
        let res1 = engine1
            .process_document(&img_path, &settings1, &cfg1, &cancel, |_, _, _| {})
            .await;
        let reqs1 = srv1.await.unwrap();
        assert_eq!(reqs1.len(), 2);
        assert!(reqs1[0].contains("\"temperature\":0.0"));
        assert!(reqs1[1].contains("\"temperature\":0.2"));
        assert_eq!(res1.status, JobStatus::Success);
        assert_eq!(res1.markdown(), clean_content);
        assert_eq!(res1.pages[0].tokens, Some(62));

        // Two-stage
        let (port2, srv2) =
            spawn_mock_vlm_capture(vec![(200, looped_body), (200, clean_body)]).await;
        let settings2 = AppSettings {
            port: port2,
            two_stage_layout: true,
            timeout_secs: 30.0,
            max_retries: 0,
            ..Default::default()
        };
        let cfg2 = JobConfig::from_settings(&settings2);
        let engine2 = OcrEngine::with_overrides(
            VlmClient::new(0.01),
            Some(Arc::new(MockLayout(vec![mock_text_box(
                [10, 10, 80, 80],
                0,
            )]))),
            None,
            None,
        );
        let res2 = engine2
            .process_document(&img_path, &settings2, &cfg2, &cancel, |_, _, _| {})
            .await;
        let reqs2 = srv2.await.unwrap();
        assert_eq!(reqs2.len(), 2);
        assert!(reqs2[0].contains("\"temperature\":0.0"));
        assert!(reqs2[1].contains("\"temperature\":0.2"));
        assert_eq!(res2.status, JobStatus::Success);
        assert_eq!(res2.markdown(), clean_content);
        assert_eq!(res2.pages[0].tokens, Some(62));
    }

    #[tokio::test]
    async fn finish_reason_length_without_repetition_loop_does_not_retry() {
        let dir = tempdir().unwrap();
        let img_path = dir.path().join("page.png");
        RgbImage::from_pixel(100, 100, Rgb([200, 200, 200]))
            .save(&img_path)
            .unwrap();

        let body = serde_json::json!({
            "choices": [{"finish_reason": "length", "message": {"role": "assistant", "content": "Non-repeating long document cut cleanly at token limit."}}],
            "usage": {"completion_tokens": 4096}
        })
        .to_string();
        let (port, srv) = spawn_mock_vlm_capture(vec![(200, body)]).await;
        let settings = AppSettings {
            port,
            two_stage_layout: false,
            timeout_secs: 30.0,
            max_retries: 0,
            ..Default::default()
        };
        let cfg = JobConfig::from_settings(&settings);
        let cancel = CancellationToken::new();
        let engine = OcrEngine::with_overrides(VlmClient::new(0.01), None, None, None);
        let res = engine
            .process_document(&img_path, &settings, &cfg, &cancel, |_, _, _| {})
            .await;
        let reqs = srv.await.unwrap();
        assert_eq!(reqs.len(), 1);
        assert_eq!(res.status, JobStatus::Partial);
        assert!(res.pages[0].truncated);
    }

    #[tokio::test]
    async fn loop_retry_skipped_when_deadline_headroom_insufficient_and_keeps_attempt1_on_retry_error()
     {
        let dir = tempdir().unwrap();
        let img_path = dir.path().join("page.png");
        RgbImage::from_pixel(100, 100, Rgb([200, 200, 200]))
            .save(&img_path)
            .unwrap();

        let looped_content = format!("Keep me. {}", "dup chunk. ".repeat(14));
        let looped_body = serde_json::json!({
            "choices": [{"finish_reason": "length", "message": {"role": "assistant", "content": looped_content}}],
            "usage": {"completion_tokens": 30}
        })
        .to_string();

        // 1. Insufficient deadline headroom: single-stage timeout=3.0 -> budget=6.0 < 10.0
        let (port1, srv1) = spawn_mock_vlm_capture(vec![(200, looped_body.clone())]).await;
        let settings1 = AppSettings {
            port: port1,
            two_stage_layout: false,
            timeout_secs: 3.0,
            max_retries: 0,
            ..Default::default()
        };
        let cfg1 = JobConfig::from_settings(&settings1);
        let cancel = CancellationToken::new();
        let engine1 = OcrEngine::with_overrides(VlmClient::new(0.01), None, None, None);
        let res1 = engine1
            .process_document(&img_path, &settings1, &cfg1, &cancel, |_, _, _| {})
            .await;
        let reqs1 = srv1.await.unwrap();
        assert_eq!(reqs1.len(), 1);
        assert_eq!(res1.status, JobStatus::Partial);
        assert!(res1.markdown().starts_with("Keep me."));

        // 2. Attempt 2 HTTP 500 error keeps Attempt 1 Partial instead of downgrading to Failed
        let (port2, srv2) =
            spawn_mock_vlm_capture(vec![(200, looped_body), (500, "internal error".into())]).await;
        let settings2 = AppSettings {
            port: port2,
            two_stage_layout: false,
            timeout_secs: 30.0,
            max_retries: 0,
            ..Default::default()
        };
        let cfg2 = JobConfig::from_settings(&settings2);
        let engine2 = OcrEngine::with_overrides(VlmClient::new(0.01), None, None, None);
        let res2 = engine2
            .process_document(&img_path, &settings2, &cfg2, &cancel, |_, _, _| {})
            .await;
        let reqs2 = srv2.await.unwrap();
        assert_eq!(reqs2.len(), 2);
        assert_eq!(res2.status, JobStatus::Partial);
        assert!(res2.markdown().starts_with("Keep me."));
    }

    #[test]
    fn page_result_json_omits_blocks_field() {
        let pr = PageResult {
            page_num: 1,
            markdown: "hello".into(),
            latency: 0.1,
            status: JobStatus::Success,
            error: None,
            truncated: false,
            tokens: Some(5),
            blocks: vec![PageBlock::Markdown {
                text: "hello".into(),
                alignment: Some(BlockAlignment::Center),
            }],
        };
        let json = serde_json::to_value(&pr).expect("serialize PageResult");
        assert!(
            json.get("blocks").is_none(),
            "PageResult JSON must omit blocks: {json}"
        );
    }

    #[test]
    fn crop_budget_enforces_4mb_single_and_15mb_doc_limits() {
        assert_eq!(MAX_DOC_IMAGE_BYTES, 15 * 1024 * 1024);
        assert_eq!(MAX_SINGLE_CROP_BYTES, 4 * 1024 * 1024);

        let mut used = 0usize;
        assert!(!accept_crop_within_budget(
            &mut used,
            MAX_SINGLE_CROP_BYTES + 1,
            MAX_SINGLE_CROP_BYTES,
            MAX_DOC_IMAGE_BYTES
        ));
        assert_eq!(used, 0);

        assert!(accept_crop_within_budget(
            &mut used,
            MAX_SINGLE_CROP_BYTES,
            MAX_SINGLE_CROP_BYTES,
            MAX_DOC_IMAGE_BYTES
        ));
        assert!(accept_crop_within_budget(
            &mut used,
            MAX_SINGLE_CROP_BYTES,
            MAX_SINGLE_CROP_BYTES,
            MAX_DOC_IMAGE_BYTES
        ));
        assert!(accept_crop_within_budget(
            &mut used,
            MAX_SINGLE_CROP_BYTES,
            MAX_SINGLE_CROP_BYTES,
            MAX_DOC_IMAGE_BYTES
        ));
        assert_eq!(used, 12 * 1024 * 1024);

        // 3 MB fits; 3 MB + 1 does not
        assert!(!accept_crop_within_budget(
            &mut used,
            3 * 1024 * 1024 + 1,
            MAX_SINGLE_CROP_BYTES,
            MAX_DOC_IMAGE_BYTES
        ));
        assert_eq!(used, 12 * 1024 * 1024);
        assert!(accept_crop_within_budget(
            &mut used,
            3 * 1024 * 1024,
            MAX_SINGLE_CROP_BYTES,
            MAX_DOC_IMAGE_BYTES
        ));
        assert_eq!(used, MAX_DOC_IMAGE_BYTES);
        assert!(!accept_crop_within_budget(
            &mut used,
            1,
            MAX_SINGLE_CROP_BYTES,
            MAX_DOC_IMAGE_BYTES
        ));
    }

    #[tokio::test]
    async fn image_only_page_skips_vlm_and_emits_image_block() {
        let dir = tempdir().unwrap();
        let img_path = dir.path().join("figure_only.png");
        let mut img = RgbImage::new(200, 200);
        for (x, y, p) in img.enumerate_pixels_mut() {
            *p = Rgb([(x % 255) as u8, (y % 255) as u8, ((x + y) % 255) as u8]);
        }
        img.save(&img_path).unwrap();

        let fig_box = LayoutBox {
            label: "image".into(),
            class_id: 14,
            score: 0.92,
            bbox: [20, 20, 140, 120],
            quad: [[20.0, 20.0], [140.0, 20.0], [140.0, 120.0], [20.0, 120.0]],
            reading_order: 0,
        };
        let settings = AppSettings {
            port: 1, // unreachable: any VLM call fails loudly
            two_stage_layout: true,
            ..Default::default()
        };
        let cfg = JobConfig::from_settings(&settings);
        let cancel = CancellationToken::new();
        let engine = OcrEngine::with_overrides(
            VlmClient::new(0.01),
            Some(Arc::new(MockLayout(vec![fig_box]))),
            None,
            None,
        );
        let res = engine
            .process_document(&img_path, &settings, &cfg, &cancel, |_, _, _| {})
            .await;

        assert_eq!(res.status, JobStatus::Success);
        assert_eq!(res.pages.len(), 1);
        let p = &res.pages[0];
        assert_eq!(p.status, JobStatus::Success);
        assert_eq!(p.markdown, "");
        assert_eq!(p.tokens, Some(0));
        assert_eq!(p.blocks.len(), 1);
        match &p.blocks[0] {
            PageBlock::Image {
                bytes,
                format,
                width_px,
                height_px,
                ..
            } => {
                assert_eq!(*format, EmbeddedImageFormat::Jpeg);
                assert!(bytes.starts_with(&[0xFF, 0xD8, 0xFF]));
                assert_eq!(*width_px, 120);
                assert_eq!(*height_px, 100);
            }
            other => panic!("expected PageBlock::Image, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn crop_budget_exhaustion_skips_crop_gracefully_without_failing_page() {
        let mut img = RgbImage::new(200, 200);
        for (x, y, p) in img.enumerate_pixels_mut() {
            *p = Rgb([(x % 255) as u8, (y % 255) as u8, ((x * 3) % 255) as u8]);
        }
        let img = Arc::new(img);
        let img_box = LayoutBox {
            label: "image".into(),
            class_id: 14,
            score: 0.9,
            bbox: [10, 10, 150, 150],
            quad: [[10.0, 10.0], [150.0, 10.0], [150.0, 150.0], [10.0, 150.0]],
            reading_order: 0,
        };
        let mut used = 100usize;
        let encoded =
            encode_embedded_image_crop(Arc::clone(&img), &img_box, 1, &mut used, 10, 100).await;
        assert!(
            encoded.is_none(),
            "crop exceeding tight doc budget must skip"
        );
        assert_eq!(used, 100);

        let mut used2 = 0usize;
        let encoded_single =
            encode_embedded_image_crop(Arc::clone(&img), &img_box, 1, &mut used2, 10, 10_000).await;
        assert!(
            encoded_single.is_none(),
            "crop exceeding tight single-crop cap must skip"
        );
        assert_eq!(used2, 0);
    }

    #[tokio::test]
    async fn mixed_text_and_image_interleaving_tie_breaks_aligns_and_guards_failed_region() {
        let dir = tempdir().unwrap();
        let img_path = dir.path().join("mixed_page.png");
        let mut img = RgbImage::new(1000, 1000);
        for (x, y, p) in img.enumerate_pixels_mut() {
            *p = Rgb([(x % 255) as u8, (y % 255) as u8, ((x + y) % 255) as u8]);
        }
        img.save(&img_path).unwrap();

        let make_box = |label: &str, class_id: usize, bbox: [i32; 4], reading_order: usize| {
            let [x1, y1, x2, y2] = bbox;
            LayoutBox {
                label: label.into(),
                class_id,
                score: 0.92,
                bbox,
                quad: [
                    [x1 as f32, y1 as f32],
                    [x2 as f32, y1 as f32],
                    [x2 as f32, y2 as f32],
                    [x1 as f32, y2 as f32],
                ],
                reading_order,
            }
        };

        // Centered doc_title (ro=0, orig_idx=0), qualifying image with tied ro=1 (orig_idx=1),
        // body text with tied ro=1 (orig_idx=2), second body text (ro=2, orig_idx=3),
        // and centered doc_title (ro=3, orig_idx=4) whose VLM request returns 500 (RegionStatus::Failed).
        let boxes = vec![
            make_box("doc_title", 6, [300, 50, 700, 120], 0),
            make_box("image", 14, [200, 150, 800, 350], 1),
            make_box("text", 22, [100, 380, 900, 520], 1),
            make_box("text", 22, [100, 550, 900, 700], 2),
            make_box("doc_title", 6, [300, 750, 700, 820], 3),
        ];

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            let responses = [
                (200, "# Centered Title"),
                (200, "First body paragraph."),
                (200, "Second body paragraph."),
                (500, ""),
            ];
            for (status, content) in responses {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 65536];
                let _ = sock.read(&mut buf).await;
                let resp = if status == 200 {
                    let body = format!(
                        r#"{{"choices":[{{"finish_reason":"stop","message":{{"role":"assistant","content":"{content}"}}}}],"usage":{{"completion_tokens":5}}}}"#
                    );
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else {
                    "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_string()
                };
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
        });

        let settings = AppSettings {
            port,
            two_stage_layout: true,
            max_retries: 0,
            ..Default::default()
        };
        let cfg = JobConfig::from_settings(&settings);
        let cancel = CancellationToken::new();
        let engine = OcrEngine::with_overrides(
            VlmClient::new(0.01),
            Some(Arc::new(MockLayout(boxes))),
            None,
            None,
        );
        let res = engine
            .process_document(&img_path, &settings, &cfg, &cancel, |_, _, _| {})
            .await;
        srv.await.unwrap();

        assert_eq!(res.status, JobStatus::Partial);
        let p = &res.pages[0];
        assert_eq!(p.blocks.len(), 5);

        match &p.blocks[0] {
            PageBlock::Markdown { text, alignment } => {
                assert_eq!(text, "# Centered Title");
                assert_eq!(*alignment, Some(BlockAlignment::Center));
            }
            other => panic!("expected centered title at blocks[0], got {other:?}"),
        }
        // Tie-breaker: image (orig_idx=1) precedes text (orig_idx=2) when both have reading_order=1
        match &p.blocks[1] {
            PageBlock::Image {
                bytes, format, alt, ..
            } => {
                assert_eq!(*format, EmbeddedImageFormat::Jpeg);
                assert!(bytes.starts_with(&[0xFF, 0xD8, 0xFF]));
                assert_eq!(alt, "Figure 1");
            }
            other => panic!("expected Figure 1 at blocks[1], got {other:?}"),
        }
        match &p.blocks[2] {
            PageBlock::Markdown { text, alignment } => {
                assert_eq!(text, "First body paragraph.");
                assert_eq!(*alignment, None);
            }
            other => panic!("expected first body at blocks[2], got {other:?}"),
        }
        match &p.blocks[3] {
            PageBlock::Markdown { text, alignment } => {
                assert_eq!(text, "Second body paragraph.");
                assert_eq!(*alignment, None);
            }
            other => panic!("expected second body at blocks[3], got {other:?}"),
        }
        // Failed centered doc_title must NOT receive BlockAlignment::Center
        match &p.blocks[4] {
            PageBlock::Markdown { text, alignment } => {
                assert!(text.contains("failed:"), "got: {text}");
                assert_eq!(*alignment, None);
            }
            other => panic!("expected failed-region banner at blocks[4], got {other:?}"),
        }

        // PromptMode::Table leaves blocks empty even when table + image boxes exist
        let (table_port, table_srv) = spawn_mock_vlm(1, "<table><tr><td>A</td></tr></table>").await;
        let table_boxes = vec![
            make_box("table", 21, [100, 100, 300, 200], 0),
            make_box("image", 14, [200, 450, 800, 700], 1),
        ];
        let table_settings = AppSettings {
            port: table_port,
            two_stage_layout: true,
            prompt_mode: PromptMode::Table,
            ..Default::default()
        };
        let table_cfg = JobConfig::from_settings(&table_settings);
        let table_engine = OcrEngine::with_overrides(
            VlmClient::new(0.01),
            Some(Arc::new(MockLayout(table_boxes))),
            None,
            None,
        );
        let table_res = table_engine
            .process_document(
                &img_path,
                &table_settings,
                &table_cfg,
                &cancel,
                |_, _, _| {},
            )
            .await;
        table_srv.await.unwrap();
        assert_eq!(table_res.status, JobStatus::Success);
        assert!(table_res.pages[0].blocks.is_empty());
    }
}
