use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::ocr::docx_export::ExportPage;
use crate::ocr::engine::{JobStatus, OcrResult, PageBlock, PageResult};
use crate::settings::PromptMode;

pub const MAX_STORED_JOBS: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnqueueError {
    NotFound,
    AlreadyProcessing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum QueueDocStatus {
    #[serde(rename = "Not extracted")]
    NotExtracted,
    #[serde(rename = "Waiting")]
    Waiting,
    #[serde(rename = "Processing")]
    Processing,
    #[serde(rename = "Done")]
    Done,
    #[serde(rename = "Truncated")]
    Truncated,
    #[serde(rename = "Failed")]
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageExtractionDto {
    pub page_number: u32,
    pub text: String,
    pub is_truncated: bool,
    pub error: Option<String>,
    pub status: String,
    pub latency: f64,
    pub tokens: u64,
    pub embedded_image_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentItemDto {
    pub id: String,
    pub name: String,
    pub path: String,
    pub pages: u32,
    pub processed_pages: u32,
    pub current_page: u32,
    pub size: String,
    pub status: QueueDocStatus,
    pub status_note: Option<String>,
    pub extracted_text: String,
    pub pages_data: HashMap<u32, PageExtractionDto>,
    pub prompt_mode: PromptMode,
    pub queue_position: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct StoredDocument {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    pub page_count: u32,
    pub size_label: String,
    pub status: QueueDocStatus,
    pub status_note: Option<String>,
    pub prompt_mode: PromptMode,
    pub dpi: u16,
    pub pages_data: HashMap<u32, PageResult>,
    pub cancel_token: CancellationToken,
}

pub fn page_result_to_dto(p: &PageResult) -> PageExtractionDto {
    PageExtractionDto {
        page_number: p.page_num,
        text: p.markdown.clone(),
        is_truncated: p.truncated,
        error: p.error.clone(),
        status: match p.status {
            JobStatus::Success => "SUCCESS",
            JobStatus::Partial => "PARTIAL",
            JobStatus::Failed => "FAILED",
            JobStatus::Cancelled => "CANCELLED",
        }
        .to_string(),
        latency: p.latency,
        tokens: p.tokens.unwrap_or(0),
        embedded_image_count: p
            .blocks
            .iter()
            .filter(|b| matches!(b, PageBlock::Image { .. }))
            .count(),
    }
}

impl StoredDocument {
    pub fn to_dto(&self) -> DocumentItemDto {
        self.to_dto_with_position(None)
    }

    fn valid_sorted_markdown_pages(&self, page_number: Option<u32>) -> Vec<&PageResult> {
        let mut sorted: Vec<&PageResult> = self
            .pages_data
            .values()
            .filter(|p| {
                matches!(p.status, JobStatus::Success | JobStatus::Partial)
                    && !p.markdown.trim().is_empty()
                    && page_number.is_none_or(|n| p.page_num == n)
            })
            .collect();
        sorted.sort_by_key(|p| p.page_num);
        sorted
    }

    fn valid_sorted_docx_pages(&self, page_number: Option<u32>) -> Vec<&PageResult> {
        let mut sorted: Vec<&PageResult> = self
            .pages_data
            .values()
            .filter(|p| {
                matches!(p.status, JobStatus::Success | JobStatus::Partial)
                    && (!p.markdown.trim().is_empty() || !p.blocks.is_empty())
                    && page_number.is_none_or(|n| p.page_num == n)
            })
            .collect();
        sorted.sort_by_key(|p| p.page_num);
        sorted
    }

    pub fn to_dto_with_position(&self, queue_position: Option<usize>) -> DocumentItemDto {
        let extracted_text = self
            .valid_sorted_markdown_pages(None)
            .into_iter()
            .map(|p| p.markdown.as_str())
            .collect::<Vec<_>>()
            .join("\n\n---\n\n");

        let pages_dto = self
            .pages_data
            .iter()
            .map(|(&num, p)| (num, page_result_to_dto(p)))
            .collect();

        DocumentItemDto {
            id: self.id.clone(),
            name: self.name.clone(),
            path: self.path.to_string_lossy().to_string(),
            pages: self.page_count,
            processed_pages: self.pages_data.len() as u32,
            current_page: 1,
            size: self.size_label.clone(),
            status: self.status,
            status_note: self.status_note.clone(),
            extracted_text,
            pages_data: pages_dto,
            prompt_mode: self.prompt_mode,
            queue_position,
        }
    }
}

#[derive(Default)]
struct QueueInner {
    docs: Vec<StoredDocument>,
    pending: VecDeque<String>,
}

pub struct DocumentRegistry {
    inner: Mutex<QueueInner>,
}

impl Default for DocumentRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl DocumentRegistry {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(QueueInner::default()),
        }
    }

    pub fn insert(&self, doc: StoredDocument) -> DocumentItemDto {
        let dto = doc.to_dto();
        let mut inner = self.inner.lock().expect("queue lock");
        inner.docs.push(doc);
        if inner.docs.len() > MAX_STORED_JOBS
            && let Some(pos) = inner.docs.iter().position(|d| {
                matches!(
                    d.status,
                    QueueDocStatus::Done | QueueDocStatus::Truncated | QueueDocStatus::Failed
                )
            })
        {
            inner.docs.remove(pos);
        }
        dto
    }

    #[cfg(test)]
    pub fn get_path(&self, doc_id: &str) -> Option<PathBuf> {
        let inner = self.inner.lock().expect("queue lock");
        inner
            .docs
            .iter()
            .find(|d| d.id == doc_id)
            .map(|d| d.path.clone())
    }

    pub fn get_preview_target(&self, doc_id: &str) -> Option<(PathBuf, u32)> {
        let inner = self.inner.lock().expect("queue lock");
        inner
            .docs
            .iter()
            .find(|d| d.id == doc_id)
            .map(|d| (d.path.clone(), d.page_count))
    }

    #[cfg(test)]
    pub fn get_dto(&self, doc_id: &str) -> Option<DocumentItemDto> {
        let inner = self.inner.lock().expect("queue lock");
        let pos = inner
            .pending
            .iter()
            .position(|id| id == doc_id)
            .map(|i| i + 1);
        inner
            .docs
            .iter()
            .find(|d| d.id == doc_id)
            .map(|d| d.to_dto_with_position(pos))
    }

    pub fn list(&self) -> Vec<DocumentItemDto> {
        let inner = self.inner.lock().expect("queue lock");
        inner
            .docs
            .iter()
            .map(|d| {
                let pos = inner
                    .pending
                    .iter()
                    .position(|id| id == &d.id)
                    .map(|i| i + 1);
                d.to_dto_with_position(pos)
            })
            .collect()
    }

    pub fn enqueue_with_options(
        &self,
        doc_id: &str,
        prompt_mode: PromptMode,
        dpi: u16,
    ) -> Result<(), EnqueueError> {
        let mut inner = self.inner.lock().expect("queue lock");
        let Some(d) = inner.docs.iter_mut().find(|d| d.id == doc_id) else {
            return Err(EnqueueError::NotFound);
        };
        match d.status {
            QueueDocStatus::Processing => Err(EnqueueError::AlreadyProcessing),
            QueueDocStatus::Waiting => {
                d.prompt_mode = prompt_mode;
                d.dpi = dpi;
                d.status_note = None;
                if !inner.pending.iter().any(|id| id == doc_id) {
                    inner.pending.push_back(doc_id.to_string());
                }
                Ok(())
            }
            _ => {
                d.prompt_mode = prompt_mode;
                d.dpi = dpi;
                d.status = QueueDocStatus::Waiting;
                d.status_note = None;
                d.cancel_token = CancellationToken::new();
                if !inner.pending.iter().any(|id| id == doc_id) {
                    inner.pending.push_back(doc_id.to_string());
                }
                Ok(())
            }
        }
    }

    pub fn pop_next_pending(
        &self,
    ) -> Option<(String, PathBuf, PromptMode, u16, CancellationToken)> {
        let mut inner = self.inner.lock().expect("queue lock");
        while let Some(doc_id) = inner.pending.pop_front() {
            if let Some(d) = inner.docs.iter_mut().find(|d| d.id == doc_id) {
                d.status = QueueDocStatus::Processing;
                d.status_note = None;
                d.pages_data.clear();
                return Some((
                    d.id.clone(),
                    d.path.clone(),
                    d.prompt_mode,
                    d.dpi,
                    d.cancel_token.clone(),
                ));
            }
        }
        None
    }

    pub fn record_page(&self, doc_id: &str, page: PageResult) -> Option<PageExtractionDto> {
        let mut inner = self.inner.lock().expect("queue lock");
        let d = inner.docs.iter_mut().find(|d| d.id == doc_id)?;
        let dto = page_result_to_dto(&page);
        d.pages_data.insert(page.page_num, page);
        Some(dto)
    }

    pub fn finish_document(
        &self,
        doc_id: &str,
        result: OcrResult,
    ) -> Option<(QueueDocStatus, Option<String>)> {
        let mut inner = self.inner.lock().expect("queue lock");
        let d = inner.docs.iter_mut().find(|d| d.id == doc_id)?;
        let (status, note) = match result.status {
            JobStatus::Success => (QueueDocStatus::Done, result.layout_fallback_reason.clone()),
            JobStatus::Partial => (
                QueueDocStatus::Truncated,
                result.error.clone().or_else(|| {
                    if result.pages.iter().any(|p| p.truncated) {
                        Some("Some pages were truncated at the token limit".to_string())
                    } else {
                        Some("Some pages failed or were partially extracted".to_string())
                    }
                }),
            ),
            JobStatus::Cancelled => {
                let st = if d.pages_data.is_empty() {
                    QueueDocStatus::NotExtracted
                } else {
                    QueueDocStatus::Truncated
                };
                (st, Some("Job cancelled".to_string()))
            }
            JobStatus::Failed => (
                QueueDocStatus::Failed,
                result
                    .error
                    .clone()
                    .or_else(|| Some("Extraction failed".to_string())),
            ),
        };
        d.status = status;
        d.status_note = note.clone();
        Some((status, note))
    }

    pub fn fail_document(
        &self,
        doc_id: &str,
        error: String,
    ) -> Option<(QueueDocStatus, Option<String>)> {
        let mut inner = self.inner.lock().expect("queue lock");
        let d = inner.docs.iter_mut().find(|d| d.id == doc_id)?;
        d.status = QueueDocStatus::Failed;
        d.status_note = Some(error.clone());
        Some((QueueDocStatus::Failed, Some(error)))
    }

    pub fn get_export_markdown_scoped(
        &self,
        doc_id: &str,
        page_number: Option<u32>,
        include_page_breaks: bool,
    ) -> Option<(String, String)> {
        let inner = self.inner.lock().expect("queue lock");
        let d = inner.docs.iter().find(|d| d.id == doc_id)?;
        let sorted = d.valid_sorted_markdown_pages(page_number);

        let separator = if include_page_breaks {
            "\n\n---\n\n"
        } else {
            "\n\n"
        };
        let markdown = sorted
            .into_iter()
            .map(|p| p.markdown.as_str())
            .collect::<Vec<_>>()
            .join(separator);

        Some((d.name.clone(), markdown))
    }

    /// Returns `(doc_name, sorted_valid_pages)` for `.docx` export.
    /// Filters to `JobStatus::Success | JobStatus::Partial` with non-whitespace markdown
    /// or non-empty blocks (image-only pages), sorted ascending by `page_num`.
    #[cfg(test)]
    pub fn get_export_pages(&self, doc_id: &str) -> Option<(String, Vec<ExportPage>)> {
        self.get_export_pages_scoped(doc_id, None)
    }

    pub fn get_export_pages_scoped(
        &self,
        doc_id: &str,
        page_number: Option<u32>,
    ) -> Option<(String, Vec<ExportPage>)> {
        let inner = self.inner.lock().expect("queue lock");
        let d = inner.docs.iter().find(|d| d.id == doc_id)?;
        let sorted = d.valid_sorted_docx_pages(page_number);

        let pages = sorted
            .into_iter()
            .map(|p| ExportPage {
                page_num: p.page_num,
                markdown: p.markdown.clone(),
                status: p.status,
                blocks: p.blocks.clone(),
            })
            .collect();

        Some((d.name.clone(), pages))
    }

    pub fn cancel(&self, doc_id: &str) -> bool {
        let mut inner = self.inner.lock().expect("queue lock");
        inner.pending.retain(|id| id != doc_id);
        if let Some(d) = inner.docs.iter_mut().find(|d| d.id == doc_id) {
            d.cancel_token.cancel();
            if d.status == QueueDocStatus::Waiting {
                d.status = QueueDocStatus::NotExtracted;
                d.status_note = Some("Job cancelled".to_string());
            }
            return true;
        }
        false
    }

    pub fn remove(&self, doc_id: &str) -> bool {
        let mut inner = self.inner.lock().expect("queue lock");
        inner.pending.retain(|id| id != doc_id);
        if let Some(d) = inner.docs.iter().find(|d| d.id == doc_id) {
            d.cancel_token.cancel();
        }
        let before = inner.docs.len();
        inner.docs.retain(|d| d.id != doc_id);
        inner.docs.len() != before
    }

    pub fn clear_finished(&self) -> usize {
        let mut inner = self.inner.lock().expect("queue lock");
        let before = inner.docs.len();
        inner.docs.retain(|d| {
            !matches!(
                d.status,
                QueueDocStatus::Done | QueueDocStatus::Truncated | QueueDocStatus::Failed
            )
        });
        before - inner.docs.len()
    }

    pub fn has_active_job(&self) -> bool {
        let inner = self.inner.lock().expect("queue lock");
        !inner.pending.is_empty()
            || inner.docs.iter().any(|d| {
                matches!(
                    d.status,
                    QueueDocStatus::Waiting | QueueDocStatus::Processing
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_enqueues_cancels_and_clears_finished() {
        let reg = DocumentRegistry::new();
        reg.insert(StoredDocument {
            id: "doc-1".into(),
            name: "a.pdf".into(),
            path: PathBuf::from(r"C:\docs\a.pdf"),
            page_count: 2,
            size_label: "1.0 MB".into(),
            status: QueueDocStatus::Done,
            status_note: None,
            prompt_mode: PromptMode::Text,
            dpi: 100,
            pages_data: HashMap::new(),
            cancel_token: CancellationToken::new(),
        });
        assert_eq!(reg.get_path("doc-1"), Some(PathBuf::from(r"C:\docs\a.pdf")));
        assert_eq!(reg.get_path("unknown"), None);

        assert!(
            reg.enqueue_with_options("doc-1", PromptMode::Text, 100)
                .is_ok()
        );
        assert_eq!(reg.list()[0].status, QueueDocStatus::Waiting);

        assert!(reg.cancel("doc-1"));
        let list = reg.list();
        assert_eq!(list[0].status, QueueDocStatus::NotExtracted);
        assert_eq!(list[0].status_note.as_deref(), Some("Job cancelled"));

        assert!(reg.remove("doc-1"));
        assert!(reg.list().is_empty());

        reg.insert(StoredDocument {
            id: "doc-2".into(),
            name: "b.pdf".into(),
            path: PathBuf::from(r"C:\docs\b.pdf"),
            page_count: 1,
            size_label: "0.5 MB".into(),
            status: QueueDocStatus::Done,
            status_note: None,
            prompt_mode: PromptMode::Text,
            dpi: 100,
            pages_data: HashMap::new(),
            cancel_token: CancellationToken::new(),
        });
        assert_eq!(reg.clear_finished(), 1);
        assert!(reg.list().is_empty());
    }

    #[test]
    fn enqueue_rejects_processing_and_preserves_cancel_token() {
        let reg = DocumentRegistry::new();
        reg.insert(StoredDocument {
            id: "doc-1".into(),
            name: "a.pdf".into(),
            path: PathBuf::from(r"C:\docs\a.pdf"),
            page_count: 2,
            size_label: "1.0 MB".into(),
            status: QueueDocStatus::NotExtracted,
            status_note: None,
            prompt_mode: PromptMode::Text,
            dpi: 100,
            pages_data: HashMap::new(),
            cancel_token: CancellationToken::new(),
        });

        assert!(
            reg.enqueue_with_options("doc-1", PromptMode::Text, 100)
                .is_ok()
        );
        let (_, _, _, _, active_token) = reg.pop_next_pending().expect("popped pending doc");
        assert!(!active_token.is_cancelled());

        assert_eq!(
            reg.enqueue_with_options("doc-1", PromptMode::Table, 150),
            Err(EnqueueError::AlreadyProcessing)
        );
        assert_eq!(
            reg.enqueue_with_options("missing", PromptMode::Text, 100),
            Err(EnqueueError::NotFound)
        );
        assert!(
            reg.enqueue_with_options("doc-1", PromptMode::Text, 100)
                .is_err()
        );
        assert_eq!(
            reg.get_dto("doc-1").unwrap().status,
            QueueDocStatus::Processing
        );
        assert_eq!(reg.get_dto("doc-1").unwrap().queue_position, None);

        assert!(reg.cancel("doc-1"));
        assert!(active_token.is_cancelled());
    }

    #[test]
    fn get_preview_target_returns_path_and_page_count() {
        let reg = DocumentRegistry::new();
        reg.insert(StoredDocument {
            id: "doc-1".into(),
            name: "a.pdf".into(),
            path: PathBuf::from(r"C:\docs\a.pdf"),
            page_count: 4,
            size_label: "1.0 MB".into(),
            status: QueueDocStatus::NotExtracted,
            status_note: None,
            prompt_mode: PromptMode::Text,
            dpi: 100,
            pages_data: HashMap::new(),
            cancel_token: CancellationToken::new(),
        });
        assert_eq!(
            reg.get_preview_target("doc-1"),
            Some((PathBuf::from(r"C:\docs\a.pdf"), 4))
        );
        assert_eq!(reg.get_preview_target("missing"), None);
    }

    #[test]
    fn has_active_job_tracks_waiting_and_processing_documents() {
        let reg = DocumentRegistry::new();
        assert!(!reg.has_active_job());

        reg.insert(StoredDocument {
            id: "doc-1".into(),
            name: "a.pdf".into(),
            path: PathBuf::from(r"C:\docs\a.pdf"),
            page_count: 1,
            size_label: "1.0 MB".into(),
            status: QueueDocStatus::NotExtracted,
            status_note: None,
            prompt_mode: PromptMode::Text,
            dpi: 100,
            pages_data: HashMap::new(),
            cancel_token: CancellationToken::new(),
        });
        assert!(!reg.has_active_job());

        assert!(
            reg.enqueue_with_options("doc-1", PromptMode::Text, 100)
                .is_ok()
        );
        assert!(reg.has_active_job());

        let _ = reg.pop_next_pending().unwrap();
        assert!(reg.has_active_job());

        let _ = reg.fail_document("doc-1", "boom".into());
        assert!(!reg.has_active_job());
    }

    #[test]
    fn finish_document_partial_note_distinguishes_truncated_vs_failed_pages() {
        let reg = DocumentRegistry::new();
        let make_doc = |id: &str| StoredDocument {
            id: id.into(),
            name: "a.pdf".into(),
            path: PathBuf::from(r"C:\docs\a.pdf"),
            page_count: 2,
            size_label: "1.0 MB".into(),
            status: QueueDocStatus::Processing,
            status_note: None,
            prompt_mode: PromptMode::Text,
            dpi: 100,
            pages_data: HashMap::new(),
            cancel_token: CancellationToken::new(),
        };

        reg.insert(make_doc("doc-trunc"));
        let mut trunc_res = OcrResult::new(r"C:\docs\a.pdf".into());
        trunc_res.status = JobStatus::Partial;
        trunc_res.pages.push(PageResult {
            page_num: 1,
            markdown: "hello".into(),
            latency: 0.1,
            status: JobStatus::Partial,
            error: None,
            truncated: true,
            tokens: Some(100),
            blocks: Vec::new(),
        });
        let (st1, note1) = reg.finish_document("doc-trunc", trunc_res).unwrap();
        assert_eq!(st1, QueueDocStatus::Truncated);
        assert_eq!(
            note1.as_deref(),
            Some("Some pages were truncated at the token limit")
        );

        reg.insert(make_doc("doc-fail"));
        let mut fail_res = OcrResult::new(r"C:\docs\a.pdf".into());
        fail_res.status = JobStatus::Partial;
        fail_res.pages.push(PageResult {
            page_num: 1,
            markdown: "ok".into(),
            latency: 0.1,
            status: JobStatus::Success,
            error: None,
            truncated: false,
            tokens: Some(10),
            blocks: Vec::new(),
        });
        fail_res.pages.push(PageResult {
            page_num: 2,
            markdown: String::new(),
            latency: 0.1,
            status: JobStatus::Failed,
            error: Some("region err".into()),
            truncated: false,
            tokens: None,
            blocks: Vec::new(),
        });
        let (st2, note2) = reg.finish_document("doc-fail", fail_res).unwrap();
        assert_eq!(st2, QueueDocStatus::Truncated);
        assert_eq!(
            note2.as_deref(),
            Some("Some pages failed or were partially extracted")
        );
    }

    #[test]
    fn finish_document_partial_preserves_truncation_note_over_layout_fallback_reason() {
        let reg = DocumentRegistry::new();
        let make_doc = |id: &str| StoredDocument {
            id: id.into(),
            name: "a.pdf".into(),
            path: PathBuf::from(r"C:\docs\a.pdf"),
            page_count: 2,
            size_label: "1.0 MB".into(),
            status: QueueDocStatus::Processing,
            status_note: None,
            prompt_mode: PromptMode::Text,
            dpi: 100,
            pages_data: HashMap::new(),
            cancel_token: CancellationToken::new(),
        };

        reg.insert(make_doc("doc-partial-trunc"));
        let mut trunc_res = OcrResult::new(r"C:\docs\a.pdf".into());
        trunc_res.status = JobStatus::Partial;
        trunc_res.layout_fallback_reason = Some("Layout model unavailable".into());
        trunc_res.pages.push(PageResult {
            page_num: 1,
            markdown: "hello".into(),
            latency: 0.1,
            status: JobStatus::Partial,
            error: None,
            truncated: true,
            tokens: Some(100),
            blocks: Vec::new(),
        });
        let (st_trunc, note_trunc) = reg.finish_document("doc-partial-trunc", trunc_res).unwrap();
        assert_eq!(st_trunc, QueueDocStatus::Truncated);
        assert_eq!(
            note_trunc.as_deref(),
            Some("Some pages were truncated at the token limit")
        );

        reg.insert(make_doc("doc-partial-fail"));
        let mut fail_res = OcrResult::new(r"C:\docs\a.pdf".into());
        fail_res.status = JobStatus::Partial;
        fail_res.layout_fallback_reason = Some("Layout model unavailable".into());
        fail_res.pages.push(PageResult {
            page_num: 1,
            markdown: String::new(),
            latency: 0.1,
            status: JobStatus::Failed,
            error: Some("err".into()),
            truncated: false,
            tokens: None,
            blocks: Vec::new(),
        });
        let (st_fail, note_fail) = reg.finish_document("doc-partial-fail", fail_res).unwrap();
        assert_eq!(st_fail, QueueDocStatus::Truncated);
        assert_eq!(
            note_fail.as_deref(),
            Some("Some pages failed or were partially extracted")
        );

        reg.insert(make_doc("doc-success-fallback"));
        let mut ok_res = OcrResult::new(r"C:\docs\a.pdf".into());
        ok_res.status = JobStatus::Success;
        ok_res.layout_fallback_reason = Some("Layout model unavailable".into());
        let (st_ok, note_ok) = reg.finish_document("doc-success-fallback", ok_res).unwrap();
        assert_eq!(st_ok, QueueDocStatus::Done);
        assert_eq!(note_ok.as_deref(), Some("Layout model unavailable"));
    }

    #[test]
    fn get_export_pages_filters_and_sorts_valid_pages() {
        let reg = DocumentRegistry::new();
        assert!(reg.get_export_pages("missing").is_none());

        let mut pages_done = HashMap::new();
        pages_done.insert(
            3,
            PageResult {
                page_num: 3,
                markdown: "Page 3".into(),
                latency: 0.1,
                status: JobStatus::Success,
                error: None,
                truncated: false,
                tokens: None,
                blocks: Vec::new(),
            },
        );
        pages_done.insert(
            2,
            PageResult {
                page_num: 2,
                markdown: "   \n ".into(),
                latency: 0.1,
                status: JobStatus::Success,
                error: None,
                truncated: false,
                tokens: None,
                blocks: Vec::new(),
            },
        );
        pages_done.insert(
            1,
            PageResult {
                page_num: 1,
                markdown: "Page 1".into(),
                latency: 0.1,
                status: JobStatus::Partial,
                error: None,
                truncated: true,
                tokens: None,
                blocks: Vec::new(),
            },
        );
        pages_done.insert(
            4,
            PageResult {
                page_num: 4,
                markdown: "Ignored failed".into(),
                latency: 0.1,
                status: JobStatus::Failed,
                error: Some("err".into()),
                truncated: false,
                tokens: None,
                blocks: Vec::new(),
            },
        );

        reg.insert(StoredDocument {
            id: "doc-done".into(),
            name: "done.pdf".into(),
            path: PathBuf::from(r"C:\docs\done.pdf"),
            page_count: 4,
            size_label: "1.0 MB".into(),
            status: QueueDocStatus::Done,
            status_note: Some("Layout fallback used".into()),
            prompt_mode: PromptMode::Text,
            dpi: 100,
            pages_data: pages_done.clone(),
            cancel_token: CancellationToken::new(),
        });

        let (name_done, exported_done) = reg.get_export_pages("doc-done").unwrap();
        assert_eq!(name_done, "done.pdf");
        assert_eq!(
            exported_done,
            vec![
                ExportPage {
                    page_num: 1,
                    markdown: "Page 1".into(),
                    status: JobStatus::Partial,
                    blocks: Vec::new(),
                },
                ExportPage {
                    page_num: 3,
                    markdown: "Page 3".into(),
                    status: JobStatus::Success,
                    blocks: Vec::new(),
                },
            ]
        );

        reg.insert(StoredDocument {
            id: "doc-trunc".into(),
            name: "trunc.pdf".into(),
            path: PathBuf::from(r"C:\docs\trunc.pdf"),
            page_count: 4,
            size_label: "1.0 MB".into(),
            status: QueueDocStatus::Truncated,
            status_note: Some("Truncated at limit".into()),
            prompt_mode: PromptMode::Text,
            dpi: 100,
            pages_data: pages_done.clone(),
            cancel_token: CancellationToken::new(),
        });
        let (name_trunc, exported_trunc) = reg.get_export_pages("doc-trunc").unwrap();
        assert_eq!(name_trunc, "trunc.pdf");
        assert_eq!(exported_trunc.len(), 2);

        reg.insert(StoredDocument {
            id: "doc-failed".into(),
            name: "failed.pdf".into(),
            path: PathBuf::from(r"C:\docs\failed.pdf"),
            page_count: 4,
            size_label: "1.0 MB".into(),
            status: QueueDocStatus::Failed,
            status_note: Some("Extraction failed on page 4".into()),
            prompt_mode: PromptMode::Text,
            dpi: 100,
            pages_data: pages_done,
            cancel_token: CancellationToken::new(),
        });
        let (name_failed, exported_failed) = reg.get_export_pages("doc-failed").unwrap();
        assert_eq!(name_failed, "failed.pdf");
        assert_eq!(exported_failed.len(), 2);
    }

    #[test]
    fn get_export_markdown_scoped_filters_page_and_toggles_separator() {
        let reg = DocumentRegistry::new();
        assert!(
            reg.get_export_markdown_scoped("missing", Some(1), true)
                .is_none()
        );

        let mut pages = HashMap::new();
        pages.insert(
            2,
            PageResult {
                page_num: 2,
                markdown: "Page two".into(),
                latency: 0.1,
                status: JobStatus::Success,
                error: None,
                truncated: false,
                tokens: None,
                blocks: Vec::new(),
            },
        );
        pages.insert(
            1,
            PageResult {
                page_num: 1,
                markdown: "Page one".into(),
                latency: 0.1,
                status: JobStatus::Partial,
                error: None,
                truncated: true,
                tokens: None,
                blocks: Vec::new(),
            },
        );
        pages.insert(
            3,
            PageResult {
                page_num: 3,
                markdown: "Ignored failed".into(),
                latency: 0.1,
                status: JobStatus::Failed,
                error: Some("err".into()),
                truncated: false,
                tokens: None,
                blocks: Vec::new(),
            },
        );
        pages.insert(
            4,
            PageResult {
                page_num: 4,
                markdown: "   \n ".into(),
                latency: 0.1,
                status: JobStatus::Success,
                error: None,
                truncated: false,
                tokens: None,
                blocks: Vec::new(),
            },
        );

        reg.insert(StoredDocument {
            id: "doc-md".into(),
            name: "multi.pdf".into(),
            path: PathBuf::from(r"C:\docs\multi.pdf"),
            page_count: 4,
            size_label: "1.0 MB".into(),
            status: QueueDocStatus::Truncated,
            status_note: Some("Truncated".into()),
            prompt_mode: PromptMode::Text,
            dpi: 100,
            pages_data: pages,
            cancel_token: CancellationToken::new(),
        });

        let (name_all, md_breaks) = reg
            .get_export_markdown_scoped("doc-md", None, true)
            .unwrap();
        assert_eq!(name_all, "multi.pdf");
        assert_eq!(md_breaks, "Page one\n\n---\n\nPage two");

        let (_, md_no_breaks) = reg
            .get_export_markdown_scoped("doc-md", None, false)
            .unwrap();
        assert_eq!(md_no_breaks, "Page one\n\nPage two");

        let (_, md_page_2) = reg
            .get_export_markdown_scoped("doc-md", Some(2), true)
            .unwrap();
        assert_eq!(md_page_2, "Page two");

        let (_, md_page_3) = reg
            .get_export_markdown_scoped("doc-md", Some(3), false)
            .unwrap();
        assert_eq!(md_page_3, "");
    }

    #[test]
    fn get_export_pages_scoped_filters_selected_page() {
        let reg = DocumentRegistry::new();
        assert!(reg.get_export_pages_scoped("missing", Some(1)).is_none());

        let mut pages = HashMap::new();
        pages.insert(
            1,
            PageResult {
                page_num: 1,
                markdown: "Page 1 partial".into(),
                latency: 0.1,
                status: JobStatus::Partial,
                error: None,
                truncated: true,
                tokens: None,
                blocks: Vec::new(),
            },
        );
        pages.insert(
            2,
            PageResult {
                page_num: 2,
                markdown: "Page 2 clean".into(),
                latency: 0.1,
                status: JobStatus::Success,
                error: None,
                truncated: false,
                tokens: None,
                blocks: Vec::new(),
            },
        );
        pages.insert(
            3,
            PageResult {
                page_num: 3,
                markdown: "Page 3 failed".into(),
                latency: 0.1,
                status: JobStatus::Failed,
                error: Some("err".into()),
                truncated: false,
                tokens: None,
                blocks: Vec::new(),
            },
        );
        pages.insert(
            4,
            PageResult {
                page_num: 4,
                markdown: "Page 4 truncated".into(),
                latency: 0.1,
                status: JobStatus::Success,
                error: None,
                truncated: true,
                tokens: None,
                blocks: Vec::new(),
            },
        );

        reg.insert(StoredDocument {
            id: "doc-trunc".into(),
            name: "trunc.pdf".into(),
            path: PathBuf::from(r"C:\docs\trunc.pdf"),
            page_count: 4,
            size_label: "1.0 MB".into(),
            status: QueueDocStatus::Truncated,
            status_note: Some("Truncated at limit".into()),
            prompt_mode: PromptMode::Text,
            dpi: 100,
            pages_data: pages,
            cancel_token: CancellationToken::new(),
        });

        let (_, clean_pages) = reg.get_export_pages_scoped("doc-trunc", Some(2)).unwrap();
        assert_eq!(
            clean_pages,
            vec![ExportPage {
                page_num: 2,
                markdown: "Page 2 clean".into(),
                status: JobStatus::Success,
                blocks: Vec::new(),
            }]
        );

        let (_, partial_pages) = reg.get_export_pages_scoped("doc-trunc", Some(1)).unwrap();
        assert_eq!(partial_pages.len(), 1);
        assert_eq!(partial_pages[0].page_num, 1);

        let (_, trunc_flag_pages) = reg.get_export_pages_scoped("doc-trunc", Some(4)).unwrap();
        assert_eq!(trunc_flag_pages.len(), 1);

        let (_, failed_pages) = reg.get_export_pages_scoped("doc-trunc", Some(3)).unwrap();
        assert!(failed_pages.is_empty());
    }

    #[test]
    fn queue_split_excludes_image_only_from_markdown_and_retains_for_docx() {
        use crate::ocr::engine::{EmbeddedImageFormat, PageBlock};

        let reg = DocumentRegistry::new();
        let mut pages = HashMap::new();
        pages.insert(
            1,
            PageResult {
                page_num: 1,
                markdown: String::new(),
                latency: 0.05,
                status: JobStatus::Success,
                error: None,
                truncated: false,
                tokens: Some(0),
                blocks: vec![PageBlock::Image {
                    bytes: vec![0xFF, 0xD8, 0xFF, 0xD9],
                    format: EmbeddedImageFormat::Jpeg,
                    width_px: 100,
                    height_px: 80,
                    alt: "Figure 1".into(),
                }],
            },
        );
        reg.insert(StoredDocument {
            id: "doc-img".into(),
            name: "fig.pdf".into(),
            path: PathBuf::from(r"C:\docs\fig.pdf"),
            page_count: 1,
            size_label: "0.2 MB".into(),
            status: QueueDocStatus::Done,
            status_note: None,
            prompt_mode: PromptMode::Text,
            dpi: 100,
            pages_data: pages,
            cancel_token: CancellationToken::new(),
        });

        let (_, md) = reg
            .get_export_markdown_scoped("doc-img", None, true)
            .unwrap();
        assert_eq!(md, "");
        assert_eq!(reg.get_dto("doc-img").unwrap().extracted_text, "");

        let (_, docx_pages) = reg.get_export_pages_scoped("doc-img", None).unwrap();
        assert_eq!(docx_pages.len(), 1);
        assert_eq!(docx_pages[0].blocks.len(), 1);
    }

    #[test]
    fn page_extraction_dto_serializes_embedded_image_count() {
        use crate::ocr::engine::{EmbeddedImageFormat, PageBlock};

        let make_img = |alt: &str| PageBlock::Image {
            bytes: vec![0xFF, 0xD8, 0xFF, 0xD9],
            format: EmbeddedImageFormat::Jpeg,
            width_px: 16,
            height_px: 16,
            alt: alt.into(),
        };

        let text_only = PageResult {
            page_num: 1,
            markdown: "Plain text".into(),
            latency: 0.1,
            status: JobStatus::Success,
            error: None,
            truncated: false,
            tokens: Some(5),
            blocks: vec![PageBlock::Markdown {
                text: "Plain text".into(),
                alignment: None,
            }],
        };
        let image_only = PageResult {
            page_num: 2,
            markdown: String::new(),
            latency: 0.05,
            status: JobStatus::Success,
            error: None,
            truncated: false,
            tokens: Some(0),
            blocks: vec![make_img("Figure 1")],
        };
        let mixed = PageResult {
            page_num: 3,
            markdown: "Caption".into(),
            latency: 0.2,
            status: JobStatus::Success,
            error: None,
            truncated: false,
            tokens: Some(12),
            blocks: vec![
                PageBlock::Markdown {
                    text: "Caption".into(),
                    alignment: None,
                },
                make_img("Figure 1"),
                make_img("Figure 2"),
            ],
        };

        let text_json = serde_json::to_value(page_result_to_dto(&text_only)).unwrap();
        let img_json = serde_json::to_value(page_result_to_dto(&image_only)).unwrap();
        let mixed_json = serde_json::to_value(page_result_to_dto(&mixed)).unwrap();

        assert_eq!(text_json["embeddedImageCount"], 0);
        assert_eq!(img_json["embeddedImageCount"], 1);
        assert_eq!(mixed_json["embeddedImageCount"], 2);
        assert!(img_json.get("blocks").is_none());
    }
}
