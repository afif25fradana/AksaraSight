use std::ffi::OsStr;
use std::path::{Path, PathBuf};

pub const APP_DIR_NAME: &str = "AksaraSight";

#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub const SUPPORTED_EXTENSIONS: &[&str] =
    &["png", "jpg", "jpeg", "tiff", "tif", "bmp", "webp", "pdf"];

/// Maximum pixel threshold for rasterization safety (matches Pillow's MAX_IMAGE_PIXELS).
pub const MAX_RASTER_PIXELS: u64 = 89_478_485;
pub const DEFAULT_JPEG_QUALITY: u8 = 95;
pub const DEFAULT_MAX_IMAGE_DIMENSION: u32 = 2048;
pub const DEFAULT_MAX_TOKENS: u32 = 4096;
pub const DEFAULT_TIMEOUT_SECS: f64 = 60.0;
pub const DEFAULT_MAX_RETRIES: u32 = 2;
pub const DEFAULT_PORT: u16 = 8080;

// Pinned llama.cpp runtime build
pub const PINNED_LLAMA_BUILD: &str = "b13368";
pub const LLAMA_GITHUB_REPO: &str = "ggml-org/llama.cpp";

pub fn llama_github_release_download_url(tag: &str, asset_name: &str) -> String {
    format!("https://github.com/{LLAMA_GITHUB_REPO}/releases/download/{tag}/{asset_name}")
}

pub const PINNED_RUNTIME_HASHES: &[(&str, &str)] = &[
    (
        "cudart-llama-bin-win-cuda-12.4-x64.zip",
        "8c79a9b226de4b3cacfd1f83d24f962d0773be79f1e7b75c6af4ded7e32ae1d6",
    ),
    (
        "llama-b13368-bin-win-cuda-12.4-x64.zip",
        "3295675782a69300436556f588fc56c3bd09200c6c9a259aca1114c0bcd56654",
    ),
    (
        "llama-b13368-bin-win-vulkan-x64.zip",
        "77549767d85ad0fa04d8c5823394baad7b24ee032e2f444b065c65d51e125a07",
    ),
    (
        "llama-b13368-bin-win-cpu-x64.zip",
        "6ddc1b22f4d41c191097cb1474e6ccc64d76f006c2b178cb04c61e64cddc103f",
    ),
];

pub const PINNED_RUNTIME_SIZES: &[(&str, u64)] = &[
    ("cudart-llama-bin-win-cuda-12.4-x64.zip", 391_443_627),
    ("llama-b13368-bin-win-cuda-12.4-x64.zip", 389_543_210),
    ("llama-b13368-bin-win-vulkan-x64.zip", 30_696_248),
    ("llama-b13368-bin-win-cpu-x64.zip", 27_446_602),
];
pub const RUNTIME_MIN_DISK_BYTES: u64 = 500_000_000;

// Pinned VLM model weights (PaddleOCR-VL-1.8-GGUF)
pub const VLM_DISPLAY_NAME: &str = "PaddleOCR-VL-1.8-GGUF";
pub const VLM_MODEL_ALIAS: &str = "paddleocr-vl";
pub const PINNED_VLM_REPO: &str = "PaddlePaddle/PaddleOCR-VL-1.8-GGUF";
pub const PINNED_VLM_REVISION: &str = "160d75aebaf1c56c6bd3b8b195e14d2a2b9b52a2";
pub const VLM_MODEL_FILENAME: &str = "PaddleOCR-VL-1.8-GGUF.gguf";
pub const VLM_MODEL_SHA256: &str =
    "01583c92c074f87c87b6b79f40097848fdc79c752eb312dd77dfed4af61414ac";
pub const VLM_MODEL_SIZE_BYTES: u64 = 935_768_736;

pub const VLM_MMPROJ_FILENAME: &str = "PaddleOCR-VL-1.8-GGUF-mmproj.gguf";
pub const VLM_MMPROJ_SHA256: &str =
    "7562bdda11508e21e988791409a01b2e65a7e7dd97d8ecd5baec475ec76ab567";
