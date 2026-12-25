use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use thiserror::Error;

use crate::constants::{VLM_DISPLAY_NAME, VLM_MODEL_ALIAS, logs_dir};
use crate::runtime::downloader::{get_installed_runtime_path, get_local_vlm_model_paths};
use crate::runtime::job_object::WinJobObject;
use crate::settings::AppSettings;

const LOG_RING_CAPACITY: usize = 200;
const LOG_LINE_MAX_CHARS: usize = 1024;
const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(120);

fn lock_or_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| {
        tracing::warn!("Recovered poisoned mutex in ServerManager");
        poisoned.into_inner()
    })
}

#[derive(Debug, Error)]
pub enum ServerError {
    #[error("Managed llama-server runtime is not installed for backend '{0}'")]
    RuntimeMissing(String),
    #[error("Model weights ({VLM_DISPLAY_NAME}) are not downloaded")]
    ModelMissing,
    #[error(
        "Model weights ({VLM_DISPLAY_NAME}) appear corrupt or incomplete: {0}. Run Verify / Repair in Settings."
    )]
    ModelCorrupt(String),
    #[error("A managed llama-server process is already running")]
    AlreadyRunning,
    #[error("Port {0} is already in use on 127.0.0.1")]
    PortInUse(u16),
    #[error("Failed to spawn llama-server: {0}")]
    SpawnFailed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ServerStatus {
    Offline,
    Starting,
    Ready,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerStatusInfo {
    pub status: ServerStatus,
    pub message: String,
    pub endpoint: String,
    pub pid: Option<u32>,
    pub recent_logs: Vec<String>,
}

pub fn diagnose_failure(recent_logs: &[String]) -> &'static str {
    let start = recent_logs.len().saturating_sub(25);
    let joined = recent_logs[start..].join("\n").to_ascii_lowercase();
    if joined.contains("address already in use")
        || joined.contains("10048")
        || joined.contains("failed to bind socket")
        || joined.contains("could not bind")
    {
        return "Port already in use by another process";
    }
    if joined.contains("failed to initialize cuda") || joined.contains("cuda driver version") {
        return "CUDA/GPU acceleration initialization failed";
    }
    if joined.contains("out of memory")
        || joined.contains("cuda out of memory")
        || joined.contains("cudamalloc")
        || joined.contains("ggml_backend_cuda")
        || joined.contains("vk::outofdevicememory")
        || (joined.contains("vulkan") && joined.contains("failed to allocate"))
    {
        return "Insufficient VRAM/system memory to load model";
    }
    if joined.contains("mmproj")
        || joined.contains("failed to load clip")
        || joined.contains("clip_model_load")
    {
        return "Failed to load multimodal projector (--mmproj)";
    }
    if joined.contains("unknown model architecture") || joined.contains("unknown architecture") {
        return "Unsupported model architecture for this llama.cpp build";
    }
    "Process terminated unexpectedly (check server logs)"
}

pub(crate) fn build_server_command_args(
    model_path: &Path,
    mmproj_path: &Path,
    port: u16,
) -> Vec<String> {
    vec![
        "-m".to_string(),
        model_path.to_string_lossy().into_owned(),
        "--mmproj".to_string(),
        mmproj_path.to_string_lossy().into_owned(),
        "--alias".to_string(),
        VLM_MODEL_ALIAS.to_string(),
        "--host".to_string(),
        "127.0.0.1".to_string(),
        "--port".to_string(),
        port.to_string(),
        "-ngl".to_string(),
        "99".to_string(),
        "-c".to_string(),
        "16384".to_string(),
        "--parallel".to_string(),
        "1".to_string(),
    ]
}

pub(crate) fn configure_server_command(
    exe_path: &Path,
    model_path: &Path,
    mmproj_path: &Path,
    port: u16,
    runtime_dir: &Path,
) -> Command {
    let mut cmd = Command::new(exe_path);
    cmd.args(build_server_command_args(model_path, mmproj_path, port))
        .current_dir(runtime_dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    for proxy_var in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ] {
        cmd.env_remove(proxy_var);
    }
    cmd.env("NO_PROXY", "*");
    cmd.env("no_proxy", "*");

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(crate::constants::CREATE_NO_WINDOW);
    }
    cmd
}

pub async fn probe_server_health(
    client: &reqwest::Client,
    base_endpoint: &str,
) -> (ServerStatus, String) {
    let base = base_endpoint.trim().trim_end_matches('/');
    let root = base.strip_suffix("/v1").unwrap_or(base);
    let health_url = format!("{root}/health");

    match client
        .get(&health_url)
        .timeout(Duration::from_millis(1500))
        .send()
        .await
    {
        Ok(resp) if resp.status().as_u16() == 200 => (
            ServerStatus::Ready,
            "Server is healthy and ready".to_string(),
        ),
        Ok(resp) if resp.status().as_u16() == 503 => {
            let msg = resp
                .json::<serde_json::Value>()
                .await
                .ok()
                .and_then(|v| {
                    v.get("error")
                        .and_then(|e| e.get("message"))
                        .and_then(|m| m.as_str())
                        .map(ToString::to_string)
                })
                .unwrap_or_else(|| "Loading model".to_string());
            (ServerStatus::Starting, format!("Server starting: {msg}"))
        }
        Ok(resp) => (
            ServerStatus::Error,
            format!("Health endpoint returned HTTP {}", resp.status()),
        ),
        Err(err) if err.is_connect() => (
            ServerStatus::Offline,
            "Connection refused (server not running)".to_string(),
        ),
        Err(err) if err.is_timeout() => {
            (ServerStatus::Offline, "Health check timed out".to_string())
        }
        Err(err) => (ServerStatus::Error, format!("Health check failed: {err}")),
    }
}

