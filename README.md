<h1><img src="src-tauri/icons/icon.png" alt="" width="36" align="absmiddle" /> AksaraSight</h1>

AksaraSight is an offline-first Windows 11 x64 desktop app for document OCR. It extracts text, tables, and math formulas from PDFs and images into Markdown (`.md`) and Microsoft Word (`.docx`) using a local vision-language model (`PaddleOCR-VL-1.8-GGUF`) and optional ONNX layout detection (`PP-DocLayoutV4`).

> [!NOTE]
> Looking for the original Python + FastAPI version? The legacy v1.x codebase is archived at [afif25fradana/AksaraSight-py](https://github.com/afif25fradana/AksaraSight-py). Version 2.0 rewrites the app for Windows in Rust and Tauri v2.

![AksaraSight split workspace showing a scanned document alongside formatted OCR output](assets/workspace-split-formatted.png)

## Why it exists

I built AksaraSight to convert scanned PDFs, tables, and math-heavy pages into editable Markdown and Word files without uploading documents to cloud OCR APIs. Version 1 shipped as a frozen Python + FastAPI server, which meant a large bundle and slow startup. Version 2 moves the app shell, PDF rasterizer, ONNX layout detector, and `.docx` exporter into native Rust with a Tauri v2 WebView2 UI, while inference stays on `127.0.0.1`.

## Quick start

### Requirements

- **OS**: Windows 11 (x64)
- **System runtime**: [Microsoft Visual C++ v14 Redistributable (x64, 14.52 or later)](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist), checked by the installer
- **Disk space**: At least ~2.4 GB free in `%LOCALAPPDATA%\AksaraSight\` for the local runtime, VLM weights (~1.69 GiB / 1.82 GB plus 500 MB staging headroom), and optional layout model (~130.5 MiB / 136.8 MB)
- **GPU (optional)**: NVIDIA GPU with driver `>= 550.54` for automatic CUDA acceleration, a Vulkan-capable GPU (manual selection), or CPU-only mode

### Install

1. Download `AksaraSight_2.2.0_x64-setup.exe` from the [GitHub Releases](https://github.com/afif25fradana/AksaraSight/releases) page.
2. Run the installer. It installs per-user (no admin rights required) and checks for the x64 Visual C++ Redistributable (`14.52+`).

The NSIS uninstaller includes an optional checkbox to remove cached models, runtimes, logs, and settings (see [local data locations](docs/technical.md#local-data-locations)).

> [!NOTE]
> `AksaraSight_2.2.0_x64-setup.exe` is an unsigned personal-project binary. Windows Defender SmartScreen may show an "Unknown publisher" prompt on first launch; select **More info** and **Run anyway** if you trust the release checksum, or [build from source](docs/technical.md#build-from-source).

### First-run setup

On first launch, AksaraSight opens a setup screen listing the required local runtime and model files. Nothing downloads until you click **Download**. Downloads are resumable, show progress in the Windows taskbar, and are verified against pinned SHA-256 checksums before use.

| Artifact | Pinned source | Download size | Required |
| :--- | :--- | :--- | :--- |
| `llama-server.exe` runtime | `ggml-org/llama.cpp` tag `b13368` | Varies by backend (`cuda-12.4`, `vulkan`, `cpu`) | Yes |
| `PaddleOCR-VL-1.8-GGUF` (weights + `mmproj`) | `PaddlePaddle/PaddleOCR-VL-1.8-GGUF` (`160d75a`) | ~1.69 GiB | Yes |
| `PP-DocLayoutV4` (`inference.onnx`) | `PaddlePaddle/PP-DocLayoutV4_onnx` (`beb3488`) | ~130.5 MiB | Optional (for two-stage layout) |

| Downloading artifacts | Ready to launch |
| :---: | :---: |
| ![First-run setup downloading artifacts with live byte and speed progress](assets/setup-downloading.png) | ![First-run setup complete and ready to open the workspace](assets/setup-ready.png) |

### Hardware acceleration

AksaraSight checks `nvidia-smi.exe` on startup:

- **Automatic detection**: If an NVIDIA GPU with driver `>= 550.54` is found, AksaraSight defaults to the **CUDA** (`12.4`) runtime. Otherwise it falls back to **CPU**.
- **Manual backend selection**: You can switch between **CUDA**, **Vulkan**, and **CPU** at any time in **Settings**. Vulkan is never auto-detected; select it manually if you want GPU acceleration on AMD, Intel, or non-CUDA setups.

| Runtime & Model Settings | Raw Markdown Split View |
| :---: | :---: |
| ![Runtime settings showing hardware detection, backend selector, and local artifact controls](assets/settings-runtime.png) | ![Split workspace showing scanned source document alongside raw Markdown output](assets/workspace-split-raw.png) |

## Supported formats & features

- **Input formats**: `.pdf`, `.png`, `.jpg`, `.jpeg`, `.tiff`, `.tif`, `.bmp`, `.webp` via native drag-and-drop or the Windows file dialog.
- **Two-stage layout OCR**: An optional CPU ONNX pass (`PP-DocLayoutV4`) detects text blocks, tables, formulas, charts, and seals in reading order, skips blank pages, and sends cropped regions to `PaddleOCR-VL-1.8-GGUF` with task-specific prompts. It falls back to single-stage full-page OCR when the layout model is not installed or disabled.
- **Side-by-side review**: Compare the source page against formatted Markdown, HTML tables, inline and block KaTeX math, or raw Markdown.
- **Native exports**: Save to **Markdown (`.md`)** or **Microsoft Word (`.docx`)** from an export dialog with live preview, full-document or single-page scope, and optional page breaks. Rust generates `.docx` files directly as OOXML with native Word OMML equations, stepped heading styles, repeating table headers, merged cells, and Word's 63-column limit.
- **Isolated local server**: `llama-server.exe` binds only to `127.0.0.1` with proxy variables stripped, and runs inside a Win32 Job Object (`KILL_ON_JOB_CLOSE`) so no background process stays behind if the app exits or crashes.

## Scope limits

- **Windows 11 x64 only**: No macOS or Linux builds.
- **Local managed runtime only**: No remote/external Ollama, vLLM, or cloud API connectors.
- **`.md` and `.docx` exports only**: No `.json` or `.txt` export modes.
- **Desktop GUI only**: No CLI mode.

## OCR Edge Cases & Known Limitations

### PDF DPI & dense tables (VLM repetition loops)

AksaraSight provides three PDF OCR DPI presets in **Settings**: `100` (default), `150` (marked Recommended in the UI), and `200` (Ultra Sharp, for archival scans or dense pages).

On dense multi-column tables or small print, rasterizing at `150 DPI` can occasionally cause the local VLM (`PaddleOCR-VL`) to enter a repetition loop or truncate the output. Switching to `200 DPI` avoids this by giving the vision encoder sharper glyph boundaries.

You can reproduce this behavior locally on page 9 (Table 3) of [*Attention Is All You Need*](https://arxiv.org/abs/1706.03762) (`arXiv:1706.03762v7`):

| 150 DPI (repetition loop / truncation) | 200 DPI (clean structured table) |
| :---: | :---: |
| ![Table 3 from Attention Is All You Need at 150 DPI showing a VLM repetition loop and truncated output](assets/dpi-150-repetition-loop.png) | ![Table 3 from Attention Is All You Need at 200 DPI showing a clean structured table](assets/dpi-200-clean-table.png) |

### Math formulas in `.docx` export

Math formulas render with KaTeX in AksaraSight's formatted view and export to `.docx` as native Microsoft Word OMML equations (Cambria Math), including inline formulas inside HTML tables. Expressions that exceed the converter's safety bounds (`8,192` bytes or `32` nesting levels) or use unsupported LaTeX commands fall back to raw LaTeX text without dropping content.

## Developer docs

See [docs/technical.md](docs/technical.md) for building from source, component layout, and local data locations.

## License & third-party notices

AksaraSight is licensed under the MIT License; see [LICENSE](LICENSE).

See [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt) for bundled native libraries, downloaded runtimes/models, and open-source dependency notices.
