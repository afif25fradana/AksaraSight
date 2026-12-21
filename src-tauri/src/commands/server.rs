use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Manager, State};

use crate::commands::downloads::DownloadCoordinator;
use crate::commands::{AppState, emit_or_warn};
use crate::runtime::downloader::DownloadTarget;
use crate::runtime::server::{ServerStatus, ServerStatusInfo};

pub(crate) fn guard_no_active_server_downloads(
    downloads: &std::sync::Mutex<DownloadCoordinator>,
) -> Result<(), String> {
    let dl = downloads
        .lock()
        .map_err(|_| "Downloads lock poisoned".to_string())?;
    if dl.is_active(DownloadTarget::Runtime) || dl.is_active(DownloadTarget::VlmModel) {
        return Err(
            "Cannot start server while a runtime or VLM model download is active.".to_string(),
        );
    }
    Ok(())
}

#[tauri::command]
pub async fn get_server_status(state: State<'_, AppState>) -> Result<ServerStatusInfo, String> {
    Ok(state.server.poll_status().await)
}

#[tauri::command]
pub async fn start_server(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<ServerStatusInfo, String> {
    guard_no_active_server_downloads(&state.downloads)?;
    {
        let mut verified = state.verified_server_pid.lock().await;
        *verified = None;
    }

    let settings = state
        .settings
        .lock()
        .map_err(|_| "Settings lock poisoned".to_string())?
        .clone();
    let server = Arc::clone(&state.server);

    let start_res = tokio::task::spawn_blocking(move || server.start(&settings))
        .await
        .map_err(|e| format!("Failed to join server start task: {e}"))?;

    let snapshot = state.server.status_snapshot();
    emit_or_warn(&app, "server-status", snapshot.clone());
    state.server_poll_notify.notify_one();

    start_res.map_err(|e| e.to_string())?;
    Ok(snapshot)
}

#[tauri::command]
pub async fn stop_server(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<ServerStatusInfo, String> {
    {
        let mut verified = state.verified_server_pid.lock().await;
        *verified = None;
    }

    let server = Arc::clone(&state.server);
    tokio::task::spawn_blocking(move || server.stop())
        .await
        .map_err(|e| format!("Failed to join server stop task: {e}"))?;

    let snapshot = state.server.status_snapshot();
    emit_or_warn(&app, "server-status", snapshot.clone());
    state.server_poll_notify.notify_one();
    Ok(snapshot)
}

pub fn spawn_server_status_monitor(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        let mut last_key: Option<(ServerStatus, Option<u32>, String)> = None;

        loop {
            if state.app_shutdown.is_cancelled() {
                break;
            }

            let info = state.server.poll_status().await;
            let key = (info.status, info.pid, info.message.clone());
            if last_key.as_ref() != Some(&key) {
                last_key = Some(key);
                emit_or_warn(&app, "server-status", info.clone());
            }

            match info.status {
                ServerStatus::Starting => {
                    tokio::select! {
                        _ = state.app_shutdown.cancelled() => break,
                        _ = state.server_poll_notify.notified() => {},
                        _ = tokio::time::sleep(Duration::from_millis(500)) => {},
                    }
                }
                ServerStatus::Ready => {
                    tokio::select! {
                        _ = state.app_shutdown.cancelled() => break,
                        _ = state.server_poll_notify.notified() => {},
                        _ = tokio::time::sleep(Duration::from_millis(3000)) => {},
                    }
                }
                ServerStatus::Offline | ServerStatus::Error => {
                    tokio::select! {
                        _ = state.app_shutdown.cancelled() => break,
                        _ = state.server_poll_notify.notified() => {},
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use tokio_util::sync::CancellationToken;

    #[test]
    fn active_runtime_or_vlm_download_blocks_start_server_guard() {
        let downloads = Mutex::new(DownloadCoordinator::default());
        let shutdown = CancellationToken::new();

        assert!(guard_no_active_server_downloads(&downloads).is_ok());

        downloads
            .lock()
            .unwrap()
            .try_start(DownloadTarget::LayoutModel, &shutdown)
            .unwrap();
        assert!(guard_no_active_server_downloads(&downloads).is_ok());
        downloads
            .lock()
            .unwrap()
            .finish(DownloadTarget::LayoutModel);

        downloads
            .lock()
            .unwrap()
            .try_start(DownloadTarget::Runtime, &shutdown)
            .unwrap();
        assert!(guard_no_active_server_downloads(&downloads).is_err());
        downloads.lock().unwrap().finish(DownloadTarget::Runtime);

        downloads
            .lock()
            .unwrap()
            .try_start(DownloadTarget::VlmModel, &shutdown)
            .unwrap();
        assert!(guard_no_active_server_downloads(&downloads).is_err());
    }
}
