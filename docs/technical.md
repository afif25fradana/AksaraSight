# Technical Documentation

Back to [README](../README.md).

## Build from source

There is no root `package.json`; the frontend lives in `frontend/` and the Rust/Tauri backend lives in `src-tauri/`. Native DLLs (`onnxruntime.dll`, `onnxruntime_providers_shared.dll`, `pdfium.dll`) are gitignored and must be staged before running Cargo.

### Prerequisites

- Windows 11 x64
- [Rust](https://rustup.rs/) `1.94.0` or newer (with `clippy`)
- [Node.js 24](https://nodejs.org/) (`npm`)
- Tauri CLI v2: `cargo install tauri-cli --version "^2"`
- [Microsoft Visual C++ v14 Redistributable (x64, 14.52+)](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist)

### Setup & build commands

Run from the repository root in PowerShell:

```powershell
# 1. Stage and SHA-256-verify onnxruntime.dll and non-V8 pdfium.dll into src-tauri/resources/
pwsh -NoProfile -File scripts/stage_native_dlls.ps1

# 2. Install frontend dependencies, typecheck, test, and build
Push-Location frontend
npm ci
npm run lint
npm test
npm run build
Pop-Location

# 3. Lint and test the Rust backend
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets --locked -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml --locked
```

Run the desktop app in development mode:

```powershell
cargo tauri dev
```

Build the Windows NSIS installer (`src-tauri/target/release/bundle/nsis/AksaraSight_2.3.0_x64-setup.exe`):

```powershell
cargo tauri build --bundles nsis
```

## Component layout

- `frontend/`: React 19, TypeScript, Tailwind CSS v4, Vite, and KaTeX UI communicating over Tauri IPC.
- `src-tauri/src/runtime/`: Resumable SHA-256 downloader using direct canonical release URLs with bounded retry/auto-resume and RFC 9110 `Retry-After` / rate-limit handling (pinned to `ggml-org/llama.cpp` `b13368` for `cuda-12.4`, `vulkan`, and `cpu`; `PaddleOCR-VL-1.8-GGUF` at `160d75a`; `PP-DocLayoutV4_onnx` at `beb3488`), static-allowlist cleanup of legacy `v2.1.0` model artifacts, `llama-server.exe` lifecycle manager (`-c 16384`, `--alias paddleocr-vl`), and Win32 Job Object wrapper.
- `src-tauri/src/ocr/`: PDF/image pipeline (`pdfium-render`), `PP-DocLayoutV4` ONNX layout detector in `src-tauri/src/ocr/layout/{mod,decoder,crop,tests}.rs` (`ort` dynamic loading, 6-output quad decoding, D²RO reading order, `PageWarpParams` seam, and `MergeBboxMode::Large` containment filtering), loopback VLM client with repetition-loop auto-retry, OTSL-to-HTML table formatter, sequential queue exposing `PageExtractionDto.embeddedImageCount`, LaTeX-to-OMML converter (`omml.rs`, including `\substack`), and pure-Rust write-only OOXML `.docx` generator in `src-tauri/src/ocr/docx_export/{mod,markdown,math_preprocess,table,xml_writer,tests}.rs` (no external OOXML crate dependencies; A4 page setup, DrawingML JPEG image embedding on Tokio blocking threads, proportional inline-HTML tables, and allowlisted hyperlinks).
- `src-tauri/src/protocol.rs`: Asynchronous `aksara://` custom protocol streaming page previews directly from the in-memory document registry without base64 IPC overhead.
- `scripts/stage_native_dlls.ps1`: Downloads and verifies ONNX Runtime `v1.32.0` and non-V8 PDFium `chromium/8206` into `src-tauri/resources/`.

## Local data locations

- Settings: `%APPDATA%\AksaraSight\settings.json`
- Runtimes & models: `%LOCALAPPDATA%\AksaraSight\runtimes\llama-cpp\` and `%LOCALAPPDATA%\AksaraSight\models\` (`paddleocr-vl-1.8/`, `pp-doclayout-v4/`)
- Server logs: `%LOCALAPPDATA%\AksaraSight\logs\`

The NSIS uninstaller includes an optional checkbox to remove cached models, runtimes, logs, and settings on uninstall.
