# Changelog

All notable changes to AksaraSight are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [2.0.0] - 2026-12-21

Complete desktop rewrite for Windows 11 x64 in Rust and Tauri v2, replacing the legacy Python + FastAPI v1.x stack (archived at [afif25fradana/AksaraSight-py](https://github.com/afif25fradana/AksaraSight-py)).

### Added

- Native Windows 11 x64 desktop app built with Rust (`1.94.0+`), Tauri v2, React 19, TypeScript, and Tailwind CSS v4.
- Managed `llama-server.exe` (`llama.cpp` `b11361`) process bound strictly to `127.0.0.1` with proxy variables stripped and Win32 Job Object cleanup (`KILL_ON_JOB_CLOSE`) to prevent orphaned child processes.
- Resumable, SHA-256-verified artifact downloads for the `llama.cpp` runtime (`cuda`, `vulkan`, `cpu`), `PaddleOCR-VL-1.6-GGUF` weights, and optional `PP-DocLayoutV3` ONNX layout model, with live byte/speed progress and Windows taskbar progress.
- Automatic NVIDIA CUDA detection via `nvidia-smi.exe` (`driver >= 550.54`) with CPU fallback, plus manual CUDA, Vulkan, and CPU selection in Settings.
- First-run model setup view with explicit Download and Skip controls.
- Workspace with a collapsible sidebar, native drag-and-drop and Windows file dialogs (`.pdf`, `.png`, `.jpg`, `.jpeg`, `.tiff`, `.tif`, `.bmp`, `.webp`), asynchronous `aksara://` page preview streaming via PDFium (`chromium/8206`), sticky source preview, and side-by-side split view.
- Optional two-stage layout OCR using dynamically loaded ONNX Runtime (`v1.32.0`) and `PP-DocLayoutV3`, with blank-page skipping, OTSL-to-HTML table conversion, repetition-loop trimming, and automatic single-stage fallback when the layout model is not installed.
- Formatted Markdown, HTML table, and inline/block KaTeX math rendering alongside a raw Markdown view.
- Two-column Export modal with live preview, page scope (`All pages` or `Current page`), page-break toggle, atomic file writes, Windows-safe filename sanitization, and a write-only Rust OOXML `.docx` exporter.
- Per-user Windows NSIS installer (`AksaraSight_2.0.0_x64-setup.exe`) with a pre-install check for Microsoft Visual C++ Redistributable (x64, `14.20+`), bundled native DLLs, and optional app-data cleanup on uninstall.

### Changed

- Moved configuration storage from `.env` files to atomic JSON at `%APPDATA%\AksaraSight\settings.json` and runtime/model storage to `%LOCALAPPDATA%\AksaraSight\`.
- Replaced in-app folder and log viewer modals with direct Windows Explorer actions.

### Removed

- Legacy Python 3.12, PyInstaller, FastAPI/Uvicorn web server, and `python-docx` runtime stack.
- CLI interface, Linux builds, `.json` export format, external/remote inference connectors (Ollama/vLLM), live NVML VRAM telemetry gauge, and demo document mode.
