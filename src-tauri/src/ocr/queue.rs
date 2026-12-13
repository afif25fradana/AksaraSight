use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::ocr::engine::{JobStatus, OcrResult, PageResult};
use crate::settings::PromptMode;

pub const MAX_STORED_JOBS: usize = 50;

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
    pub pages_data: HashMap<u32, PageResult>,
    pub last_result: Option<OcrResult>,
    pub cancel_token: CancellationToken,
}

impl StoredDocument {
    pub fn to_dto(&self) -> DocumentItemDto {
        let mut sorted_pages: Vec<(&u32, &PageResult)> = self.pages_data.iter().collect();
        sorted_pages.sort_by_key(|(k, _)| **k);

        let extracted_text = sorted_pages
            .iter()
            .filter(|(_, p)| {
                matches!(p.status, JobStatus::Success | JobStatus::Partial)
                    && !p.markdown.trim().is_empty()
            })
            .map(|(_, p)| p.markdown.as_str())
            .collect::<Vec<_>>()
            .join("\n\n---\n\n");

        let pages_dto = sorted_pages
            .into_iter()
            .map(|(num, p)| {
                (
                    *num,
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
                    },
                )
            })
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

    pub fn get_path(&self, doc_id: &str) -> Option<PathBuf> {
        let inner = self.inner.lock().expect("queue lock");
        inner
            .docs
            .iter()
            .find(|d| d.id == doc_id)
            .map(|d| d.path.clone())
    }

    pub fn list(&self) -> Vec<DocumentItemDto> {
        let inner = self.inner.lock().expect("queue lock");
        inner.docs.iter().map(StoredDocument::to_dto).collect()
    }

    pub fn enqueue(&self, doc_id: &str) -> bool {
        let mut inner = self.inner.lock().expect("queue lock");
        if let Some(d) = inner.docs.iter_mut().find(|d| d.id == doc_id) {
            d.status = QueueDocStatus::Waiting;
            d.status_note = None;
            d.cancel_token = CancellationToken::new();
            if !inner.pending.iter().any(|id| id == doc_id) {
                inner.pending.push_back(doc_id.to_string());
            }
            return true;
        }
        false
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
            pages_data: HashMap::new(),
            last_result: None,
            cancel_token: CancellationToken::new(),
        });
        assert_eq!(reg.get_path("doc-1"), Some(PathBuf::from(r"C:\docs\a.pdf")));
        assert_eq!(reg.get_path("unknown"), None);

        assert!(reg.enqueue("doc-1"));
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
            pages_data: HashMap::new(),
            last_result: None,
            cancel_token: CancellationToken::new(),
        });
        assert_eq!(reg.clear_finished(), 1);
        assert!(reg.list().is_empty());
    }
}
