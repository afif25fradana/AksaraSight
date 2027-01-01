# Changelog

All notable changes to AksaraSight are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [2.3.0] - 2027-01-01

### Added

- Embedded cropped layout figures in `.docx` exports (`word/media/` DrawingML JPEG images) with per-crop (`4 MB`) and per-document (`15 MB`) byte budgets and figure alt text (`@descr`).
- Native OMML `\substack` rendering for single- and multi-row stacked math expressions in `.docx` equations.
- Inline HTML formatting inside `.docx` table cells (`<b>`, `<i>`, `<u>`, `<sup>`, `<sub>`), allowlisted external hyperlinks, and bare superscript/subscript rendering (`<w:vertAlign>`).
- Extracted-figure count badge in the workspace result view (for both mixed and image-only pages) and `.docx` export support for image-only pages in both `All pages` and `Current page` scopes, while keeping Markdown export and Copy Text gated on extracted text.
- Automatic single-retry OCR pass with adjusted sampling temperature when VLM output triggers repetition-loop trimming.

### Changed

- Standardized `.docx` page layout to A4 (`210 × 297 mm`), added proportional fixed table column widths (`1`–`63` columns) and `BlockQuote` styling, and enabled conservative title centering for `doc_title` and `figure_title` layout regions.
- Replaced GitHub API release-metadata fetches with direct canonical release download URLs and added bounded retry/auto-resume handling with `Retry-After` and rate-limit header parsing in the runtime downloader.
- Offloaded embedded image cropping and JPEG encoding to Tokio blocking threads during OCR layout processing.
- Updated the Windows NSIS installer package version to `2.3.0` (`AksaraSight_2.3.0_x64-setup.exe`).

### Fixed

- Flushed downloaded bytes to disk unconditionally before `.part` resume and enforced strict RFC 9110 ASCII-digit validation when parsing `Retry-After` IMF-fixdate timestamps.
- Rejected XML 1.0 disallowed characters (`\u{FFFE}`, `\u{FFFF}`) in `.docx` hyperlink URLs and fixed empty-base OMML script rendering (`\u{200B}`).
- Expanded automated Microsoft Word COM verification fixtures for `.docx` export regressions.

## [2.2.0] - 2026-12-26

### Changed

- Upgraded the local vision-language model to `PaddleOCR-VL-1.8-GGUF` (`160d75a`) and the managed `llama-server.exe` runtime to `llama.cpp` `b13368` (`cuda-12.4`, `vulkan`, and `cpu`), with static-allowlist cleanup of legacy `v2.1.0` model artifacts after installation.
- Migrated optional two-stage layout detection from `PP-DocLayoutV3` to `PP-DocLayoutV4` (`PP-DocLayoutV4_onnx`, `beb3488`), adding 6-output quad decoding, quad-IoU NMS, D²RO reading order, and large-box containment filtering (`MergeBboxMode::Large`).
- Raised the NSIS installer pre-install check for Microsoft Visual C++ v14 Redistributable (x64) to `14.52+` (`AksaraSight_2.2.0_x64-setup.exe`).
- Split the internal `.docx` exporter (`ocr/docx_export/`) and ONNX layout engine (`ocr/layout/`) into modular submodules.

### Fixed

- Deduplicated `inline_formula` and `display_formula` regions contained inside larger non-image layout blocks in Full Document mode to prevent duplicate formula output, while keeping full formula recall in Formula mode.
- Serialized `llama-server.exe` shutdown and tracked frontend server transition states to prevent overlapping start/stop races.
- Added epoch tracking to the OCR layout cache with runtime invalidation and atomic download-locked preflight checks so artifact updates cannot race with active OCR runs.
- Fixed sub-28px white-canvas crop centering, idempotent formula delimiter wrapping, and truncation-notice cleanup in exported `.docx` files.
- Fixed the pinned `VLM_MMPROJ_SHA256` checksum for `PaddleOCR-VL-1.8-GGUF-mmproj.gguf`.

## [2.1.0] - 2026-12-22

### Added

- Native Microsoft Word OMML equation export in `.docx` output using a pure-Rust LaTeX-to-OMML converter (`Cambria Math` font settings in `word/settings.xml`), supporting display equations (`<m:oMathPara>`), inline equations (`<m:oMath>`), and inline math inside HTML table cells.
- Pre-normalization for `\(...\)` and `\[...\]` math delimiters before Markdown parsing, with currency-range guards so plain amounts (`$5-$10`, `$5.50-$10.00`, `$1,000-$2,000`, `$5–$10`) remain plain text.
- Safety bounds (`8,192` bytes and `32` nesting levels) in the OMML converter with lossless raw-LaTeX fallback when an expression exceeds limits or uses unsupported commands.
- Semantic Markdown heading mapping for `PP-DocLayoutV3` `doc_title` and `paragraph_title` layout regions, plus `#` prefix spacing normalization during region stitching.
- Reusable `SegmentedControl` UI component for Settings PDF DPI and prompt mode selectors, as well as workspace view toggles.

### Changed

- Stepped `.docx` heading typography to 18 pt, 14 pt, and 12 pt (`Heading 1`–`Heading 3`) with graduated paragraph spacing.
- Updated the workspace dark palette and elevation tokens, moved source preview controls into a floating preview dock, and improved scrollbars, accessible labels, interactive hit targets, and scroll behavior across workspace and settings views.
- Removed redundant intermediate string and buffer allocations in `.docx` HTML table export, OTSL-to-HTML table formatting, and `llama-server.exe` status logging.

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
