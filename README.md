# AksaraSight

AksaraSight is an offline-first Windows 11 x64 desktop app for document OCR. It extracts text, tables, and math formulas from PDFs and images into Markdown (`.md`) and Microsoft Word (`.docx`) using a local vision-language model (`PaddleOCR-VL-1.6-GGUF`) and optional ONNX layout detection (`PP-DocLayoutV3`).

> [!NOTE]
> Looking for the original Python + FastAPI version? The legacy v1.x codebase is archived at [afif25fradana/AksaraSight-py](https://github.com/afif25fradana/AksaraSight-py). Version 2.0 rewrites the app for Windows in Rust and Tauri v2.

![AksaraSight split workspace showing a scanned document alongside formatted OCR output](assets/workspace-split-formatted.png)

## Why it exists

I built AksaraSight to convert scanned PDFs, tables, and math-heavy pages into editable Markdown and Word files without uploading documents to cloud OCR APIs. Version 1 shipped as a frozen Python + FastAPI server, which meant a large bundle and slow startup. Version 2 moves the app shell, PDF rasterizer, ONNX layout detector, and `.docx` exporter into native Rust with a Tauri v2 WebView2 UI, while inference stays on `127.0.0.1`.

## Quick start

### Requirements

- **OS**: Windows 11 (x64)
- **System runtime**: [Microsoft Visual C++ Redistributable (x64, 14.20 or later)](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist), checked by the installer
- **Disk space**: At least ~2.4 GB free in `%LOCALAPPDATA%\AksaraSight\` for the local runtime, VLM weights (~1.69 GiB / 1.82 GB plus 500 MB staging headroom), and optional layout model (~124.5 MiB / 130.5 MB)
- **GPU (optional)**: NVIDIA GPU with driver `>= 550.54` for automatic CUDA acceleration, a Vulkan-capable GPU (manual selection), or CPU-only mode

### Install

1. Download `AksaraSight_2.0.0_x64-setup.exe` from the [GitHub Releases](https://github.com/afif25fradana/AksaraSight/releases) page.
2. Run the installer. It installs per-user (no admin rights required) and checks for the x64 Visual C++ Redistributable (`14.20+`).

> [!NOTE]
> `AksaraSight_2.0.0_x64-setup.exe` is an unsigned personal-project binary. Windows Defender SmartScreen may show an "Unknown publisher" prompt on first launch; select **More info** and **Run anyway** if you trust the release checksum, or build from source below.

### First-run setup

On first launch, AksaraSight opens a setup screen listing the required local runtime and model files. Nothing downloads until you click **Download**. Downloads are resumable, show progress in the Windows taskbar, and are verified against pinned SHA-256 checksums before use.

| Artifact | Pinned source | Download size | Required |
| :--- | :--- | :--- | :--- |
| `llama-server.exe` runtime | `ggerganov/llama.cpp` tag `b11361` | Varies by backend (`cuda`, `vulkan`, `cpu`) | Yes |
| `PaddleOCR-VL-1.6-GGUF` (weights + `mmproj`) | `PaddlePaddle/PaddleOCR-VL-1.6-GGUF` | ~1.69 GiB | Yes |
| `PP-DocLayoutV3` (`inference.onnx`) | `PaddlePaddle/PP-DocLayoutV3_onnx` | ~124.5 MiB | Optional (for two-stage layout) |

<details>
<summary>Preview: First-run setup (downloading and ready)</summary>

| Downloading artifacts | Ready to launch |
| :---: | :---: |
| ![First-run setup downloading artifacts with live byte and speed progress](assets/setup-downloading.png) | ![First-run setup complete and ready to open the workspace](assets/setup-ready.png) |

</details>

### Hardware acceleration

AksaraSight checks `nvidia-smi.exe` on startup:

- **Automatic detection**: If an NVIDIA GPU with driver `>= 550.54` is found, AksaraSight defaults to the **CUDA** (`12.4`) runtime. Otherwise it falls back to **CPU**.
- **Manual backend selection**: You can switch between **CUDA**, **Vulkan**, and **CPU** at any time in **Settings**. Vulkan is never auto-detected; select it manually if you want GPU acceleration on AMD, Intel, or non-CUDA setups.

<details>
<summary>Preview: Runtime settings and raw Markdown split view</summary>

| Runtime & Model Settings | Raw Markdown Split View |
| :---: | :---: |
| ![Runtime settings showing hardware detection, backend selector, and local artifact controls](assets/settings-runtime.png) | ![Split workspace showing scanned source document alongside raw Markdown output](assets/workspace-split-raw.png) |

</details>

## Supported formats & features

- **Input formats**: `.pdf`, `.png`, `.jpg`, `.jpeg`, `.tiff`, `.tif`, `.bmp`, `.webp` via native drag-and-drop or the Windows file dialog.
- **Two-stage layout OCR**: An optional CPU ONNX pass (`PP-DocLayoutV3`) detects text blocks, tables, formulas, charts, and seals in reading order, skips blank pages, and sends cropped regions to `PaddleOCR-VL-1.6-GGUF` with task-specific prompts. It falls back to single-stage full-page OCR when the layout model is not installed or disabled.
- **Side-by-side review**: Compare the source page against formatted Markdown, HTML tables, inline and block KaTeX math, or raw Markdown.
- **Native exports**: Save to **Markdown (`.md`)** or **Microsoft Word (`.docx`)** from an export dialog with live preview, full-document or single-page scope, and optional page breaks. `.docx` files are generated directly in Rust as OOXML with repeating table headers, merged cells, and Word's 63-column limit enforced.
- **Isolated local server**: `llama-server.exe` binds only to `127.0.0.1` with proxy variables stripped, and runs inside a Win32 Job Object (`KILL_ON_JOB_CLOSE`) so no background process stays behind if the app exits or crashes.

## Build from source

There is no root `package.json`; the frontend lives in `frontend/` and the Rust/Tauri backend lives in `src-tauri/`. Native DLLs (`onnxruntime.dll`, `onnxruntime_providers_shared.dll`, `pdfium.dll`) are gitignored and must be staged before running Cargo.

### Prerequisites

- Windows 11 x64
- [Rust](https://rustup.rs/) `1.94.0` or newer (with `clippy`)
- [Node.js 24](https://nodejs.org/) (`npm`)
- Tauri CLI v2: `cargo install tauri-cli --version "^2"`
- [Microsoft Visual C++ Redistributable (x64, 14.20+)](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist)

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

Build the Windows NSIS installer (`src-tauri/target/release/bundle/nsis/AksaraSight_2.0.0_x64-setup.exe`):

```powershell
cargo tauri build --bundles nsis
```

## Architecture & scope

### Component layout

- `frontend/`: React 19, TypeScript, Tailwind CSS v4, Vite, and KaTeX UI communicating over Tauri IPC.
- `src-tauri/src/runtime/`: Resumable SHA-256 downloader, `llama-server.exe` lifecycle manager, and Win32 Job Object wrapper.
- `src-tauri/src/ocr/`: PDF/image pipeline (`pdfium-render`), `PP-DocLayoutV3` ONNX layout detector (`ort` dynamic loading), loopback VLM client, OTSL-to-HTML table formatter, sequential queue, and write-only OOXML `.docx` generator.
- `src-tauri/src/protocol.rs`: Asynchronous `aksara://` custom protocol streaming page previews directly from the in-memory document registry without base64 IPC overhead.
- `scripts/stage_native_dlls.ps1`: Downloads and verifies ONNX Runtime `v1.32.0` and non-V8 PDFium `chromium/8206` into `src-tauri/resources/`.

### Local data locations

- Settings: `%APPDATA%\AksaraSight\settings.json`
- Runtimes & models: `%LOCALAPPDATA%\AksaraSight\runtimes\` and `%LOCALAPPDATA%\AksaraSight\models\`
- Server logs: `%LOCALAPPDATA%\AksaraSight\logs\`

The NSIS uninstaller includes an optional checkbox to remove cached models, runtimes, logs, and settings on uninstall.

### Scope limits

- **Windows 11 x64 only**: No macOS or Linux builds.
- **Local managed runtime only**: No remote/external Ollama, vLLM, or cloud API connectors.
- **`.md` and `.docx` exports only**: No `.json` or `.txt` export modes.
- **Desktop GUI only**: No CLI mode.

## License & third-party notices

AksaraSight is licensed under the MIT License; see [LICENSE](LICENSE).

See [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt) for bundled native libraries, downloaded runtimes/models, and open-source dependency notices.