struct ManagedInner {
    child: Option<Child>,
    job: Option<WinJobObject>,
    log_readers: Vec<JoinHandle<()>>,
    status: ServerStatus,
    message: String,
    endpoint: String,
    logs: Arc<Mutex<VecDeque<String>>>,
    starting: bool,
    stopping: bool,
    generation: u64,
    startup_deadline: Option<Instant>,
    startup_timeout: Duration,
}

struct StartingGuard<'a> {
    inner: &'a Mutex<ManagedInner>,
    active: bool,
}

impl StartingGuard<'_> {
    fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for StartingGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            let mut guard = lock_or_recover(self.inner);
            guard.starting = false;
        }
    }
}

pub struct ServerManager {
    stop_lock: Mutex<()>,
    inner: Mutex<ManagedInner>,
    health_client: reqwest::Client,
    #[cfg(test)]
    before_install_hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl ServerManager {
    pub fn new(initial_endpoint: String) -> Self {
        let health_client = reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("reqwest client");
        Self {
            stop_lock: Mutex::new(()),
            inner: Mutex::new(ManagedInner {
                child: None,
                job: None,
                log_readers: Vec::new(),
                status: ServerStatus::Offline,
                message: "Offline".to_string(),
                endpoint: initial_endpoint,
                logs: Arc::new(Mutex::new(VecDeque::with_capacity(LOG_RING_CAPACITY))),
                starting: false,
                stopping: false,
                generation: 0,
                startup_deadline: None,
                startup_timeout: DEFAULT_STARTUP_TIMEOUT,
            }),
            health_client,
            #[cfg(test)]
            before_install_hook: Mutex::new(None),
        }
    }

    pub fn status_snapshot(&self) -> ServerStatusInfo {
        let mut guard = lock_or_recover(&self.inner);
        let pid = guard.child.as_mut().and_then(|c| match c.try_wait() {
            Ok(None) => Some(c.id()),
            Ok(Some(_)) => None,
            Err(err) => {
                tracing::warn!("Failed to poll llama-server child process status: {err}");
                None
            }
        });
        let recent_logs = lock_or_recover(&guard.logs).iter().cloned().collect();
        ServerStatusInfo {
            status: guard.status,
            message: guard.message.clone(),
            endpoint: guard.endpoint.clone(),
            pid,
            recent_logs,
        }
    }

    pub fn is_active(&self) -> bool {
        let mut guard = lock_or_recover(&self.inner);
        let child_running = guard.child.as_mut().is_some_and(|c| match c.try_wait() {
            Ok(None) => true,
            Ok(Some(_)) => false,
            Err(err) => {
                tracing::warn!("Failed to check llama-server child process status: {err}");
                false
            }
        });
        guard.starting
            || guard.stopping
            || child_running
            || matches!(guard.status, ServerStatus::Starting | ServerStatus::Ready)
    }

    #[cfg(test)]
    pub(crate) fn set_status_for_test(&self, status: ServerStatus) {
        let mut guard = lock_or_recover(&self.inner);
        guard.status = status;
    }

    pub fn start_with_paths(
        &self,
        settings: &AppSettings,
        exe_path: PathBuf,
        model_path: PathBuf,
        mmproj_path: PathBuf,
    ) -> Result<(), ServerError> {
        let start_gen = {
            let mut guard = lock_or_recover(&self.inner);
            if guard.starting || guard.stopping {
                return Err(ServerError::AlreadyRunning);
            }
            if let Some(child) = guard.child.as_mut() {
                match child.try_wait() {
                    Ok(None) => return Err(ServerError::AlreadyRunning),
                    Ok(Some(_)) => {}
                    Err(err) => {
                        tracing::warn!("Failed to poll previous llama-server child: {err}");
                    }
                }
            }
            guard.starting = true;
            guard.child = None;
            guard.job = None;
            guard.log_readers.clear();
            guard.startup_deadline = None;
            guard.generation = guard.generation.wrapping_add(1);
            guard.endpoint = settings.local_endpoint();
            lock_or_recover(&guard.logs).clear();
            guard.generation
        };
        let mut starting_guard = StartingGuard {
            inner: &self.inner,
            active: true,
        };

        // Pre-flight exclusive TCP bind check on 127.0.0.1:<port>
        if TcpListener::bind(("127.0.0.1", settings.port)).is_err() {
            let mut guard = lock_or_recover(&self.inner);
            guard.status = ServerStatus::Error;
            guard.message = format!("Port {} is already in use on 127.0.0.1", settings.port);
            return Err(ServerError::PortInUse(settings.port));
        }

        let runtime_dir = exe_path
            .parent()
            .ok_or_else(|| ServerError::SpawnFailed("Invalid runtime binary path".into()))?;

        let mut cmd = configure_server_command(
            &exe_path,
            &model_path,
            &mmproj_path,
            settings.port,
            runtime_dir,
        );

        #[cfg(windows)]
        let job = {
            let job = WinJobObject::create_kill_on_close()
                .map_err(|e| ServerError::SpawnFailed(format!("Job object init failed: {e}")))?;
            Some(job)
        };
        #[cfg(not(windows))]
        let job: Option<WinJobObject> = None;

        let mut child = cmd
            .spawn()
            .map_err(|e| ServerError::SpawnFailed(e.to_string()))?;

        #[cfg(windows)]
        if let Some(ref job) = job {
            use std::os::windows::io::AsHandle;
            if let Err(e) = job.assign_process(child.as_handle()) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(ServerError::SpawnFailed(format!(
                    "Failed to assign child to Win32 Job Object: {e}"
                )));
            }
        }

        let logs_ref = {
            let guard = lock_or_recover(&self.inner);
            Arc::clone(&guard.logs)
        };

        let log_file_path = logs_dir().join("llama-server.log");
        if let Some(parent) = log_file_path.parent()
            && let Err(err) = std::fs::create_dir_all(parent)
        {
            tracing::warn!(
                "Failed to create llama-server log directory '{}': {err}",
                parent.display()
            );
        }
        let opened_log = match OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&log_file_path)
        {
            Ok(file) => Some(file),
            Err(err) => {
                tracing::warn!(
                    "Failed to open llama-server log '{}': {err}",
                    log_file_path.display()
                );
                None
            }
        };
        let log_file = Arc::new(Mutex::new(opened_log));

