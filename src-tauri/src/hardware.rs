use serde::Serialize;
use std::path::PathBuf;
use std::process::Command;

use crate::settings::BackendKind;

pub const MIN_CUDA_DRIVER_VERSION: (u32, u32) = (550, 54);

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct HardwareHint {
    pub gpu_name: Option<String>,
    pub vram_mb: Option<u32>,
    pub driver_version: Option<String>,
    pub cuda_supported: bool,
    pub recommended_backend: BackendKind,
}

pub fn parse_driver_version(raw: &str) -> Option<(u32, u32)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut parts = trimmed.split('.');
    let major: u32 = parts.next()?.parse().ok()?;
    let minor: u32 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    Some((major, minor))
}

pub fn parse_nvidia_smi_csv(stdout: &str) -> Option<(String, u32, String)> {
    let mut best: Option<(String, u32, String)> = None;
    let mut max_vram: i64 = -1;

    for line in stdout.lines() {
        let parts: Vec<&str> = line.split(',').map(str::trim).collect();
        if parts.len() < 3 {
            continue;
        }
        let name = parts[0].to_string();
        let vram = parts[1].parse::<f64>().map(|v| v.max(0.0) as u32).unwrap_or(0);
        let driver = parts[2].to_string();
        if i64::from(vram) > max_vram {
            max_vram = i64::from(vram);
            best = Some((name, vram, driver));
        }
    }
    best
}

fn find_nvidia_smi() -> Option<PathBuf> {
    let sys_root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let prog_files = std::env::var_os("ProgramFiles")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));

    let candidates = [
        sys_root.join("System32").join("nvidia-smi.exe"),
        prog_files
            .join("NVIDIA Corporation")
            .join("NVSMI")
            .join("nvidia-smi.exe"),
    ];
    candidates.into_iter().find(|p| p.is_file())
}

/// Lightweight default hardware check using `nvidia-smi.exe` only.
pub fn detect_hardware_default() -> HardwareHint {
    let Some(nvsmi) = find_nvidia_smi() else {
        return HardwareHint {
            gpu_name: None,
            vram_mb: None,
            driver_version: None,
            cuda_supported: false,
            recommended_backend: BackendKind::Cpu,
        };
    };

    let mut cmd = Command::new(nvsmi);
    cmd.args([
        "--query-gpu=name,memory.total,driver_version",
        "--format=csv,noheader,nounits",
    ]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let Ok(out) = cmd.output() else {
        return HardwareHint {
            gpu_name: None,
            vram_mb: None,
            driver_version: None,
            cuda_supported: false,
            recommended_backend: BackendKind::Cpu,
        };
    };
    if !out.status.success() {
        return HardwareHint {
            gpu_name: None,
            vram_mb: None,
            driver_version: None,
            cuda_supported: false,
            recommended_backend: BackendKind::Cpu,
        };
    }

    let stdout = String::from_utf8_lossy(&out.stdout);
    match parse_nvidia_smi_csv(&stdout) {
        Some((name, vram_mb, driver)) => {
            let cuda_ok = parse_driver_version(&driver)
                .map(|v| v >= MIN_CUDA_DRIVER_VERSION)
                .unwrap_or(false);
            HardwareHint {
                gpu_name: Some(name),
                vram_mb: Some(vram_mb),
                driver_version: Some(driver),
                cuda_supported: cuda_ok,
                recommended_backend: if cuda_ok {
                    BackendKind::Cuda
                } else {
                    BackendKind::Cpu
                },
            }
        }
        None => HardwareHint {
            gpu_name: None,
            vram_mb: None,
            driver_version: None,
            cuda_supported: false,
            recommended_backend: BackendKind::Cpu,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_driver_versions_and_enforces_cuda_floor() {
        assert_eq!(parse_driver_version("550.54"), Some((550, 54)));
        assert_eq!(parse_driver_version("560.94"), Some((560, 94)));
        assert_eq!(parse_driver_version(""), None);
        assert!(parse_driver_version("550.54").unwrap() >= MIN_CUDA_DRIVER_VERSION);
        assert!(parse_driver_version("550.53").unwrap() < MIN_CUDA_DRIVER_VERSION);
    }

    #[test]
    fn picks_highest_vram_gpu_from_csv() {
        let csv = "NVIDIA GeForce GTX 1650, 4096, 546.17\nNVIDIA GeForce RTX 4070, 12288, 560.94\n";
        let parsed = parse_nvidia_smi_csv(csv).expect("parsed");
        assert_eq!(parsed.0, "NVIDIA GeForce RTX 4070");
        assert_eq!(parsed.1, 12288);
        assert_eq!(parsed.2, "560.94");
    }
}
