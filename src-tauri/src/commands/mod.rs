pub mod documents;
pub mod downloads;
pub mod export;
pub mod server;
pub mod settings;

use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

pub(crate) fn emit_or_warn<S: serde::Serialize + Clone>(app: &AppHandle, event: &str, payload: S) {
    if let Err(err) = app.emit(event, payload) {
        tracing::warn!("Failed to emit event '{event}': {err}");
    }
}

use crate::constants::settings_file_path;
use crate::hardware::HardwareHint;
use crate::ocr::engine::OcrEngine;
use crate::ocr::queue::DocumentRegistry;
use crate::runtime::server::ServerManager;
use crate::settings::AppSettings;

pub struct AppState {
    pub settings: Arc<Mutex<AppSettings>>,
    pub settings_persisted: Arc<Mutex<bool>>,
    pub settings_load_error: Arc<Mutex<Option<String>>>,
    pub settings_write_lock: Arc<tokio::sync::Mutex<()>>,
    pub cached_hardware_hint: Arc<tokio::sync::Mutex<Option<HardwareHint>>>,
    pub server: Arc<ServerManager>,
    pub registry: Arc<DocumentRegistry>,
    pub engine: Arc<OcrEngine>,
    pub http_client: reqwest::Client,
    pub downloads: Arc<Mutex<downloads::DownloadCoordinator>>,
    pub worker_notify: Arc<Notify>,
    pub server_poll_notify: Arc<Notify>,
    pub verified_server_pid: Arc<tokio::sync::Mutex<Option<u32>>>,
    pub app_shutdown: CancellationToken,
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

impl AppState {
    pub fn new() -> Self {
        let settings_path = settings_file_path();
        let settings_exists = settings_path.is_file();
        let (loaded, settings_load_error) = match AppSettings::load_from_path(&settings_path) {
            Ok(s) => (s, None),
            Err(err) => {
                tracing::error!("Failed to load settings.json: {err}");
                (AppSettings::default(), Some(err.to_string()))
            }
        };
        let initial_endpoint = loaded.local_endpoint();
        let http_client = reqwest::Client::builder()
            .https_only(true)
            .build()
            .expect("reqwest http client");

        Self {
            settings: Arc::new(Mutex::new(loaded)),
            settings_persisted: Arc::new(Mutex::new(settings_exists)),
            settings_load_error: Arc::new(Mutex::new(settings_load_error)),
            settings_write_lock: Arc::new(tokio::sync::Mutex::new(())),
            cached_hardware_hint: Arc::new(tokio::sync::Mutex::new(None)),
            server: Arc::new(ServerManager::new(initial_endpoint)),
            registry: Arc::new(DocumentRegistry::new()),
            engine: Arc::new(OcrEngine::new()),
            http_client,
            downloads: Arc::new(Mutex::new(downloads::DownloadCoordinator::default())),
            worker_notify: Arc::new(Notify::new()),
            server_poll_notify: Arc::new(Notify::new()),
            verified_server_pid: Arc::new(tokio::sync::Mutex::new(None)),
            app_shutdown: CancellationToken::new(),
        }
    }

    pub fn shutdown(&self) {
        self.app_shutdown.cancel();
        if let Ok(mut dl) = self.downloads.lock() {
            dl.cancel_all();
        }
        self.server.stop();
    }
}
