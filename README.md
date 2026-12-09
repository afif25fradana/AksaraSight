# <img src="assets/icon.png" alt="AksaraSight icon" width="32" height="32" align="absmiddle" /> AksaraSight

[![Tests](https://github.com/afif25fradana/AksaraSight/actions/workflows/tests.yml/badge.svg)](https://github.com/afif25fradana/AksaraSight/actions/workflows/tests.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

AksaraSight is a local, privacy-first OCR workspace for your desktop. It turns scanned documents, PDFs, receipts, and images into clean Markdown, Word documents (.docx), or structured JSON.

I built this because almost every modern OCR tool requires uploading files to someone else's cloud. If you are handling tax returns, legal contracts, medical records, or personal notes, sending sensitive files across the internet is a dealbreaker.

AksaraSight runs inference entirely on your computer using PaddleOCR-VL-1.6 and llama.cpp. Aside from a one-time download of the runtime engine and model weights during first setup, all document processing happens 100% offline. There is no cloud fallback. If the local engine is unreachable, it stops—it will never quietly send your documents anywhere else.

<p align="center">
  <img src="docs/images/webui_workspace_dark.png" alt="AksaraSight Web UI Workspace - WinUI 3 Dark Mode" width="100%">
</p>

## What it can do

- **100% private document processing**: After a one-time initial download of the model and runtime, all document processing runs locally on your machine. Your files never touch the internet.
- **Desktop workspace**: Standalone Chromium app-mode window (`--app`) in packaged portable builds, or a local browser tab at `http://127.0.0.1:8000` when running from source, with automatic Server-Sent Events (SSE) connection tracking and shutdown, styled in WinUI 3 dark mode.
- **Side-by-side workspace**: Drag and drop single files or entire folders. Inspect original scans alongside raw text, formatted previews, offline KaTeX math rendering, OTSL table structure, or structured JSON.
- **Keyboard-driven workflow**: Keyboard shortcuts for workspace navigation (`Ctrl+1`), settings (`Ctrl+,`), file queue (`Ctrl+B`), and live server logs (`Ctrl+Shift+L`), with focus trapping in dialogs.
- **GPU telemetry & runtime setup**: Live NVML GPU VRAM monitor in the status bar and hardware probing (NVIDIA CUDA, Vulkan, or CPU) that downloads matching runtime binaries.
- **Export to Word, Markdown, and JSON**: Generates clean `.docx` files with preserved headings and tables, as well as raw `.md` and `.json`.
- **Scriptable CLI**: Stream Markdown directly to stdout or batch-process entire directories from PowerShell, Command Prompt, or bash.

## Getting Started

### Option 1: Portable Build (Windows & Linux, no Python needed)

Download the pre-compiled portable archive for your OS from the [Releases](https://github.com/afif25fradana/AksaraSight/releases) page:

- **Windows (x64)**: Download `AksaraSight-v<version>-windows-x64.zip`, extract it, and launch `AksaraSight.exe` for the Web UI desktop workspace or `AksaraSight-CLI.exe` from PowerShell/Command Prompt (requires [Microsoft Visual C++ v14 Redistributable (2015–2022 / VS 2017–2026) x64](https://aka.ms/vs/17/release/vc_redist.x64.exe) for `onnxruntime`, providing `VCRUNTIME140.dll`, `VCRUNTIME140_1.dll`, and `MSVCP140.dll`).
- **Linux (x86_64)**: Download `AksaraSight-v<version>-linux-x64.tar.gz`, extract it, and run `./AksaraSight` for the Web UI or `./AksaraSight-CLI` from your shell (requires `glibc >= 2.28` / `manylinux_2_28`, such as Ubuntu 20.04+ or RHEL 8+).

Verify downloaded archives against the release's `SHA256SUMS.txt` before extracting (`sha256sum -c --ignore-missing SHA256SUMS.txt` on Linux, or `Get-FileHash <archive> -Algorithm SHA256` on Windows).

<details><summary><b>Option 2: Running from source &amp; developer commands</b></summary>

Prerequisites: Windows 10/11 or Linux (`glibc >= 2.28` / `manylinux_2_28`, e.g., Ubuntu 20.04+ or RHEL 8+), Python 3.12 or newer, and [Microsoft Visual C++ v14 Redistributable (2015–2022 / VS 2017–2026) x64](https://aka.ms/vs/17/release/vc_redist.x64.exe) on Windows (required by `onnxruntime` for `VCRUNTIME140.dll`, `VCRUNTIME140_1.dll`, and `MSVCP140.dll`).

```powershell
git clone https://github.com/afif25fradana/AksaraSight
cd AksaraSight
python -m venv .venv
# On Windows (PowerShell):
.\.venv\Scripts\Activate.ps1
# On Linux / macOS (bash/zsh):
# source .venv/bin/activate
pip install -r requirements.txt
# Optional: pip install -r requirements-dev.txt (for running automated tests)
python -m web
```

Open `http://127.0.0.1:8000` in your browser (running from source serves locally without auto-launching Chromium `--app`; the server tracks SSE connections and shuts down automatically when the last tab closes).

### Verified Commands

| Command | Description |
|---|---|
| `python -m web` | Start local Web UI workspace server (default: `http://127.0.0.1:8000`) |
| `python -m web --dev` | Start Web UI in development mode (permits Vite dev server on port 5173) |
| `python -m cli.main <file>` | Run OCR on a single file, streaming Markdown to stdout |
| `python -m cli.main <dir> -o <out> -f docx -r` | Batch convert directory recursively to Word (.docx) files |
| `python -m cli.main --doctor` | Run 6-stage diagnostics check (configuration, hardware, runtime, server, vision probe, layout engine) |
| `python -m cli.main --detect-hardware` | Probe GPU acceleration and display recommended backend |
| `python -m pytest` | Run backend test suite (unit, functional, integration) |
| `cd frontend && npm test` | Run frontend Vitest test suite |

</details>

## First run walkthrough

1. Open the application: launch `AksaraSight.exe` (Windows) or `./AksaraSight` (Linux) to open the Chromium `--app` desktop window automatically, or run `python -m web` from source and open `http://127.0.0.1:8000` in your browser (both modes track SSE connections and shut down automatically when closed).
2. Open **Settings** via the bottom **left navigation rail** gear icon or press `Ctrl+,`.
3. Under *Runtime Binary Source*, select **Managed Local Runtime** and click **Download Runtime** (or verify the managed local runtime). Under *Model Weights Management*, click **Download Pinned Model** for the verified PaddleOCR-VL-1.6 weights, and optionally click **Download Layout Model** for `PP-DocLayoutV3` two-stage layout analysis. You can set **Layout Analysis Mode** (`auto`, `two_stage`, or `single_stage`) under the **Processing & Quality** tab. The app detects your graphics card (or falls back to CPU) and downloads the verified build.

<p align="center">
  <img src="docs/images/webui_settings_dark.png" alt="AksaraSight Settings - WinUI 3 Dark Mode" width="100%">
</p>

<details><summary>Optional: Remote endpoint security confirmation notice</summary>

<p align="center">
  <img src="docs/images/security_confirmation_preview.png" alt="Security Notice: Remote Endpoint Confirmation Modal" width="55%">
</p>

</details>

4. Click **Start Engine** in the **top bar** (or press `Ctrl+Shift+L` to inspect live startup logs). Once the status shows `Engine Ready` and the status bar displays live NVML VRAM telemetry, switch back to the **Workspace** via the **left navigation rail** or `Ctrl+1`.
5. Drop a scan or PDF into the file queue (toggle queue visibility with `Ctrl+B`), select your extraction mode (**Full Document (Text & Tables)** / `Full Document`, **Single Table Crop (Table Only)** / `Single Table Crop`, or **Math & Formulas**), check results across preview tabs (`Formatted Preview`, `Raw Markdown`, or `JSON Tree`), then click **Export** to save your files.

## Before you start

- **Hardware and VRAM**: Built and tested on an NVIDIA GeForce RTX 3050 6GB Laptop GPU with 16 GB RAM. Dedicated GPU inference recommends at least `3.0 GB` VRAM under an 8,192 token context window; systems with `< 3,000 MB` VRAM trigger an advisory pre-flight notice and may require partial CPU offload. CPU fallback works reliably (just slower), and Vulkan is supported though not tested on AMD/Intel graphics cards.
- **First-launch downloads**: After initial setup, all document processing runs 100% offline. First-run downloads fetch PaddleOCR-VL-1.6 weights (`~1.82 GB` total, pinned revision `511b0964`), the optional `PP-DocLayoutV3` ONNX layout model (`~130.5 MB`, pinned revision `46bbdf18`), and the `llama.cpp` runtime (~26 MB CPU / ~35 MB Vulkan / ~655 MB NVIDIA CUDA on Windows; Vulkan or CPU `.tar.gz` archives on Linux x86_64).
- **Speed expectations**: On an RTX 3050 Laptop GPU, pages transcribe in about 2 to 3 seconds each. On CPU, expect roughly 15 to 30 seconds per page depending on your processor.

<details><summary><b>More practical notes (scan quality, extraction modes &amp; cancellation)</b></summary>

- **Scan quality and image sizing**: Cleanly printed sheets, forms, and receipts parse reliably. Documents are automatically scaled to a `2048 px` bounding box before inference to protect your system from out-of-memory crashes. Heavily skewed photos, dark shadows, crumpled receipts, or messy handwriting will likely need manual review.
- **Extraction modes**: AksaraSight routes document tasks through three UI modes backed by targeted PaddleOCR-VL-1.6 prompts:
  - **Full Document (Text & Tables)** (`Full Document`, internal `OCR:`): Standard transcription for documents, letters, reports, and receipts into clean Markdown and Word (`.docx`).
  - **Single Table Crop (Table Only)** (`Single Table Crop`, internal `Table Recognition:`): Tabular extraction whose OTSL (Open Table Structure Language) output is parsed into structured HTML and Markdown tables.
  - **Math & Formulas** (internal `Formula Recognition:`): Mathematical equations and expressions rendered offline via KaTeX with LaTeX source preservation.
- **Cancellation**: Cancelling a multi-page job finishes the current in-flight inference request before stopping, keeping whatever pages were already completed.

</details>

## Technical documentation

AksaraSight keeps the UI separate from the OCR engine. Both the Web UI and CLI are thin frontends that route document rasterization, image downscaling, and inference streaming through a shared engine (`core/`).

For CLI reference options, environment variable configuration, custom server commands, and packaging scripts, see [TECHNICAL.md](TECHNICAL.md).

## License

MIT License. See [LICENSE](LICENSE) for details.  
PaddleOCR-VL-1.6 model weights and `PP-DocLayoutV3_onnx` layout model weights are subject to the upstream Apache 2.0 License.
