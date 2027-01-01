use futures_util::StreamExt;
use reqwest::header::{CONTENT_RANGE, HeaderMap, RANGE, RETRY_AFTER, USER_AGENT};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use thiserror::Error;
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

use crate::constants::{
    LAYOUT_DISPLAY_NAME, LAYOUT_MODEL_FILENAME, LAYOUT_MODEL_SHA256, LAYOUT_MODEL_SIZE_BYTES,
    PINNED_LAYOUT_REPO, PINNED_LAYOUT_REVISION, PINNED_LLAMA_BUILD, PINNED_RUNTIME_HASHES,
    PINNED_RUNTIME_SIZES, PINNED_VLM_REPO, PINNED_VLM_REVISION, REQUIRED_EXTRA_DISK_BYTES,
    RUNTIME_MIN_DISK_BYTES, VLM_DISPLAY_NAME, VLM_MMPROJ_FILENAME, VLM_MMPROJ_SHA256,
    VLM_MMPROJ_SIZE_BYTES, VLM_MODEL_FILENAME, VLM_MODEL_SHA256, VLM_MODEL_SIZE_BYTES,
    huggingface_resolve_url, layout_models_dir, llama_github_release_download_url,
    runtimes_base_dir, vlm_models_dir,
};
use crate::settings::BackendKind;

const DOWNLOAD_STALL_TIMEOUT: Duration = Duration::from_secs(60);
const DOWNLOAD_RETRYABLE_STATUS_CODES: &[u16] = &[429, 500, 502, 503, 504];
const MAX_DOWNLOAD_CONSECUTIVE_RETRIES: usize = 3;
const MAX_DOWNLOAD_TOTAL_ATTEMPTS: usize = 12;
const DOWNLOAD_MAX_RETRY_SLEEP_SECS: u64 = 60;
const DOWNLOAD_RETRY_BASE_BACKOFF: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy)]
struct DownloadRetryOptions {
    stall_timeout: Duration,
    base_backoff: Duration,
    max_consecutive_retries: usize,
    max_total_attempts: usize,
    max_retry_sleep_secs: u64,
}

impl Default for DownloadRetryOptions {
    fn default() -> Self {
        Self {
            stall_timeout: DOWNLOAD_STALL_TIMEOUT,
            base_backoff: DOWNLOAD_RETRY_BASE_BACKOFF,
            max_consecutive_retries: MAX_DOWNLOAD_CONSECUTIVE_RETRIES,
            max_total_attempts: MAX_DOWNLOAD_TOTAL_ATTEMPTS,
            max_retry_sleep_secs: DOWNLOAD_MAX_RETRY_SLEEP_SECS,
        }
    }
}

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

pub fn pinned_runtime_size(asset_name: &str) -> Option<u64> {
    PINNED_RUNTIME_SIZES
        .iter()
        .find(|(name, _)| *name == asset_name)
        .map(|(_, size)| *size)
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

pub fn is_runtime_installed_in(base_dir: &Path, tag: &str, backend: BackendKind) -> bool {
    let dir = base_dir.join(format!("{}-{}", tag.trim(), backend.as_str()));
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

pub fn is_runtime_installed(tag: &str, backend: BackendKind) -> bool {
    is_runtime_installed_in(&runtimes_base_dir(), tag, backend)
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
    let mut any_present = false;
    for (path, filename, expected_size, expected_sha) in specs {
        if !path.exists() {
            any_missing = true;
            continue;
        }
        any_present = true;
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
        if any_present {
            return Err(DownloaderError::Integrity {
                file: VLM_DISPLAY_NAME.to_string(),
                reason: "Incomplete VLM model files (one or more required files missing)"
                    .to_string(),
            });
        }
        return Ok(None);
    }
    Ok(Some((model_path, mmproj_path)))
}

/// Resolves cached PP-DocLayoutV4 `inference.onnx`.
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
        if ok == 0 {
            tracing::warn!(
                "GetDiskFreeSpaceExW failed for '{}': {}",
                dir.display(),
                std::io::Error::last_os_error()
            );
        } else if free_bytes < required_bytes {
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
                        "Runtime failed to launch because Microsoft Visual C++ v14 Redistributable (x64, 14.52 or later) is missing (0xC0000135).".into(),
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
    pinned_hex: Option<&str>,
) -> Result<(), DownloaderError> {
    let pin_h = pinned_hex
        .map(|h| h.trim().to_ascii_lowercase())
        .filter(|h| !h.is_empty())
        .ok_or_else(|| DownloaderError::Integrity {
            file: asset_name.to_string(),
            reason: "No pinned SHA-256 digest available (fail-closed)".to_string(),
        })?;

    if !computed_hex.eq_ignore_ascii_case(&pin_h) {
        return Err(DownloaderError::Integrity {
            file: asset_name.to_string(),
            reason: format!("SHA-256 mismatch: expected {pin_h}, got {computed_hex}"),
        });
    }
    Ok(())
}

// Howard Hinnant's days_from_civil: days since Unix epoch (1970-01-01).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = m as u64;
    let d = d as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

fn days_in_month(y: i64, m: u32) -> u32 {
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => 0,
    }
}

fn parse_http_month(mon: &str) -> Option<u32> {
    match mon {
        "Jan" => Some(1),
        "Feb" => Some(2),
        "Mar" => Some(3),
        "Apr" => Some(4),
        "May" => Some(5),
        "Jun" => Some(6),
        "Jul" => Some(7),
        "Aug" => Some(8),
        "Sep" => Some(9),
        "Oct" => Some(10),
        "Nov" => Some(11),
        "Dec" => Some(12),
        _ => None,
    }
}

fn parse_retry_after_header(value: &str, now: SystemTime) -> Option<Duration> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return trimmed.parse::<u64>().ok().map(Duration::from_secs);
    }
    let (weekday, rest) = trimmed.split_once(", ")?;
    if !matches!(
        weekday,
        "Mon" | "Tue" | "Wed" | "Thu" | "Fri" | "Sat" | "Sun"
    ) {
        return None;
    }
    let parts: Vec<&str> = rest.split(' ').collect();
    if parts.len() != 5
        || parts[4] != "GMT"
        || parts[0].len() != 2
        || !parts[0].bytes().all(|b| b.is_ascii_digit())
        || parts[2].len() != 4
        || !parts[2].bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let day: u32 = parts[0].parse().ok()?;
    let month = parse_http_month(parts[1])?;
    let year: i64 = parts[2].parse().ok()?;
    if year < 1970 || day == 0 || day > days_in_month(year, month) {
        return None;
    }
    let time_parts: Vec<&str> = parts[3].split(':').collect();
    if time_parts.len() != 3
        || time_parts
            .iter()
            .any(|p| p.len() != 2 || !p.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let hour: u64 = time_parts[0].parse().ok()?;
    let minute: u64 = time_parts[1].parse().ok()?;
    let second: u64 = time_parts[2].parse().ok()?;
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let days = days_from_civil(year, month, day);
    if days < 0 {
        return None;
    }
    let secs = (days as u64)
        .checked_mul(86_400)?
        .checked_add(hour * 3_600 + minute * 60 + second)?;
    let target = UNIX_EPOCH.checked_add(Duration::from_secs(secs))?;
    Some(target.duration_since(now).unwrap_or(Duration::ZERO))
}