        let mut log_readers = Vec::new();
        if let Some(stdout) = child.stdout.take() {
            log_readers.push(spawn_log_reader(
                stdout,
                Arc::clone(&logs_ref),
                Arc::clone(&log_file),
            ));
        }
        if let Some(stderr) = child.stderr.take() {
            log_readers.push(spawn_log_reader(stderr, logs_ref, log_file));
        }

        #[cfg(test)]
        if let Some(hook) = lock_or_recover(&self.before_install_hook).take() {
            hook();
        }

        let mut guard = lock_or_recover(&self.inner);
        if guard.stopping || guard.generation != start_gen {
            guard.starting = false;
            starting_guard.disarm();
            drop(guard);
            let _ = child.kill();
            let _ = child.wait();
            drop(job);
            for h in log_readers {
                let _ = h.join();
            }
            return Err(ServerError::SpawnFailed(
                "Server start cancelled by stop".into(),
            ));
        }
        let timeout = guard.startup_timeout;
        guard.child = Some(child);
        guard.job = job;
        guard.log_readers = log_readers;
        guard.generation = guard.generation.wrapping_add(1);
        guard.status = ServerStatus::Starting;
        guard.message = "Starting llama-server...".to_string();
        guard.startup_deadline = Some(Instant::now() + timeout);
        guard.starting = false;
        starting_guard.disarm();
        Ok(())
    }

    pub fn start(&self, settings: &AppSettings) -> Result<(), ServerError> {
        let exe_path =
            get_installed_runtime_path(crate::constants::PINNED_LLAMA_BUILD, settings.backend)
                .ok_or_else(|| {
                    ServerError::RuntimeMissing(settings.backend.as_str().to_string())
                })?;
        let (model_path, mmproj_path) = resolve_vlm_models_for_start(None)?;
        self.start_with_paths(settings, exe_path, model_path, mmproj_path)
    }

    pub async fn poll_status(&self) -> ServerStatusInfo {
        enum EarlyOutcome {
            Return(ServerStatusInfo),
            Exited {
                code: i32,
                readers: Vec<JoinHandle<()>>,
                observed_gen: u64,
            },
            StartupTimedOut {
                child: Option<Child>,
                job: Option<WinJobObject>,
                readers: Vec<JoinHandle<()>>,
                observed_gen: u64,
            },
            Probe {
                endpoint: String,
                observed_gen: u64,
            },
        }

        let outcome = {
            let mut guard = lock_or_recover(&self.inner);
            if guard.stopping {
                EarlyOutcome::Return(ServerStatusInfo {
                    status: guard.status,
                    message: guard.message.clone(),
                    endpoint: guard.endpoint.clone(),
                    pid: None,
                    recent_logs: lock_or_recover(&guard.logs).iter().cloned().collect(),
                })
            } else {
                let mut exited = None;
                if let Some(child) = guard.child.as_mut() {
                    match child.try_wait() {
                        Ok(Some(status)) => {
                            exited = Some(status.code().unwrap_or(-1));
                            guard.child = None;
                            guard.job = None;
                            guard.startup_deadline = None;
                        }
                        Ok(None) => {}
                        Err(err) => {
                            tracing::warn!("Failed to poll llama-server child process: {err}");
                        }
                    }
                }
                if let Some(code) = exited {
                    let readers = std::mem::take(&mut guard.log_readers);
                    guard.generation = guard.generation.wrapping_add(1);
                    let observed_gen = guard.generation;
                    EarlyOutcome::Exited {
                        code,
                        readers,
                        observed_gen,
                    }
                } else if guard.status == ServerStatus::Starting
                    && guard.child.is_some()
                    && guard.startup_deadline.is_some_and(|d| Instant::now() >= d)
                {
                    let child = guard.child.take();
                    let job = guard.job.take();
                    let readers = std::mem::take(&mut guard.log_readers);
                    guard.startup_deadline = None;
                    guard.generation = guard.generation.wrapping_add(1);
                    let observed_gen = guard.generation;
                    EarlyOutcome::StartupTimedOut {
                        child,
                        job,
                        readers,
                        observed_gen,
                    }
                } else {
                    EarlyOutcome::Probe {
                        endpoint: guard.endpoint.clone(),
                        observed_gen: guard.generation,
                    }
                }
            }
        };

        match outcome {
            EarlyOutcome::Return(info) => info,
            EarlyOutcome::Exited {
                code,
                readers,
                observed_gen,
            } => {
                // Flush stdout/stderr readers before reading logs for crash diagnosis.
                for h in readers {
                    let _ = h.join();
                }
                let mut guard = lock_or_recover(&self.inner);
                let logs: Vec<String> = lock_or_recover(&guard.logs).iter().cloned().collect();
                if !guard.stopping && guard.generation == observed_gen {
                    if code != 0 {
                        guard.status = ServerStatus::Error;
                        guard.message = format!(
                            "Process exited with code {code}: {}",
                            diagnose_failure(&logs)
                        );
                    } else {
                        guard.status = ServerStatus::Offline;
                        guard.message = "Server process exited cleanly".to_string();
                    }
                }
                ServerStatusInfo {
                    status: guard.status,
                    message: guard.message.clone(),
                    endpoint: guard.endpoint.clone(),
                    pid: guard.child.as_ref().map(Child::id),
                    recent_logs: logs,
                }
            }
            EarlyOutcome::StartupTimedOut {
                mut child,
                job,
                readers,
                observed_gen,
            } => {
                if let Some(ref mut c) = child {
                    let _ = c.kill();
                    let _ = c.wait();
                }
                drop(job);
                for h in readers {
                    let _ = h.join();
                }
                let mut guard = lock_or_recover(&self.inner);
                let logs: Vec<String> = lock_or_recover(&guard.logs).iter().cloned().collect();
                if !guard.stopping && guard.generation == observed_gen {
                    guard.status = ServerStatus::Error;
                    guard.message =
                        "Server startup timed out (exceeded startup deadline)".to_string();
                }
                ServerStatusInfo {
                    status: guard.status,
                    message: guard.message.clone(),
                    endpoint: guard.endpoint.clone(),
                    pid: guard.child.as_ref().map(Child::id),
                    recent_logs: logs,
                }
            }
            EarlyOutcome::Probe {
                endpoint,
                observed_gen,
            } => {
                let (probe_status, probe_msg) =
                    probe_server_health(&self.health_client, &endpoint).await;
                let mut guard = lock_or_recover(&self.inner);
                if guard.stopping || guard.generation != observed_gen {
                    return ServerStatusInfo {
                        status: guard.status,
                        message: guard.message.clone(),
                        endpoint: guard.endpoint.clone(),
                        pid: guard.child.as_ref().map(Child::id),
                        recent_logs: lock_or_recover(&guard.logs).iter().cloned().collect(),
                    };
                }
                let has_child = guard.child.is_some();
                match probe_status {
                    ServerStatus::Ready => {
                        if has_child {
                            guard.status = ServerStatus::Ready;
                            guard.message = probe_msg;
                            guard.startup_deadline = None;
                        }
                    }
                    ServerStatus::Starting => {
                        if has_child {
                            guard.status = ServerStatus::Starting;
                            guard.message = probe_msg;
                        }
                    }
                    ServerStatus::Offline => {
                        if has_child {
                            // Never revert an already-Ready server to Starting on transient probe timeout.
                            if guard.status != ServerStatus::Ready {
                                guard.status = ServerStatus::Starting;
                                guard.message = "Starting server process...".to_string();
                            }
                        } else if guard.status != ServerStatus::Error {
                            guard.status = ServerStatus::Offline;
                            guard.message = "Server is stopped".to_string();
                        }
                    }
                    ServerStatus::Error => {
                        if has_child {
                            let mut child = guard.child.take();
                            let job = guard.job.take();
                            let readers = std::mem::take(&mut guard.log_readers);
                            guard.generation = guard.generation.wrapping_add(1);
                            guard.status = ServerStatus::Error;
                            guard.message = probe_msg;
                            guard.startup_deadline = None;
                            drop(guard);

                            if let Some(ref mut c) = child {
                                let _ = c.kill();
                                let _ = c.wait();
                            }
                            drop(job);
                            for h in readers {
                                let _ = h.join();
                            }

                            let guard = lock_or_recover(&self.inner);
                            return ServerStatusInfo {
                                status: guard.status,
                                message: guard.message.clone(),
                                endpoint: guard.endpoint.clone(),
                                pid: guard.child.as_ref().map(Child::id),
                                recent_logs: lock_or_recover(&guard.logs).iter().cloned().collect(),
                            };
                        }
                    }
                }
                ServerStatusInfo {
                    status: guard.status,
                    message: guard.message.clone(),
                    endpoint: guard.endpoint.clone(),
                    pid: guard.child.as_ref().map(Child::id),
                    recent_logs: lock_or_recover(&guard.logs).iter().cloned().collect(),
                }
            }
        }
    }

    pub fn stop(&self) {
        // Serialize teardown so concurrent stop() calls cannot clear `stopping` early.
        let _stop_guard = lock_or_recover(&self.stop_lock);
        let (mut child_opt, job_opt, readers) = {
            let mut guard = lock_or_recover(&self.inner);
            guard.stopping = true;
            guard.generation = guard.generation.wrapping_add(1);
            guard.startup_deadline = None;
            guard.message = "Stopping server...".to_string();
            (
                guard.child.take(),
                guard.job.take(),
                std::mem::take(&mut guard.log_readers),
            )
        };

        if let Some(ref mut child) = child_opt {
            let _ = child.kill();
            let _ = child.wait();
        }
        drop(job_opt);
        for h in readers {
            let _ = h.join();
        }

        let mut guard = lock_or_recover(&self.inner);
        guard.stopping = false;
        guard.status = ServerStatus::Offline;
        guard.message = "Server stopped".to_string();
    }
}

