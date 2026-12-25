use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::{AppHandle, Manager, State};
use tokio_util::sync::CancellationToken;

use crate::commands::{AppState, emit_or_warn};
use crate::constants::{is_supported_dpi, is_supported_extension};
use crate::ocr::engine::{JobConfig, JobStatus, OcrResult};
use crate::ocr::pdf_pipeline::{check_preflight, get_page_count};
use crate::ocr::queue::{
    DocumentItemDto, EnqueueError, PageExtractionDto, QueueDocStatus, StoredDocument,
};
use crate::ocr::vlm_client::VlmError;
use crate::runtime::server::ServerStatus;
use crate::settings::PromptMode;

#[derive(Debug, Clone, Serialize)]
pub struct PageExtractedEvent {
    pub doc_id: String,
    pub page_num: u32,
    pub total_pages: u32,
    pub page: PageExtractionDto,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExtractionFinishedEvent {
    pub doc_id: String,
    pub status: QueueDocStatus,
    pub error: Option<String>,
}

fn format_file_size(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    const KB: f64 = 1024.0;
    if bytes as f64 >= MB {
        format!("{:.1} MB", bytes as f64 / MB)
    } else if bytes as f64 >= KB {
        format!("{:.1} KB", bytes as f64 / KB)
    } else {
        format!("{bytes} B")
    }
}

fn emit_queue(app: &AppHandle, state: &AppState) {
    let docs = state.registry.list();
    emit_or_warn(app, "queue-updated", docs);
}

fn emit_finished(
    app: &AppHandle,
    doc_id: String,
    finished: Option<(QueueDocStatus, Option<String>)>,
) {
    if let Some((status, error)) = finished {
        emit_or_warn(
            app,
            "extraction-finished",
            ExtractionFinishedEvent {
                doc_id,
                status,
                error,
            },
        );
    }
}

pub(crate) fn inspect_documents_batch(
    paths: Vec<String>,
    default_prompt: PromptMode,
    default_dpi: u16,
) -> (Vec<StoredDocument>, Vec<String>) {
    let mut valid: Vec<StoredDocument> = Vec::new();
    let mut errors: Vec<String> = Vec::new();

    for raw in paths {
        let path = PathBuf::from(&raw);
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        if !is_supported_extension(ext) {
            errors.push(format!("Unsupported file extension: '{}'", path.display()));
            continue;
        }
        if let Err(err) = check_preflight(&path) {
            errors.push(err.to_string());
            continue;
        }
        let page_count = match get_page_count(&path, None) {
            Ok(n) => n,
            Err(err) => {
                errors.push(format!("{}: {err}", path.display()));
                continue;
            }
        };
        let size_bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(ToString::to_string)
            .unwrap_or_else(|| raw.clone());

        valid.push(StoredDocument {
            id: uuid::Uuid::new_v4().to_string(),
            name,
            path,
            page_count,
            size_label: format_file_size(size_bytes),
            status: QueueDocStatus::NotExtracted,
            status_note: None,
            prompt_mode: default_prompt,
            dpi: default_dpi,
            pages_data: HashMap::new(),
            cancel_token: CancellationToken::new(),
        });
    }
    (valid, errors)
}

#[tauri::command]
pub async fn register_documents(
    paths: Vec<String>,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<DocumentItemDto>, String> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }

    let (default_prompt, default_dpi) = {
        let s = state
            .settings
            .lock()
            .map_err(|_| "Settings lock poisoned".to_string())?;
        (s.prompt_mode, s.dpi)
    };

    let inspected = tokio::task::spawn_blocking(move || {
        inspect_documents_batch(paths, default_prompt, default_dpi)
    })
    .await
    .map_err(|e| format!("Failed to inspect documents: {e}"))?;

    let (valid_docs, errors) = inspected;
    if valid_docs.is_empty() && !errors.is_empty() {
        return Err(errors.join("; "));
    }

    let mut inserted = Vec::with_capacity(valid_docs.len());
    for doc in valid_docs {
        inserted.push(state.registry.insert(doc));
    }
    emit_queue(&app, &state);
    if !errors.is_empty() {
        emit_or_warn(&app, "documents-rejected", errors);
    }
    Ok(inserted)
}

#[tauri::command]
pub async fn list_documents(state: State<'_, AppState>) -> Result<Vec<DocumentItemDto>, String> {
    Ok(state.registry.list())
}