fn parse_ietf_ratelimit_reset(headers: &HeaderMap) -> Option<Duration> {
    let mut max_exhausted: Option<u64> = None;
    let mut max_any: Option<u64> = None;
    for value in headers.get_all("ratelimit") {
        let Ok(raw) = value.to_str() else {
            continue;
        };
        for entry in raw.split(',') {
            let mut remaining: Option<u64> = None;
            let mut reset_secs: Option<u64> = None;
            for param in entry.split(';') {
                let p = param.trim();
                if let Some(r_str) = p.strip_prefix("r=") {
                    remaining = r_str.trim().parse::<u64>().ok();
                } else if let Some(t_str) = p.strip_prefix("t=") {
                    reset_secs = t_str.trim().parse::<u64>().ok();
                }
            }
            if let Some(t) = reset_secs {
                max_any = Some(max_any.map_or(t, |cur| cur.max(t)));
                if remaining == Some(0) {
                    max_exhausted = Some(max_exhausted.map_or(t, |cur| cur.max(t)));
                }
            }
        }
    }
    max_exhausted.or(max_any).map(Duration::from_secs)
}

fn extract_server_retry_delay(headers: &HeaderMap, now: SystemTime) -> Option<Duration> {
    headers
        .get(RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| parse_retry_after_header(s, now))
        .or_else(|| parse_ietf_ratelimit_reset(headers))
}

fn retry_backoff_delay(base: Duration, retry_index: usize) -> Duration {
    let mult = 1u32
        .checked_shl(retry_index.min(10) as u32)
        .unwrap_or(u32::MAX);
    let max_sleep = base
        .saturating_mul(mult)
        .min(Duration::from_secs(DOWNLOAD_MAX_RETRY_SLEEP_SECS));
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(1337);
    let unit = f64::from(nanos % 10_000) / 10_000.0;
    Duration::from_secs_f64((max_sleep.as_secs_f64() * unit).max(0.0))
}

#[allow(clippy::too_many_arguments)]
pub async fn download_file_resumable<F>(
    client: &reqwest::Client,
    url: &str,
    dest_file: &Path,
    filename: &str,
    expected_size: u64,
    expected_sha256: Option<&str>,
    cancel: &CancellationToken,
    on_progress: F,
) -> Result<PathBuf, DownloaderError>
where
    F: FnMut(DownloadPhase, u64, u64),
{
    download_file_resumable_with_options(
        client,
        url,
        dest_file,
        filename,
        expected_size,
        expected_sha256,
        DownloadRetryOptions::default(),
        cancel,
        on_progress,
    )
    .await
}

fn parse_content_range_start(header_val: &str) -> Option<u64> {
    let range_spec = header_val.trim().strip_prefix("bytes ")?;
    let (bounds, _total) = range_spec.split_once('/')?;
    let (start_str, _end_str) = bounds.split_once('-')?;
    start_str.trim().parse::<u64>().ok()
}