impl Drop for ServerManager {
    fn drop(&mut self) {
        self.stop();
    }
}

fn spawn_log_reader<R: std::io::Read + Send + 'static>(
    reader: R,
    ring: Arc<Mutex<VecDeque<String>>>,
    file: Arc<Mutex<Option<std::fs::File>>>,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let mut buf = BufReader::new(reader);
        let mut raw_line = Vec::new();
        loop {
            raw_line.clear();
            match buf.read_until(b'\n', &mut raw_line) {
                Ok(0) => break,
                Ok(_) => {
                    while matches!(raw_line.last(), Some(b'\n' | b'\r')) {
                        raw_line.pop();
                    }
                    let line = String::from_utf8_lossy(&raw_line).into_owned();
                    let cleaned = if line.chars().count() > LOG_LINE_MAX_CHARS {
                        let prefix: String = line.chars().take(LOG_LINE_MAX_CHARS).collect();
                        format!("{prefix} ... [truncated]")
                    } else {
                        line
                    };
                    {
                        let mut f_guard = lock_or_recover(&file);
                        if let Some(ref mut f) = *f_guard
                            && let Err(err) = writeln!(f, "{cleaned}")
                        {
                            tracing::warn!("Failed to write to llama-server.log: {err}");
                            *f_guard = None;
                        }
                    }
                    {
                        let mut q = lock_or_recover(&ring);
                        if q.len() >= LOG_RING_CAPACITY {
                            q.pop_front();
                        }
                        q.push_back(cleaned);
                    }
                }
                Err(err) => {
                    tracing::warn!("Failed to read llama-server output stream: {err}");
                    break;
                }
            }
        }
    })
}

