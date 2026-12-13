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
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)?;
        let tmp_path = path.with_extension("json.tmp");
        std::fs::write(&tmp_path, json.as_bytes())?;
        if let Err(err) = std::fs::rename(&tmp_path, path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err.into());
        }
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
}