fn valid_part_bytes(dest_file: &Path, filename: &str, expected_size: u64) -> u64 {
    let part_file = dest_file.with_file_name(format!("{filename}.part"));
    if !part_file.is_file() {
        return 0;
    }
    let Ok(meta) = fs::metadata(&part_file) else {
        return 0;
    };
    let len = meta.len();
    if expected_size == 0 || len < expected_size {
        len
    } else {
        0
    }
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
async fn download_file_resumable_with_stall_timeout<F>(
    client: &reqwest::Client,
    url: &str,
    dest_file: &Path,
    filename: &str,
    expected_size: u64,
    expected_sha256: Option<&str>,
    stall_timeout: Duration,
    cancel: &CancellationToken,
    on_progress: F,
) -> Result<PathBuf, DownloaderError>
where
    F: FnMut(DownloadPhase, u64, u64),
{
    download_file_resumable_with_options(
        client,
        url,
        dest_file,
        filename,
        expected_size,
        expected_sha256,
        DownloadRetryOptions {
            stall_timeout,
            ..DownloadRetryOptions::default()
        },
        cancel,
        on_progress,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn download_file_resumable_with_options<F>(
    client: &reqwest::Client,
    url: &str,
    dest_file: &Path,
    filename: &str,
    expected_size: u64,
    expected_sha256: Option<&str>,
    options: DownloadRetryOptions,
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
            if verify_digest_contract(filename, &computed, expected_sha256).is_ok() {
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
            if verify_digest_contract(filename, &computed, expected_sha256).is_ok() {
                fs::rename(&part_file, dest_file)?;
                on_progress(DownloadPhase::Downloading, expected_size, expected_size);
                return Ok(dest_file.to_path_buf());
            }
            fs::remove_file(&part_file)?;
        } else {
            existing_bytes = part_len;
        }
    }

    let mut high_water_bytes = existing_bytes;
    let mut consecutive_no_progress = 0usize;
    let mut total_attempts = 0usize;
    let mut reset_416_used = false;
    let mut downloaded: u64;

    loop {
        if cancel.is_cancelled() {
            return Err(DownloaderError::Cancelled);
        }

        // Always target the canonical URL so expired signed redirect URLs are never reused.
        let mut req = client
            .get(url)
            .header(USER_AGENT, "AksaraSight-Local-Desktop");
        if existing_bytes > 0 {
            req = req.header(RANGE, format!("bytes={existing_bytes}-"));
        }

        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err(DownloaderError::Cancelled),
            r = tokio::time::timeout(options.stall_timeout, req.send()) => {
                r.map_err(|_| DownloaderError::Network(format!("Download request timed out for {filename}")))?
                    .map_err(|e| DownloaderError::Network(e.to_string()))?
            }
        };

        let status = resp.status();
        let code = status.as_u16();
        if code == 416 && !reset_416_used {
            let _ = fs::remove_file(&part_file);
            existing_bytes = 0;
            high_water_bytes = 0;
            reset_416_used = true;
            continue;
        }

        if DOWNLOAD_RETRYABLE_STATUS_CODES.contains(&code) {
            total_attempts += 1;
            consecutive_no_progress += 1;
            let hint = extract_server_retry_delay(resp.headers(), SystemTime::now());
            if let Some(d) = hint
                && d > Duration::from_secs(options.max_retry_sleep_secs)
            {
                return Err(DownloaderError::Network(format!(
                    "Rate limited; retry in {}s",
                    d.as_secs()
                )));
            }
            if consecutive_no_progress > options.max_consecutive_retries
                || total_attempts >= options.max_total_attempts
            {
                return Err(DownloaderError::Network(format!(
                    "Download HTTP error {status} for {filename}"
                )));
            }
            let delay = hint.unwrap_or_else(|| {
                retry_backoff_delay(
                    options.base_backoff,
                    consecutive_no_progress.saturating_sub(1),
                )
            });
            tokio::select! {
                _ = cancel.cancelled() => return Err(DownloaderError::Cancelled),
                _ = tokio::time::sleep(delay) => continue,
            }
        }

        let append_mode = if code == 206 {
            let range_hdr = resp
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok());
            let Some(range_start) = range_hdr.and_then(parse_content_range_start) else {
                return Err(DownloaderError::Network(format!(
                    "HTTP 206 missing or invalid Content-Range header for {filename}"
                )));
            };
            if existing_bytes == 0 || range_start != existing_bytes {
                return Err(DownloaderError::Network(format!(
                    "HTTP 206 Content-Range start ({range_start}) does not match requested offset ({existing_bytes}) for {filename}"
                )));
            }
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
        downloaded = existing_bytes;
        on_progress(DownloadPhase::Downloading, downloaded, total_bytes);

        let mut stream = resp.bytes_stream();
        let mut stream_err: Option<DownloaderError> = None;
        loop {
            tokio::select! {
                _ = cancel.cancelled() => {
                    let _ = async_file.flush().await;
                    return Err(DownloaderError::Cancelled);
                }
                chunk_res = tokio::time::timeout(options.stall_timeout, stream.next()) => {
                    let chunk = match chunk_res {
                        Ok(item) => item,
                        Err(_) => {
                            let _ = async_file.flush().await;
                            return Err(DownloaderError::Network(format!(
                                "Download stalled for {filename} (no data for {}s)",
                                options.stall_timeout.as_secs()
                            )));
                        }
                    };
                    match chunk {
                        Some(Ok(bytes)) => {
                            let next_downloaded = downloaded.saturating_add(bytes.len() as u64);
                            if expected_size > 0 && next_downloaded > expected_size {
                                drop(async_file);
                                let _ = fs::remove_file(&part_file);
                                return Err(DownloaderError::Integrity {
                                    file: filename.to_string(),
                                    reason: format!(
                                        "Download exceeded expected size ({expected_size} bytes)"
                                    ),
                                });
                            }
                            async_file.write_all(&bytes).await?;
                            downloaded = next_downloaded;
                            on_progress(DownloadPhase::Downloading, downloaded, total_bytes);
                        }
                        Some(Err(e)) => {
                            stream_err = Some(DownloaderError::Network(e.to_string()));
                            break;
                        }
                        None => break,
                    }
                }
            }
        }
        async_file.flush().await?;
        drop(async_file);

        if expected_size > 0 && downloaded == expected_size {
            break;
        }
        let attempt_err = if let Some(err) = stream_err {
            Some(err)
        } else if expected_size > 0 && downloaded < expected_size {
            Some(DownloaderError::Network(format!(
                "Download ended early for {filename}: received {downloaded} of {expected_size} bytes"
            )))
        } else {
            None
        };
        let Some(err) = attempt_err else {
            break;
        };

        total_attempts += 1;
        existing_bytes = downloaded;
        if downloaded > high_water_bytes {
            high_water_bytes = downloaded;
            consecutive_no_progress = 0;
        } else {
            consecutive_no_progress += 1;
        }
        if consecutive_no_progress > options.max_consecutive_retries
            || total_attempts >= options.max_total_attempts
        {
            return Err(err);
        }
        let delay = retry_backoff_delay(
            options.base_backoff,
            consecutive_no_progress.saturating_sub(1),
        );
        tokio::select! {
            _ = cancel.cancelled() => return Err(DownloaderError::Cancelled),
            _ = tokio::time::sleep(delay) => continue,
        }
    }

    let final_total = if expected_size > 0 {
        expected_size
    } else {
        downloaded
    };
    on_progress(DownloadPhase::Verifying, downloaded, final_total);
    let computed = compute_sha256_cancellable(part_file.to_path_buf(), cancel.clone()).await?;
    if let Err(err) = verify_digest_contract(filename, &computed, expected_sha256) {
        let _ = fs::remove_file(&part_file);
        return Err(err);
    }

    // Rust std::fs::rename on Windows uses MoveFileExW(MOVEFILE_REPLACE_EXISTING) atomically.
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
    let result = download_vlm_models_with_spec(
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
    .await?;
    if let Some(models_parent) = dest_dir.parent() {
        cleanup_legacy_allowlist(models_parent, LEGACY_VLM_ENTRIES, None);
    }
    Ok(result)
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
            if verify_digest_contract(name, &computed, Some(sha)).is_ok() {
                verified_bytes += size;
                already_verified = true;
            } else {
                fs::remove_file(&dest)?;
                remaining_bytes += size.saturating_sub(valid_part_bytes(&dest, name, size));
            }
        } else {
            remaining_bytes += size.saturating_sub(valid_part_bytes(&dest, name, size));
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
        if verify_digest_contract(filename, &computed, Some(expected_sha)).is_ok() {
            on_progress(DownloadProgress {
                target: DownloadTarget::LayoutModel,
                stage: format!("Verified {filename}"),
                current_file: filename.to_string(),
                bytes_downloaded: expected_size,
                total_bytes: expected_size,
                percent: 100.0,
            });
            if let Some(models_parent) = dest_dir.parent() {
                cleanup_legacy_allowlist(models_parent, LEGACY_LAYOUT_ENTRIES, None);
            }
            return Ok(dest);
        }
        fs::remove_file(&dest)?;
    }

    let needed_bytes =
        expected_size.saturating_sub(valid_part_bytes(&dest, filename, expected_size));
    disk_check(dest_dir, needed_bytes + extra_disk_bytes)?;
    let placed = download_file_resumable(
        client,
        url,
        &dest,
        filename,
        expected_size,
        Some(expected_sha),
        cancel,
        |phase, done, total| {
            let pct = if total > 0 {
                ((done as f64 / total as f64) * 100.0).min(100.0)
            } else {
                0.0
            };
            let stage = match phase {
                DownloadPhase::Downloading => format!("Downloading {LAYOUT_DISPLAY_NAME}"),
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
    .await?;
    if let Some(models_parent) = dest_dir.parent() {
        cleanup_legacy_allowlist(models_parent, LEGACY_LAYOUT_ENTRIES, None);
    }
    Ok(placed)
}

const LEGACY_VLM_ENTRIES: &[&str] = &["paddleocr-vl-1.6", "paddleocr-vl-1.6.backup"];
const LEGACY_LAYOUT_ENTRIES: &[&str] = &["pp-doclayout-v3", "pp-doclayout-v3.backup"];
const LEGACY_RUNTIME_ENTRIES: &[&str] = &[
    "b11361-cuda",
    "b11361-cuda.backup",
    "b11361-vulkan",
    "b11361-vulkan.backup",
    "b11361-cpu",
    "b11361-cpu.backup",
];
const LEGACY_RUNTIME_STAGING_PREFIX: &str = "staging_b11361_";

fn is_reparse_or_symlink(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

fn remove_path_if_exists(path: &Path) -> Result<(), std::io::Error> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    if is_reparse_or_symlink(&meta) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "Refusing to remove symlink or reparse point '{}'",
                path.display()
            ),
        ));
    }
    if meta.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

pub(crate) fn cleanup_legacy_allowlist(
    base_dir: &Path,
    entries: &[&str],
    staging_prefix: Option<&str>,
) {
    if !base_dir.is_absolute() {
        tracing::warn!(
            "Refusing legacy cleanup for non-absolute base directory '{}'",
            base_dir.display()
        );
        return;
    }
    for entry in entries {
        let target = base_dir.join(entry);
        if let Err(err) = remove_path_if_exists(&target) {
            tracing::warn!(
                "Best-effort legacy cleanup skipped '{}': {err}",
                target.display()
            );
        }
    }
    if let Some(prefix) = staging_prefix
        && let Ok(read_dir) = fs::read_dir(base_dir)
    {
        for item in read_dir.flatten() {
            let name = item.file_name();
            if name.to_string_lossy().starts_with(prefix) {
                let target = item.path();
                if let Err(err) = remove_path_if_exists(&target) {
                    tracing::warn!(
                        "Best-effort legacy staging cleanup skipped '{}': {err}",
                        target.display()
                    );
                }
            }
        }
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
        |name| llama_github_release_download_url(PINNED_LLAMA_BUILD, name),
        pinned_runtime_size,
        |name| pinned_runtime_hash(name).map(str::to_string),
        validate_runtime_binary,
        cancel,
        on_progress,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn ensure_runtime_in_dir<F, FUrl, FSize, FHash>(
    client: &reqwest::Client,
    backend: BackendKind,
    force: bool,
    base_dir: &Path,
    url_lookup: FUrl,
    size_lookup: FSize,
    hash_lookup: FHash,
    validator: fn(&Path) -> Result<bool, DownloaderError>,
    cancel: &CancellationToken,
    mut on_progress: F,
) -> Result<PathBuf, DownloaderError>
where
    F: FnMut(DownloadProgress),
    FUrl: Fn(&str) -> String,
    FSize: Fn(&str) -> Option<u64>,
    FHash: Fn(&str) -> Option<String>,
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
    let downloads_dir = base_dir.join("downloads");
    let mut selected = Vec::with_capacity(required_names.len());
    let mut total_bytes = 0u64;
    let mut existing_part_bytes = 0u64;
    for name in &required_names {
        let url = url_lookup(name);
        let effective_size = size_lookup(name).unwrap_or(0);
        total_bytes = total_bytes.saturating_add(effective_size);
        let dest_archive = downloads_dir.join(name);
        existing_part_bytes = existing_part_bytes.saturating_add(valid_part_bytes(
            &dest_archive,
            name,
            effective_size,
        ));
        selected.push((name.clone(), url, effective_size));
    }

    let staging_dir = base_dir.join(format!(
        "staging_{tag}_{}_{}",
        backend.as_str(),
        uuid::Uuid::new_v4().simple()
    ));
    let required_disk = total_bytes
        .saturating_mul(3)
        .max(RUNTIME_MIN_DISK_BYTES)
        .saturating_sub(existing_part_bytes);
    check_available_disk_space(&downloads_dir, required_disk)?;

    let mut downloaded_archives = Vec::new();
    let mut done_base = 0u64;
    for (asset_name, asset_url, asset_size) in &selected {
        let dest_archive = downloads_dir.join(asset_name);
        let pinned = hash_lookup(asset_name);
        let placed = download_file_resumable(
            client,
            asset_url,
            &dest_archive,
            asset_name,
            *asset_size,
            pinned.as_deref(),
            cancel,
            |phase, done, _| {
                let agg = done_base + done;
                let pct = if total_bytes > 0 {
                    ((agg as f64 / total_bytes as f64) * 100.0).min(100.0)
                } else {
                    0.0
                };
                let stage = match phase {
                    DownloadPhase::Downloading => format!("Downloading {asset_name}"),
                    DownloadPhase::Verifying => format!("Verifying {asset_name} (SHA-256)..."),
                };
                on_progress(DownloadProgress {
                    target: DownloadTarget::Runtime,
                    stage,
                    current_file: asset_name.clone(),
                    bytes_downloaded: agg,
                    total_bytes,
                    percent: (pct * 100.0).round() / 100.0,
                });
            },
        )
        .await?;
        done_base += *asset_size;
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
    } else {
        cleanup_legacy_allowlist(
            base_dir,
            LEGACY_RUNTIME_ENTRIES,
            Some(LEGACY_RUNTIME_STAGING_PREFIX),
        );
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
            resolve_asset_names(BackendKind::Cuda, PINNED_LLAMA_BUILD),
            vec![
                "llama-b13368-bin-win-cuda-12.4-x64.zip",
                "cudart-llama-bin-win-cuda-12.4-x64.zip",
            ]
        );
        assert_eq!(
            resolve_asset_names(BackendKind::Vulkan, PINNED_LLAMA_BUILD),
            vec!["llama-b13368-bin-win-vulkan-x64.zip"]
        );
        assert_eq!(
            resolve_asset_names(BackendKind::Cpu, PINNED_LLAMA_BUILD),
            vec!["llama-b13368-bin-win-cpu-x64.zip"]
        );
    }

    #[test]
    fn fail_closed_digest_verification_catches_missing_and_mismatch() {
        let missing = verify_digest_contract("foo.zip", "abc", None);
        assert!(matches!(missing, Err(DownloaderError::Integrity { .. })));

        let mismatch = verify_digest_contract("foo.zip", "abc", Some("def"));
        assert!(matches!(mismatch, Err(DownloaderError::Integrity { .. })));

        let ok = verify_digest_contract("foo.zip", "AAA", Some("aaa"));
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
                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 10-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                payload.len() - 1,
                payload.len(),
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
        let final_dir = dir.path().join("b13368-cpu");
        let backup_dir = dir.path().join("b13368-cpu.backup");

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

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let dl_hits = Arc::new(AtomicUsize::new(0));
        let dl_hits_srv = Arc::clone(&dl_hits);
        let zip_bytes_srv = zip_buf.clone();

        let srv = tokio::spawn(async move {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let mut buf = [0u8; 2048];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            if req.starts_with("GET /dl.zip") {
                dl_hits_srv.fetch_add(1, Ordering::SeqCst);
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    zip_bytes_srv.len()
                );
                sock.write_all(hdr.as_bytes()).await.unwrap();
                sock.write_all(&zip_bytes_srv).await.unwrap();
            }
        });

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let cancel = CancellationToken::new();
        let dl_url = format!("http://{addr}/dl.zip");
        let zip_len = zip_buf.len() as u64;
        let always_ok = |_: &Path| Ok(true);

        let url_lookup = move |_: &str| dl_url.clone();
        let size_lookup = move |_: &str| Some(zip_len);
        let pin_lookup = move |_: &str| Some(zip_sha.clone());

        // force = false uses installed fast-path without hitting HTTP
        let p_fast = ensure_runtime_in_dir(
            &client,
            backend,
            false,
            base_dir,
            &url_lookup,
            &size_lookup,
            &pin_lookup,
            always_ok,
            &cancel,
            |_| {},
        )
        .await
        .expect("fast path");
        assert_eq!(dl_hits.load(Ordering::SeqCst), 0);
        assert_eq!(fs::read(&p_fast).unwrap(), b"old");

        // force = true bypasses fast-path and installs new runtime
        let p_forced = ensure_runtime_in_dir(
            &client,
            backend,
            true,
            base_dir,
            &url_lookup,
            &size_lookup,
            &pin_lookup,
            always_ok,
            &cancel,
            |_| {},
        )
        .await
        .expect("forced reinstall");
        assert_eq!(dl_hits.load(Ordering::SeqCst), 1);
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

        let dl_url = format!("http://{addr}/cpu.zip");
        let start = std::time::Instant::now();
        let res = tokio::time::timeout(
            Duration::from_secs(1),
            ensure_runtime_in_dir(
                &client,
                BackendKind::Cpu,
                true,
                dir.path(),
                move |_| dl_url.clone(),
                |_| Some(1024),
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

        let inner = res.expect("stalled download did not abort within 1s on cancel");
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
        let known = pinned_runtime_hash("llama-b13368-bin-win-cpu-x64.zip").expect("known hash");
        assert_eq!(known.len(), 64);
    }

    #[test]
    fn verify_digest_contract_fails_closed_without_pin() {
        let tofu_attempt = verify_digest_contract("foo.zip", "aaa", None);
        assert!(
            matches!(tofu_attempt, Err(DownloaderError::Integrity { .. })),
            "must fail closed when pinned_hex is None, got {tofu_attempt:?}"
        );
    }

    #[tokio::test]
    async fn resumable_download_rejects_206_range_mismatch_early_eof_and_oversize() {
        let dir = tempdir().unwrap();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let cancel = CancellationToken::new();

        // 1. HTTP 206 with mismatched Content-Range start offset
        let listener1 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr1 = listener1.local_addr().unwrap();
        let srv1 = tokio::spawn(async move {
            let (mut sock, _) = listener1.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = sock.read(&mut buf).await;
            let resp = "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-9/20\r\nContent-Length: 10\r\nConnection: close\r\n\r\n0123456789";
            sock.write_all(resp.as_bytes()).await.unwrap();
        });
        let dest1 = dir.path().join("mismatch.bin");
        let part1 = dir.path().join("mismatch.bin.part");
        fs::write(&part1, b"01234").unwrap();
        let err1 = download_file_resumable_with_stall_timeout(
            &client,
            &format!("http://{addr1}/mismatch.bin"),
            &dest1,
            "mismatch.bin",
            20,
            Some("0000000000000000000000000000000000000000000000000000000000000000"),
            Duration::from_secs(2),
            &cancel,
            |_, _, _| {},
        )
        .await
        .unwrap_err();
        srv1.await.unwrap();
        assert!(
            matches!(err1, DownloaderError::Network(_)),
            "expected Network error on 206 Content-Range mismatch, got {err1:?}"
        );

        // 2. Clean early EOF returns Network and preserves .part
        let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr2 = listener2.local_addr().unwrap();
        let srv2 = tokio::spawn(async move {
            let (mut sock, _) = listener2.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = sock.read(&mut buf).await;
            let resp = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello";
            sock.write_all(resp.as_bytes()).await.unwrap();
        });
        let dest2 = dir.path().join("early.bin");
        let part2 = dir.path().join("early.bin.part");
        let err2 = download_file_resumable_with_options(
            &client,
            &format!("http://{addr2}/early.bin"),
            &dest2,
            "early.bin",
            20,
            Some("0000000000000000000000000000000000000000000000000000000000000000"),
            DownloadRetryOptions {
                stall_timeout: Duration::from_secs(2),
                base_backoff: Duration::from_millis(5),
                ..DownloadRetryOptions::default()
            },
            &cancel,
            |_, _, _| {},
        )
        .await
        .unwrap_err();
        srv2.await.unwrap();
        assert!(
            matches!(err2, DownloaderError::Network(_)),
            "expected Network error on early EOF, got {err2:?}"
        );
        assert_eq!(fs::read(&part2).unwrap(), b"hello");

        // 3. Oversize stream aborts mid-stream
        let listener3 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr3 = listener3.local_addr().unwrap();
        let srv3 = tokio::spawn(async move {
            let (mut sock, _) = listener3.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = sock.read(&mut buf).await;
            let resp = "HTTP/1.1 200 OK\r\nContent-Length: 30\r\nConnection: close\r\n\r\n012345678901234567890123456789";
            let _ = sock.write_all(resp.as_bytes()).await;
        });
        let dest3 = dir.path().join("oversize.bin");
        let err3 = download_file_resumable_with_stall_timeout(
            &client,
            &format!("http://{addr3}/oversize.bin"),
            &dest3,
            "oversize.bin",
            10,
            Some("0000000000000000000000000000000000000000000000000000000000000000"),
            Duration::from_secs(2),
            &cancel,
            |_, _, _| {},
        )
        .await
        .unwrap_err();
        srv3.await.unwrap();
        assert!(
            matches!(err3, DownloaderError::Integrity { ref reason, .. } if reason.contains("exceeded expected size")),
            "expected Integrity oversize abort, got {err3:?}"
        );
    }

    #[tokio::test]
    async fn resumable_download_recovers_from_http_416_by_restarting_cleanly() {
        let payload = b"fresh-full-payload-after-416";
        let expected_sha: String = Sha256::digest(payload)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            // Request 1: Range request -> 416 Range Not Satisfiable
            let (mut s1, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let n1 = s1.read(&mut buf).await.unwrap();
            let req1 = String::from_utf8_lossy(&buf[..n1]).to_ascii_lowercase();
            assert!(req1.contains("range: bytes=5-"));
            s1.write_all(b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();

            // Request 2: Clean GET without Range -> 200 OK
            let (mut s2, _) = listener.accept().await.unwrap();
            let n2 = s2.read(&mut buf).await.unwrap();
            let req2 = String::from_utf8_lossy(&buf[..n2]).to_ascii_lowercase();
            assert!(!req2.contains("range:"));
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                payload.len()
            );
            s2.write_all(hdr.as_bytes()).await.unwrap();
            s2.write_all(payload).await.unwrap();
        });

        let dir = tempdir().unwrap();
        let dest = dir.path().join("r416.bin");
        let part = dir.path().join("r416.bin.part");
        fs::write(&part, b"stale").unwrap();

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let cancel = CancellationToken::new();
        let placed = download_file_resumable(
            &client,
            &format!("http://{addr}/r416.bin"),
            &dest,
            "r416.bin",
            payload.len() as u64,
            Some(&expected_sha),
            &cancel,
            |_, _, _| {},
        )
        .await
        .expect("416 should reset .part and succeed");

        srv.await.unwrap();
        assert_eq!(fs::read(placed).unwrap(), payload);
        assert!(!part.exists());
    }

    #[tokio::test]
    async fn ensure_runtime_cuda_extracts_both_zips_and_cleans_legacy_b11361_dirs() {
        let dir = tempdir().unwrap();
        let base_dir = dir.path();

        // Seed legacy b11361 runtime + staging dirs that should be cleaned after swap
        fs::create_dir_all(base_dir.join("b11361-cuda")).unwrap();
        fs::write(base_dir.join("b11361-cuda").join("old.dll"), b"old").unwrap();
        fs::create_dir_all(base_dir.join("staging_b11361_cuda_deadbeef")).unwrap();

        let make_zip = |filename: &str, content: &[u8]| -> (Vec<u8>, String) {
            let mut cursor = std::io::Cursor::new(Vec::new());
            {
                let mut zw = zip::ZipWriter::new(&mut cursor);
                zw.start_file(filename, SimpleFileOptions::default())
                    .unwrap();
                zw.write_all(content).unwrap();
                zw.finish().unwrap();
            }
            let bytes = cursor.into_inner();
            let sha = Sha256::digest(&bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            (bytes, sha)
        };

        let (llama_zip, llama_sha) = make_zip("llama-server.exe", b"cuda-server-exe");
        let (cudart_zip, cudart_sha) = make_zip("cudart64_12.dll", b"cudart-dll");
        let names = resolve_asset_names(BackendKind::Cuda, PINNED_LLAMA_BUILD);
        let llama_name = names[0].clone();
        let cudart_name = names[1].clone();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let llama_zip_srv = llama_zip.clone();
        let cudart_zip_srv = cudart_zip.clone();
        let llama_len = llama_zip.len() as u64;
        let cudart_len = cudart_zip.len() as u64;

        let srv = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 2048];
                let n = sock.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                if req.starts_with("GET /llama.zip") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        llama_zip_srv.len()
                    );
                    sock.write_all(hdr.as_bytes()).await.unwrap();
                    sock.write_all(&llama_zip_srv).await.unwrap();
                } else if req.starts_with("GET /cudart.zip") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        cudart_zip_srv.len()
                    );
                    sock.write_all(hdr.as_bytes()).await.unwrap();
                    sock.write_all(&cudart_zip_srv).await.unwrap();
                }
            }
        });

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let cancel = CancellationToken::new();
        let llama_name_url = llama_name.clone();
        let llama_name_sz = llama_name.clone();
        let cudart_name_sz = cudart_name.clone();
        let url_lookup = move |name: &str| {
            if name == llama_name_url {
                format!("http://{addr}/llama.zip")
            } else {
                format!("http://{addr}/cudart.zip")
            }
        };
        let size_lookup = move |name: &str| {
            if name == llama_name_sz {
                Some(llama_len)
            } else if name == cudart_name_sz {
                Some(cudart_len)
            } else {
                None
            }
        };
        let pin_lookup = move |name: &str| {
            if name == llama_name {
                Some(llama_sha.clone())
            } else if name == cudart_name {
                Some(cudart_sha.clone())
            } else {
                None
            }
        };

        let exe = ensure_runtime_in_dir(
            &client,
            BackendKind::Cuda,
            true,
            base_dir,
            url_lookup,
            size_lookup,
            pin_lookup,
            |_| Ok(true),
            &cancel,
            |_| {},
        )
        .await
        .expect("2-zip CUDA install should succeed");

        srv.await.unwrap();
        let final_dir = exe.parent().unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"cuda-server-exe");
        assert_eq!(
            fs::read(final_dir.join("cudart64_12.dll")).unwrap(),
            b"cudart-dll"
        );
        assert!(!base_dir.join("b11361-cuda").exists());
        assert!(!base_dir.join("staging_b11361_cuda_deadbeef").exists());
    }

    #[test]
    fn legacy_cleanup_refuses_relative_base_and_reparse_points_and_preserves_layout() {
        // 1. Relative base_dir must be a safe no-op
        cleanup_legacy_allowlist(
            Path::new("relative_dir_do_not_touch"),
            LEGACY_VLM_ENTRIES,
            None,
        );

        // 2. Absolute base_dir cleans allowlisted legacy VLM dir while preserving pp-doclayout-v4
        let dir = tempdir().unwrap();
        let legacy_vlm = dir.path().join("paddleocr-vl-1.6");
        let layout_dir = dir.path().join("pp-doclayout-v4");
        fs::create_dir_all(&legacy_vlm).unwrap();
        fs::write(legacy_vlm.join("old.gguf"), b"old").unwrap();
        fs::create_dir_all(&layout_dir).unwrap();
        fs::write(layout_dir.join("inference.onnx"), b"keep").unwrap();

        cleanup_legacy_allowlist(dir.path(), LEGACY_VLM_ENTRIES, None);
        assert!(!legacy_vlm.exists());
        assert!(layout_dir.join("inference.onnx").is_file());

        // 2b. LEGACY_LAYOUT_ENTRIES removes pp-doclayout-v3 & backup while preserving pp-doclayout-v4
        let legacy_layout = dir.path().join("pp-doclayout-v3");
        let legacy_layout_bak = dir.path().join("pp-doclayout-v3.backup");
        fs::create_dir_all(&legacy_layout).unwrap();
        fs::write(legacy_layout.join("inference.onnx"), b"old-v3").unwrap();
        fs::create_dir_all(&legacy_layout_bak).unwrap();
        fs::write(legacy_layout_bak.join("inference.onnx"), b"old-v3-bak").unwrap();

        cleanup_legacy_allowlist(dir.path(), LEGACY_LAYOUT_ENTRIES, None);
        assert!(!legacy_layout.exists());
        assert!(!legacy_layout_bak.exists());
        assert!(layout_dir.join("inference.onnx").is_file());

        // 3. Reparse point (Windows directory junction) must be refused and target preserved
        #[cfg(windows)]
        {
            let target_dir = dir.path().join("protected_target");
            fs::create_dir_all(&target_dir).unwrap();
            fs::write(target_dir.join("precious.txt"), b"keep").unwrap();

            let junction = dir.path().join("paddleocr-vl-1.6");
            let status = Command::new("cmd")
                .args([
                    "/C",
                    "mklink",
                    "/J",
                    &junction.to_string_lossy(),
                    &target_dir.to_string_lossy(),
                ])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            if status.is_ok_and(|s| s.success()) {
                let err = remove_path_if_exists(&junction).unwrap_err();
                assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
                cleanup_legacy_allowlist(dir.path(), LEGACY_VLM_ENTRIES, None);
                assert!(target_dir.join("precious.txt").is_file());
                // Clean up junction link itself so tempdir drops cleanly
                let _ = fs::remove_dir(&junction);
            }
        }
    }

    #[tokio::test]
    async fn ensure_runtime_uses_pinned_size_fallback_when_api_returns_zero() {
        let dir = tempdir().unwrap();
        let base_dir = dir.path();

        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut cursor);
            zw.start_file("llama-server.exe", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"tiny-cpu-exe").unwrap();
            zw.finish().unwrap();
        }
        let tiny_zip = cursor.into_inner();
        let tiny_sha: String = Sha256::digest(&tiny_zip)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();

        let asset_name = resolve_asset_names(BackendKind::Cpu, PINNED_LLAMA_BUILD)
            .into_iter()
            .next()
            .unwrap();
        let pinned_size = pinned_runtime_size(&asset_name).expect("pinned CPU runtime size");
        assert!(pinned_size > tiny_zip.len() as u64);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let tiny_zip_srv = tiny_zip.clone();

        let srv = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let n = sock.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            if req.starts_with("GET /cpu.zip") {
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    tiny_zip_srv.len()
                );
                sock.write_all(hdr.as_bytes()).await.unwrap();
                sock.write_all(&tiny_zip_srv).await.unwrap();
            }
        });

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let cancel = CancellationToken::new();
        let dl_url = format!("http://{addr}/cpu.zip");
        let mut observed_totals = Vec::new();
        let err = ensure_runtime_in_dir(
            &client,
            BackendKind::Cpu,
            true,
            base_dir,
            move |_| dl_url.clone(),
            pinned_runtime_size,
            |name| (name == asset_name).then(|| tiny_sha.clone()),
            |_| Ok(true),
            &cancel,
            |p| observed_totals.push(p.total_bytes),
        )
        .await
        .unwrap_err();

        srv.await.unwrap();
        assert!(
            matches!(err, DownloaderError::Network(_)),
            "expected Network error enforcing pinned size, got {err:?}"
        );
        assert!(observed_totals.contains(&pinned_size));
    }

    #[tokio::test]
    async fn download_layout_model_cleans_legacy_v3_only_after_verified_swap() {
        let dir = tempdir().unwrap();
        let models_root = dir.path();
        let legacy_v3 = models_root.join("pp-doclayout-v3");
        let legacy_v3_bak = models_root.join("pp-doclayout-v3.backup");
        let dest_v4 = models_root.join("pp-doclayout-v4");
        fs::create_dir_all(&legacy_v3).unwrap();
        fs::write(legacy_v3.join("inference.onnx"), b"old-v3").unwrap();
        fs::create_dir_all(&legacy_v3_bak).unwrap();
        fs::write(legacy_v3_bak.join("inference.onnx"), b"old-v3-bak").unwrap();

        let payload = b"verified-pp-doclayout-v4-onnx-bytes";
        let expected_sha: String = Sha256::digest(payload)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                sock.write_all(hdr.as_bytes()).await.unwrap();
                sock.write_all(payload).await.unwrap();
            }
        });

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let cancel = CancellationToken::new();
        let url = format!("http://{addr}/inference.onnx");

        // 1. Corrupt SHA-256 fails verification -> legacy V3 dirs MUST be preserved
        let bad_err = download_layout_model_with_spec(
            &client,
            &dest_v4,
            "inference.onnx",
            payload.len() as u64,
            "0000000000000000000000000000000000000000000000000000000000000000",
            &url,
            0,
            |_, _| Ok(()),
            &cancel,
            |_| {},
        )
        .await
        .unwrap_err();
        assert!(matches!(bad_err, DownloaderError::Integrity { .. }));
        assert!(legacy_v3.join("inference.onnx").is_file());
        assert!(legacy_v3_bak.join("inference.onnx").is_file());

        // 2. Verified download & swap -> legacy V3 dirs MUST be cleaned
        let placed = download_layout_model_with_spec(
            &client,
            &dest_v4,
            "inference.onnx",
            payload.len() as u64,
            &expected_sha,
            &url,
            0,
            |_, _| Ok(()),
            &cancel,
            |_| {},
        )
        .await
        .expect("verified V4 download should succeed");

        srv.await.unwrap();
        assert_eq!(fs::read(&placed).unwrap(), payload);
        assert!(!legacy_v3.exists());
        assert!(!legacy_v3_bak.exists());
    }

    #[test]
    fn parse_retry_after_and_ietf_ratelimit_headers_handles_delta_httpdate_and_multi_policy() {
        use reqwest::header::{HeaderMap, HeaderValue, RETRY_AFTER};
        use std::time::UNIX_EPOCH;

        let now = UNIX_EPOCH + Duration::from_secs(1_700_000_000); // Tue, 14 Nov 2023 22:13:20 GMT

        // Delta-seconds
        assert_eq!(
            parse_retry_after_header("12", now),
            Some(Duration::from_secs(12))
        );
        assert_eq!(
            parse_retry_after_header(" 0 ", now),
            Some(Duration::from_secs(0))
        );
        assert_eq!(parse_retry_after_header("not-a-date", now), None);
        assert_eq!(parse_retry_after_header("", now), None);

        // RFC 9110 IMF-fixdate: future, past, invalid calendar date
        assert_eq!(
            parse_retry_after_header("Tue, 14 Nov 2023 22:13:45 GMT", now),
            Some(Duration::from_secs(25))
        );
        assert_eq!(
            parse_retry_after_header("Tue, 14 Nov 2023 22:13:00 GMT", now),
            Some(Duration::ZERO)
        );
        assert_eq!(
            parse_retry_after_header("Tue, 31 Feb 2023 22:13:00 GMT", now),
            None
        );
        assert_eq!(
            parse_retry_after_header("Mon, +1 Jan 2026 +1:+2:+3 GMT", now),
            None
        );
        assert_eq!(
            parse_retry_after_header("Mon, 01 Jan +202 01:02:03 GMT", now),
            None
        );

        // IETF RateLimit multi-policy: prefer max t among exhausted (r=0) entries
        let mut headers = HeaderMap::new();
        headers.append(
            "ratelimit",
            HeaderValue::from_static("\"burst\";r=0;t=15, \"daily\";r=50;t=90"),
        );
        headers.append("ratelimit", HeaderValue::from_static("\"ip\";r=0;t=22"));
        assert_eq!(
            parse_ietf_ratelimit_reset(&headers),
            Some(Duration::from_secs(22))
        );

        // Fallback to max t across all entries when none have r=0
        let mut non_exhausted = HeaderMap::new();
        non_exhausted.append(
            "ratelimit",
            HeaderValue::from_static("\"a\";r=4;t=7, \"b\";r=2;t=19"),
        );
        assert_eq!(
            parse_ietf_ratelimit_reset(&non_exhausted),
            Some(Duration::from_secs(19))
        );

        // Retry-After takes precedence over RateLimit
        headers.insert(RETRY_AFTER, HeaderValue::from_static("5"));
        assert_eq!(
            extract_server_retry_delay(&headers, now),
            Some(Duration::from_secs(5))
        );
    }

    #[tokio::test]
    async fn resumable_download_retries_429_and_503_and_fails_fast_above_60s_cap() {
        let payload = b"recovered-after-429-and-503";
        let expected_sha: String = Sha256::digest(payload)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            // 1. 429 with Retry-After: 0
            let (mut s1, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = s1.read(&mut buf).await.unwrap();
            s1.write_all(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();

            // 2. 503 with short backoff
            let (mut s2, _) = listener.accept().await.unwrap();
            let _ = s2.read(&mut buf).await.unwrap();
            s2.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();

            // 3. 200 OK
            let (mut s3, _) = listener.accept().await.unwrap();
            let _ = s3.read(&mut buf).await.unwrap();
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                payload.len()
            );
            s3.write_all(hdr.as_bytes()).await.unwrap();
            s3.write_all(payload).await.unwrap();
        });

        let dir = tempdir().unwrap();
        let dest = dir.path().join("retry_ok.bin");
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let cancel = CancellationToken::new();
        let opts = DownloadRetryOptions {
            stall_timeout: Duration::from_secs(2),
            base_backoff: Duration::from_millis(5),
            ..DownloadRetryOptions::default()
        };

        let placed = download_file_resumable_with_options(
            &client,
            &format!("http://{addr}/retry_ok.bin"),
            &dest,
            "retry_ok.bin",
            payload.len() as u64,
            Some(&expected_sha),
            opts,
            &cancel,
            |_, _, _| {},
        )
        .await
        .expect("should recover from 429 and 503");

        srv.await.unwrap();
        assert_eq!(fs::read(placed).unwrap(), payload);

        // Retry-After > 60s fails fast immediately without sleeping
        let listener_cap = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_cap = listener_cap.local_addr().unwrap();
        let srv_cap = tokio::spawn(async move {
            let (mut s, _) = listener_cap.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf).await.unwrap();
            s.write_all(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 120\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
        });

        let start = std::time::Instant::now();
        let err = download_file_resumable_with_options(
            &client,
            &format!("http://{addr_cap}/cap.bin"),
            &dir.path().join("cap.bin"),
            "cap.bin",
            10,
            Some(&expected_sha),
            opts,
            &cancel,
            |_, _, _| {},
        )
        .await
        .unwrap_err();
        let elapsed = start.elapsed();
        srv_cap.await.unwrap();
        assert!(
            matches!(err, DownloaderError::Network(ref msg) if msg.contains("Rate limited; retry in 120s")),
            "expected fast-fail rate limit error, got {err:?}"
        );
        assert!(elapsed < Duration::from_secs(2));
    }

    #[tokio::test]
    async fn resumable_download_resumes_midstream_disconnect_and_early_eof_via_canonical_url() {
        let payload = b"0123456789abcdefghijklmnopqrstuvwxyz";
        let expected_sha: String = Sha256::digest(payload)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen_paths = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen_srv = std::sync::Arc::clone(&seen_paths);

        let srv = tokio::spawn(async move {
            // Attempt 1: 302 redirect to signed CDN URL -> sends 10 bytes then drops (early EOF)
            let (mut s1, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let n = s1.read(&mut buf).await.unwrap();
            let req1 = String::from_utf8_lossy(&buf[..n]).to_string();
            seen_srv
                .lock()
                .unwrap()
                .push(req1.lines().next().unwrap_or("").to_string());
            let redir = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://{addr}/signed-cdn-1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            s1.write_all(redir.as_bytes()).await.unwrap();

            let (mut s1_cdn, _) = listener.accept().await.unwrap();
            let n = s1_cdn.read(&mut buf).await.unwrap();
            let req1_cdn = String::from_utf8_lossy(&buf[..n]).to_string();
            seen_srv
                .lock()
                .unwrap()
                .push(req1_cdn.lines().next().unwrap_or("").to_string());
            let p1 = &payload[..10];
            let r1 = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                payload.len()
            );
            s1_cdn.write_all(r1.as_bytes()).await.unwrap();
            s1_cdn.write_all(p1).await.unwrap();
            drop(s1_cdn);

            // Attempt 2: MUST hit canonical URL (NOT /signed-cdn-1) with Range: bytes=10-
            let (mut s2, _) = listener.accept().await.unwrap();
            let n = s2.read(&mut buf).await.unwrap();
            let req2 = String::from_utf8_lossy(&buf[..n]).to_string();
            seen_srv
                .lock()
                .unwrap()
                .push(req2.lines().next().unwrap_or("").to_string());
            assert!(
                req2.to_ascii_lowercase().contains("range: bytes=10-"),
                "expected Range: bytes=10-, got {req2}"
            );
            let p2 = &payload[10..20];
            let r2 = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 10-19/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                payload.len(),
                p2.len()
            );
            s2.write_all(r2.as_bytes()).await.unwrap();
            s2.write_all(p2).await.unwrap();
            drop(s2);

            // Attempt 3: MUST hit canonical URL with Range: bytes=20- and complete
            let (mut s3, _) = listener.accept().await.unwrap();
            let n = s3.read(&mut buf).await.unwrap();
            let req3 = String::from_utf8_lossy(&buf[..n]).to_string();
            seen_srv
                .lock()
                .unwrap()
                .push(req3.lines().next().unwrap_or("").to_string());
            assert!(
                req3.to_ascii_lowercase().contains("range: bytes=20-"),
                "expected Range: bytes=20-, got {req3}"
            );
            let p3 = &payload[20..];
            let r3 = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 20-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                payload.len() - 1,
                payload.len(),
                p3.len()
            );
            s3.write_all(r3.as_bytes()).await.unwrap();
            s3.write_all(p3).await.unwrap();
        });

        let dir = tempdir().unwrap();
        let dest = dir.path().join("canonical.bin");
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let cancel = CancellationToken::new();
        let opts = DownloadRetryOptions {
            stall_timeout: Duration::from_secs(2),
            base_backoff: Duration::from_millis(5),
            ..DownloadRetryOptions::default()
        };

        let placed = download_file_resumable_with_options(
            &client,
            &format!("http://{addr}/canonical.bin"),
            &dest,
            "canonical.bin",
            payload.len() as u64,
            Some(&expected_sha),
            opts,
            &cancel,
            |_, _, _| {},
        )
        .await
        .expect("resumable download should complete across midstream disconnect and early EOF");

        srv.await.unwrap();
        assert_eq!(fs::read(placed).unwrap(), payload);
        let paths = seen_paths.lock().unwrap().clone();
        assert_eq!(paths[0], "GET /canonical.bin HTTP/1.1");
        assert_eq!(paths[1], "GET /signed-cdn-1 HTTP/1.1");
        assert_eq!(paths[2], "GET /canonical.bin HTTP/1.1");
        assert_eq!(paths[3], "GET /canonical.bin HTTP/1.1");
    }

    #[tokio::test]
    async fn resumable_download_bounds_zero_progress_early_eof_loop() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = std::sync::Arc::new(AtomicUsize::new(0));
        let hits_srv = std::sync::Arc::clone(&hits);

        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    break;
                };
                hits_srv.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf).await;
                let resp = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                let _ = s.write_all(resp.as_bytes()).await;
            }
        });

        let dir = tempdir().unwrap();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let cancel = CancellationToken::new();
        let opts = DownloadRetryOptions {
            stall_timeout: Duration::from_secs(2),
            base_backoff: Duration::from_millis(5),
            ..DownloadRetryOptions::default()
        };

        let err = download_file_resumable_with_options(
            &client,
            &format!("http://{addr}/empty.bin"),
            &dir.path().join("empty.bin"),
            "empty.bin",
            50,
            Some("0000000000000000000000000000000000000000000000000000000000000000"),
            opts,
            &cancel,
            |_, _, _| {},
        )
        .await
        .unwrap_err();

        srv.abort();
        assert!(matches!(err, DownloaderError::Network(_)));
        assert_eq!(
            hits.load(Ordering::SeqCst),
            MAX_DOWNLOAD_CONSECUTIVE_RETRIES + 1
        );
    }

    #[tokio::test]
    async fn resumable_download_aborts_retry_sleep_immediately_on_cancel() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf).await;
            s.write_all(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 30\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
        });

        let dir = tempdir().unwrap();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let cancel = CancellationToken::new();
        let cancel_trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            cancel_trigger.cancel();
        });

        let start = std::time::Instant::now();
        let err = download_file_resumable_with_options(
            &client,
            &format!("http://{addr}/sleep.bin"),
            &dir.path().join("sleep.bin"),
            "sleep.bin",
            10,
            Some("0000000000000000000000000000000000000000000000000000000000000000"),
            DownloadRetryOptions::default(),
            &cancel,
            |_, _, _| {},
        )
        .await
        .unwrap_err();
        let elapsed = start.elapsed();
        srv.await.unwrap();
        assert!(matches!(err, DownloaderError::Cancelled));
        assert!(elapsed < Duration::from_secs(2));
    }

    #[tokio::test]
    async fn resumable_download_bounds_one_byte_trickle_by_max_total_attempts() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = std::sync::Arc::new(AtomicUsize::new(0));
        let hits_srv = std::sync::Arc::clone(&hits);

        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    break;
                };
                let attempt = hits_srv.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf).await;
                let resp = if attempt == 0 {
                    "HTTP/1.1 200 OK\r\nContent-Length: 50\r\nConnection: close\r\n\r\na"
                        .to_string()
                } else {
                    format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {attempt}-{attempt}/50\r\nContent-Length: 1\r\nConnection: close\r\n\r\na"
                    )
                };
                let _ = s.write_all(resp.as_bytes()).await;
            }
        });

        let dir = tempdir().unwrap();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let cancel = CancellationToken::new();
        let opts = DownloadRetryOptions {
            max_total_attempts: 4,
            base_backoff: Duration::from_millis(1),
            ..DownloadRetryOptions::default()
        };

        let err = download_file_resumable_with_options(
            &client,
            &format!("http://{addr}/trickle.bin"),
            &dir.path().join("trickle.bin"),
            "trickle.bin",
            50,
            Some("0000000000000000000000000000000000000000000000000000000000000000"),
            opts,
            &cancel,
            |_, _, _| {},
        )
        .await
        .unwrap_err();

        srv.abort();
        assert!(matches!(err, DownloaderError::Network(_)));
        assert_eq!(hits.load(Ordering::SeqCst), 4);
    }
}
