use tauri::{AppHandle, State};
use tauri_plugin_opener::OpenerExt;

use crate::commands::AppState;
use crate::constants::{app_data_dir, logs_dir, settings_file_path};
use crate::hardware::HardwareHint;
use crate::settings::{AppSettings, BackendKind};

pub(crate) async fn resolve_hardware_hint_with<F>(
    cache: &tokio::sync::Mutex<Option<HardwareHint>>,
    force: bool,
    detector: F,
) -> Result<HardwareHint, String>
where
    F: FnOnce() -> HardwareHint + Send + 'static,
{
    let mut guard = cache.lock().await;
    if !force && let Some(cached) = guard.as_ref() {
        return Ok(cached.clone());
    }
    let detected = tokio::task::spawn_blocking(detector)
        .await
        .map_err(|e| format!("Hardware detection task failed: {e}"))?;
    *guard = Some(detected.clone());
    Ok(detected)
}

async fn resolve_hardware_hint(state: &AppState, force: bool) -> Result<HardwareHint, String> {
    resolve_hardware_hint_with(
        &state.cached_hardware_hint,
        force,
        crate::hardware::detect_hardware_default,
    )
    .await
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
        let recommended = resolve_hardware_hint(&state, false)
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
pub async fn detect_hardware_default(
    force: Option<bool>,
    state: State<'_, AppState>,
) -> Result<HardwareHint, String> {
    resolve_hardware_hint(&state, force.unwrap_or(false)).await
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

    #[tokio::test]
    async fn resolve_hardware_hint_force_true_refreshes_cached_hint() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let cache = tokio::sync::Mutex::new(None);
        let calls = Arc::new(AtomicUsize::new(0));

        let c1 = Arc::clone(&calls);
        let h1 = resolve_hardware_hint_with(&cache, false, move || {
            c1.fetch_add(1, Ordering::SeqCst);
            HardwareHint {
                gpu_name: None,
                vram_mb: None,
                driver_version: None,
                cuda_supported: false,
                recommended_backend: BackendKind::Cpu,
            }
        })
        .await
        .unwrap();
        assert_eq!(h1.recommended_backend, BackendKind::Cpu);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let c2 = Arc::clone(&calls);
        let h2 = resolve_hardware_hint_with(&cache, false, move || {
            c2.fetch_add(1, Ordering::SeqCst);
            HardwareHint {
                gpu_name: Some("RTX".into()),
                vram_mb: Some(8192),
                driver_version: Some("560.00".into()),
                cuda_supported: true,
                recommended_backend: BackendKind::Cuda,
            }
        })
        .await
        .unwrap();
        assert_eq!(h2.recommended_backend, BackendKind::Cpu);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let c3 = Arc::clone(&calls);
        let h3 = resolve_hardware_hint_with(&cache, true, move || {
            c3.fetch_add(1, Ordering::SeqCst);
            HardwareHint {
                gpu_name: Some("RTX".into()),
                vram_mb: Some(8192),
                driver_version: Some("560.00".into()),
                cuda_supported: true,
                recommended_backend: BackendKind::Cuda,
            }
        })
        .await
        .unwrap();
        assert_eq!(h3.recommended_backend, BackendKind::Cuda);
        assert_eq!(h3.vram_mb, Some(8192));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}
