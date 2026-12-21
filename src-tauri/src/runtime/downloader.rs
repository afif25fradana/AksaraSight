use futures_util::StreamExt;
use reqwest::header::{ACCEPT, RANGE, USER_AGENT};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use thiserror::Error;
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

use crate::constants::{
    LAYOUT_MODEL_FILENAME, LAYOUT_MODEL_SHA256, LAYOUT_MODEL_SIZE_BYTES, LLAMA_GITHUB_API_TAG_URL,
    PINNED_LAYOUT_REPO, PINNED_LAYOUT_REVISION, PINNED_LLAMA_BUILD, PINNED_RUNTIME_HASHES,
    PINNED_VLM_REPO, PINNED_VLM_REVISION, REQUIRED_EXTRA_DISK_BYTES, VLM_MMPROJ_FILENAME,
    VLM_MMPROJ_SHA256, VLM_MMPROJ_SIZE_BYTES, VLM_MODEL_FILENAME, VLM_MODEL_SHA256,
    VLM_MODEL_SIZE_BYTES, huggingface_resolve_url, layout_models_dir, runtimes_base_dir,
    vlm_models_dir,
};
use crate::settings::BackendKind;

const DOWNLOAD_STALL_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Error)]
pub enum DownloaderError {
    #[error("Download cancelled")]
    Cancelled,
    #[error("Insufficient disk space: {available} bytes available, {required} bytes required")]
    InsufficientDiskSpace { available: u64, required: u64 },
    #[error("Integrity verification failed for '{file}': {reason}")]
    Integrity { file: String, reason: String },
    #[error("Zip-slip path traversal attempt in archive member '{0}'")]
    ZipSlip(String),
    #[error("Runtime binary validation failed: {0}")]
    Validation(String),
    #[error("Network / HTTP error: {0}")]
    Network(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Archive error: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("Layout model '{path}' is corrupt: {reason}")]
    CorruptLayoutModel { path: PathBuf, reason: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadTarget {
    Runtime,
    VlmModel,
    LayoutModel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadPhase {
    Downloading,
    Verifying,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadProgress {
    pub target: DownloadTarget,
    pub stage: String,
    pub current_file: String,
    pub bytes_downloaded: u64,
    pub total_bytes: u64,
    pub percent: f64,
}

#[derive(Debug, Clone)]
pub struct ReleaseAssetInfo {
    pub name: String,
    pub download_url: String,
    pub size: u64,
    pub digest: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RuntimeManifest {
    pub tag: String,
    pub backend: String,
    pub executable: String,
    pub assets: Vec<String>,
}

pub fn runtime_dir(tag: &str, backend: BackendKind) -> PathBuf {
    runtimes_base_dir().join(format!("{}-{}", tag.trim(), backend.as_str()))
}

pub fn resolve_asset_names(backend: BackendKind, tag: &str) -> Vec<String> {
    let clean_tag = tag.trim();
    match backend {
        BackendKind::Cuda => vec![
            format!("llama-{clean_tag}-bin-win-cuda-12.4-x64.zip"),
            "cudart-llama-bin-win-cuda-12.4-x64.zip".to_string(),
        ],
        BackendKind::Vulkan => vec![format!("llama-{clean_tag}-bin-win-vulkan-x64.zip")],
        BackendKind::Cpu => vec![format!("llama-{clean_tag}-bin-win-cpu-x64.zip")],
    }
}

pub fn pinned_runtime_hash(asset_name: &str) -> Option<&'static str> {
    PINNED_RUNTIME_HASHES
        .iter()
        .find(|(name, _)| *name == asset_name)
        .map(|(_, hash)| *hash)
}

fn compute_sha256_inner(
    path: &Path,
    cancel: Option<&CancellationToken>,
) -> Result<String, DownloaderError> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(DownloaderError::Cancelled);
        }
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(DownloaderError::Cancelled);
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn compute_sha256_file(path: &Path) -> Result<String, std::io::Error> {
    compute_sha256_inner(path, None).map_err(|err| match err {
        DownloaderError::Io(io_err) => io_err,
        other => std::io::Error::other(other.to_string()),
    })
}

pub async fn compute_sha256_cancellable(
    path: PathBuf,
    cancel: CancellationToken,
) -> Result<String, DownloaderError> {
    tokio::task::spawn_blocking(move || compute_sha256_inner(&path, Some(&cancel)))
        .await
        .map_err(|e| {
            DownloaderError::Io(std::io::Error::other(format!("SHA-256 task failed: {e}")))
        })?
}

pub fn is_runtime_installed(tag: &str, backend: BackendKind) -> bool {
    let dir = runtime_dir(tag, backend);
    let manifest_path = dir.join("manifest.json");
    let exe_path = dir.join("llama-server.exe");
    if !dir.is_dir() || !manifest_path.is_file() || !exe_path.is_file() {
        return false;
    }
    let Ok(raw) = fs::read_to_string(&manifest_path) else {
        return false;
    };
    let Ok(manifest) = serde_json::from_str::<RuntimeManifest>(&raw) else {
        return false;
    };
    manifest.tag == tag.trim() && manifest.backend == backend.as_str()
}

pub fn get_installed_runtime_path(tag: &str, backend: BackendKind) -> Option<PathBuf> {
    if is_runtime_installed(tag, backend) {
        Some(runtime_dir(tag, backend).join("llama-server.exe"))
    } else {
        None
    }
}

pub fn get_local_vlm_model_paths(
    models_dir: Option<&Path>,
    verify_hash: bool,
) -> Result<Option<(PathBuf, PathBuf)>, DownloaderError> {
    let dir = models_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(vlm_models_dir);
    let model_path = dir.join(VLM_MODEL_FILENAME);
    let mmproj_path = dir.join(VLM_MMPROJ_FILENAME);
    let specs = [
        (
            &model_path,
            VLM_MODEL_FILENAME,
            VLM_MODEL_SIZE_BYTES,
            VLM_MODEL_SHA256,
        ),
        (
            &mmproj_path,
            VLM_MMPROJ_FILENAME,
            VLM_MMPROJ_SIZE_BYTES,
            VLM_MMPROJ_SHA256,
        ),
    ];

    let mut any_missing = false;
    for (path, filename, expected_size, expected_sha) in specs {
        if !path.exists() {
            any_missing = true;
            continue;
        }
        if !path.is_file() {
            return Err(DownloaderError::Integrity {
                file: filename.to_string(),
                reason: "Path is not a regular file".to_string(),
            });
        }
        let actual_size = fs::metadata(path)?.len();
        if actual_size != expected_size {
            return Err(DownloaderError::Integrity {
                file: filename.to_string(),
                reason: format!("Size mismatch: expected {expected_size} bytes, got {actual_size}"),
            });
        }
        if verify_hash {
            let actual_sha = compute_sha256_file(path)?;
            if !actual_sha.eq_ignore_ascii_case(expected_sha) {
                return Err(DownloaderError::Integrity {
                    file: filename.to_string(),
                    reason: format!("SHA-256 mismatch: expected {expected_sha}, got {actual_sha}"),
                });
            }
        }
    }

    if any_missing {
        return Ok(None);
    }
    Ok(Some((model_path, mmproj_path)))
}

/// Resolves cached PP-DocLayoutV3 `inference.onnx`.
/// Returns `Ok(None)` when absent; returns `Err(CorruptLayoutModel)` if present with size/SHA-256 mismatch.
pub fn get_local_layout_model_path(
    models_dir: Option<&Path>,
    verify_hash: bool,
) -> Result<Option<PathBuf>, DownloaderError> {
    let dir = models_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(layout_models_dir);
    let candidate = dir.join(LAYOUT_MODEL_FILENAME);
    if !candidate.exists() {
        return Ok(None);
    }
    if !candidate.is_file() {
        return Err(DownloaderError::CorruptLayoutModel {
            path: candidate,
            reason: "Path is not a regular file".to_string(),
        });
    }
    let actual_size = fs::metadata(&candidate)?.len();
    if actual_size != LAYOUT_MODEL_SIZE_BYTES {
        return Err(DownloaderError::CorruptLayoutModel {
            path: candidate,
            reason: format!(
                "Size mismatch: expected {LAYOUT_MODEL_SIZE_BYTES} bytes, got {actual_size}"
            ),
        });
    }
    if verify_hash {
        let actual_sha = compute_sha256_file(&candidate)?;
        if !actual_sha.eq_ignore_ascii_case(LAYOUT_MODEL_SHA256) {
            return Err(DownloaderError::CorruptLayoutModel {
                path: candidate,
                reason: format!(
                    "SHA-256 mismatch: expected {LAYOUT_MODEL_SHA256}, got {actual_sha}"
                ),
            });
        }
    }
    Ok(Some(candidate))
}

pub fn check_available_disk_space(dir: &Path, required_bytes: u64) -> Result<(), DownloaderError> {
    fs::create_dir_all(dir)?;
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

        let wide: Vec<u16> = dir
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut free_bytes: u64 = 0;
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut free_bytes,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if ok != 0 && free_bytes < required_bytes {
            return Err(DownloaderError::InsufficientDiskSpace {
                available: free_bytes,
                required: required_bytes,
            });
        }
    }
    Ok(())
}

/// Validates every ZIP entry before extracting any bytes (zip-slip immune).
pub fn safe_extract_zip(zip_path: &Path, target_dir: &Path) -> Result<(), DownloaderError> {
    fs::create_dir_all(target_dir)?;
    let file = File::open(zip_path)?;
    let mut archive = zip::ZipArchive::new(file)?;

    // Pre-flight validation of all entries
    for idx in 0..archive.len() {
        let entry = archive.by_index(idx)?;
        let raw_name = entry.name()?;
        let rel = Path::new(raw_name.as_ref());
        if rel.is_absolute() {
            return Err(DownloaderError::ZipSlip(raw_name.to_string()));
        }
        for comp in rel.components() {
            match comp {
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(DownloaderError::ZipSlip(raw_name.to_string()));
                }
                Component::Normal(_) | Component::CurDir => {}
            }
        }
    }

    for idx in 0..archive.len() {
        let mut entry = archive.by_index(idx)?;
        let entry_name = entry.name()?.into_owned();
        let Some(enclosed) = entry.enclosed_name() else {
            return Err(DownloaderError::ZipSlip(entry_name));
        };
        let out_path = target_dir.join(enclosed);
        if entry.is_dir() {
            fs::create_dir_all(&out_path)?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut out_file = File::create(&out_path)?;
            std::io::copy(&mut entry, &mut out_file)?;
        }
    }
    Ok(())
}

#[cfg(windows)]
static ERROR_MODE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(windows)]
struct ErrorModeGuard {
    prev_mode: u32,
    _lock: std::sync::MutexGuard<'static, ()>,
}