pub const VLM_MMPROJ_SIZE_BYTES: u64 = 881_770_560;
pub const REQUIRED_EXTRA_DISK_BYTES: u64 = 500_000_000;

// Pinned Layout ONNX model (PP-DocLayoutV4)
pub const LAYOUT_DISPLAY_NAME: &str = "PP-DocLayoutV4 ONNX";
pub const PINNED_LAYOUT_REPO: &str = "PaddlePaddle/PP-DocLayoutV4_onnx";
pub const PINNED_LAYOUT_REVISION: &str = "beb3488e0d7f3a3610d5dc9c2277de8fbdf40d1c";
pub const LAYOUT_MODEL_FILENAME: &str = "inference.onnx";
pub const LAYOUT_MODEL_SIZE_BYTES: u64 = 136_832_715;
pub const LAYOUT_MODEL_SHA256: &str =
    "47e158c877ba082674a00463e01a52aa84917f3ba5a2c77731688c85eb4b6e75";

pub fn is_supported_extension(ext_without_dot: &str) -> bool {
    let lower = ext_without_dot.trim_start_matches('.').to_ascii_lowercase();
    SUPPORTED_EXTENSIONS.contains(&lower.as_str())
}

pub fn is_supported_dpi(dpi: u16) -> bool {
    matches!(dpi, 100 | 150 | 200)
}

pub fn huggingface_resolve_url(repo: &str, revision: &str, filename: &str) -> String {
    format!("https://huggingface.co/{repo}/resolve/{revision}/{filename}")
}

fn resolve_app_dir(env_val: Option<&OsStr>, fallback_base: Option<&Path>) -> PathBuf {
    if let Some(base) = env_val
        && !base.is_empty()
    {
        let path = PathBuf::from(base);
        if path.is_absolute() {
            return path.join(APP_DIR_NAME);
        }
    }
    if let Some(base) = fallback_base
        && base.is_absolute()
    {
        return base.join(APP_DIR_NAME);
    }
    std::env::temp_dir().join(APP_DIR_NAME)
}

/// Returns `%APPDATA%\AksaraSight`.
pub fn app_config_dir() -> PathBuf {
    let env_val = std::env::var_os("APPDATA");
    let fallback = directories::BaseDirs::new().map(|d| d.config_dir().to_path_buf());
    resolve_app_dir(env_val.as_deref(), fallback.as_deref())
}

/// Returns `%LOCALAPPDATA%\AksaraSight`.
pub fn app_data_dir() -> PathBuf {
    let env_val = std::env::var_os("LOCALAPPDATA");
    let fallback = directories::BaseDirs::new().map(|d| d.data_local_dir().to_path_buf());
    resolve_app_dir(env_val.as_deref(), fallback.as_deref())
}

pub fn settings_file_path() -> PathBuf {
    app_config_dir().join("settings.json")
}

pub fn runtimes_base_dir() -> PathBuf {
    app_data_dir().join("runtimes").join("llama-cpp")
}

pub fn vlm_models_dir() -> PathBuf {
    app_data_dir().join("models").join("paddleocr-vl-1.8")
}

pub fn layout_models_dir() -> PathBuf {
    app_data_dir().join("models").join("pp-doclayout-v4")
}

pub fn logs_dir() -> PathBuf {
    app_data_dir().join("logs")
}

