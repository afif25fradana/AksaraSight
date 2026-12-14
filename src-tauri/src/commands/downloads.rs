use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, State};
use tokio_util::sync::CancellationToken;

use crate::commands::AppState;
use crate::constants::{PINNED_LLAMA_BUILD, layout_models_dir, vlm_models_dir};
use crate::runtime::downloader::{
    DownloadProgress, DownloadTarget, DownloaderError, download_layout_model as dl_layout,
    download_vlm_models as dl_vlm, ensure_runtime, get_local_layout_model_path,
    get_local_vlm_model_paths, is_runtime_installed,
};
use crate::settings::BackendKind;

const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(150);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadProgressEvent {
    pub target: DownloadTarget,
    pub stage: String,
    pub current_file: String,
    pub bytes_downloaded: u64,
    pub total_bytes: u64,
    pub percent: f64,
    pub done: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadSnapshot {
    pub runtime_installed: HashMap<String, bool>,
    pub active_backend: BackendKind,
    pub vlm_installed: bool,
    pub layout_installed: bool,
    pub layout_corrupt: Option<String>,
    pub active_downloads: HashMap<String, DownloadProgressEvent>,
}

fn target_key(target: DownloadTarget) -> &'static str {
    match target {
        DownloadTarget::Runtime => "runtime",
        DownloadTarget::VlmModel => "vlm_model",
        DownloadTarget::LayoutModel => "layout_model",
    }
}

pub(crate) fn initial_progress_event(target: DownloadTarget) -> DownloadProgressEvent {
    DownloadProgressEvent {
        target,
        stage: "Starting download...".to_string(),
        current_file: String::new(),
        bytes_downloaded: 0,
        total_bytes: 0,
        percent: 0.0,
        done: false,
        error: None,
    }
}

#[derive(Default)]
pub struct DownloadCoordinator {
    tokens: HashMap<String, CancellationToken>,
    progress: HashMap<String, DownloadProgressEvent>,
}

impl DownloadCoordinator {
    pub fn try_start(
        &mut self,
        target: DownloadTarget,
        parent_shutdown: &CancellationToken,
    ) -> Result<CancellationToken, String> {
        let key = target_key(target).to_string();
        if self.tokens.contains_key(&key) {
            return Err(format!("Download already in progress for {key}"));
        }
        let token = parent_shutdown.child_token();
        self.tokens.insert(key.clone(), token.clone());
        self.progress.insert(key, initial_progress_event(target));
        Ok(token)
    }

    pub fn update_progress(&mut self, event: DownloadProgressEvent) {
        self.progress
            .insert(target_key(event.target).to_string(), event);
    }

    pub fn finish(&mut self, target: DownloadTarget) {
        let key = target_key(target);
        self.tokens.remove(key);
        self.progress.remove(key);
    }

    pub fn cancel(&mut self, target: DownloadTarget) -> bool {
        let key = target_key(target);
        if let Some(tok) = self.tokens.get(key) {
            tok.cancel();
            return true;
        }
        false
    }

    pub fn cancel_all(&mut self) {
        for tok in self.tokens.values() {
            tok.cancel();
        }
    }

    pub fn active_snapshot(&self) -> HashMap<String, DownloadProgressEvent> {
        self.progress.clone()
    }

    pub fn is_active(&self, target: DownloadTarget) -> bool {
        self.tokens.contains_key(target_key(target))
    }
}

pub(crate) fn guard_server_inactive(
    server: &crate::runtime::server::ServerManager,
) -> Result<(), String> {
    if server.is_active() {
        return Err(
            "Stop the local llama-server before downloading or repairing the runtime or VLM model."
                .to_string(),
        );
    }
    Ok(())
}

pub(crate) fn guard_no_active_extraction(
    registry: &crate::ocr::queue::DocumentRegistry,
) -> Result<(), String> {
    if registry.has_active_job() {
        return Err(
            "Wait for active extraction jobs to finish before verifying or downloading the layout model."
                .to_string(),
        );
    }
    Ok(())
}

