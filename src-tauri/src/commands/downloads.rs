use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, State};
use tokio_util::sync::CancellationToken;

use crate::commands::{AppState, emit_or_warn};
use crate::constants::{PINNED_LLAMA_BUILD, layout_models_dir, runtimes_base_dir, vlm_models_dir};
use crate::runtime::downloader::{
    DownloadProgress, DownloadTarget, DownloaderError, download_layout_model as dl_layout,
    download_vlm_models as dl_vlm, ensure_runtime, get_local_layout_model_path,
    get_local_vlm_model_paths, is_runtime_installed_in,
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
    pub vlm_corrupt: Option<String>,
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

struct ProgressEmitter {
    app: AppHandle,
    downloads: Arc<Mutex<DownloadCoordinator>>,
    last_emit: Instant,
    last_stage: String,
    last_pct: f64,
}

impl ProgressEmitter {
    fn new(app: AppHandle, downloads: Arc<Mutex<DownloadCoordinator>>) -> Self {
        Self {
            app,
            downloads,
            last_emit: Instant::now() - PROGRESS_EMIT_INTERVAL,
            last_stage: String::new(),
            last_pct: -1.0,
        }
    }

    fn report(&mut self, prog: DownloadProgress) {
        let now = Instant::now();
        let stage_changed = prog.stage != self.last_stage;
        let pct_delta = (prog.percent - self.last_pct).abs();
        if stage_changed
            || pct_delta >= 1.0
            || now.duration_since(self.last_emit) >= PROGRESS_EMIT_INTERVAL
            || prog.percent >= 100.0
        {
            self.last_emit = now;
            self.last_stage = prog.stage.clone();
            self.last_pct = prog.percent;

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
            if let Ok(mut guard) = self.downloads.lock() {
                guard.update_progress(ev.clone());
            }
            emit_or_warn(&self.app, "download-progress", ev);
        }
    }
}

pub(crate) fn try_start_download_guarded(
    downloads: &Mutex<DownloadCoordinator>,
    target: DownloadTarget,
    parent_shutdown: &CancellationToken,
    preflight: impl FnOnce() -> Result<(), String>,
    on_started: impl FnOnce(),
) -> Result<CancellationToken, String> {
    // Hold downloads lock across preflight, slot claim, and on_started (DAG: downloads -> inner state).
    let mut guard = downloads
        .lock()
        .map_err(|_| "Downloads lock poisoned".to_string())?;
    preflight()?;
    let token = guard.try_start(target, parent_shutdown)?;
    on_started();
    Ok(token)
}

fn spawn_download_task<F, Fut>(
    app: AppHandle,
    state: &AppState,
    target: DownloadTarget,
    preflight: impl FnOnce() -> Result<(), String>,
    on_started: impl FnOnce(),
    work: F,
) -> Result<(), String>
where
    F: FnOnce(CancellationToken, ProgressEmitter) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<(), DownloaderError>> + Send + 'static,
{
    let token = try_start_download_guarded(
        &state.downloads,
        target,
        &state.app_shutdown,
        preflight,
        on_started,
    )?;
    emit_or_warn(&app, "download-progress", initial_progress_event(target));
    let downloads = Arc::clone(&state.downloads);

    tauri::async_runtime::spawn(async move {
        let slot_guard = DownloadSlotGuard::new(app.clone(), Arc::clone(&downloads), target);
        let progress = ProgressEmitter::new(app, downloads);
        let res = work(token, progress).await;
        slot_guard.complete(res);
    });
    Ok(())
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
    emit_or_warn(app, "download-progress", event);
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

pub(crate) fn inspect_download_status_in(
    runtimes_dir: &Path,
    vlm_dir: &Path,
    layout_dir: &Path,
    active_backend: BackendKind,
    active_downloads: HashMap<String, DownloadProgressEvent>,
) -> DownloadSnapshot {
    let mut runtime_installed = HashMap::new();
    for b in [BackendKind::Cuda, BackendKind::Vulkan, BackendKind::Cpu] {
        runtime_installed.insert(
            b.as_str().to_string(),
            is_runtime_installed_in(runtimes_dir, PINNED_LLAMA_BUILD, b),
        );
    }
    let (vlm_installed, vlm_corrupt) = match get_local_vlm_model_paths(Some(vlm_dir), false) {
        Ok(Some(_)) => (true, None),
        Ok(None) => (false, None),
        Err(err) => {
            tracing::warn!("VLM model integrity/IO check failed: {err}");
            (false, Some(err.to_string()))
        }
    };
    let (layout_installed, layout_corrupt) =
        match get_local_layout_model_path(Some(layout_dir), false) {
            Ok(Some(_)) => (true, None),
            Ok(None) => (false, None),
            Err(err) => (false, Some(err.to_string())),
        };
    DownloadSnapshot {
        runtime_installed,
        active_backend,
        vlm_installed,
        vlm_corrupt,
        layout_installed,
        layout_corrupt,
        active_downloads,
    }
}

#[tauri::command]
pub async fn get_download_status(state: State<'_, AppState>) -> Result<DownloadSnapshot, String> {
    let active_backend = crate::commands::settings::ensure_first_run_backend(&state).await?;
    let active_downloads = state
        .downloads
        .lock()
        .map_err(|_| "Downloads lock poisoned".to_string())?
        .active_snapshot();

    tokio::task::spawn_blocking(move || {
        inspect_download_status_in(
            &runtimes_base_dir(),
            &vlm_models_dir(),
            &layout_models_dir(),
            active_backend,
            active_downloads,
        )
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
    let client = state.http_client.clone();
    let force_reinstall = force.unwrap_or(false);
    spawn_download_task(
        app,
        &state,
        DownloadTarget::Runtime,
        || guard_server_inactive(&state.server),
        || {},
        move |token, mut progress| async move {
            ensure_runtime(&client, backend, force_reinstall, &token, |p| {
                progress.report(p)
            })
            .await
            .map(|_| ())
        },
    )
}

#[tauri::command]
pub async fn download_vlm_model(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    let client = state.http_client.clone();
    spawn_download_task(
        app,
        &state,
        DownloadTarget::VlmModel,
        || guard_server_inactive(&state.server),
        || {},
        move |token, mut progress| async move {
            dl_vlm(&client, &vlm_models_dir(), &token, |p| progress.report(p))
                .await
                .map(|_| ())
        },
    )
}

#[tauri::command]
pub async fn download_layout_model(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let client = state.http_client.clone();
    let engine = Arc::clone(&state.engine);
    spawn_download_task(
        app,
        &state,
        DownloadTarget::LayoutModel,
        || guard_no_active_extraction(&state.registry),
        || state.engine.invalidate_layout_cache(),
        move |token, mut progress| async move {
            let res = dl_layout(&client, &layout_models_dir(), &token, |p| {
                progress.report(p)
            })
            .await
            .map(|_| ());
            engine.invalidate_layout_cache();
            res
        },
    )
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

    #[test]
    fn inspect_download_status_reports_vlm_corrupt_and_ignores_legacy_only_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let runtimes_dir = dir.path().join("runtimes").join("llama-cpp");
        let models_root = dir.path().join("models");
        let vlm_dir = models_root.join("paddleocr-vl-1.8");
        let layout_dir = models_root.join("pp-doclayout-v4");

        // 1. Legacy-only dirs (b11361-cpu + paddleocr-vl-1.6 + pp-doclayout-v3) must report installed: false
        let legacy_rt = runtimes_dir.join("b11361-cpu");
        std::fs::create_dir_all(&legacy_rt).unwrap();
        std::fs::write(legacy_rt.join("llama-server.exe"), b"old").unwrap();
        std::fs::write(
            legacy_rt.join("manifest.json"),
            r#"{"tag":"b11361","backend":"cpu","executable":"llama-server.exe","assets":[]}"#,
        )
        .unwrap();
        let legacy_vlm = models_root.join("paddleocr-vl-1.6");
        std::fs::create_dir_all(&legacy_vlm).unwrap();
        std::fs::write(legacy_vlm.join("PaddleOCR-VL-1.6-GGUF.gguf"), b"old").unwrap();
        let legacy_layout = models_root.join("pp-doclayout-v3");
        std::fs::create_dir_all(&legacy_layout).unwrap();
        std::fs::write(legacy_layout.join("inference.onnx"), b"old-v3").unwrap();

        let snap_legacy = inspect_download_status_in(
            &runtimes_dir,
            &vlm_dir,
            &layout_dir,
            BackendKind::Cpu,
            HashMap::new(),
        );
        assert_eq!(snap_legacy.runtime_installed.get("cpu"), Some(&false));
        assert_eq!(snap_legacy.runtime_installed.get("cuda"), Some(&false));
        assert_eq!(snap_legacy.runtime_installed.get("vulkan"), Some(&false));
        assert!(!snap_legacy.vlm_installed);
        assert!(snap_legacy.vlm_corrupt.is_none());
        assert!(!snap_legacy.layout_installed);
        assert!(snap_legacy.layout_corrupt.is_none());

        // 2. Partial/corrupt v1.8 VLM dir and v4 layout dir set corrupt fields
        std::fs::create_dir_all(&vlm_dir).unwrap();
        std::fs::write(
            vlm_dir.join(crate::constants::VLM_MODEL_FILENAME),
            b"truncated",
        )
        .unwrap();
        std::fs::create_dir_all(&layout_dir).unwrap();
        std::fs::write(
            layout_dir.join(crate::constants::LAYOUT_MODEL_FILENAME),
            b"truncated-v4",
        )
        .unwrap();
        let snap_corrupt = inspect_download_status_in(
            &runtimes_dir,
            &vlm_dir,
            &layout_dir,
            BackendKind::Cpu,
            HashMap::new(),
        );
        assert!(!snap_corrupt.vlm_installed);
        assert!(
            snap_corrupt
                .vlm_corrupt
                .as_deref()
                .is_some_and(|m| m.contains("Size mismatch")),
            "expected vlm_corrupt to be populated, got {:?}",
            snap_corrupt.vlm_corrupt
        );
        assert!(!snap_corrupt.layout_installed);
        assert!(
            snap_corrupt
                .layout_corrupt
                .as_deref()
                .is_some_and(|m| m.contains("Size mismatch")),
            "expected layout_corrupt to be populated, got {:?}",
            snap_corrupt.layout_corrupt
        );
    }
}