/// Resolves an adjacent native DLL (e.g. `onnxruntime.dll` or `pdfium.dll`),
/// checking next to the running executable first, then `src-tauri/resources/` for dev/tests.
pub fn resolve_bundled_dll(filename: &str) -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let candidate = dir.join(filename);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    #[cfg(any(debug_assertions, test))]
    {
        let dev_candidate = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("resources")
            .join(filename);
        if dev_candidate.is_file() {
            return Some(dev_candidate);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_lower_hex_len(s: &str, expected_len: usize) -> bool {
        s.len() == expected_len && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    }

    #[test]
    fn pinned_llama_and_vlm_constants_match_v22_release_contract() {
        use crate::runtime::downloader::resolve_asset_names;
        use crate::settings::BackendKind;

        assert_eq!(PINNED_LLAMA_BUILD, "b13368");
        let download_url = llama_github_release_download_url(
            PINNED_LLAMA_BUILD,
            "llama-b13368-bin-win-cpu-x64.zip",
        );
        assert_eq!(
            download_url,
            format!(
                "https://github.com/ggml-org/llama.cpp/releases/download/{PINNED_LLAMA_BUILD}/llama-b13368-bin-win-cpu-x64.zip"
            )
        );

        assert_eq!(PINNED_RUNTIME_HASHES.len(), 4);
        assert_eq!(PINNED_RUNTIME_SIZES.len(), 4);
        for backend in [BackendKind::Cuda, BackendKind::Vulkan, BackendKind::Cpu] {
            for asset in resolve_asset_names(backend, PINNED_LLAMA_BUILD) {
                let hash = PINNED_RUNTIME_HASHES
                    .iter()
                    .find(|(name, _)| *name == asset)
                    .map(|(_, h)| *h)
                    .unwrap_or_else(|| panic!("missing pinned hash for {asset}"));
                assert!(is_lower_hex_len(hash, 64), "invalid sha256 for {asset}");

                let size = PINNED_RUNTIME_SIZES
                    .iter()
                    .find(|(name, _)| *name == asset)
                    .map(|(_, s)| *s)
                    .unwrap_or_else(|| panic!("missing pinned size for {asset}"));
                assert!(size > 0, "pinned size must be > 0 for {asset}");
            }
        }

        assert_eq!(PINNED_VLM_REPO, "PaddlePaddle/PaddleOCR-VL-1.8-GGUF");
        assert!(is_lower_hex_len(PINNED_VLM_REVISION, 40));
        assert_eq!(
            PINNED_VLM_REVISION,
            "160d75aebaf1c56c6bd3b8b195e14d2a2b9b52a2"
        );
        assert!(is_lower_hex_len(VLM_MODEL_SHA256, 64));
        assert!(is_lower_hex_len(VLM_MMPROJ_SHA256, 64));
        assert!(vlm_models_dir().ends_with(Path::new("models").join("paddleocr-vl-1.8")));

        assert_eq!(LAYOUT_DISPLAY_NAME, "PP-DocLayoutV4 ONNX");
        assert_eq!(PINNED_LAYOUT_REPO, "PaddlePaddle/PP-DocLayoutV4_onnx");
        assert_eq!(
            PINNED_LAYOUT_REVISION,
            "beb3488e0d7f3a3610d5dc9c2277de8fbdf40d1c"
        );
        assert_eq!(LAYOUT_MODEL_FILENAME, "inference.onnx");
        assert_eq!(LAYOUT_MODEL_SIZE_BYTES, 136_832_715);
        assert_eq!(
            LAYOUT_MODEL_SHA256,
            "47e158c877ba082674a00463e01a52aa84917f3ba5a2c77731688c85eb4b6e75"
        );
        assert!(layout_models_dir().ends_with(Path::new("models").join("pp-doclayout-v4")));
    }

    #[test]
    fn resolve_app_dir_rejects_empty_and_relative_env_paths() {
        let fallback = std::env::temp_dir().join("fallback_base");
        let empty = resolve_app_dir(Some(OsStr::new("")), Some(&fallback));
        assert_eq!(empty, fallback.join(APP_DIR_NAME));
        assert!(empty.is_absolute());

        let relative = resolve_app_dir(Some(OsStr::new("relative/appdata")), Some(&fallback));
        assert_eq!(relative, fallback.join(APP_DIR_NAME));
        assert!(relative.is_absolute());

        let both_relative =
            resolve_app_dir(Some(OsStr::new("rel_env")), Some(Path::new("rel_fallback")));
        assert!(both_relative.is_absolute());
        assert!(both_relative.ends_with(APP_DIR_NAME));
    }
}