#[cfg(windows)]
impl ErrorModeGuard {
    fn suppress_crash_dialogs() -> Self {
        use windows_sys::Win32::System::Diagnostics::Debug::{
            GetErrorMode, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode,
        };
        let lock = ERROR_MODE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev_mode = unsafe { GetErrorMode() };
        unsafe { SetErrorMode(prev_mode | SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX) };
        Self {
            prev_mode,
            _lock: lock,
        }
    }
}

#[cfg(windows)]
impl Drop for ErrorModeGuard {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Diagnostics::Debug::SetErrorMode;
        unsafe {
            SetErrorMode(self.prev_mode);
        }
    }
}

pub(crate) fn validate_binary_with_args_and_timeout(
    exe_path: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<bool, DownloaderError> {
    if !exe_path.is_file() {
        return Ok(false);
    }
    let parent = exe_path
        .parent()
        .ok_or_else(|| DownloaderError::Validation("Missing parent directory".into()))?;

    let mut cmd = Command::new(exe_path);
    cmd.args(args)
        .current_dir(parent)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(crate::constants::CREATE_NO_WINDOW);
    }

    // CreateProcessW inherits the process error mode, so serialize and scope SetErrorMode strictly around spawn.
    let spawn_res = {
        #[cfg(windows)]
        let _guard = ErrorModeGuard::suppress_crash_dialogs();
        cmd.spawn()
    };
    let mut child = match spawn_res {
        Ok(child) => child,
        Err(err) => {
            tracing::warn!(
                "Failed to spawn runtime binary '{}': {err}",
                exe_path.display()
            );
            return Ok(false);
        }
    };

    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success() {
                    return Ok(true);
                }
                if let Some(code) = status.code()
                    && (code as u32) == 0xC000_0135
                {
                    return Err(DownloaderError::Validation(
                        "Runtime failed to launch because Microsoft Visual C++ 2015–2022 Redistributable (x64) is missing (0xC0000135).".into(),
                    ));
                }
                return Ok(false);
            }
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(DownloaderError::Validation(format!(
                        "Runtime binary validation timed out after {}ms",
                        timeout.as_millis()
                    )));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(DownloaderError::Validation(format!(
                    "Failed while waiting for runtime binary: {err}"
                )));
            }
        }
    }
}

