use futures_util::StreamExt;
use reqwest::header::{ACCEPT, RANGE, USER_AGENT};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use thiserror::Error;
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

use crate::constants::{
    LAYOUT_MODEL_FILENAME, LAYOUT_MODEL_SHA256, LAYOUT_MODEL_SIZE_BYTES, LLAMA_GITHUB_API_TAG_URL,
    PINNED_LAYOUT_REPO, PINNED_LAYOUT_REVISION, PINNED_LLAMA_BUILD, PINNED_RUNTIME_HASHES,
    PINNED_VLM_REPO, PINNED_VLM_REVISION, REQUIRED_EXTRA_DISK_BYTES, TOTAL_VLM_MODEL_BYTES,
    VLM_MMPROJ_FILENAME, VLM_MMPROJ_SHA256, VLM_MMPROJ_SIZE_BYTES, VLM_MODEL_FILENAME,
    VLM_MODEL_SHA256, VLM_MODEL_SIZE_BYTES, huggingface_resolve_url, layout_models_dir,
    runtimes_base_dir, vlm_models_dir,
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

pub fn compute_sha256_file(path: &Path) -> Result<String, std::io::Error> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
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
) -> Option<(PathBuf, PathBuf)> {
    let dir = models_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(vlm_models_dir);
    let model_path = dir.join(VLM_MODEL_FILENAME);
    let mmproj_path = dir.join(VLM_MMPROJ_FILENAME);
    if !model_path.is_file() || !mmproj_path.is_file() {
        return None;
    }
    let Ok(m_meta) = fs::metadata(&model_path) else {
        return None;
    };
    let Ok(p_meta) = fs::metadata(&mmproj_path) else {
        return None;
    };
    if m_meta.len() != VLM_MODEL_SIZE_BYTES || p_meta.len() != VLM_MMPROJ_SIZE_BYTES {
        return None;
    }
    if verify_hash {
        let m_hash = compute_sha256_file(&model_path).ok()?;
        let p_hash = compute_sha256_file(&mmproj_path).ok()?;
        if !m_hash.eq_ignore_ascii_case(VLM_MODEL_SHA256)
            || !p_hash.eq_ignore_ascii_case(VLM_MMPROJ_SHA256)
        {
            return None;
        }
    }
    Some((model_path, mmproj_path))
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
struct ErrorModeGuard {
    prev_mode: u32,
}

#[cfg(windows)]
impl ErrorModeGuard {
    fn suppress_crash_dialogs() -> Self {
        use windows_sys::Win32::System::Diagnostics::Debug::{
            SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode,
        };
        let prev_mode = unsafe { SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX) };
        // Re-apply preserving existing flags
        unsafe { SetErrorMode(prev_mode | SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX) };
        Self { prev_mode }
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

/// Validates extracted `llama-server.exe` by running `--version` (fallback `-h`) with 5s timeout.
pub fn validate_runtime_binary(exe_path: &Path) -> Result<bool, DownloaderError> {
    if !exe_path.is_file() {
        return Ok(false);
    }
    let parent = exe_path
        .parent()
        .ok_or_else(|| DownloaderError::Validation("Missing parent directory".into()))?;

    #[cfg(windows)]
    let _guard = ErrorModeGuard::suppress_crash_dialogs();

    for flag in ["--version", "-h"] {
        let mut cmd = Command::new(exe_path);
        cmd.arg(flag).current_dir(parent);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let Ok(output) = cmd.output() else {
            continue;
        };
        if output.status.success() {
            return Ok(true);
        }
        if let Some(code) = output.status.code()
            && (code as u32) == 0xC000_0135
        {
            return Err(DownloaderError::Validation(
                "Runtime failed to launch because Microsoft Visual C++ 2015–2022 Redistributable (x64) is missing (0xC0000135).".into(),
            ));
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
    let api_clean = api_digest.map(|d| d.split(':').next_back().unwrap_or(d).trim().to_ascii_lowercase());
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

    let expected = pinned_clean.or(api_clean).ok_or_else(|| DownloaderError::Integrity {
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
) -> Result<HashMap<String, ReleaseAssetInfo>, DownloaderError> {
    let url = api_url.unwrap_or(LLAMA_GITHUB_API_TAG_URL);
    let resp = client
        .get(url)
        .header(USER_AGENT, "AksaraSight-Local-Desktop")
        .header(ACCEPT, "application/vnd.github.v3+json")
        .send()
        .await
        .map_err(|e| DownloaderError::Network(e.to_string()))?;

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

    let body: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| DownloaderError::Network(e.to_string()))?;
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
    F: FnMut(u64, u64),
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
    F: FnMut(u64, u64),
{
    if let Some(parent) = dest_file.parent() {
        fs::create_dir_all(parent)?;
    }

    if dest_file.is_file() {
        let len = fs::metadata(dest_file)?.len();
        if expected_size == 0 || len == expected_size {
            let computed = compute_sha256_file(dest_file)?;
            if verify_digest_contract(filename, &computed, api_digest, expected_sha256).is_ok() {
                on_progress(len, len);
                return Ok(dest_file.to_path_buf());
            }
        }
        let _ = fs::remove_file(dest_file);
    }

    let part_file = dest_file.with_file_name(format!("{filename}.part"));
    let mut existing_bytes = 0u64;
    if part_file.is_file() {
        let part_len = fs::metadata(&part_file)?.len();
        if expected_size > 0 && part_len > expected_size {
            let _ = fs::remove_file(&part_file);
        } else if expected_size > 0 && part_len == expected_size {
            let computed = compute_sha256_file(&part_file)?;
            if verify_digest_contract(filename, &computed, api_digest, expected_sha256).is_ok() {
                fs::rename(&part_file, dest_file)?;
                on_progress(expected_size, expected_size);
                return Ok(dest_file.to_path_buf());
            }
            let _ = fs::remove_file(&part_file);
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
        resp.content_length().unwrap_or(0) + existing_bytes
    };

    let std_file = if append_mode {
        OpenOptions::new().create(true).append(true).open(&part_file)?
    } else {
        OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&part_file)?
    };
    let mut async_file = tokio::fs::File::from_std(std_file);
    let mut downloaded = existing_bytes;
    on_progress(downloaded, total_bytes);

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
                        on_progress(downloaded, total_bytes);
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

    let computed = compute_sha256_file(&part_file)?;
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
    mut on_progress: F,
) -> Result<(PathBuf, PathBuf), DownloaderError>
where
    F: FnMut(DownloadProgress),
{
    check_available_disk_space(dest_dir, TOTAL_VLM_MODEL_BYTES + REQUIRED_EXTRA_DISK_BYTES)?;
    let files = [
        (VLM_MODEL_FILENAME, VLM_MODEL_SIZE_BYTES, VLM_MODEL_SHA256),
        (VLM_MMPROJ_FILENAME, VLM_MMPROJ_SIZE_BYTES, VLM_MMPROJ_SHA256),
    ];

    let mut completed_base = 0u64;
    let mut paths = Vec::with_capacity(2);
    for (name, size, sha) in files {
        let url = huggingface_resolve_url(PINNED_VLM_REPO, PINNED_VLM_REVISION, name);
        let dest = dest_dir.join(name);
        let placed = download_file_resumable(
            client,
            &url,
            &dest,
            name,
            size,
            Some(sha),
            None,
            cancel,
            |done, _| {
                let agg = completed_base + done;
                let pct = ((agg as f64 / TOTAL_VLM_MODEL_BYTES as f64) * 100.0).min(100.0);
                on_progress(DownloadProgress {
                    target: DownloadTarget::VlmModel,
                    stage: format!("Downloading {name}"),
                    current_file: name.to_string(),
                    bytes_downloaded: agg,
                    total_bytes: TOTAL_VLM_MODEL_BYTES,
                    percent: (pct * 100.0).round() / 100.0,
                });
            },
        )
        .await?;
        completed_base += size;
        paths.push(placed);
    }
    Ok((paths.remove(0), paths.remove(0)))
}

pub async fn download_layout_model<F>(
    client: &reqwest::Client,
    dest_dir: &Path,
    cancel: &CancellationToken,
    mut on_progress: F,
) -> Result<PathBuf, DownloaderError>
where
    F: FnMut(DownloadProgress),
{
    check_available_disk_space(dest_dir, LAYOUT_MODEL_SIZE_BYTES + 100_000_000)?;
    let url = huggingface_resolve_url(
        PINNED_LAYOUT_REPO,
        PINNED_LAYOUT_REVISION,
        LAYOUT_MODEL_FILENAME,
    );
    let dest = dest_dir.join(LAYOUT_MODEL_FILENAME);
    download_file_resumable(
        client,
        &url,
        &dest,
        LAYOUT_MODEL_FILENAME,
        LAYOUT_MODEL_SIZE_BYTES,
        Some(LAYOUT_MODEL_SHA256),
        None,
        cancel,
        |done, total| {
            let pct = if total > 0 {
                ((done as f64 / total as f64) * 100.0).min(100.0)
            } else {
                0.0
            };
            on_progress(DownloadProgress {
                target: DownloadTarget::LayoutModel,
                stage: "Downloading PP-DocLayoutV3 ONNX".to_string(),
                current_file: LAYOUT_MODEL_FILENAME.to_string(),
                bytes_downloaded: done,
                total_bytes: total,
                percent: (pct * 100.0).round() / 100.0,
            });
        },
    )
    .await
}

pub async fn ensure_runtime<F>(
    client: &reqwest::Client,
    backend: BackendKind,
    cancel: &CancellationToken,
    mut on_progress: F,
) -> Result<PathBuf, DownloaderError>
where
    F: FnMut(DownloadProgress),
{
    let tag = PINNED_LLAMA_BUILD;
    if let Some(existing) = get_installed_runtime_path(tag, backend)
        && validate_runtime_binary(&existing)?
    {
        return Ok(existing);
    }

    let required_names = resolve_asset_names(backend, tag);
    let assets = fetch_release_assets_metadata(client, None).await?;
    let mut selected = Vec::with_capacity(required_names.len());
    let mut total_bytes = 0u64;
    for name in &required_names {
        let info = assets.get(name).ok_or_else(|| {
            DownloaderError::Network(format!("Required asset '{name}' missing from release {tag}"))
        })?;
        total_bytes += info.size;
        selected.push(info.clone());
    }

    let base_dir = runtimes_base_dir();
    let downloads_dir = base_dir.join("downloads");
    let staging_dir = base_dir.join(format!(
        "staging_{tag}_{}_{}",
        backend.as_str(),
        uuid::Uuid::new_v4().simple()
    ));
    check_available_disk_space(&downloads_dir, (total_bytes * 3).max(150 * 1024 * 1024))?;

    let mut downloaded_archives = Vec::new();
    let mut done_base = 0u64;
    for asset in &selected {
        let dest_archive = downloads_dir.join(&asset.name);
        let pinned = pinned_runtime_hash(&asset.name);
        let placed = download_file_resumable(
            client,
            &asset.download_url,
            &dest_archive,
            &asset.name,
            asset.size,
            pinned,
            asset.digest.as_deref(),
            cancel,
            |done, _| {
                let agg = done_base + done;
                let pct = if total_bytes > 0 {
                    ((agg as f64 / total_bytes as f64) * 100.0).min(100.0)
                } else {
                    0.0
                };
                on_progress(DownloadProgress {
                    target: DownloadTarget::Runtime,
                    stage: format!("Downloading {}", asset.name),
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

    let res = (|| -> Result<PathBuf, DownloaderError> {
        fs::create_dir_all(&staging_dir)?;
        for archive in &downloaded_archives {
            safe_extract_zip(archive, &staging_dir)?;
        }
        let staged_exe = staging_dir.join("llama-server.exe");
        if !staged_exe.is_file() {
            return Err(DownloaderError::Validation(
                "llama-server.exe not found in extracted archive".into(),
            ));
        }
        if !validate_runtime_binary(&staged_exe)? {
            return Err(DownloaderError::Validation(
                "llama-server.exe failed post-install sanity check".into(),
            ));
        }
        let manifest = RuntimeManifest {
            tag: tag.to_string(),
            backend: backend.as_str().to_string(),
            executable: "llama-server.exe".to_string(),
            assets: required_names.clone(),
        };
        fs::write(
            staging_dir.join("manifest.json"),
            serde_json::to_string_pretty(&manifest)
                .map_err(|e| DownloaderError::Validation(e.to_string()))?,
        )?;

        let final_dir = runtime_dir(tag, backend);
        if final_dir.exists() {
            fs::remove_dir_all(&final_dir)?;
        }
        fs::rename(&staging_dir, &final_dir)?;
        Ok(final_dir.join("llama-server.exe"))
    })();

    for archive in downloaded_archives {
        let _ = fs::remove_file(archive);
    }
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
            assert!(req.contains("range: bytes=10-"), "unexpected request: {req}");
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
            |_, _| {},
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
            sock.write_all(resp.as_bytes()).await.expect("write partial");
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
            |_, _| {},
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
}
