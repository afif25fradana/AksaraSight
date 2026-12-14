use tauri::{AppHandle, State};
use tauri_plugin_opener::OpenerExt;

use crate::commands::AppState;
use crate::constants::{app_data_dir, logs_dir, settings_file_path};
use crate::hardware::HardwareHint;
use crate::settings::{AppSettings, BackendKind};

async fn resolve_hardware_hint(state: &AppState) -> Result<HardwareHint, String> {
    state
        .cached_hardware_hint
        .get_or_try_init(|| async {
            tokio::task::spawn_blocking(crate::hardware::detect_hardware_default)
                .await
                .map_err(|e| format!("Hardware detection task failed: {e}"))
        })
        .await
        .cloned()
}

pub(crate) fn apply_first_run_backend(
    settings: &mut AppSettings,
    persisted: &mut bool,
    recommended: BackendKind,
) -> bool {
    if *persisted {
        return false;
    }
    settings.backend = recommended;
    *persisted = true;
    true
}

#[tauri::command]
pub async fn get_settings(state: State<'_, AppState>) -> Result<AppSettings, String> {
    if let Some(err) = state
        .settings_load_error
        .lock()
        .map_err(|_| "Settings lock poisoned".to_string())?
        .as_ref()
    {
        return Err(format!(
            "Settings file is unreadable or corrupt ({err}); defaults loaded. Save settings to repair."
        ));
    }

    let needs_first_run = !*state
        .settings_persisted
        .lock()
        .map_err(|_| "Settings lock poisoned".to_string())?;

    if needs_first_run {
        let recommended = resolve_hardware_hint(&state)
            .await
            .map(|h| h.recommended_backend)
            .unwrap_or(BackendKind::Cpu);

        let maybe_to_save = {
            let mut s_guard = state
                .settings
                .lock()
                .map_err(|_| "Settings lock poisoned".to_string())?;
            let mut p_guard = state
                .settings_persisted
                .lock()
                .map_err(|_| "Settings lock poisoned".to_string())?;
            if apply_first_run_backend(&mut s_guard, &mut p_guard, recommended) {
                Some(s_guard.clone())
            } else {
                None
            }
        };

        if let Some(to_save) = maybe_to_save {
            match tokio::task::spawn_blocking(move || to_save.save_atomic(&settings_file_path()))
                .await
            {
                Ok(Ok(())) => {}
                Ok(Err(err)) => tracing::warn!("Failed to persist first-run settings: {err}"),
                Err(err) => tracing::warn!("Failed to join first-run settings save task: {err}"),
            }
        }
    }

    let guard = state
        .settings
        .lock()
        .map_err(|_| "Settings lock poisoned".to_string())?;
    Ok(guard.clone())
}

#[tauri::command]
pub async fn save_settings(
    settings: AppSettings,
    state: State<'_, AppState>,
) -> Result<AppSettings, String> {
    settings.validate().map_err(|e| e.to_string())?;
    let to_save = settings.clone();
    tokio::task::spawn_blocking(move || to_save.save_atomic(&settings_file_path()))
        .await
        .map_err(|e| format!("Failed to join settings save task: {e}"))?
        .map_err(|e| e.to_string())?;

    let mut guard = state
        .settings
        .lock()
        .map_err(|_| "Settings lock poisoned".to_string())?;
    *guard = settings.clone();
    if let Ok(mut persisted_guard) = state.settings_persisted.lock() {
        *persisted_guard = true;
    }
    if let Ok(mut err_guard) = state.settings_load_error.lock() {
        *err_guard = None;
    }
    Ok(settings)
}

#[tauri::command]
pub async fn detect_hardware_default(state: State<'_, AppState>) -> Result<HardwareHint, String> {
    resolve_hardware_hint(&state).await
}

#[tauri::command]
pub async fn open_logs_folder(app: AppHandle) -> Result<(), String> {
    let dir = logs_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("Failed to create logs directory: {e}"))?;
    app.opener()
        .open_path(dir.to_string_lossy().to_string(), None::<&str>)
        .map_err(|e| format!("Failed to open logs folder: {e}"))
}

#[tauri::command]
pub async fn open_data_folder(app: AppHandle) -> Result<(), String> {
    let dir = app_data_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("Failed to create data directory: {e}"))?;
    app.opener()
        .open_path(dir.to_string_lossy().to_string(), None::<&str>)
        .map_err(|e| format!("Failed to open data folder: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_run_backend_applies_only_when_not_persisted() {
        let mut settings = AppSettings::default();
        let mut persisted = false;
        assert!(apply_first_run_backend(
            &mut settings,
            &mut persisted,
            BackendKind::Cuda
        ));
        assert_eq!(settings.backend, BackendKind::Cuda);
        assert!(persisted);

        let mut user_saved = AppSettings {
            backend: BackendKind::Cpu,
            ..Default::default()
        };
        let mut already_persisted = true;
        assert!(!apply_first_run_backend(
            &mut user_saved,
            &mut already_persisted,
            BackendKind::Cuda
        ));
        assert_eq!(user_saved.backend, BackendKind::Cpu);
    }
}