/// Validates extracted `llama-server.exe` by running `--version` (fallback `-h`) with 5s timeout.
pub fn validate_runtime_binary(exe_path: &Path) -> Result<bool, DownloaderError> {
    if !exe_path.is_file() {
        return Ok(false);
    }
    for flag in ["--version", "-h"] {
        if validate_binary_with_args_and_timeout(exe_path, &[flag], Duration::from_secs(5))? {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn verify_digest_contract(
    asset_name: &str,
    computed_hex: &str,
    api_digest: Option<&str>,
    pinned_hex: Option<&str>,
) -> Result<(), DownloaderError> {
    let api_clean = api_digest.map(|d| {
        d.split(':')
            .next_back()
            .unwrap_or(d)
            .trim()
            .to_ascii_lowercase()
    });
    let pinned_clean = pinned_hex.map(|h| h.trim().to_ascii_lowercase());

    if let (Some(api_h), Some(pin_h)) = (&api_clean, &pinned_clean)
        && api_h != pin_h
    {
        return Err(DownloaderError::Integrity {
            file: asset_name.to_string(),
            reason: format!(
                "Digest mismatch between API digest ({api_h}) and pinned hash ({pin_h})"
            ),
        });
    }

    let expected = pinned_clean
        .or(api_clean)
        .ok_or_else(|| DownloaderError::Integrity {
            file: asset_name.to_string(),
            reason: "No authoritative SHA-256 digest available (fail-closed)".to_string(),
        })?;

    if !computed_hex.eq_ignore_ascii_case(&expected) {
        return Err(DownloaderError::Integrity {
            file: asset_name.to_string(),
            reason: format!("SHA-256 mismatch: expected {expected}, got {computed_hex}"),
        });
    }
    Ok(())
}

pub async fn fetch_release_assets_metadata(
    client: &reqwest::Client,
    api_url: Option<&str>,
    cancel: &CancellationToken,
) -> Result<HashMap<String, ReleaseAssetInfo>, DownloaderError> {
    let url = api_url.unwrap_or(LLAMA_GITHUB_API_TAG_URL);
    let req = client
        .get(url)
        .header(USER_AGENT, "AksaraSight-Local-Desktop")
        .header(ACCEPT, "application/vnd.github.v3+json");

    let resp = tokio::select! {
        _ = cancel.cancelled() => return Err(DownloaderError::Cancelled),
        r = tokio::time::timeout(DOWNLOAD_STALL_TIMEOUT, req.send()) => {
            r.map_err(|_| DownloaderError::Network("GitHub release metadata request timed out".into()))?
                .map_err(|e| DownloaderError::Network(e.to_string()))?
        }
    };

    let status = resp.status();
    if status.as_u16() == 404 {
        return Err(DownloaderError::Network(format!(
            "Target release not found at {url}"
        )));
    }
    if status.as_u16() == 403 {
        return Err(DownloaderError::Network(
            "GitHub API rate limit exceeded".to_string(),
        ));
    }
    if !status.is_success() {
        return Err(DownloaderError::Network(format!(
            "GitHub API returned HTTP {status}"
        )));
    }

    let body: serde_json::Value = tokio::select! {
        _ = cancel.cancelled() => return Err(DownloaderError::Cancelled),
        r = tokio::time::timeout(DOWNLOAD_STALL_TIMEOUT, resp.json::<serde_json::Value>()) => {
            r.map_err(|_| DownloaderError::Network("GitHub release metadata body timed out".into()))?
                .map_err(|e| DownloaderError::Network(e.to_string()))?
        }
    };
    let assets_arr = body
        .get("assets")
        .and_then(|v| v.as_array())
        .ok_or_else(|| DownloaderError::Network("Missing 'assets' array in release JSON".into()))?;

    let mut map = HashMap::new();
    for item in assets_arr {
        let Some(name) = item.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(download_url) = item.get("browser_download_url").and_then(|v| v.as_str()) else {
            continue;
        };
        let size = item.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
        let digest = item
            .get("digest")
            .and_then(|v| v.as_str())
            .map(ToString::to_string)
            .or_else(|| pinned_runtime_hash(name).map(|h| format!("sha256:{h}")));

        map.insert(
            name.to_string(),
            ReleaseAssetInfo {
                name: name.to_string(),
                download_url: download_url.to_string(),
                size,
                digest,
            },
        );
    }
    Ok(map)
}

#[allow(clippy::too_many_arguments)]
pub async fn download_file_resumable<F>(
    client: &reqwest::Client,
    url: &str,
    dest_file: &Path,
    filename: &str,
    expected_size: u64,
    expected_sha256: Option<&str>,
    api_digest: Option<&str>,
    cancel: &CancellationToken,
    on_progress: F,
) -> Result<PathBuf, DownloaderError>
where
    F: FnMut(DownloadPhase, u64, u64),
{
    download_file_resumable_with_stall_timeout(
        client,
        url,
        dest_file,
        filename,
        expected_size,
        expected_sha256,
        api_digest,
        DOWNLOAD_STALL_TIMEOUT,
        cancel,
        on_progress,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn download_file_resumable_with_stall_timeout<F>(
    client: &reqwest::Client,
    url: &str,
    dest_file: &Path,
    filename: &str,
    expected_size: u64,
    expected_sha256: Option<&str>,
    api_digest: Option<&str>,
    stall_timeout: Duration,
    cancel: &CancellationToken,
    mut on_progress: F,
) -> Result<PathBuf, DownloaderError>
where
    F: FnMut(DownloadPhase, u64, u64),
{
    if let Some(parent) = dest_file.parent() {
        fs::create_dir_all(parent)?;
    }

    if dest_file.is_file() {
        let len = fs::metadata(dest_file)?.len();
        if expected_size == 0 || len == expected_size {
            on_progress(DownloadPhase::Verifying, len, len);
            let computed =
                compute_sha256_cancellable(dest_file.to_path_buf(), cancel.clone()).await?;
            if verify_digest_contract(filename, &computed, api_digest, expected_sha256).is_ok() {
                on_progress(DownloadPhase::Downloading, len, len);
                return Ok(dest_file.to_path_buf());
            }
        }
        fs::remove_file(dest_file)?;
    }

    let part_file = dest_file.with_file_name(format!("{filename}.part"));
    let mut existing_bytes = 0u64;
    if part_file.is_file() {
        let part_len = fs::metadata(&part_file)?.len();
        if expected_size > 0 && part_len > expected_size {
            fs::remove_file(&part_file)?;
        } else if expected_size > 0 && part_len == expected_size {
            on_progress(DownloadPhase::Verifying, expected_size, expected_size);
            let computed =
                compute_sha256_cancellable(part_file.to_path_buf(), cancel.clone()).await?;
            if verify_digest_contract(filename, &computed, api_digest, expected_sha256).is_ok() {
                fs::rename(&part_file, dest_file)?;
                on_progress(DownloadPhase::Downloading, expected_size, expected_size);
                return Ok(dest_file.to_path_buf());
            }
            fs::remove_file(&part_file)?;
        } else {
            existing_bytes = part_len;
        }
    }

    let mut req = client
        .get(url)
        .header(USER_AGENT, "AksaraSight-Local-Desktop");
    if existing_bytes > 0 {
        req = req.header(RANGE, format!("bytes={existing_bytes}-"));
    }

    let mut resp = tokio::select! {
        _ = cancel.cancelled() => return Err(DownloaderError::Cancelled),
        r = tokio::time::timeout(stall_timeout, req.send()) => {
            r.map_err(|_| DownloaderError::Network(format!("Download request timed out for {filename}")))?
                .map_err(|e| DownloaderError::Network(e.to_string()))?
        }
    };

    if resp.status().as_u16() == 416 {
        let _ = fs::remove_file(&part_file);
        existing_bytes = 0;
        let retry_req = client
            .get(url)
            .header(USER_AGENT, "AksaraSight-Local-Desktop");
        resp = tokio::select! {
            _ = cancel.cancelled() => return Err(DownloaderError::Cancelled),
            r = tokio::time::timeout(stall_timeout, retry_req.send()) => {
                r.map_err(|_| DownloaderError::Network(format!("Download request timed out for {filename}")))?
                    .map_err(|e| DownloaderError::Network(e.to_string()))?
            }
        };
    }

    let status = resp.status();
    let append_mode = if status.as_u16() == 206 {
        true
    } else if status.is_success() {
        existing_bytes = 0;
        false
    } else {
        return Err(DownloaderError::Network(format!(
            "Download HTTP error {status} for {filename}"
        )));
    };

    let total_bytes = if expected_size > 0 {
        expected_size
    } else {
        resp.content_length()
            .unwrap_or(0)
            .saturating_add(existing_bytes)
    };

    let std_file = if append_mode {
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&part_file)?
    } else {
        OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&part_file)?
    };
    let mut async_file = tokio::fs::File::from_std(std_file);
    let mut downloaded = existing_bytes;
    on_progress(DownloadPhase::Downloading, downloaded, total_bytes);

    let mut stream = resp.bytes_stream();
    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                let _ = async_file.flush().await;
                return Err(DownloaderError::Cancelled);
            }
            chunk_res = tokio::time::timeout(stall_timeout, stream.next()) => {
                let chunk = match chunk_res {
                    Ok(item) => item,
                    Err(_) => {
                        let _ = async_file.flush().await;
                        return Err(DownloaderError::Network(format!(
                            "Download stalled for {filename} (no data for {}s)",
                            stall_timeout.as_secs()
                        )));
                    }
                };
                match chunk {
                    Some(Ok(bytes)) => {
                        async_file.write_all(&bytes).await?;
                        downloaded += bytes.len() as u64;
                        on_progress(DownloadPhase::Downloading, downloaded, total_bytes);
                    }
                    Some(Err(e)) => {
                        return Err(DownloaderError::Network(e.to_string()));
                    }
                    None => break,
                }
            }
        }
    }
    async_file.flush().await?;
    drop(async_file);

    on_progress(DownloadPhase::Verifying, downloaded, total_bytes);
    let computed = compute_sha256_cancellable(part_file.to_path_buf(), cancel.clone()).await?;
    if let Err(err) = verify_digest_contract(filename, &computed, api_digest, expected_sha256) {
        let _ = fs::remove_file(&part_file);
        return Err(err);
    }

    if dest_file.exists() {
        let _ = fs::remove_file(dest_file);
    }
    fs::rename(&part_file, dest_file)?;
    Ok(dest_file.to_path_buf())
}