fn emit_throttled(
    app: &AppHandle,
    downloads: &Arc<Mutex<DownloadCoordinator>>,
    prog: DownloadProgress,
    last_emit: &mut Instant,
    last_stage: &mut String,
    last_pct: &mut f64,
) {
    let now = Instant::now();
    let stage_changed = prog.stage != *last_stage;
    let pct_delta = (prog.percent - *last_pct).abs();
    if stage_changed
        || pct_delta >= 1.0
        || now.duration_since(*last_emit) >= PROGRESS_EMIT_INTERVAL
        || prog.percent >= 100.0
    {
        *last_emit = now;
        *last_stage = prog.stage.clone();
        *last_pct = prog.percent;

        let ev = DownloadProgressEvent {
            target: prog.target,
            stage: prog.stage,
            current_file: prog.current_file,
            bytes_downloaded: prog.bytes_downloaded,
            total_bytes: prog.total_bytes,
            percent: prog.percent,
            done: false,
            error: None,
        };
        if let Ok(mut guard) = downloads.lock() {
            guard.update_progress(ev.clone());
        }
        let _ = app.emit("download-progress", ev);
    }
}

fn finish_and_emit(
    app: &AppHandle,
    downloads: &Arc<Mutex<DownloadCoordinator>>,
    target: DownloadTarget,
    res: Result<(), DownloaderError>,
) {
    if let Ok(mut guard) = downloads.lock() {
        guard.finish(target);
    }
    let event = match res {
        Ok(()) => DownloadProgressEvent {
            target,
            stage: "Completed".to_string(),
            current_file: String::new(),
            bytes_downloaded: 0,
            total_bytes: 0,
            percent: 100.0,
            done: true,
            error: None,
        },
        Err(err) => DownloadProgressEvent {
            target,
            stage: if matches!(err, DownloaderError::Cancelled) {
                "Cancelled".to_string()
            } else {
                "Failed".to_string()
            },
            current_file: String::new(),
            bytes_downloaded: 0,
            total_bytes: 0,
            percent: 0.0,
            done: true,
            error: Some(err.to_string()),
        },
    };
    let _ = app.emit("download-progress", event);
}

struct DownloadSlotGuard {
    app: AppHandle,
    downloads: Arc<Mutex<DownloadCoordinator>>,
    target: DownloadTarget,
    finished: bool,
}

impl DownloadSlotGuard {
    fn new(
        app: AppHandle,
        downloads: Arc<Mutex<DownloadCoordinator>>,
        target: DownloadTarget,
    ) -> Self {
        Self {
            app,
            downloads,
            target,
            finished: false,
        }
    }

    fn complete(mut self, res: Result<(), DownloaderError>) {
        self.finished = true;
        finish_and_emit(&self.app, &self.downloads, self.target, res);
    }
}

impl Drop for DownloadSlotGuard {
    fn drop(&mut self) {
        if !self.finished {
            finish_and_emit(
                &self.app,
                &self.downloads,
                self.target,
                Err(DownloaderError::Network(
                    "Download task terminated unexpectedly".to_string(),
                )),
            );
        }
    }
}

#[tauri::command]
pub async fn get_download_status(state: State<'_, AppState>) -> Result<DownloadSnapshot, String> {
    let active_backend = state
        .settings
        .lock()
        .map_err(|_| "Settings lock poisoned".to_string())?
        .backend;
    let active_downloads = state
        .downloads
        .lock()
        .map_err(|_| "Downloads lock poisoned".to_string())?
        .active_snapshot();

    tokio::task::spawn_blocking(move || {
        let mut runtime_installed = HashMap::new();
        for b in [BackendKind::Cuda, BackendKind::Vulkan, BackendKind::Cpu] {
            runtime_installed.insert(
                b.as_str().to_string(),
                is_runtime_installed(PINNED_LLAMA_BUILD, b),
            );
        }
        let vlm_installed = matches!(get_local_vlm_model_paths(None, false), Ok(Some(_)));
        let (layout_installed, layout_corrupt) = match get_local_layout_model_path(None, false) {
            Ok(Some(_)) => (true, None),
            Ok(None) => (false, None),
            Err(err) => (false, Some(err.to_string())),
        };
        DownloadSnapshot {
            runtime_installed,
            active_backend,
            vlm_installed,
            layout_installed,
            layout_corrupt,
            active_downloads,
        }
    })
    .await
    .map_err(|e| format!("Failed to inspect download status: {e}"))
}

