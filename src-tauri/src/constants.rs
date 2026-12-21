use std::path::PathBuf;

pub const APP_DIR_NAME: &str = "AksaraSight";

#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub const SUPPORTED_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "tiff", "tif", "bmp", "webp", "pdf",
];

/// Maximum pixel threshold for rasterization safety (matches Pillow's MAX_IMAGE_PIXELS).
pub const MAX_RASTER_PIXELS: u64 = 89_478_485;
pub const DEFAULT_JPEG_QUALITY: u8 = 95;
pub const DEFAULT_MAX_IMAGE_DIMENSION: u32 = 2048;
pub const DEFAULT_MAX_TOKENS: u32 = 4096;
pub const DEFAULT_TIMEOUT_SECS: f64 = 60.0;
pub const DEFAULT_MAX_RETRIES: u32 = 2;
pub const DEFAULT_PORT: u16 = 8080;

// Pinned llama.cpp runtime build
pub const PINNED_LLAMA_BUILD: &str = "b11361";
pub const LLAMA_GITHUB_API_TAG_URL: &str =
    "https://api.github.com/repos/ggerganov/llama.cpp/releases/tags/b11361";

pub const PINNED_RUNTIME_HASHES: &[(&str, &str)] = &[
    (
        "cudart-llama-bin-win-cuda-12.4-x64.zip",
        "8c79a9b226de4b3cacfd1f83d24f962d0773be79f1e7b75c6af4ded7e32ae1d6",
    ),
    (
        "llama-b11361-bin-win-cuda-12.4-x64.zip",
        "e9b6a0eb9506dcabcc3dbe9b561c50e85ff06517753ab56a3fe4104c7631787f",
    ),
    (
        "llama-b11361-bin-win-vulkan-x64.zip",
        "5a0825d7d8f0e27aaf9b1afb0712dc41c384876f36a45b81dc222c90b1b41994",
    ),
    (
        "llama-b11361-bin-win-cpu-x64.zip",
        "0e0a61a1da9832724a292ce371361ba53bfea03c19fa72ddcfd22a4d846fc596",
    ),
];

// Pinned VLM model weights (PaddleOCR-VL-1.6-GGUF)
pub const PINNED_VLM_REPO: &str = "PaddlePaddle/PaddleOCR-VL-1.6-GGUF";
pub const PINNED_VLM_REVISION: &str = "511b09642bb324401f15f97cc23bc67e8f0a291d";
pub const VLM_MODEL_FILENAME: &str = "PaddleOCR-VL-1.6-GGUF.gguf";
pub const VLM_MODEL_SHA256: &str =
    "f3ae46ec885050acf4b3d31944431e1fd90d50664fb09126af4a3c050ba14ee8";
pub const VLM_MODEL_SIZE_BYTES: u64 = 935_769_056;

pub const VLM_MMPROJ_FILENAME: &str = "PaddleOCR-VL-1.6-GGUF-mmproj.gguf";
pub const VLM_MMPROJ_SHA256: &str =
    "204d757d7610d9b3faab10d506d69e5b244e32bf765e2bab2d0167e65e0a058a";
pub const VLM_MMPROJ_SIZE_BYTES: u64 = 881_770_560;
pub const REQUIRED_EXTRA_DISK_BYTES: u64 = 500_000_000;

// Pinned Layout ONNX model (PP-DocLayoutV3)
pub const PINNED_LAYOUT_REPO: &str = "PaddlePaddle/PP-DocLayoutV3_onnx";
pub const PINNED_LAYOUT_REVISION: &str = "46bbdf188bb0a772c08aed74882ce7e51a8f1ea6";
pub const LAYOUT_MODEL_FILENAME: &str = "inference.onnx";
pub const LAYOUT_MODEL_SIZE_BYTES: u64 = 130_502_049;
pub const LAYOUT_MODEL_SHA256: &str =
    "45bf71750b00739a41fc209f132eb104a4d6b5bb29483c9078164d8b87cf28ba";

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

/// Returns `%APPDATA%\AksaraSight`.
pub fn app_config_dir() -> PathBuf {
    if let Some(base) = std::env::var_os("APPDATA") {
        return PathBuf::from(base).join(APP_DIR_NAME);
    }
    directories::BaseDirs::new()
        .map(|d| d.config_dir().join(APP_DIR_NAME))
        .unwrap_or_else(|| PathBuf::from(".").join(APP_DIR_NAME))
}

/// Returns `%LOCALAPPDATA%\AksaraSight`.
pub fn app_data_dir() -> PathBuf {
    if let Some(base) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(base).join(APP_DIR_NAME);
    }
    directories::BaseDirs::new()
        .map(|d| d.data_local_dir().join(APP_DIR_NAME))
        .unwrap_or_else(|| PathBuf::from(".").join(APP_DIR_NAME))
}

pub fn settings_file_path() -> PathBuf {
    app_config_dir().join("settings.json")
}

pub fn runtimes_base_dir() -> PathBuf {
    app_data_dir().join("runtimes").join("llama-cpp")
}

pub fn vlm_models_dir() -> PathBuf {
    app_data_dir().join("models").join("paddleocr-vl-1.6")
}

pub fn layout_models_dir() -> PathBuf {
    app_data_dir().join("models").join("pp-doclayout-v3")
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