#[tauri::command]
pub async fn remove_document(
    doc_id: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<bool, String> {
    let removed = state.registry.remove(&doc_id);
    if removed {
        emit_queue(&app, &state);
    }
    Ok(removed)
}

#[tauri::command]
pub async fn clear_finished_documents(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<usize, String> {
    let cleared = state.registry.clear_finished();
    if cleared > 0 {
        emit_queue(&app, &state);
    }
    Ok(cleared)
}

pub(crate) fn guard_no_active_layout_download(
    downloads: &std::sync::Mutex<crate::commands::downloads::DownloadCoordinator>,
) -> Result<(), String> {
    let dl = downloads
        .lock()
        .map_err(|_| "Downloads lock poisoned".to_string())?;
    if dl.is_active(crate::runtime::downloader::DownloadTarget::LayoutModel) {
        return Err(
            "Cannot start extraction while the layout model is being verified or downloaded."
                .to_string(),
        );
    }
    Ok(())
}

pub(crate) fn enqueue_document_guarded(
    downloads: &std::sync::Mutex<crate::commands::downloads::DownloadCoordinator>,
    registry: &crate::ocr::queue::DocumentRegistry,
    doc_id: &str,
    prompt_mode: PromptMode,
    dpi: u16,
) -> Result<(), String> {
    let dl = downloads
        .lock()
        .map_err(|_| "Downloads lock poisoned".to_string())?;
    if dl.is_active(crate::runtime::downloader::DownloadTarget::LayoutModel) {
        return Err(
            "Cannot start extraction while the layout model is being verified or downloaded."
                .to_string(),
        );
    }
    registry
        .enqueue_with_options(doc_id, prompt_mode, dpi)
        .map_err(|err| match err {
            EnqueueError::NotFound => format!("Document '{doc_id}' not found"),
            EnqueueError::AlreadyProcessing => {
                format!("Document '{doc_id}' is already being extracted")
            }
        })
}

#[tauri::command]
pub async fn enqueue_extraction(
    doc_id: String,
    prompt_mode: PromptMode,
    dpi: u16,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    if !is_supported_dpi(dpi) {
        return Err(format!(
            "Invalid DPI {dpi}; supported values are 100, 150, 200"
        ));
    }
    enqueue_document_guarded(&state.downloads, &state.registry, &doc_id, prompt_mode, dpi)?;
    emit_queue(&app, &state);
    state.worker_notify.notify_one();
    Ok(())
}

#[tauri::command]
pub async fn cancel_extraction(
    doc_id: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<bool, String> {
    let cancelled = state.registry.cancel(&doc_id);
    if cancelled {
        emit_queue(&app, &state);
    }
    Ok(cancelled)
}

pub(crate) fn parse_port_from_endpoint(endpoint: &str) -> Option<u16> {
    let after_scheme = endpoint
        .strip_prefix("http://")
        .or_else(|| endpoint.strip_prefix("https://"))?;
    let authority = after_scheme.split('/').next()?;
    let (_, port_str) = authority.rsplit_once(':')?;
    let port = port_str.parse::<u16>().ok()?;
    (port != 0).then_some(port)
}

pub(crate) fn handle_offline_server_for_doc(
    registry: &crate::ocr::queue::DocumentRegistry,
    doc_id: &str,
    path: &Path,
    doc_cancel: &CancellationToken,
    app_shutdown: &CancellationToken,
) -> Option<ExtractionFinishedEvent> {
    if doc_cancel.is_cancelled() || app_shutdown.is_cancelled() {
        let mut cancelled_res = OcrResult::new(path.to_string_lossy().to_string());
        cancelled_res.cancelled = true;
        cancelled_res.status = JobStatus::Cancelled;
        cancelled_res.error = Some("Job cancelled".to_string());
        let (status, error) = registry.finish_document(doc_id, cancelled_res)?;
        return Some(ExtractionFinishedEvent {
            doc_id: doc_id.to_string(),
            status,
            error,
        });
    }
    let err_msg = "Local llama-server is offline. Start the engine before extracting.".to_string();
    let (status, error) = registry.fail_document(doc_id, err_msg)?;
    Some(ExtractionFinishedEvent {
        doc_id: doc_id.to_string(),
        status,
        error,
    })
}

pub fn spawn_extraction_worker(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();

        loop {
            if state.app_shutdown.is_cancelled() {
                break;
            }

            let Some((doc_id, path, prompt_mode, dpi, doc_cancel)) =
                state.registry.pop_next_pending()
            else {
                tokio::select! {
                    _ = state.app_shutdown.cancelled() => break,
                    _ = state.worker_notify.notified() => continue,
                }
            };

            emit_queue(&app, &state);

            if let Err(err) = guard_no_active_layout_download(&state.downloads) {
                let failed = state.registry.fail_document(&doc_id, err);
                emit_queue(&app, &state);
                emit_finished(&app, doc_id, failed);
                continue;
            }

            let server_info = state.server.poll_status().await;
            if server_info.status != ServerStatus::Ready {
                let ev = handle_offline_server_for_doc(
                    &state.registry,
                    &doc_id,
                    &path,
                    &doc_cancel,
                    &state.app_shutdown,
                );
                emit_queue(&app, &state);
                if let Some(finished_ev) = ev {
                    emit_or_warn(&app, "extraction-finished", finished_ev);
                }
                continue;
            }

            let mut settings = match state.settings.lock() {
                Ok(g) => g.clone(),
                Err(_) => {
                    let err_msg = "Internal error: settings state lock poisoned".to_string();
                    let failed = state.registry.fail_document(&doc_id, err_msg);
                    emit_queue(&app, &state);
                    emit_finished(&app, doc_id, failed);
                    continue;
                }
            };

            let effective_endpoint = if server_info.endpoint.trim().is_empty() {
                settings.local_endpoint()
            } else {
                server_info.endpoint.clone()
            };
            if let Some(active_port) = parse_port_from_endpoint(&effective_endpoint) {
                settings.port = active_port;
            }

            // Verify multimodal support once per server session (keyed by active server PID)
            let session_pid = server_info.pid;
            let needs_probe = {
                let verified = state.verified_server_pid.lock().await;
                verified.is_none() || *verified != session_pid
            };

            if doc_cancel.is_cancelled() || state.app_shutdown.is_cancelled() {
                let mut cancelled_res = OcrResult::new(path.to_string_lossy().to_string());
                cancelled_res.cancelled = true;
                cancelled_res.status = JobStatus::Cancelled;
                cancelled_res.error = Some("Job cancelled".to_string());
                let finished = state.registry.finish_document(&doc_id, cancelled_res);
                emit_queue(&app, &state);
                emit_finished(&app, doc_id, finished);
                continue;
            }

            let combined_cancel = CancellationToken::new();
            let shut = state.app_shutdown.clone();
            let dc = doc_cancel.clone();
            let cc = combined_cancel.clone();
            let cancel_bridge = tauri::async_runtime::spawn(async move {
                tokio::select! {
                    _ = shut.cancelled() => cc.cancel(),
                    _ = dc.cancelled() => cc.cancel(),
                }
            });

            if needs_probe {
                match state
                    .engine
                    .verify_multimodal_support(&effective_endpoint, &combined_cancel)
                    .await
                {
                    Ok(()) => {
                        let mut verified = state.verified_server_pid.lock().await;
                        *verified = session_pid;
                    }
                    Err(err) => {
                        cancel_bridge.abort();
                        if matches!(err, VlmError::Cancelled) || combined_cancel.is_cancelled() {
                            let mut cancelled_res =
                                OcrResult::new(path.to_string_lossy().to_string());
                            cancelled_res.cancelled = true;
                            cancelled_res.status = JobStatus::Cancelled;
                            cancelled_res.error = Some("Job cancelled".to_string());
                            let finished = state.registry.finish_document(&doc_id, cancelled_res);
                            emit_queue(&app, &state);
                            emit_finished(&app, doc_id, finished);
                        } else {
                            let msg = err.to_string();
                            let failed = state.registry.fail_document(&doc_id, msg);
                            emit_queue(&app, &state);
                            emit_finished(&app, doc_id, failed);
                        }
                        continue;
                    }
                }
            }

            let mut job_cfg = JobConfig::from_settings(&settings);
            job_cfg.prompt_mode = prompt_mode;
            job_cfg.dpi = dpi;

            let app_ref = app.clone();
            let registry_ref = Arc::clone(&state.registry);
            let doc_id_ref = doc_id.clone();

            let ocr_result = state
                .engine
                .process_document(
                    Path::new(&path),
                    &settings,
                    &job_cfg,
                    &combined_cancel,
                    |page_num, total_pages, page_res| {
                        if let Some(dto) = registry_ref.record_page(&doc_id_ref, page_res.clone()) {
                            emit_or_warn(
                                &app_ref,
                                "page-extracted",
                                PageExtractedEvent {
                                    doc_id: doc_id_ref.clone(),
                                    page_num,
                                    total_pages,
                                    page: dto,
                                },
                            );
                        }
                    },
                )
                .await;

            cancel_bridge.abort();

            let finished = state.registry.finish_document(&doc_id, ocr_result);
            emit_queue(&app, &state);
            emit_finished(&app, doc_id, finished);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};
    use tempfile::tempdir;

    #[test]
    fn inspect_documents_batch_separates_valid_and_rejected_files() {
        let dir = tempdir().unwrap();
        let valid_png = dir.path().join("valid.png");
        RgbImage::from_pixel(16, 16, Rgb([200, 200, 200]))
            .save(&valid_png)
            .unwrap();
        let bad_txt = dir.path().join("notes.txt");
        std::fs::write(&bad_txt, b"hello").unwrap();
        let missing_pdf = dir.path().join("missing.pdf");

        let (valid, errors) = inspect_documents_batch(
            vec![
                valid_png.to_string_lossy().to_string(),
                bad_txt.to_string_lossy().to_string(),
                missing_pdf.to_string_lossy().to_string(),
            ],
            PromptMode::Text,
            100,
        );

        assert_eq!(valid.len(), 1);
        assert_eq!(valid[0].name, "valid.png");
        assert_eq!(errors.len(), 2);
        assert!(errors[0].contains("Unsupported file extension"));
    }

    #[test]
    fn parse_port_from_endpoint_extracts_valid_ports() {
        assert_eq!(
            parse_port_from_endpoint("http://127.0.0.1:8090/v1"),
            Some(8090)
        );
        assert_eq!(
            parse_port_from_endpoint("https://localhost:8443/v1"),
            Some(8443)
        );
        assert_eq!(parse_port_from_endpoint("http://127.0.0.1:0/v1"), None);
        assert_eq!(parse_port_from_endpoint("invalid"), None);
    }

    #[test]
    fn active_layout_download_blocks_enqueue_extraction_guard() {
        use crate::commands::downloads::DownloadCoordinator;
        use crate::runtime::downloader::DownloadTarget;
        use std::sync::Mutex;

        let downloads = Mutex::new(DownloadCoordinator::default());
        let shutdown = CancellationToken::new();

        assert!(guard_no_active_layout_download(&downloads).is_ok());

        downloads
            .lock()
            .unwrap()
            .try_start(DownloadTarget::Runtime, &shutdown)
            .unwrap();
        assert!(guard_no_active_layout_download(&downloads).is_ok());
        downloads.lock().unwrap().finish(DownloadTarget::Runtime);

        downloads
            .lock()
            .unwrap()
            .try_start(DownloadTarget::VlmModel, &shutdown)
            .unwrap();
        assert!(guard_no_active_layout_download(&downloads).is_ok());
        downloads.lock().unwrap().finish(DownloadTarget::VlmModel);

        downloads
            .lock()
            .unwrap()
            .try_start(DownloadTarget::LayoutModel, &shutdown)
            .unwrap();
        assert!(guard_no_active_layout_download(&downloads).is_err());

        downloads
            .lock()
            .unwrap()
            .finish(DownloadTarget::LayoutModel);
        assert!(guard_no_active_layout_download(&downloads).is_ok());
    }

    #[test]
    fn offline_server_guard_skips_removed_doc_and_honors_cancel() {
        use crate::ocr::queue::DocumentRegistry;

        let registry = DocumentRegistry::new();
        let make_doc = |id: &str| StoredDocument {
            id: id.to_string(),
            name: format!("{id}.png"),
            path: PathBuf::from(format!("{id}.png")),
            page_count: 1,
            size_label: "1 KB".to_string(),
            status: QueueDocStatus::NotExtracted,
            status_note: None,
            prompt_mode: PromptMode::Text,
            dpi: 100,
            pages_data: HashMap::new(),
            cancel_token: CancellationToken::new(),
        };

        registry.insert(make_doc("doc-removed"));
        registry.insert(make_doc("doc-cancelled"));
        registry
            .enqueue_with_options("doc-removed", PromptMode::Text, 100)
            .unwrap();
        registry
            .enqueue_with_options("doc-cancelled", PromptMode::Text, 100)
            .unwrap();

        let (id1, path1, _, _, cancel1) = registry.pop_next_pending().unwrap();
        let (id2, path2, _, _, cancel2) = registry.pop_next_pending().unwrap();
        let app_shutdown = CancellationToken::new();

        assert!(registry.remove(&id1));
        let ev_removed =
            handle_offline_server_for_doc(&registry, &id1, &path1, &cancel1, &app_shutdown);
        assert!(
            ev_removed.is_none(),
            "removed document must not emit ghost extraction-finished event"
        );

        cancel2.cancel();
        let ev_cancelled =
            handle_offline_server_for_doc(&registry, &id2, &path2, &cancel2, &app_shutdown)
                .expect("cancelled doc still in registry should emit cancelled status");
        assert_eq!(ev_cancelled.status, QueueDocStatus::NotExtracted);
        assert_ne!(ev_cancelled.status, QueueDocStatus::Failed);
    }

    #[test]
    fn layout_download_and_enqueue_are_mutually_exclusive_under_downloads_lock() {
        use crate::commands::downloads::{
            DownloadCoordinator, guard_no_active_extraction, try_start_download_guarded,
        };
        use crate::ocr::queue::DocumentRegistry;
        use crate::runtime::downloader::DownloadTarget;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Barrier, Mutex};

        let make_doc = |id: &str| StoredDocument {
            id: id.into(),
            name: format!("{id}.png"),
            path: PathBuf::from(format!("{id}.png")),
            page_count: 1,
            size_label: "1 KB".into(),
            status: QueueDocStatus::NotExtracted,
            status_note: None,
            prompt_mode: PromptMode::Text,
            dpi: 100,
            pages_data: HashMap::new(),
            cancel_token: CancellationToken::new(),
        };

        // 1. Concurrent race via guarded helpers: at most one side can succeed, and on_started
        // runs synchronously if and only if the layout download wins.
        for _ in 0..8 {
            let downloads = Arc::new(Mutex::new(DownloadCoordinator::default()));
            let registry = Arc::new(DocumentRegistry::new());
            let shutdown = CancellationToken::new();
            let invalidated = Arc::new(AtomicBool::new(false));
            registry.insert(make_doc("doc-race"));

            let barrier = Arc::new(Barrier::new(2));
            let dl_a = Arc::clone(&downloads);
            let reg_a = Arc::clone(&registry);
            let bar_a = Arc::clone(&barrier);
            let t_enqueue = std::thread::spawn(move || {
                bar_a.wait();
                enqueue_document_guarded(&dl_a, &reg_a, "doc-race", PromptMode::Text, 100)
            });

            let dl_b = Arc::clone(&downloads);
            let reg_b = Arc::clone(&registry);
            let bar_b = Arc::clone(&barrier);
            let shut_b = shutdown.clone();
            let inv_b = Arc::clone(&invalidated);
            let t_download = std::thread::spawn(move || {
                bar_b.wait();
                try_start_download_guarded(
                    &dl_b,
                    DownloadTarget::LayoutModel,
                    &shut_b,
                    || guard_no_active_extraction(&reg_b),
                    || inv_b.store(true, Ordering::SeqCst),
                )
                .map(|_| ())
            });

            let enq_ok = t_enqueue.join().unwrap().is_ok();
            let dl_ok = t_download.join().unwrap().is_ok();
            assert!(
                enq_ok ^ dl_ok,
                "exactly one of enqueue ({enq_ok}) or layout download ({dl_ok}) must succeed"
            );
            assert_eq!(
                invalidated.load(Ordering::SeqCst),
                dl_ok,
                "on_started invalidation must run synchronously iff layout download starts"
            );
        }

        // 2. Deterministic ordering: holding downloads lock in try_start_download_guarded
        // blocks enqueue_document_guarded until download is active, then rejects enqueue.
        let downloads = Arc::new(Mutex::new(DownloadCoordinator::default()));
        let registry = Arc::new(DocumentRegistry::new());
        let shutdown = CancellationToken::new();
        registry.insert(make_doc("doc-det"));

        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let dl_1 = Arc::clone(&downloads);
        let reg_1 = Arc::clone(&registry);
        let shut_1 = shutdown.clone();
        let t_dl = std::thread::spawn(move || {
            try_start_download_guarded(
                &dl_1,
                DownloadTarget::LayoutModel,
                &shut_1,
                || {
                    let _ = entered_tx.send(());
                    let _ = release_rx.recv_timeout(std::time::Duration::from_secs(5));
                    guard_no_active_extraction(&reg_1)
                },
                || {},
            )
            .map(|_| ())
        });

        entered_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("preflight should execute under downloads lock");

        let dl_2 = Arc::clone(&downloads);
        let reg_2 = Arc::clone(&registry);
        let t_enq = std::thread::spawn(move || {
            enqueue_document_guarded(&dl_2, &reg_2, "doc-det", PromptMode::Text, 100)
        });

        let _ = release_tx.send(());
        assert!(t_dl.join().unwrap().is_ok());
        let enq_err = t_enq
            .join()
            .unwrap()
            .expect_err("enqueue must fail after layout download commits under downloads lock");
        assert!(enq_err.contains("layout model"));
    }
}
