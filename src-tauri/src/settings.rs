use serde::{Deserialize, Serialize};
use std::path::Path;
use thiserror::Error;

use crate::constants::{
    DEFAULT_MAX_IMAGE_DIMENSION, DEFAULT_MAX_RETRIES, DEFAULT_MAX_TOKENS, DEFAULT_PORT,
    DEFAULT_TIMEOUT_SECS,
};

#[derive(Debug, Error)]
pub enum SettingsError {
    #[error("Invalid DPI {0}; supported values are 100, 150, 200")]
    InvalidDpi(u16),
    #[error("Invalid server port {0}; must be between 1 and 65535")]
    InvalidPort(u16),
    #[error("Invalid max_tokens {0}; must be between 64 and 32768")]
    InvalidMaxTokens(u32),
    #[error("Invalid max_image_dimension {0}; must be between 512 and 8192")]
    InvalidMaxImageDimension(u32),
    #[error("Invalid timeout_secs {0}; must be finite and between 1 and 600")]
    InvalidTimeoutSecs(f64),
    #[error("Invalid max_retries {0}; must be between 0 and 10")]
    InvalidMaxRetries(u32),
    #[error("Settings I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Settings JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum BackendKind {
    Cuda,
    Vulkan,
    #[default]
    Cpu,
}

impl BackendKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cuda => "cuda",
            Self::Vulkan => "vulkan",
            Self::Cpu => "cpu",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PromptMode {
    #[default]
    Text,
    Table,
    Formula,
}

impl PromptMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Table => "table",
            Self::Formula => "formula",
        }
    }

    pub fn preset_prompt(self) -> &'static str {
        match self {
            Self::Text => "OCR:",
            Self::Table => "Table Recognition:",
            Self::Formula => "Formula Recognition:",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub backend: BackendKind,
    pub dpi: u16,
    pub prompt_mode: PromptMode,
    pub two_stage_layout: bool,
    pub port: u16,
    pub max_tokens: u32,
    pub max_image_dimension: u32,
    pub timeout_secs: f64,
    pub max_retries: u32,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            backend: BackendKind::Cpu,
            dpi: 100,
            prompt_mode: PromptMode::Text,
            two_stage_layout: true,
            port: DEFAULT_PORT,
            max_tokens: DEFAULT_MAX_TOKENS,
            max_image_dimension: DEFAULT_MAX_IMAGE_DIMENSION,
            timeout_secs: DEFAULT_TIMEOUT_SECS,
            max_retries: DEFAULT_MAX_RETRIES,
        }
    }
}

impl AppSettings {
    pub fn validate(&self) -> Result<(), SettingsError> {
        if !matches!(self.dpi, 100 | 150 | 200) {
            return Err(SettingsError::InvalidDpi(self.dpi));
        }
        if self.port == 0 {
            return Err(SettingsError::InvalidPort(self.port));
        }
        if !(64..=32768).contains(&self.max_tokens) {
            return Err(SettingsError::InvalidMaxTokens(self.max_tokens));
        }
        if !(512..=8192).contains(&self.max_image_dimension) {
            return Err(SettingsError::InvalidMaxImageDimension(
                self.max_image_dimension,
            ));
        }
        if !self.timeout_secs.is_finite() || !(1.0..=600.0).contains(&self.timeout_secs) {
            return Err(SettingsError::InvalidTimeoutSecs(self.timeout_secs));
        }
        if self.max_retries > 10 {
            return Err(SettingsError::InvalidMaxRetries(self.max_retries));
        }
        Ok(())
    }

    pub fn local_endpoint(&self) -> String {
        format!("http://127.0.0.1:{}/v1", self.port)
    }

