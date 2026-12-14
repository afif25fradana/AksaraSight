use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

use crate::constants::{DEFAULT_JPEG_QUALITY, DEFAULT_MAX_IMAGE_DIMENSION};
use crate::ocr::formatter::{convert_otsl_to_html, has_otsl_tags, trim_repetition_loop};
use crate::ocr::layout::{
    LayoutBackend, LayoutDetector, LayoutError, MAX_REGIONS_PER_PAGE, RegionResult, RegionStatus,
    crop_region, is_blank_page, select_regions_for_mode, stitch_regions,
};
use crate::ocr::pdf_pipeline::{ingest_document, rgb_to_jpeg_data_url};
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageResult {
    pub page_num: u32,
    pub markdown: String,
    pub latency: f64,
    pub status: JobStatus,
    pub error: Option<String>,
    pub truncated: bool,
    pub tokens: Option<u64>,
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

fn postprocess_text(raw: &str, raw_truncated: bool, is_table: bool) -> (String, bool) {
    let (trimmed, loop_trimmed) = trim_repetition_loop(raw, raw_truncated);
    let truncated = raw_truncated || loop_trimmed;
    let final_text = if is_table || has_otsl_tags(&trimmed) {
        convert_otsl_to_html(&trimmed)
    } else {
        trimmed
    };
    (final_text, truncated)
}

pub struct OcrEngine {
    vlm: VlmClient,
    layout_override: Option<Arc<dyn LayoutBackend>>,
    layout_models_dir_override: Option<PathBuf>,
    pdfium_dll_override: Option<PathBuf>,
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
        let endpoint = settings.local_endpoint();
        let timeout_secs = if settings.timeout_secs.is_finite() {
            settings.timeout_secs.clamp(1.0, 600.0)
        } else {
            60.0
        };
        let max_retries = settings.max_retries;
        let max_tokens = settings.max_tokens;

        // Resolve Stage 1 layout detector when two-stage is enabled
        let mut detector: Option<Arc<dyn LayoutBackend>> = None;
        if config.two_stage_layout {
            if let Some(ref injected) = self.layout_override {
                detector = Some(Arc::clone(injected));
            } else {
                match get_local_layout_model_path(
                    self.layout_models_dir_override.as_deref(),
                    true,
                ) {
                    Ok(Some(path)) => {
                        let det = LayoutDetector::new(path, 0.3);
                        match det.ensure_session() {
                            Ok(()) => detector = Some(Arc::new(det)),
                            Err(LayoutError::CorruptModel(_, reason)) => {
                                result.aborted = true;
                                result.error = Some(format!("Layout model corrupt: {reason}"));
                                result.total_duration = start_time.elapsed().as_secs_f64();
                                result.resolve_status();
                                return result;
                            }
                            Err(err) => {
                                result.layout_fallback_reason = Some(err.to_string());
                            }
                        }
                    }
                    Ok(None) => {
                        result.layout_fallback_reason = Some(
                            "Layout model not cached; fell back to single-stage OCR".to_string(),
                        );
                    }
                    Err(DownloaderError::CorruptLayoutModel { reason, .. }) => {
                        result.aborted = true;
                        result.error = Some(reason);
                        result.total_duration = start_time.elapsed().as_secs_f64();
                        result.resolve_status();
                        return result;
                    }
                    Err(err) => {
                        result.layout_fallback_reason = Some(err.to_string());
                    }
                }
            }
        }

        let use_two_stage = detector.is_some();
        let pages = match ingest_document(
            source,
            config.dpi,
            config.max_image_dimension.clamp(512, DEFAULT_MAX_IMAGE_DIMENSION.max(8192)),
            use_two_stage,
            config.max_pages,
            self.pdfium_dll_override.as_deref(),
        ) {
            Ok(p) => p,
            Err(err) => {
                result.error = Some(err.to_string());
                result.total_duration = start_time.elapsed().as_secs_f64();
                result.resolve_status();
                return result;
            }
        };

        for page in pages {
            if cancel.is_cancelled() {
                result.cancelled = true;
                result.error = Some(format!(
                    "Processing cancelled by user after page {}",
                    result.pages.len()
                ));
                break;
            }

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
                });
            } else if let Some(ref b64) = page.image_b64 {
                if let (Some(det), Some(rgb)) = (&detector, &page.rgb_image) {
                    let t_lay = Instant::now();
                    match det.detect(rgb) {
                        Ok(all_boxes) => {
                            let layout_latency = t_lay.elapsed().as_secs_f64();
                            if all_boxes.is_empty() {
                                if is_blank_page(rgb, 2.0) {
                                    page_res = Some(PageResult {
                                        page_num: page.page_num,
                                        markdown: String::new(),
                                        latency: layout_latency,
                                        status: JobStatus::Success,
                                        error: None,
                                        truncated: false,
                                        tokens: None,
                                    });
                                }
                            } else {
                                let mut matching = select_regions_for_mode(&all_boxes, config.prompt_mode);
                                if matching.is_empty() && config.prompt_mode != PromptMode::Text {
                                    page_res = Some(PageResult {
                                        page_num: page.page_num,
                                        markdown: String::new(),
                                        latency: layout_latency,
                                        status: JobStatus::Success,
                                        error: None,
                                        truncated: false,
                                        tokens: None,
                                    });
                                } else if !matching.is_empty() {
                                    let mut omitted_regions = 0usize;
                                    if matching.len() > MAX_REGIONS_PER_PAGE {
                                        omitted_regions = matching.len() - MAX_REGIONS_PER_PAGE;
                                        matching.truncate(MAX_REGIONS_PER_PAGE);
                                    }

                                    let page_budget_secs =
                                        timeout_secs.max((timeout_secs * 4.0).min(600.0));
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
                                            for (rem_i, rem_box) in matching[idx..].iter().enumerate() {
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
                                                    raw_json: None,
                                                });
                                            }
                                            break;
                                        }

                                        let remaining = page_deadline.duration_since(now).as_secs_f64();
                                        let reg_timeout = timeout_secs.min(remaining.max(1.0));
                                        let reg_b64 = match crop_region(rgb, rbox.bbox, 4)
                                            .and_then(|c| rgb_to_jpeg_data_url(&c, DEFAULT_JPEG_QUALITY).map_err(|e| LayoutError::Unavailable(e.to_string())))
                                        {
                                            Ok(s) => s,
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
                                                    raw_json: None,
                                                });
                                                continue;
                                            }
                                        };

                                        let sampling = sampling_for_prompt(&rbox.prompt);
                                        match self
                                            .vlm
                                            .complete(
                                                &endpoint,
                                                &reg_b64,
                                                &rbox.prompt,
                                                max_tokens,
                                                reg_timeout,
                                                max_retries,
                                                &sampling,
                                                cancel,
                                            )
                                            .await
                                        {
                                            Ok(comp) => {
                                                total_tokens += comp.completion_tokens.unwrap_or(0);
                                                let is_tbl = rbox.category == "table"
                                                    || rbox.prompt == "Table Recognition:";
                                                let (clean_md, trunc) = postprocess_text(
                                                    &comp.text,
                                                    comp.truncated,
                                                    is_tbl,
                                                );
                                                region_results.push(RegionResult {
                                                    box_info: rbox.clone(),
                                                    markdown: clean_md,
                                                    latency: comp.latency_secs,
                                                    status: if trunc {
                                                        RegionStatus::Partial
                                                    } else {
                                                        RegionStatus::Success
                                                    },
                                                    truncated: trunc,
                                                    error: None,
                                                    raw_json: Some(comp.raw_json),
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
                                                    raw_json: None,
                                                });
                                            }
                                        }
                                    }

                                    if result.cancelled || result.aborted {
                                        if let Some(pr) = page_res {
                                            result.pages.push(pr);
                                            on_page(page.page_num, page.total_pages, result.pages.last().unwrap());
                                        }
                                        break;
                                    }

                                    let mut stitched = stitch_regions(&region_results);
                                    if omitted_regions > 0 {
                                        let note = format!(
                                            "> [Layout warning: omitted {omitted_regions} additional region(s) beyond MAX_REGIONS_PER_PAGE={MAX_REGIONS_PER_PAGE}]"
                                        );
                                        if stitched.is_empty() {
                                            stitched = note;
                                        } else {
                                            stitched = format!("{stitched}\n\n{note}");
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
                                    let sum_lat: f64 =
                                        layout_latency + region_results.iter().map(|r| r.latency).sum::<f64>();
                                    page_res = Some(PageResult {
                                        page_num: page.page_num,
                                        markdown: stitched,
                                        latency: sum_lat,
                                        status: p_status,
                                        error: page_error,
                                        truncated: any_trunc,
                                        tokens: Some(total_tokens),
                                    });
                                }
                            }
                        }
                        Err(LayoutError::CorruptModel(_, reason)) => {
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
                            });
                        }
                        Err(err) => {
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
                        on_page(page.page_num, page.total_pages, result.pages.last().unwrap());
                    }
                    break;
                }

                // Single-stage fallback or full-page VLM path
                if page_res.is_none() {
                    let prompt = config.prompt_mode.preset_prompt();
                    let sampling = sampling_for_prompt(prompt);
                    match self
                        .vlm
                        .complete(
                            &endpoint,
                            b64,
                            prompt,
                            max_tokens,
                            timeout_secs,
                            max_retries,
                            &sampling,
                            cancel,
                        )
                        .await
                    {
                        Ok(comp) => {
                            let (clean_md, trunc) = postprocess_text(
                                &comp.text,
                                comp.truncated,
                                config.prompt_mode == PromptMode::Table,
                            );
                            page_res = Some(PageResult {
                                page_num: page.page_num,
                                markdown: clean_md,
                                latency: comp.latency_secs,
                                status: if trunc {
                                    JobStatus::Partial
                                } else {
                                    JobStatus::Success
                                },
                                error: None,
                                truncated: trunc,
                                tokens: comp.completion_tokens,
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
                            };
                            result.pages.push(pr);
                            on_page(page.page_num, page.total_pages, result.pages.last().unwrap());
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
                            });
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
    use crate::ocr::layout::LayoutBox;
    use image::{Rgb, RgbImage};
    use std::fs;
    use tempfile::tempdir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    struct MockLayout(Vec<LayoutBox>);
    impl LayoutBackend for MockLayout {
        fn detect(&self, _img: &RgbImage) -> Result<Vec<LayoutBox>, LayoutError> {
            Ok(self.0.clone())
        }
    }

    async fn spawn_mock_vlm(count: usize, content: &'static str) -> (u16, tokio::task::JoinHandle<()>) {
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

        let engine = OcrEngine::with_overrides(
            VlmClient::new(0.01),
            None,
            Some(empty_layout_dir),
            None,
        );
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
        let engine =
            OcrEngine::with_overrides(VlmClient::new(0.01), None, Some(layout_dir), None);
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
            .map(|i| LayoutBox {
                index: i,
                label: "text".into(),
                category: "text".into(),
                bbox: [10, 10, 50, 50],
                confidence: 0.9,
                reading_order: i as i32,
                prompt: "OCR:".into(),
            })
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
        assert!(cap_res.markdown().contains("omitted 5 additional region(s)"));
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

        let boxes: Vec<LayoutBox> = (0..2)
            .map(|i| LayoutBox {
                index: i,
                label: "text".into(),
                category: "text".into(),
                bbox: [10, 10, 80, 80],
                confidence: 0.9,
                reading_order: i as i32,
                prompt: "OCR:".into(),
            })
            .collect();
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
}