pub async fn download_vlm_models<F>(
    client: &reqwest::Client,
    dest_dir: &Path,
    cancel: &CancellationToken,
    on_progress: F,
) -> Result<(PathBuf, PathBuf), DownloaderError>
where
    F: FnMut(DownloadProgress),
{
    let model_url =
        huggingface_resolve_url(PINNED_VLM_REPO, PINNED_VLM_REVISION, VLM_MODEL_FILENAME);
    let mmproj_url =
        huggingface_resolve_url(PINNED_VLM_REPO, PINNED_VLM_REVISION, VLM_MMPROJ_FILENAME);
    download_vlm_models_with_spec(
        client,
        dest_dir,
        [
            (
                VLM_MODEL_FILENAME,
                VLM_MODEL_SIZE_BYTES,
                VLM_MODEL_SHA256,
                &model_url,
            ),
            (
                VLM_MMPROJ_FILENAME,
                VLM_MMPROJ_SIZE_BYTES,
                VLM_MMPROJ_SHA256,
                &mmproj_url,
            ),
        ],
        REQUIRED_EXTRA_DISK_BYTES,
        check_available_disk_space,
        cancel,
        on_progress,
    )
    .await
}

pub async fn download_layout_model<F>(
    client: &reqwest::Client,
    dest_dir: &Path,
    cancel: &CancellationToken,
    on_progress: F,
) -> Result<PathBuf, DownloaderError>
where
    F: FnMut(DownloadProgress),
{
    let url = huggingface_resolve_url(
        PINNED_LAYOUT_REPO,
        PINNED_LAYOUT_REVISION,
        LAYOUT_MODEL_FILENAME,
    );
    download_layout_model_with_spec(
        client,
        dest_dir,
        LAYOUT_MODEL_FILENAME,
        LAYOUT_MODEL_SIZE_BYTES,
        LAYOUT_MODEL_SHA256,
        &url,
        100_000_000,
        check_available_disk_space,
        cancel,
        on_progress,
    )
    .await
}