    pub fn load_from_path(path: &Path) -> Result<Self, SettingsError> {
        if !path.is_file() {
            return Ok(Self::default());
        }
        let raw = std::fs::read_to_string(path)?;
        let parsed: Self = serde_json::from_str(&raw)?;
        parsed.validate()?;
        Ok(parsed)
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), SettingsError> {
        self.validate()?;
        let json = serde_json::to_string_pretty(self)?;
        crate::ocr::formatter::write_bytes_atomic(path, json.as_bytes())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn defaults_are_valid_and_loopback() {
        let s = AppSettings::default();
        assert!(s.validate().is_ok());
        assert_eq!(s.dpi, 100);
        assert_eq!(s.prompt_mode, PromptMode::Text);
        assert!(s.two_stage_layout);
        assert_eq!(s.local_endpoint(), "http://127.0.0.1:8080/v1");
    }

    #[test]
    fn rejects_invalid_dpi_and_port() {
        let bad_dpi = AppSettings {
            dpi: 72,
            ..Default::default()
        };
        assert!(matches!(bad_dpi.validate(), Err(SettingsError::InvalidDpi(72))));

        let bad_port = AppSettings {
            port: 0,
            ..Default::default()
        };
        assert!(matches!(bad_port.validate(), Err(SettingsError::InvalidPort(0))));
    }

    #[test]
    fn rejects_out_of_bounds_numeric_settings() {
        for max_tokens in [0, 63, 32769, 50000] {
            let s = AppSettings {
                max_tokens,
                ..Default::default()
            };
            assert!(s.validate().is_err(), "max_tokens={max_tokens} should fail");
        }
        for max_image_dimension in [256, 511, 8193, 16384] {
            let s = AppSettings {
                max_image_dimension,
                ..Default::default()
            };
            assert!(
                s.validate().is_err(),
                "max_image_dimension={max_image_dimension} should fail"
            );
        }
        for timeout_secs in [-1.0, 0.0, 0.5, f64::NAN, f64::INFINITY, 600.5, 900.0] {
            let s = AppSettings {
                timeout_secs,
                ..Default::default()
            };
            assert!(
                s.validate().is_err(),
                "timeout_secs={timeout_secs} should fail"
            );
        }
        let bad_retries = AppSettings {
            max_retries: 11,
            ..Default::default()
        };
        assert!(bad_retries.validate().is_err());

        let valid_bounds = AppSettings {
            max_tokens: 64,
            max_image_dimension: 8192,
            timeout_secs: 600.0,
            max_retries: 10,
            ..Default::default()
        };
        assert!(valid_bounds.validate().is_ok());
    }

    #[test]
    fn atomic_roundtrip_persists_cleanly() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("settings.json");

        // Missing file returns default
        let initial = AppSettings::load_from_path(&path).expect("load default");
        assert_eq!(initial, AppSettings::default());

        let updated = AppSettings {
            backend: BackendKind::Cuda,
            dpi: 150,
            prompt_mode: PromptMode::Table,
            two_stage_layout: false,
            port: 8090,
            ..Default::default()
        };
        updated.save_atomic(&path).expect("save atomic");
        assert!(!path.with_extension("json.tmp").exists());

        let reloaded = AppSettings::load_from_path(&path).expect("reload");
        assert_eq!(reloaded, updated);
    }

    #[test]
    fn concurrent_save_atomic_never_corrupts_or_races_on_tmp() {
        let dir = tempdir().expect("tempdir");
        let path = std::sync::Arc::new(dir.path().join("settings.json"));
        let mut handles = Vec::new();
        for tid in 0..8u16 {
            let p = std::sync::Arc::clone(&path);
            handles.push(std::thread::spawn(move || {
                for iter in 0..25u16 {
                    let s = AppSettings {
                        port: 8000 + tid * 100 + iter,
                        ..Default::default()
                    };
                    s.save_atomic(&p).expect("concurrent save_atomic failed");
                }
            }));
        }
        for h in handles {
            h.join().expect("writer thread panicked");
        }
        let final_settings = AppSettings::load_from_path(&path).expect("load after concurrent writes");
        assert!(final_settings.port >= 8000);
        let leftover_tmps: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftover_tmps.is_empty(), "leftover tmp files: {leftover_tmps:?}");
    }
}