#[tauri::command]
pub async fn download_runtime(
    backend: BackendKind,
    force: Option<bool>,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    guard_server_inactive(&state.server)?;
    let token = {
        let mut guard = state
            .downloads
            .lock()
            .map_err(|_| "Downloads lock poisoned".to_string())?;
        guard.try_start(DownloadTarget::Runtime, &state.app_shutdown)?
    };
    let _ = app.emit(
        "download-progress",
        initial_progress_event(DownloadTarget::Runtime),
    );
    let client = state.http_client.clone();
    let downloads = Arc::clone(&state.downloads);
    let force_reinstall = force.unwrap_or(false);

    tauri::async_runtime::spawn(async move {
        let slot_guard =
            DownloadSlotGuard::new(app.clone(), Arc::clone(&downloads), DownloadTarget::Runtime);
        let mut last_emit = Instant::now() - PROGRESS_EMIT_INTERVAL;
        let mut last_stage = String::new();
        let mut last_pct = -1.0;

        let res = ensure_runtime(&client, backend, force_reinstall, &token, |prog| {
            emit_throttled(
                &app,
                &downloads,
                prog,
                &mut last_emit,
                &mut last_stage,
                &mut last_pct,
            );
        })
        .await
        .map(|_| ());

        slot_guard.complete(res);
    });
    Ok(())
}

#[tauri::command]
pub async fn download_vlm_model(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    guard_server_inactive(&state.server)?;
    let token = {
        let mut guard = state
            .downloads
            .lock()
            .map_err(|_| "Downloads lock poisoned".to_string())?;
        guard.try_start(DownloadTarget::VlmModel, &state.app_shutdown)?
    };
    let _ = app.emit(
        "download-progress",
        initial_progress_event(DownloadTarget::VlmModel),
    );
    let client = state.http_client.clone();
    let downloads = Arc::clone(&state.downloads);

    tauri::async_runtime::spawn(async move {
        let slot_guard =
            DownloadSlotGuard::new(app.clone(), Arc::clone(&downloads), DownloadTarget::VlmModel);
        let mut last_emit = Instant::now() - PROGRESS_EMIT_INTERVAL;
        let mut last_stage = String::new();
        let mut last_pct = -1.0;

        let res = dl_vlm(&client, &vlm_models_dir(), &token, |prog| {
            emit_throttled(
                &app,
                &downloads,
                prog,
                &mut last_emit,
                &mut last_stage,
                &mut last_pct,
            );
        })
        .await
        .map(|_| ());

        slot_guard.complete(res);
    });
    Ok(())
}

#[tauri::command]
pub async fn download_layout_model(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    guard_no_active_extraction(&state.registry)?;
    let token = {
        let mut guard = state
            .downloads
            .lock()
            .map_err(|_| "Downloads lock poisoned".to_string())?;
        guard.try_start(DownloadTarget::LayoutModel, &state.app_shutdown)?
    };
    let _ = app.emit(
        "download-progress",
        initial_progress_event(DownloadTarget::LayoutModel),
    );
    state.engine.invalidate_layout_cache();
    let client = state.http_client.clone();
    let downloads = Arc::clone(&state.downloads);
    let engine = Arc::clone(&state.engine);

    tauri::async_runtime::spawn(async move {
        let slot_guard = DownloadSlotGuard::new(
            app.clone(),
            Arc::clone(&downloads),
            DownloadTarget::LayoutModel,
        );
        let mut last_emit = Instant::now() - PROGRESS_EMIT_INTERVAL;
        let mut last_stage = String::new();
        let mut last_pct = -1.0;

        let res = dl_layout(&client, &layout_models_dir(), &token, |prog| {
            emit_throttled(
                &app,
                &downloads,
                prog,
                &mut last_emit,
                &mut last_stage,
                &mut last_pct,
            );
        })
        .await
        .map(|_| ());

        engine.invalidate_layout_cache();
        slot_guard.complete(res);
    });
    Ok(())
}