pub(crate) fn resolve_vlm_models_for_start(
    models_dir: Option<&std::path::Path>,
) -> Result<(PathBuf, PathBuf), ServerError> {
    get_local_vlm_model_paths(models_dir, false)
        .map_err(|e| ServerError::ModelCorrupt(e.to_string()))?
        .ok_or(ServerError::ModelMissing)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn diagnoses_common_llama_server_failures() {
        assert!(diagnose_failure(&["bind failed: 10048".into()]).contains("Port already in use"));
        assert!(diagnose_failure(&["Failed to initialize CUDA".into()]).contains("CUDA"));
        assert!(diagnose_failure(&["CUDA out of memory".into()]).contains("VRAM"));
        assert!(diagnose_failure(&["cudaMalloc failed".into()]).contains("VRAM"));
        assert!(diagnose_failure(&["vk::OutOfDeviceMemoryError".into()]).contains("VRAM"));
        assert!(diagnose_failure(&["failed to load mmproj file".into()]).contains("mmproj"));
        assert!(
            diagnose_failure(&["unknown model architecture: paddleocr".into()])
                .contains("architecture")
        );
        assert!(
            ServerError::ModelMissing
                .to_string()
                .contains("PaddleOCR-VL-1.8-GGUF")
        );
    }

    #[tokio::test]
    async fn probes_health_ready_and_loading_states() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let task = tokio::spawn(async move {
            // Request 1 -> 503 Loading model
            let (mut s1, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 512];
            let _ = s1.read(&mut buf).await;
            let body1 = r#"{"error":{"message":"Loading model"}}"#;
            let r1 = format!(
                "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body1.len(),
                body1
            );
            s1.write_all(r1.as_bytes()).await.unwrap();

            // Request 2 -> 200 ok
            let (mut s2, _) = listener.accept().await.unwrap();
            let _ = s2.read(&mut buf).await;
            let body2 = r#"{"status":"ok"}"#;
            let r2 = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body2.len(),
                body2
            );
            s2.write_all(r2.as_bytes()).await.unwrap();
        });

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let ep = format!("http://{addr}/v1");

        let (st1, msg1) = probe_server_health(&client, &ep).await;
        assert_eq!(st1, ServerStatus::Starting);
        assert!(msg1.contains("Loading model"));

        let (st2, _) = probe_server_health(&client, &ep).await;
        assert_eq!(st2, ServerStatus::Ready);
        task.await.unwrap();
    }

    #[tokio::test]
    async fn stop_during_inflight_health_probe_preserves_offline_status() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let (accepted_tx, accepted_rx) = tokio::sync::oneshot::channel::<()>();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();

        let srv = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 512];
            let _ = sock.read(&mut buf).await;
            let _ = accepted_tx.send(());
            let _ = release_rx.await;
            let resp = "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            sock.write_all(resp.as_bytes()).await.unwrap();
        });

        let mgr = Arc::new(ServerManager::new(format!("http://{addr}/v1")));
        let poll_task = tokio::spawn({
            let mgr = Arc::clone(&mgr);
            async move { mgr.poll_status().await }
        });

        accepted_rx.await.unwrap();
        mgr.stop();
        let _ = release_tx.send(());

        let poll_res = poll_task.await.unwrap();
        srv.await.unwrap();
        assert_eq!(poll_res.status, ServerStatus::Offline);
        assert_eq!(mgr.status_snapshot().status, ServerStatus::Offline);
    }

    #[test]
    fn resolve_vlm_models_maps_missing_and_corrupt_fast() {
        let dir = tempfile::tempdir().unwrap();
        let err_missing = resolve_vlm_models_for_start(Some(dir.path())).unwrap_err();
        assert!(matches!(err_missing, ServerError::ModelMissing));

        std::fs::write(
            dir.path().join(crate::constants::VLM_MODEL_FILENAME),
            b"bad",
        )
        .unwrap();
        std::fs::write(
            dir.path().join(crate::constants::VLM_MMPROJ_FILENAME),
            b"bad",
        )
        .unwrap();
        let err_corrupt = resolve_vlm_models_for_start(Some(dir.path())).unwrap_err();
        assert!(
            matches!(err_corrupt, ServerError::ModelCorrupt(ref m) if !m.is_empty()),
            "expected ModelCorrupt, got {err_corrupt:?}"
        );
        assert!(
            err_corrupt
                .to_string()
                .contains("Verify / Repair in Settings")
        );
    }

    #[test]
    fn server_manager_is_active_reflects_status_and_child_process() {
        let mgr = ServerManager::new("http://127.0.0.1:8080/v1".into());
        assert!(!mgr.is_active());

        {
            let mut guard = mgr.inner.lock().unwrap();
            guard.status = ServerStatus::Starting;
        }
        assert!(mgr.is_active());

        {
            let mut guard = mgr.inner.lock().unwrap();
            guard.status = ServerStatus::Ready;
        }
        assert!(mgr.is_active());

        {
            let mut guard = mgr.inner.lock().unwrap();
            guard.status = ServerStatus::Error;
        }
        assert!(!mgr.is_active());

        #[cfg(windows)]
        {
            let ping = std::path::Path::new(r"C:\Windows\System32\PING.EXE");
            if ping.is_file() {
                use std::os::windows::process::CommandExt;
                let mut cmd = Command::new(ping);
                cmd.args(["-n", "10", "127.0.0.1"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .creation_flags(crate::constants::CREATE_NO_WINDOW);
                let child = cmd.spawn().unwrap();
                {
                    let mut guard = mgr.inner.lock().unwrap();
                    guard.status = ServerStatus::Offline;
                    guard.child = Some(child);
                }
                assert!(mgr.is_active());
                mgr.stop();
                assert!(!mgr.is_active());
            }
        }
    }

    #[cfg(windows)]
    fn write_dummy_server_script(dir: &std::path::Path) -> (PathBuf, PathBuf, PathBuf) {
        let script = dir.join("fake-server.cmd");
        std::fs::write(&script, "@ping -n 15 127.0.0.1 >nul\r\n").unwrap();
        let model = dir.join("model.gguf");
        let mmproj = dir.join("mmproj.gguf");
        std::fs::write(&model, b"m").unwrap();
        std::fs::write(&mmproj, b"p").unwrap();
        (script, model, mmproj)
    }

    #[cfg(windows)]
    fn free_local_port() -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    }

    #[cfg(windows)]
    #[test]
    fn concurrent_start_with_paths_rejects_second_caller_with_already_running() {
        let dir = tempfile::tempdir().unwrap();
        let (exe, model, mmproj) = write_dummy_server_script(dir.path());
        let port = free_local_port();
        let settings = AppSettings {
            port,
            ..Default::default()
        };

        let mgr = Arc::new(ServerManager::new(settings.local_endpoint()));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        *mgr.before_install_hook.lock().unwrap() = Some(Box::new(move || {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
        }));

        let mgr_t1 = Arc::clone(&mgr);
        let settings_t1 = settings.clone();
        let (exe1, model1, mmproj1) = (exe.clone(), model.clone(), mmproj.clone());
        let t1 = std::thread::spawn(move || {
            mgr_t1.start_with_paths(&settings_t1, exe1, model1, mmproj1)
        });

        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("first start should reach pre-install hook");

        assert!(
            mgr.is_active(),
            "manager must report active while start_with_paths is in flight"
        );
        let second = mgr.start_with_paths(&settings, exe, model, mmproj);
        let _ = release_tx.send(());
        let first = t1.join().unwrap();
        mgr.stop();

        assert!(
            matches!(second, Err(ServerError::AlreadyRunning)),
            "expected AlreadyRunning for concurrent start, got {second:?}"
        );
        assert!(first.is_ok(), "first start should succeed: {first:?}");
    }

    #[cfg(windows)]
    #[test]
    fn stop_during_in_flight_start_does_not_resurrect_child() {
        let dir = tempfile::tempdir().unwrap();
        let (exe, model, mmproj) = write_dummy_server_script(dir.path());
        let port = free_local_port();
        let settings = AppSettings {
            port,
            ..Default::default()
        };

        let mgr = Arc::new(ServerManager::new(settings.local_endpoint()));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        *mgr.before_install_hook.lock().unwrap() = Some(Box::new(move || {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
        }));

        let mgr_t1 = Arc::clone(&mgr);
        let settings_t1 = settings.clone();
        let t1 =
            std::thread::spawn(move || mgr_t1.start_with_paths(&settings_t1, exe, model, mmproj));

        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("start should reach pre-install hook");

        mgr.stop();
        let _ = release_tx.send(());
        let start_res = t1.join().unwrap();

        let snap = mgr.status_snapshot();
        assert!(
            start_res.is_err(),
            "start invalidated by stop must fail instead of resurrecting child"
        );
        assert_eq!(snap.status, ServerStatus::Offline);
        assert_eq!(snap.pid, None);
        assert!(!mgr.is_active());
    }

    #[test]
    fn spawn_log_reader_writes_file_and_enforces_ring_capacity_with_truncation() {
        let total_lines = LOG_RING_CAPACITY + 5;
        let long_line = "x".repeat(LOG_LINE_MAX_CHARS + 20);
        let mut input = String::new();
        for i in 0..total_lines {
            if i == total_lines - 1 {
                input.push_str(&long_line);
                input.push('\n');
            } else {
                input.push_str(&format!("line-{i}\n"));
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("llama-server.log");
        let file_handle = std::fs::File::create(&log_path).unwrap();
        let ring = Arc::new(Mutex::new(VecDeque::with_capacity(LOG_RING_CAPACITY)));
        let file = Arc::new(Mutex::new(Some(file_handle)));

        spawn_log_reader(
            std::io::Cursor::new(input.into_bytes()),
            Arc::clone(&ring),
            Arc::clone(&file),
        );

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let done = ring
                .lock()
                .unwrap()
                .back()
                .is_some_and(|s| s.ends_with("... [truncated]"));
            if done {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for spawn_log_reader to finish"
            );
            std::thread::sleep(Duration::from_millis(10));
        }

        let ring_snapshot: Vec<String> = ring.lock().unwrap().iter().cloned().collect();
        assert_eq!(ring_snapshot.len(), LOG_RING_CAPACITY);
        assert_eq!(ring_snapshot.first().unwrap(), "line-5");
        assert!(ring_snapshot.last().unwrap().ends_with("... [truncated]"));

        // Drop file handle before reading on Windows.
        *file.lock().unwrap() = None;
        let file_contents = std::fs::read_to_string(&log_path).unwrap();
        let file_lines: Vec<&str> = file_contents.lines().collect();
        assert_eq!(file_lines.len(), total_lines);
        assert_eq!(file_lines.first().copied(), Some("line-0"));
        assert!(file_lines.last().unwrap().ends_with("... [truncated]"));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn poll_status_reports_crash_diagnostics_with_logs_on_nonzero_exit() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("crash-server.cmd");
        std::fs::write(&script, "@echo CUDA out of memory\r\n@exit /b 1\r\n").unwrap();
        let model = dir.path().join("model.gguf");
        let mmproj = dir.path().join("mmproj.gguf");
        std::fs::write(&model, b"m").unwrap();
        std::fs::write(&mmproj, b"p").unwrap();

        let port = free_local_port();
        let settings = AppSettings {
            port,
            ..Default::default()
        };
        let mgr = ServerManager::new(settings.local_endpoint());
        mgr.start_with_paths(&settings, script, model, mmproj)
            .unwrap();

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let info = loop {
            let status = mgr.poll_status().await;
            if status.status == ServerStatus::Error {
                break status;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for crash status, last: {status:?}"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        };

        assert_eq!(info.status, ServerStatus::Error);
        assert_eq!(info.pid, None);
        assert!(
            info.message.contains("Process exited with code 1"),
            "unexpected message: {}",
            info.message
        );
    }

    #[test]
    fn build_server_command_args_and_proxy_stripping_match_contract() {
        let model = Path::new(r"C:\models\PaddleOCR-VL-1.8-GGUF.gguf");
        let mmproj = Path::new(r"C:\models\PaddleOCR-VL-1.8-GGUF-mmproj.gguf");
        let args = build_server_command_args(model, mmproj, 8123);

        let flag_val = |flag: &str| {
            args.windows(2)
                .find(|w| w[0] == flag)
                .map(|w| w[1].as_str())
        };
        assert_eq!(flag_val("-c"), Some("16384"));
        assert_eq!(flag_val("--alias"), Some(VLM_MODEL_ALIAS));
        assert_eq!(flag_val("--port"), Some("8123"));
        assert_eq!(flag_val("--host"), Some("127.0.0.1"));
        assert_eq!(flag_val("-ngl"), Some("99"));
        assert_eq!(flag_val("--parallel"), Some("1"));

        let cmd = configure_server_command(
            Path::new(r"C:\rt\llama-server.exe"),
            model,
            mmproj,
            8123,
            Path::new(r"C:\rt"),
        );
        let envs: Vec<(String, Option<String>)> = cmd
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|val| val.to_string_lossy().into_owned()),
                )
            })
            .collect();
        for stripped in [
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
        ] {
            assert!(
                envs.iter()
                    .any(|(k, v)| k.eq_ignore_ascii_case(stripped) && v.is_none()),
                "expected {stripped} to be stripped from child env"
            );
        }
        assert!(
            envs.iter()
                .any(|(k, v)| k.eq_ignore_ascii_case("NO_PROXY") && v.as_deref() == Some("*"))
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn poll_status_transitions_hung_starting_to_error_on_deadline_and_kills_child() {
        let dir = tempfile::tempdir().unwrap();
        let (exe, model, mmproj) = write_dummy_server_script(dir.path());
        let port = free_local_port();
        let settings = AppSettings {
            port,
            ..Default::default()
        };
        let mgr = ServerManager::new(settings.local_endpoint());
        {
            let mut guard = lock_or_recover(&mgr.inner);
            guard.startup_timeout = Duration::from_millis(50);
        }

        mgr.start_with_paths(&settings, exe, model, mmproj).unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;

        let info = mgr.poll_status().await;
        assert_eq!(info.status, ServerStatus::Error);
        assert_eq!(info.pid, None);
        assert!(info.message.contains("startup deadline"));
        assert!(!mgr.is_active());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn poll_status_never_reverts_ready_to_starting_on_probe_offline() {
        let dir = tempfile::tempdir().unwrap();
        let (exe, model, mmproj) = write_dummy_server_script(dir.path());
        let port = free_local_port();
        let settings = AppSettings {
            port,
            ..Default::default()
        };
        let mgr = ServerManager::new(settings.local_endpoint());
        mgr.start_with_paths(&settings, exe, model, mmproj).unwrap();
        {
            let mut guard = lock_or_recover(&mgr.inner);
            guard.status = ServerStatus::Ready;
            guard.startup_deadline = None;
        }

        // Port has no listener so probe_server_health returns Offline; Ready must be preserved.
        let info = mgr.poll_status().await;
        mgr.stop();
        assert_eq!(info.status, ServerStatus::Ready);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn poll_status_terminates_child_on_health_probe_error() {
        let dir = tempfile::tempdir().unwrap();
        let (exe, model, mmproj) = write_dummy_server_script(dir.path());
        let port = free_local_port();
        let settings = AppSettings {
            port,
            ..Default::default()
        };
        let mgr = ServerManager::new(settings.local_endpoint());
        mgr.start_with_paths(&settings, exe, model, mmproj).unwrap();
        assert!(mgr.is_active());

        let listener = TcpListener::bind(("127.0.0.1", port)).await.expect("bind");
        let srv = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 512];
            let _ = sock.read(&mut buf).await;
            let resp = "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            sock.write_all(resp.as_bytes()).await.unwrap();
        });

        let info = mgr.poll_status().await;
        srv.await.unwrap();

        assert_eq!(info.status, ServerStatus::Error);
        assert_eq!(info.pid, None);
        assert!(
            !mgr.is_active(),
            "child must be terminated and reaped on probe Error"
        );
    }

    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stop_during_exited_log_join_preserves_offline_status() {
        use std::os::windows::process::CommandExt;

        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "exit", "/b", "1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(crate::constants::CREATE_NO_WINDOW);
        let mut child = cmd.spawn().unwrap();
        // Wait for stdout EOF so the child has exited before poll_status inspects it.
        if let Some(mut stdout) = child.stdout.take() {
            let mut sink = Vec::new();
            let _ = std::io::Read::read_to_end(&mut stdout, &mut sink);
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while child.try_wait().unwrap().is_none() {
            assert!(std::time::Instant::now() < deadline, "child did not exit");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(child.try_wait().unwrap().is_some());

        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let blocker = std::thread::spawn(move || {
            let _ = release_rx.recv_timeout(Duration::from_secs(5));
        });

        let mgr = Arc::new(ServerManager::new("http://127.0.0.1:8080/v1".into()));
        {
            let mut guard = lock_or_recover(&mgr.inner);
            guard.child = Some(child);
            guard.log_readers.push(blocker);
            guard.status = ServerStatus::Starting;
        }

        let poll_task = tokio::spawn({
            let mgr = Arc::clone(&mgr);
            async move { mgr.poll_status().await }
        });

        let wait_deadline = std::time::Instant::now() + Duration::from_secs(5);
        while lock_or_recover(&mgr.inner).child.is_some() {
            assert!(
                std::time::Instant::now() < wait_deadline,
                "poll_status did not enter EarlyOutcome::Exited"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        mgr.stop();
        let _ = release_tx.send(());

        let poll_res = poll_task.await.unwrap();
        assert_eq!(poll_res.status, ServerStatus::Offline);
        assert_eq!(mgr.status_snapshot().status, ServerStatus::Offline);
    }

    #[test]
    fn spawn_log_reader_survives_invalid_utf8_bytes() {
        let input: Vec<u8> = b"before\n\xff\xfe invalid\r\nafter\n".to_vec();
        let ring = Arc::new(Mutex::new(VecDeque::with_capacity(LOG_RING_CAPACITY)));
        let file = Arc::new(Mutex::new(None));

        let handle = spawn_log_reader(std::io::Cursor::new(input), Arc::clone(&ring), file);
        handle.join().unwrap();

        let lines: Vec<String> = ring.lock().unwrap().iter().cloned().collect();
        assert_eq!(lines.len(), 3, "expected all 3 lines, got {lines:?}");
        assert_eq!(lines[0], "before");
        assert!(lines[1].contains('\u{FFFD}') && lines[1].contains("invalid"));
        assert_eq!(lines[2], "after");
    }

    #[test]
    fn stop_keeps_active_non_offline_and_blocks_start_until_teardown_finishes() {
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let blocker = std::thread::spawn(move || {
            let _ = release_rx.recv_timeout(Duration::from_secs(5));
        });

        let mgr = Arc::new(ServerManager::new("http://127.0.0.1:8080/v1".into()));
        {
            let mut guard = lock_or_recover(&mgr.inner);
            guard.status = ServerStatus::Ready;
            guard.log_readers.push(blocker);
        }

        let mgr_stop = Arc::clone(&mgr);
        let stop_thread = std::thread::spawn(move || mgr_stop.stop());

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !lock_or_recover(&mgr.inner).stopping {
            assert!(
                std::time::Instant::now() < deadline,
                "stop() did not enter teardown phase"
            );
            std::thread::sleep(Duration::from_millis(5));
        }

        let active_mid_stop = mgr.is_active();
        let status_mid_stop = mgr.status_snapshot().status;
        let settings = AppSettings::default();
        let start_mid_stop = mgr.start_with_paths(
            &settings,
            PathBuf::from("nonexistent-llama-server.exe"),
            PathBuf::from("model.gguf"),
            PathBuf::from("mmproj.gguf"),
        );

        let _ = release_tx.send(());
        stop_thread.join().unwrap();

        assert!(
            active_mid_stop,
            "server must remain active while stop() teardown is in flight"
        );
        assert_ne!(
            status_mid_stop,
            ServerStatus::Offline,
            "server status must not transition to Offline before teardown finishes"
        );
        assert!(
            matches!(start_mid_stop, Err(ServerError::AlreadyRunning)),
            "start_with_paths must reject with AlreadyRunning during stop() teardown, got {start_mid_stop:?}"
        );
        assert!(!mgr.is_active());
        assert_eq!(mgr.status_snapshot().status, ServerStatus::Offline);
    }

    #[test]
    fn concurrent_stop_waits_for_teardown_instead_of_clearing_stopping_early() {
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let blocker = std::thread::spawn(move || {
            let _ = release_rx.recv_timeout(Duration::from_secs(5));
        });

        let mgr = Arc::new(ServerManager::new("http://127.0.0.1:8080/v1".into()));
        {
            let mut guard = lock_or_recover(&mgr.inner);
            guard.status = ServerStatus::Ready;
            guard.log_readers.push(blocker);
        }

        let mgr_t1 = Arc::clone(&mgr);
        let t1 = std::thread::spawn(move || mgr_t1.stop());

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !lock_or_recover(&mgr.inner).stopping {
            assert!(
                std::time::Instant::now() < deadline,
                "first stop() did not enter teardown phase"
            );
            std::thread::sleep(Duration::from_millis(5));
        }

        let (t2_done_tx, t2_done_rx) = std::sync::mpsc::channel::<()>();
        let mgr_t2 = Arc::clone(&mgr);
        let t2 = std::thread::spawn(move || {
            mgr_t2.stop();
            let _ = t2_done_tx.send(());
        });

        let t2_finished_early = t2_done_rx.recv_timeout(Duration::from_millis(80)).is_ok();
        let still_stopping = lock_or_recover(&mgr.inner).stopping;
        let still_active = mgr.is_active();

        let _ = release_tx.send(());
        t1.join().unwrap();
        t2.join().unwrap();

        assert!(
            !t2_finished_early,
            "concurrent stop() must wait for first teardown instead of returning early"
        );
        assert!(
            still_stopping,
            "concurrent stop() must not clear stopping flag before first teardown finishes"
        );
        assert!(still_active);
        assert!(!mgr.is_active());
        assert_eq!(mgr.status_snapshot().status, ServerStatus::Offline);
    }
}