pub(crate) async fn download_vlm_models_with_spec<F, D>(
    client: &reqwest::Client,
    dest_dir: &Path,
    specs: [(&str, u64, &str, &str); 2],
    extra_disk_bytes: u64,
    disk_check: D,
    cancel: &CancellationToken,
    mut on_progress: F,
) -> Result<(PathBuf, PathBuf), DownloaderError>
where
    F: FnMut(DownloadProgress),
    D: Fn(&Path, u64) -> Result<(), DownloaderError>,
{
    let total_bytes: u64 = specs.iter().map(|(_, s, _, _)| *s).sum();
    let mut verified_bytes = 0u64;
    let mut remaining_bytes = 0u64;
    let mut statuses = Vec::with_capacity(2);

    for (name, size, sha, url) in specs {
        let dest = dest_dir.join(name);
        let mut already_verified = false;
        if dest.is_file() && fs::metadata(&dest)?.len() == size {
            let pct = if total_bytes > 0 {
                ((verified_bytes as f64 / total_bytes as f64) * 100.0).min(100.0)
            } else {
                0.0
            };
            on_progress(DownloadProgress {
                target: DownloadTarget::VlmModel,
                stage: format!("Verifying {name} (SHA-256)..."),
                current_file: name.to_string(),
                bytes_downloaded: verified_bytes,
                total_bytes,
                percent: (pct * 100.0).round() / 100.0,
            });
            let computed = compute_sha256_cancellable(dest.clone(), cancel.clone()).await?;
            if verify_digest_contract(name, &computed, None, Some(sha)).is_ok() {
                verified_bytes += size;
                already_verified = true;
            } else {
                fs::remove_file(&dest)?;
                remaining_bytes += size;
            }
        } else {
            remaining_bytes += size;
        }
        statuses.push((name, size, sha, url, dest, already_verified));
    }

    if remaining_bytes == 0 {
        on_progress(DownloadProgress {
            target: DownloadTarget::VlmModel,
            stage: format!("Verified {}", specs[1].0),
            current_file: specs[1].0.to_string(),
            bytes_downloaded: total_bytes,
            total_bytes,
            percent: 100.0,
        });
        return Ok((statuses.remove(0).4, statuses.remove(0).4));
    }

    disk_check(dest_dir, remaining_bytes + extra_disk_bytes)?;

    let mut completed_base = verified_bytes;
    let mut final_paths = Vec::with_capacity(2);
    for (name, size, sha, url, dest, already_verified) in statuses {
        if already_verified {
            final_paths.push(dest);
            continue;
        }
        let placed = download_file_resumable(
            client,
            url,
            &dest,
            name,
            size,
            Some(sha),
            None,
            cancel,
            |phase, done, _| {
                let agg = completed_base + done;
                let pct = if total_bytes > 0 {
                    ((agg as f64 / total_bytes as f64) * 100.0).min(100.0)
                } else {
                    0.0
                };
                let stage = match phase {
                    DownloadPhase::Downloading => format!("Downloading {name}"),
                    DownloadPhase::Verifying => format!("Verifying {name} (SHA-256)..."),
                };
                on_progress(DownloadProgress {
                    target: DownloadTarget::VlmModel,
                    stage,
                    current_file: name.to_string(),
                    bytes_downloaded: agg,
                    total_bytes,
                    percent: (pct * 100.0).round() / 100.0,
                });
            },
        )
        .await?;
        completed_base += size;
        final_paths.push(placed);
    }
    Ok((final_paths.remove(0), final_paths.remove(0)))
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn download_layout_model_with_spec<F, D>(
    client: &reqwest::Client,
    dest_dir: &Path,
    filename: &str,
    expected_size: u64,
    expected_sha: &str,
    url: &str,
    extra_disk_bytes: u64,
    disk_check: D,
    cancel: &CancellationToken,
    mut on_progress: F,
) -> Result<PathBuf, DownloaderError>
where
    F: FnMut(DownloadProgress),
    D: Fn(&Path, u64) -> Result<(), DownloaderError>,
{
    let dest = dest_dir.join(filename);
    if dest.is_file() && fs::metadata(&dest)?.len() == expected_size {
        on_progress(DownloadProgress {
            target: DownloadTarget::LayoutModel,
            stage: format!("Verifying {filename} (SHA-256)..."),
            current_file: filename.to_string(),
            bytes_downloaded: 0,
            total_bytes: expected_size,
            percent: 0.0,
        });
        let computed = compute_sha256_cancellable(dest.clone(), cancel.clone()).await?;
        if verify_digest_contract(filename, &computed, None, Some(expected_sha)).is_ok() {
            on_progress(DownloadProgress {
                target: DownloadTarget::LayoutModel,
                stage: format!("Verified {filename}"),
                current_file: filename.to_string(),
                bytes_downloaded: expected_size,
                total_bytes: expected_size,
                percent: 100.0,
            });
            return Ok(dest);
        }
        fs::remove_file(&dest)?;
    }

    disk_check(dest_dir, expected_size + extra_disk_bytes)?;
    download_file_resumable(
        client,
        url,
        &dest,
        filename,
        expected_size,
        Some(expected_sha),
        None,
        cancel,
        |phase, done, total| {
            let pct = if total > 0 {
                ((done as f64 / total as f64) * 100.0).min(100.0)
            } else {
                0.0
            };
            let stage = match phase {
                DownloadPhase::Downloading => "Downloading PP-DocLayoutV3 ONNX".to_string(),
                DownloadPhase::Verifying => format!("Verifying {filename} (SHA-256)..."),
            };
            on_progress(DownloadProgress {
                target: DownloadTarget::LayoutModel,
                stage,
                current_file: filename.to_string(),
                bytes_downloaded: done,
                total_bytes: total,
                percent: (pct * 100.0).round() / 100.0,
            });
        },
    )
    .await
}

fn remove_path_if_exists(path: &Path) -> Result<(), std::io::Error> {
    if !path.exists() {
        return Ok(());
    }
    if path.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

pub(crate) fn swap_staging_to_final(
    staging_dir: &Path,
    final_dir: &Path,
) -> Result<(), DownloaderError> {
    let backup_dir = final_dir.with_file_name(format!(
        "{}.backup",
        final_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("runtime")
    ));

    remove_path_if_exists(&backup_dir)?;

    let had_existing = final_dir.exists();
    if had_existing {
        fs::rename(final_dir, &backup_dir)?;
    }

    if let Err(err) = fs::rename(staging_dir, final_dir) {
        if had_existing
            && backup_dir.exists()
            && let Err(rollback_err) = fs::rename(&backup_dir, final_dir)
        {
            tracing::error!(
                "Failed to rollback runtime backup '{}' to '{}': {rollback_err}",
                backup_dir.display(),
                final_dir.display()
            );
            return Err(std::io::Error::new(
                err.kind(),
                format!(
                    "Failed to swap staging runtime into '{}': {err}; rollback from '{}' also failed: {rollback_err}",
                    final_dir.display(),
                    backup_dir.display()
                ),
            )
            .into());
        }
        return Err(err.into());
    }

    if had_existing
        && backup_dir.exists()
        && let Err(err) = remove_path_if_exists(&backup_dir)
    {
        tracing::warn!(
            "Installed runtime to '{}', but failed to remove backup directory '{}': {err}",
            final_dir.display(),
            backup_dir.display()
        );
    }

    Ok(())
}

pub async fn ensure_runtime<F>(
    client: &reqwest::Client,
    backend: BackendKind,
    force: bool,
    cancel: &CancellationToken,
    on_progress: F,
) -> Result<PathBuf, DownloaderError>
where
    F: FnMut(DownloadProgress),
{
    ensure_runtime_in_dir(
        client,
        backend,
        force,
        &runtimes_base_dir(),
        None,
        pinned_runtime_hash,
        validate_runtime_binary,
        cancel,
        on_progress,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn ensure_runtime_in_dir<F>(
    client: &reqwest::Client,
    backend: BackendKind,
    force: bool,
    base_dir: &Path,
    api_url: Option<&str>,
    hash_lookup: fn(&str) -> Option<&'static str>,
    validator: fn(&Path) -> Result<bool, DownloaderError>,
    cancel: &CancellationToken,
    mut on_progress: F,
) -> Result<PathBuf, DownloaderError>
where
    F: FnMut(DownloadProgress),
{
    let tag = PINNED_LLAMA_BUILD;
    let final_dir = base_dir.join(format!("{tag}-{}", backend.as_str()));
    if !force {
        let final_dir_check = final_dir.clone();
        let backend_str = backend.as_str().to_string();
        let fast_hit =
            tokio::task::spawn_blocking(move || -> Result<Option<PathBuf>, DownloaderError> {
                let manifest_path = final_dir_check.join("manifest.json");
                let existing_exe = final_dir_check.join("llama-server.exe");
                if !final_dir_check.is_dir() || !manifest_path.is_file() || !existing_exe.is_file()
                {
                    return Ok(None);
                }
                let Ok(raw) = fs::read_to_string(&manifest_path) else {
                    return Ok(None);
                };
                let Ok(manifest) = serde_json::from_str::<RuntimeManifest>(&raw) else {
                    return Ok(None);
                };
                if manifest.tag == tag
                    && manifest.backend == backend_str
                    && validator(&existing_exe)?
                {
                    return Ok(Some(existing_exe));
                }
                Ok(None)
            })
            .await
            .map_err(|e| {
                DownloaderError::Validation(format!("Runtime fast-path check failed: {e}"))
            })??;

        if let Some(existing) = fast_hit {
            return Ok(existing);
        }
    }

    let required_names = resolve_asset_names(backend, tag);
    let assets = fetch_release_assets_metadata(client, api_url, cancel).await?;
    let mut selected = Vec::with_capacity(required_names.len());
    let mut total_bytes = 0u64;
    for name in &required_names {
        let info = assets.get(name).ok_or_else(|| {
            DownloaderError::Network(format!(
                "Required asset '{name}' missing from release {tag}"
            ))
        })?;
        total_bytes = total_bytes.saturating_add(info.size);
        selected.push(info.clone());
    }

    let downloads_dir = base_dir.join("downloads");
    let staging_dir = base_dir.join(format!(
        "staging_{tag}_{}_{}",
        backend.as_str(),
        uuid::Uuid::new_v4().simple()
    ));
    check_available_disk_space(
        &downloads_dir,
        total_bytes.saturating_mul(3).max(150 * 1024 * 1024),
    )?;

    let mut downloaded_archives = Vec::new();
    let mut done_base = 0u64;
    for asset in &selected {
        let dest_archive = downloads_dir.join(&asset.name);
        let pinned = hash_lookup(&asset.name);
        let placed = download_file_resumable(
            client,
            &asset.download_url,
            &dest_archive,
            &asset.name,
            asset.size,
            pinned,
            asset.digest.as_deref(),
            cancel,
            |phase, done, _| {
                let agg = done_base + done;
                let pct = if total_bytes > 0 {
                    ((agg as f64 / total_bytes as f64) * 100.0).min(100.0)
                } else {
                    0.0
                };
                let stage = match phase {
                    DownloadPhase::Downloading => format!("Downloading {}", asset.name),
                    DownloadPhase::Verifying => format!("Verifying {} (SHA-256)...", asset.name),
                };
                on_progress(DownloadProgress {
                    target: DownloadTarget::Runtime,
                    stage,
                    current_file: asset.name.clone(),
                    bytes_downloaded: agg,
                    total_bytes,
                    percent: (pct * 100.0).round() / 100.0,
                });
            },
        )
        .await?;
        done_base += asset.size;
        downloaded_archives.push(placed);
    }

    let archives_for_task = downloaded_archives.clone();
    let staging_for_task = staging_dir.clone();
    let final_for_task = final_dir.clone();
    let required_for_task = required_names.clone();
    let backend_str = backend.as_str().to_string();
    let cancel_for_task = cancel.clone();

    let install_res = tokio::task::spawn_blocking(move || -> Result<PathBuf, DownloaderError> {
        if cancel_for_task.is_cancelled() {
            return Err(DownloaderError::Cancelled);
        }
        fs::create_dir_all(&staging_for_task)?;
        for archive in &archives_for_task {
            if cancel_for_task.is_cancelled() {
                return Err(DownloaderError::Cancelled);
            }
            safe_extract_zip(archive, &staging_for_task)?;
        }
        let staged_exe = staging_for_task.join("llama-server.exe");
        if !staged_exe.is_file() {
            return Err(DownloaderError::Validation(
                "llama-server.exe not found in extracted archive".into(),
            ));
        }
        if !validator(&staged_exe)? {
            return Err(DownloaderError::Validation(
                "llama-server.exe failed post-install sanity check".into(),
            ));
        }
        let manifest = RuntimeManifest {
            tag: tag.to_string(),
            backend: backend_str,
            executable: "llama-server.exe".to_string(),
            assets: required_for_task,
        };
        fs::write(
            staging_for_task.join("manifest.json"),
            serde_json::to_string_pretty(&manifest)
                .map_err(|e| DownloaderError::Validation(e.to_string()))?,
        )?;

        if cancel_for_task.is_cancelled() {
            return Err(DownloaderError::Cancelled);
        }
        swap_staging_to_final(&staging_for_task, &final_for_task)?;
        Ok(final_for_task.join("llama-server.exe"))
    })
    .await
    .map_err(|e| DownloaderError::Validation(format!("Runtime extraction task failed: {e}")));

    for archive in downloaded_archives {
        let _ = fs::remove_file(archive);
    }
    let res = match install_res {
        Ok(inner) => inner,
        Err(join_err) => Err(join_err),
    };
    if res.is_err() {
        let _ = fs::remove_dir_all(&staging_dir);
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::tempdir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use zip::write::SimpleFileOptions;

    #[test]
    fn resolves_windows_assets_per_backend() {
        assert_eq!(
            resolve_asset_names(BackendKind::Cuda, "b11361"),
            vec![
                "llama-b11361-bin-win-cuda-12.4-x64.zip",
                "cudart-llama-bin-win-cuda-12.4-x64.zip",
            ]
        );
        assert_eq!(
            resolve_asset_names(BackendKind::Vulkan, "b11361"),
            vec!["llama-b11361-bin-win-vulkan-x64.zip"]
        );
        assert_eq!(
            resolve_asset_names(BackendKind::Cpu, "b11361"),
            vec!["llama-b11361-bin-win-cpu-x64.zip"]
        );
    }

    #[test]
    fn fail_closed_digest_verification_catches_missing_and_mismatch() {
        let missing = verify_digest_contract("foo.zip", "abc", None, None);
        assert!(matches!(missing, Err(DownloaderError::Integrity { .. })));

        let mismatch = verify_digest_contract("foo.zip", "abc", Some("sha256:def"), None);
        assert!(matches!(mismatch, Err(DownloaderError::Integrity { .. })));

        let cross_mismatch =
            verify_digest_contract("foo.zip", "aaa", Some("sha256:aaa"), Some("bbb"));
        assert!(matches!(
            cross_mismatch,
            Err(DownloaderError::Integrity { .. })
        ));

        let ok = verify_digest_contract("foo.zip", "AAA", Some("sha256:aaa"), Some("aaa"));
        assert!(ok.is_ok());
    }

    #[test]
    fn zip_slip_rejects_parent_traversal() {
        let dir = tempdir().expect("tempdir");
        let zip_path = dir.path().join("evil.zip");
        {
            let f = File::create(&zip_path).expect("create zip");
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("../escape.txt", SimpleFileOptions::default())
                .expect("start file");
            zw.write_all(b"evil").expect("write");
            zw.finish().expect("finish");
        }
        let dest = dir.path().join("out");
        let err = safe_extract_zip(&zip_path, &dest).unwrap_err();
        assert!(matches!(err, DownloaderError::ZipSlip(_)));
        assert!(!dir.path().join("escape.txt").exists());
    }

    #[tokio::test]
    async fn resumable_download_supports_range_206_and_verifies_sha256() {
        let payload = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
        let expected_sha = {
            let mut h = Sha256::new();
            h.update(payload);
            h.finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        };

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server_task = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let mut buf = [0u8; 1024];
            let n = sock.read(&mut buf).await.expect("read");
            let req = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
            assert!(
                req.contains("range: bytes=10-"),
                "unexpected request: {req}"
            );
            let slice = &payload[10..];
            let resp = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                slice.len()
            );
            sock.write_all(resp.as_bytes()).await.expect("write hdr");
            sock.write_all(slice).await.expect("write body");
        });

        let dir = tempdir().expect("tempdir");
        let dest = dir.path().join("artifact.bin");
        let part = dir.path().join("artifact.bin.part");
        fs::write(&part, &payload[..10]).expect("seed partial");

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let cancel = CancellationToken::new();
        let url = format!("http://{addr}/artifact.bin");
        let placed = download_file_resumable(
            &client,
            &url,
            &dest,
            "artifact.bin",
            payload.len() as u64,
            Some(&expected_sha),
            None,
            &cancel,
            |_, _, _| {},
        )
        .await
        .expect("resumed download");

        server_task.await.expect("server");
        assert_eq!(fs::read(placed).unwrap(), payload);
        assert!(!part.exists());
    }

    #[tokio::test]
    async fn resumable_download_times_out_on_stalled_chunk_preserving_part() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server_task = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let mut buf = [0u8; 1024];
            let _ = sock.read(&mut buf).await.expect("read");
            let resp = "HTTP/1.1 200 OK\r\nContent-Length: 20\r\nConnection: close\r\n\r\nhello";
            sock.write_all(resp.as_bytes())
                .await
                .expect("write partial");
            tokio::time::sleep(Duration::from_secs(2)).await;
        });

        let dir = tempdir().expect("tempdir");
        let dest = dir.path().join("stalled.bin");
        let part = dir.path().join("stalled.bin.part");
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let cancel = CancellationToken::new();
        let url = format!("http://{addr}/stalled.bin");

        let err = download_file_resumable_with_stall_timeout(
            &client,
            &url,
            &dest,
            "stalled.bin",
            20,
            None,
            None,
            Duration::from_millis(150),
            &cancel,
            |_, _, _| {},
        )
        .await
        .unwrap_err();

        assert!(matches!(err, DownloaderError::Network(msg) if msg.contains("stalled")));
        assert_eq!(fs::read(&part).unwrap(), b"hello");
        server_task.abort();
    }

    #[test]
    fn corrupt_layout_model_fails_loud_without_unlinking() {
        let dir = tempdir().expect("tempdir");
        let onnx = dir.path().join(LAYOUT_MODEL_FILENAME);
        fs::write(&onnx, b"corrupt").expect("write");

        let err = get_local_layout_model_path(Some(dir.path()), true).unwrap_err();
        assert!(matches!(err, DownloaderError::CorruptLayoutModel { .. }));
        assert!(onnx.exists(), "must never delete corrupt file during check");
    }

    #[test]
    fn vlm_model_paths_distinguishes_missing_from_corrupt_fast() {
        let dir = tempdir().expect("tempdir");
        assert!(matches!(
            get_local_vlm_model_paths(Some(dir.path()), false),
            Ok(None)
        ));

        fs::write(dir.path().join(VLM_MODEL_FILENAME), b"truncated").unwrap();
        fs::write(dir.path().join(VLM_MMPROJ_FILENAME), b"truncated").unwrap();
        let err = get_local_vlm_model_paths(Some(dir.path()), false).unwrap_err();
        assert!(matches!(err, DownloaderError::Integrity { .. }));

        let dir2 = tempdir().expect("tempdir");
        fs::create_dir_all(dir2.path().join(VLM_MODEL_FILENAME)).unwrap();
        fs::write(dir2.path().join(VLM_MMPROJ_FILENAME), b"truncated").unwrap();
        let err2 = get_local_vlm_model_paths(Some(dir2.path()), false).unwrap_err();
        assert!(matches!(err2, DownloaderError::Integrity { .. }));
    }

    #[tokio::test]
    async fn compute_sha256_cancellable_aborts_when_cancelled() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("big.bin");
        let data = vec![0xABu8; 2 * 1024 * 1024];
        fs::write(&path, &data).unwrap();

        let cancel = CancellationToken::new();
        cancel.cancel();
        let err = compute_sha256_cancellable(path, cancel).await.unwrap_err();
        assert!(matches!(err, DownloaderError::Cancelled));
    }

    #[tokio::test]
    async fn low_disk_verify_repair_short_circuits_vlm_and_layout_and_emits_verifying_stage() {
        let dir = tempdir().expect("tempdir");
        let f1_bytes = b"model-weights-payload";
        let f2_bytes = b"mmproj-weights-payload";
        let sha1: String = Sha256::digest(f1_bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let sha2: String = Sha256::digest(f2_bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();

        fs::write(dir.path().join("m.gguf"), f1_bytes).unwrap();
        fs::write(dir.path().join("p.gguf"), f2_bytes).unwrap();

        let fail_disk = |_: &Path, req: u64| -> Result<(), DownloaderError> {
            Err(DownloaderError::InsufficientDiskSpace {
                available: 10,
                required: req,
            })
        };

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let cancel = CancellationToken::new();
        let mut stages = Vec::new();
        let mut last_pct = 0.0;
        let (p1, p2) = download_vlm_models_with_spec(
            &client,
            dir.path(),
            [
                (
                    "m.gguf",
                    f1_bytes.len() as u64,
                    &sha1,
                    "http://127.0.0.1:9/m",
                ),
                (
                    "p.gguf",
                    f2_bytes.len() as u64,
                    &sha2,
                    "http://127.0.0.1:9/p",
                ),
            ],
            500,
            fail_disk,
            &cancel,
            |p| {
                stages.push(p.stage);
                last_pct = p.percent;
            },
        )
        .await
        .expect("all valid VLM files should bypass low-disk check");

        assert!(p1.ends_with("m.gguf") && p2.ends_with("p.gguf"));
        assert!(stages.iter().any(|s| s == "Verifying m.gguf (SHA-256)..."));
        assert!(stages.iter().any(|s| s == "Verifying p.gguf (SHA-256)..."));
        assert_eq!(last_pct, 100.0);

        let lay_bytes = b"onnx-layout-payload";
        let lay_sha: String = Sha256::digest(lay_bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        fs::write(dir.path().join("inference.onnx"), lay_bytes).unwrap();
        let mut lay_stages = Vec::new();
        let mut lay_pct = 0.0;
        let lp = download_layout_model_with_spec(
            &client,
            dir.path(),
            "inference.onnx",
            lay_bytes.len() as u64,
            &lay_sha,
            "http://127.0.0.1:9/onnx",
            500,
            fail_disk,
            &cancel,
            |p| {
                lay_stages.push(p.stage);
                lay_pct = p.percent;
            },
        )
        .await
        .expect("valid layout file should bypass low-disk check");

        assert!(lp.ends_with("inference.onnx"));
        assert!(
            lay_stages
                .iter()
                .any(|s| s == "Verifying inference.onnx (SHA-256)...")
        );
        assert_eq!(lay_pct, 100.0);
    }

    #[tokio::test]
    async fn preverify_hash_mismatch_removes_corrupt_file_and_checks_remaining_disk_space() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicU64, Ordering};

        let dir = tempdir().expect("tempdir");
        let good_f1 = b"good-model-weights-01";
        let bad_f1 = b"corrupt-weights-99999";
        assert_eq!(good_f1.len(), bad_f1.len());
        let good_f2 = b"good-mmproj-weights-02";
        let sha1: String = Sha256::digest(good_f1)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let sha2: String = Sha256::digest(good_f2)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();

        fs::write(dir.path().join("m.gguf"), bad_f1).unwrap();
        fs::write(dir.path().join("p.gguf"), good_f2).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let payload = good_f1.to_vec();
        let srv = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = sock.read(&mut buf).await;
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                payload.len()
            );
            sock.write_all(hdr.as_bytes()).await.unwrap();
            sock.write_all(&payload).await.unwrap();
        });

        let checked_required = Arc::new(AtomicU64::new(0));
        let checked_ref = Arc::clone(&checked_required);
        let disk_check = move |_: &Path, req: u64| -> Result<(), DownloaderError> {
            checked_ref.store(req, Ordering::SeqCst);
            Ok(())
        };

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let cancel = CancellationToken::new();
        let m_url = format!("http://{addr}/m.gguf");
        let (p1, p2) = download_vlm_models_with_spec(
            &client,
            dir.path(),
            [
                ("m.gguf", good_f1.len() as u64, &sha1, &m_url),
                (
                    "p.gguf",
                    good_f2.len() as u64,
                    &sha2,
                    "http://127.0.0.1:9/unused",
                ),
            ],
            100,
            disk_check,
            &cancel,
            |_| {},
        )
        .await
        .expect("corrupt file should be removed and redownloaded");

        srv.await.unwrap();
        assert_eq!(
            checked_required.load(Ordering::SeqCst),
            good_f1.len() as u64 + 100
        );
        assert_eq!(fs::read(p1).unwrap(), good_f1);
        assert_eq!(fs::read(p2).unwrap(), good_f2);
    }

    #[test]
    fn runtime_swap_handles_first_install_stale_backup_and_rollback() {
        let dir = tempdir().expect("tempdir");
        let final_dir = dir.path().join("b11361-cpu");
        let backup_dir = dir.path().join("b11361-cpu.backup");

        // 1. First-time install
        let s1 = dir.path().join("s1");
        fs::create_dir_all(&s1).unwrap();
        fs::write(s1.join("llama-server.exe"), b"v1").unwrap();
        swap_staging_to_final(&s1, &final_dir).expect("first install");
        assert_eq!(fs::read(final_dir.join("llama-server.exe")).unwrap(), b"v1");
        assert!(!backup_dir.exists());

        // 2. Stale leftover backup_dir cleaned before swap
        fs::create_dir_all(&backup_dir).unwrap();
        fs::write(backup_dir.join("stale.txt"), b"stale").unwrap();
        let s2 = dir.path().join("s2");
        fs::create_dir_all(&s2).unwrap();
        fs::write(s2.join("llama-server.exe"), b"v2").unwrap();
        swap_staging_to_final(&s2, &final_dir).expect("swap with stale backup");
        assert_eq!(fs::read(final_dir.join("llama-server.exe")).unwrap(), b"v2");
        assert!(!backup_dir.exists());

        // 3. Rollback when staging_dir rename fails
        let missing_staging = dir.path().join("does-not-exist");
        let err = swap_staging_to_final(&missing_staging, &final_dir).unwrap_err();
        assert!(matches!(err, DownloaderError::Io(_)));
        assert_eq!(fs::read(final_dir.join("llama-server.exe")).unwrap(), b"v2");
        assert!(!backup_dir.exists());
    }

    #[tokio::test]
    async fn ensure_runtime_force_true_bypasses_installed_fast_path() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = tempdir().expect("tempdir");
        let base_dir = dir.path();
        let tag = PINNED_LLAMA_BUILD;
        let backend = BackendKind::Cpu;
        let final_dir = base_dir.join(format!("{tag}-{}", backend.as_str()));
        fs::create_dir_all(&final_dir).unwrap();
        fs::write(final_dir.join("llama-server.exe"), b"old").unwrap();
        let manifest = RuntimeManifest {
            tag: tag.to_string(),
            backend: backend.as_str().to_string(),
            executable: "llama-server.exe".to_string(),
            assets: resolve_asset_names(backend, tag),
        };
        fs::write(
            final_dir.join("manifest.json"),
            serde_json::to_string(&manifest).unwrap(),
        )
        .unwrap();

        let zip_buf = {
            let mut cursor = std::io::Cursor::new(Vec::new());
            {
                let mut zw = zip::ZipWriter::new(&mut cursor);
                zw.start_file("llama-server.exe", SimpleFileOptions::default())
                    .unwrap();
                zw.write_all(b"new-runtime-binary").unwrap();
                zw.finish().unwrap();
            }
            cursor.into_inner()
        };
        let zip_sha: String = Sha256::digest(&zip_buf)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let asset_name = resolve_asset_names(backend, tag).remove(0);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let api_hits = Arc::new(AtomicUsize::new(0));
        let api_hits_srv = Arc::clone(&api_hits);
        let zip_bytes_srv = zip_buf.clone();
        let asset_name_srv = asset_name.clone();
        let sha_srv = zip_sha.clone();

        let srv = tokio::spawn(async move {
            for _ in 0..2 {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 2048];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                if req.starts_with("GET /release") {
                    api_hits_srv.fetch_add(1, Ordering::SeqCst);
                    let body = serde_json::json!({
                        "assets": [{
                            "name": asset_name_srv,
                            "browser_download_url": format!("http://{addr}/dl.zip"),
                            "size": zip_bytes_srv.len(),
                            "digest": format!("sha256:{sha_srv}"),
                        }]
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    sock.write_all(resp.as_bytes()).await.unwrap();
                } else if req.starts_with("GET /dl.zip") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        zip_bytes_srv.len()
                    );
                    sock.write_all(hdr.as_bytes()).await.unwrap();
                    sock.write_all(&zip_bytes_srv).await.unwrap();
                }
            }
        });

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let cancel = CancellationToken::new();
        let api_url = format!("http://{addr}/release");
        let always_ok = |_: &Path| Ok(true);

        // force = false uses installed fast-path without hitting HTTP
        let p_fast = ensure_runtime_in_dir(
            &client,
            backend,
            false,
            base_dir,
            Some(&api_url),
            |_| None,
            always_ok,
            &cancel,
            |_| {},
        )
        .await
        .expect("fast path");
        assert_eq!(api_hits.load(Ordering::SeqCst), 0);
        assert_eq!(fs::read(&p_fast).unwrap(), b"old");

        // force = true bypasses fast-path and installs new runtime
        let p_forced = ensure_runtime_in_dir(
            &client,
            backend,
            true,
            base_dir,
            Some(&api_url),
            |_| None,
            always_ok,
            &cancel,
            |_| {},
        )
        .await
        .expect("forced reinstall");
        assert_eq!(api_hits.load(Ordering::SeqCst), 1);
        assert_eq!(fs::read(&p_forced).unwrap(), b"new-runtime-binary");
        srv.abort();
    }

    #[cfg(windows)]
    #[test]
    fn validate_binary_kills_hanging_process_on_timeout() {
        let ping = Path::new(r"C:\Windows\System32\PING.EXE");
        if !ping.is_file() {
            return;
        }
        let start = std::time::Instant::now();
        let err = validate_binary_with_args_and_timeout(
            ping,
            &["-n", "10", "127.0.0.1"],
            Duration::from_millis(200),
        )
        .unwrap_err();
        let elapsed = start.elapsed();
        assert!(matches!(err, DownloaderError::Validation(msg) if msg.contains("timed out")));
        assert!(
            elapsed < Duration::from_secs(3),
            "took too long: {elapsed:?}"
        );
    }

    #[tokio::test]
    async fn ensure_runtime_aborts_stalled_metadata_fetch_on_cancel() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (accepted_tx, accepted_rx) = tokio::sync::oneshot::channel::<()>();
        let srv = tokio::spawn(async move {
            if let Ok((_sock, _)) = listener.accept().await {
                let _ = accepted_tx.send(());
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        });

        let dir = tempdir().unwrap();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let cancel = CancellationToken::new();
        let cancel_trigger = cancel.clone();
        let canceller = tokio::spawn(async move {
            let _ = accepted_rx.await;
            tokio::time::sleep(Duration::from_millis(50)).await;
            cancel_trigger.cancel();
        });

        let api_url = format!("http://{addr}/release");
        let start = std::time::Instant::now();
        let res = tokio::time::timeout(
            Duration::from_secs(1),
            ensure_runtime_in_dir(
                &client,
                BackendKind::Cpu,
                true,
                dir.path(),
                Some(&api_url),
                |_| None,
                |_| Ok(true),
                &cancel,
                |_| {},
            ),
        )
        .await;

        let elapsed = start.elapsed();
        let _ = canceller.await;
        srv.abort();

        let inner = res.expect("metadata fetch did not abort within 1s on cancel");
        assert!(
            matches!(inner, Err(DownloaderError::Cancelled)),
            "expected Cancelled, got {inner:?}"
        );
        assert!(
            elapsed < Duration::from_secs(1),
            "took too long: {elapsed:?}"
        );
    }

    #[tokio::test]
    async fn sha256_helpers_fail_loud_on_missing_file_and_pinned_hash_rejects_unknown() {
        let dir = tempdir().unwrap();
        let missing = dir.path().join("does-not-exist.bin");

        let sync_err = compute_sha256_file(&missing).unwrap_err();
        assert_eq!(sync_err.kind(), std::io::ErrorKind::NotFound);

        let async_err = compute_sha256_cancellable(missing, CancellationToken::new())
            .await
            .unwrap_err();
        assert!(matches!(
            async_err,
            DownloaderError::Io(ref e) if e.kind() == std::io::ErrorKind::NotFound
        ));

        assert!(pinned_runtime_hash("unknown-asset.zip").is_none());
        let known = pinned_runtime_hash("llama-b11361-bin-win-cpu-x64.zip").expect("known hash");
        assert_eq!(known.len(), 64);
    }
}