#[tauri::command]
pub async fn cancel_download(
    target: DownloadTarget,
    state: State<'_, AppState>,
) -> Result<bool, String> {
    let mut guard = state
        .downloads
        .lock()
        .map_err(|_| "Downloads lock poisoned".to_string())?;
    Ok(guard.cancel(target))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_coordinator_prevents_duplicates_and_releases_on_finish() {
        let mut coord = DownloadCoordinator::default();
        let shutdown = CancellationToken::new();

        let tok = coord
            .try_start(DownloadTarget::VlmModel, &shutdown)
            .expect("first start succeeds");
        assert!(!tok.is_cancelled());

        let dup = coord.try_start(DownloadTarget::VlmModel, &shutdown);
        assert!(dup.is_err());
        assert!(dup.unwrap_err().contains("Download already in progress"));

        coord.update_progress(DownloadProgressEvent {
            target: DownloadTarget::VlmModel,
            stage: "Downloading".to_string(),
            current_file: "model.gguf".to_string(),
            bytes_downloaded: 50,
            total_bytes: 100,
            percent: 50.0,
            done: false,
            error: None,
        });
        let snap = coord.active_snapshot();
        assert_eq!(snap["vlm_model"].percent, 50.0);

        assert!(coord.cancel(DownloadTarget::VlmModel));
        assert!(tok.is_cancelled());

        coord.finish(DownloadTarget::VlmModel);
        assert!(coord.active_snapshot().is_empty());
        assert!(coord.try_start(DownloadTarget::VlmModel, &shutdown).is_ok());
    }

    #[test]
    fn download_coordinator_is_active_tracks_targets() {
        let mut coord = DownloadCoordinator::default();
        let shutdown = CancellationToken::new();
        assert!(!coord.is_active(DownloadTarget::Runtime));
        assert!(!coord.is_active(DownloadTarget::VlmModel));

        coord.try_start(DownloadTarget::Runtime, &shutdown).unwrap();
        assert!(coord.is_active(DownloadTarget::Runtime));
        assert!(!coord.is_active(DownloadTarget::VlmModel));

        coord.finish(DownloadTarget::Runtime);
        assert!(!coord.is_active(DownloadTarget::Runtime));
    }

    #[test]
    fn active_server_blocks_vlm_and_runtime_download_guards() {
        let server = crate::runtime::server::ServerManager::new("http://127.0.0.1:8080/v1".into());
        assert!(guard_server_inactive(&server).is_ok());

        server.set_status_for_test(crate::runtime::server::ServerStatus::Starting);
        assert!(guard_server_inactive(&server).is_err());

        server.set_status_for_test(crate::runtime::server::ServerStatus::Ready);
        assert!(guard_server_inactive(&server).is_err());

        server.set_status_for_test(crate::runtime::server::ServerStatus::Offline);
        assert!(guard_server_inactive(&server).is_ok());
    }

    #[test]
    fn active_extraction_job_blocks_layout_model_download_guard() {
        use crate::ocr::queue::{DocumentRegistry, QueueDocStatus, StoredDocument};
        use std::path::PathBuf;

        let reg = DocumentRegistry::new();
        assert!(guard_no_active_extraction(&reg).is_ok());

        reg.insert(StoredDocument {
            id: "doc-1".into(),
            name: "a.pdf".into(),
            path: PathBuf::from(r"C:\docs\a.pdf"),
            page_count: 1,
            size_label: "1.0 MB".into(),
            status: QueueDocStatus::Processing,
            status_note: None,
            prompt_mode: crate::settings::PromptMode::Text,
            dpi: 100,
            pages_data: HashMap::new(),
            last_result: None,
            cancel_token: CancellationToken::new(),
        });
        assert!(guard_no_active_extraction(&reg).is_err());
    }

    #[test]
    fn initial_progress_event_sets_starting_stage_and_not_done() {
        for target in [
            DownloadTarget::Runtime,
            DownloadTarget::VlmModel,
            DownloadTarget::LayoutModel,
        ] {
            let ev = initial_progress_event(target);
            assert_eq!(ev.target, target);
            assert_eq!(ev.stage, "Starting download...");
            assert!(!ev.done);
            assert!(ev.error.is_none());
        }
    }
}
