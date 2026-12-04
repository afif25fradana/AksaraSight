# AksaraSight: Technical Documentation & Architecture

Technical specifications, architecture notes, configuration options, and developer workflows for AksaraSight.

---

## Table of Contents

1. [Architecture & Codebase Layout](#architecture--codebase-layout)
2. [CLI Reference & Automation](#cli-reference--automation)
3. [Web API Reference & SSE Contract](#web-api-reference--sse-contract)
4. [Configuration & Environment Variables](#configuration--environment-variables)
5. [Custom Runtime & Manual Server Setup](#custom-runtime--manual-server-setup)
6. [Security, Network Policy & Process Lifecycles](#security-network-policy--process-lifecycles)
7. [Output Formats & Data Payloads](#output-formats--data-payloads)
8. [Performance, Latency & Known Model Quirks](#performance-latency--known-model-quirks)
9. [Logging Architecture & Runtime Diagnostics](#logging-architecture--runtime-diagnostics)
10. [Testing, Build Verification & Portable Packaging](#testing-build-verification--portable-packaging)

---

## Architecture & Codebase Layout

AksaraSight separates the UI from the OCR engine. The CLI and Web UI are thin consumers; all OCR execution, base64 payload encoding, image downscaling, and HTTP client calls live in `core/`.

```
AksaraSight/
├── core/                  # Shared engine core
│   ├── engine.py          # OCREngine orchestrating the ingestion-to-artifact pipeline
│   ├── client.py          # VisionClient communicating with OpenAI-compatible backends
│   ├── pipeline.py        # PDF/image rasterization, Lanczos downscaling, and pixel guards
│   ├── layout.py          # Stage 1 in-process CPU ONNX layout detection (PP-DocLayoutV3)
│   ├── formatter.py       # Artifact generation (Markdown, JSON, DOCX) & OTSL table parser
│   ├── docx_export.py     # Markdown-to-DOCX conversion with OOXML table fidelity
│   ├── hardware.py        # NVIDIA CUDA/NVML, Vulkan, and CPU hardware probe
│   ├── diagnostics.py     # 6-stage system diagnostics & hardware health probe (--doctor)
│   ├── runtime_manager.py # Managed llama-server download, SHA-256 verification, and unpack
│   ├── model_manager.py   # Pinned GGUF model weight downloader and SHA-256 verifier
│   ├── server_manager.py  # Local inference process lifecycle supervision and health polling
│   ├── job_object.py      # Win32 Job Object process containment (KILL_ON_JOB_CLOSE)
│   ├── models.py          # Strict dataclasses (JobConfig, PageResult, OCRResult)
│   └── constants.py       # Application constants and version single source of truth
├── cli/                   # Scriptable command-line interface
│   └── main.py            # Streaming CLI entrypoint, argument parsing, batch processor
├── web/                   # Browser-based local workspace (FastAPI & React)
│   ├── app.py             # FastAPI application factory, API routes, and SSE streaming
│   ├── orchestrator.py    # Batch queue orchestration, SSE progress dispatch, and worker threads
│   ├── security.py        # Loopback-only Host header, port pinning, and origin security middleware
│   ├── __main__.py        # Module entrypoint (`python -m web`) and Chromium --app launcher
│   └── static/            # Pre-built React production frontend SPA assets
├── frontend/              # Local Web UI Single Page Application source (React 19, TS, Vite)
├── config/                # Configuration management
│   └── settings.py        # Immutable, self-validating Settings dataclass & .env persistence
├── assets/                # Application icons (`icon.ico`, `icon.png`)
├── docs/                  # Project documentation assets
│   └── images/            # Documentation screenshots and UI assets
├── scripts/               # Packaging (`build_portable.py`), benchmarking, and build verification harnesses
├── tests/                 # Automated test suite (unit, functional, and integration tests)
└── build_portable.spec    # PyInstaller specification for standalone Windows/Linux builds
```

### Pipeline & Concurrency Behavior
- **Two-Stage Layout Pipeline**: When `layout_mode` resolves to two-stage (`two_stage`, or `auto` with `PP-DocLayoutV3` downloaded), `core/layout.py` runs Stage 1 in-process on CPU via `onnxruntime` (`CPUExecutionProvider`) to detect reading-order regions, and `core/engine.py` routes each cropped region to Stage 2 VLM OCR. If the layout model is missing or fails to initialize in `auto` mode, `OCREngine` falls back to `single_stage` whole-page OCR and records `layout_fallback_reason`.
- **Thread Safety**: `pypdfium2` PDF bindings are not thread-safe; all PDF operations are serialized via `_PDFIUM_LOCK` in `core/pipeline.py`.
- **Worker Isolation**: Document OCR jobs run on background threads managed by `web/orchestrator.py`, streaming real-time progress over SSE without blocking FastAPI request handling.
- **Offline Failure Behavior**: If the local backend is unreachable or drops connection mid-document, processing stops immediately with a `ServerOfflineError` rather than routing files externally.

---

## CLI Reference & Automation

The CLI supports stdout piping, batch directory processing, and system diagnostics.

### Invocation Syntax
```powershell
python -m cli.main [input] [options]
```

### Options & Flags

| Flag | Description | Default |
| --- | --- | --- |
| `input` | Path to file or directory to process. | *Required* |
| `-o, --output` | Output directory. Required when `input` is a directory; omit for stdout. | `None` |
| `-f, --format` | Export format: `markdown`, `json`, `both`, or `docx`. | `markdown` |
| `-p, --prompt-mode` | Preset prompt: `text`, `table`, or `formula`. | `text` |
| `--prompt` | Custom model instruction prompt (overrides preset). | `None` |
| `-r, --recursive` | Recursively scan subdirectories for documents. | `False` |
| `--detect-hardware` | Probe system hardware, print recommended backend, and exit. | `False` |
| `--doctor` | Run 6-stage diagnostic checklist (config, hardware, runtime, server, vision probe, layout engine). | `False` |
| `--layout-mode` | Layout pipeline mode: `auto`, `two_stage`, or `single_stage`. | `None` (uses `OCR_LAYOUT_MODE`, default `auto`) |
| `--download-layout` | Download and verify the `PP-DocLayoutV3` ONNX layout model and exit. | `False` |
| `--backend` | Inference backend: `llama-cpp`, `ollama`, or `vllm`. | `llama-cpp` |
| `--endpoint` | OpenAI-compatible API base URL. | `http://localhost:8080/v1` |
| `--allow-remote` | Explicitly permit non-loopback endpoints (see Security). | `False` |
| `--max-pages` | Maximum pages to process per document. | `None` (unlimited) |
| `--dpi` | PDF rasterization DPI (higher = clearer text, higher latency). | `None` (uses `OCR_DPI`, default `100`) |
| `-q, --quiet` | Suppress log messages; emit strictly transcription output. | `False` |
| `-v, --version` | Show program's version number and exit. | `N/A` |

**Supported Input Formats:** `.png`, `.jpg`, `.jpeg`, `.tiff`, `.tif`, `.bmp`, `.webp`, `.pdf`.

**Exit Codes:**
- `0`: Success (all documents processed).
- `1`: Fatal error, network disconnect, or offline abort.
- `2`: Partial failure (some documents failed in a batch run).

### Automation Examples

```powershell
# Diagnostic health check
python -m cli.main --doctor

# Clean piping to file or downstream script (suppressing info logs)
python -m cli.main document.pdf --quiet > output.md

# Batch convert an entire folder recursively to Word documents
python -m cli.main .\scans\ -o .\docx_output\ -f docx --recursive

# High-resolution conversion with a 5-page ceiling
python -m cli.main invoice.pdf -o .\output\ --dpi 150 --max-pages 5
```

### Web UI Server Options (`python -m web`)

The Web UI workspace entrypoint accepts the following flags:

| Flag | Description | Default |
| --- | --- | --- |
| `--host` | Bind interface (strictly enforced loopback). | `127.0.0.1` |
| `--port` | Port number for the Web UI server. | `8000` |
| `--dev` | Allow Vite frontend dev server origins (port 5173). | `False` |
| `--reload` | Auto-reload Uvicorn server on code changes. | `False` |
| `--no-browser` | Prevent auto-launching the Chromium `--app` window in packaged (`frozen`) binaries (`AksaraSight.exe` / `./AksaraSight`) and disable `SSEShutdownSupervisor` auto-shutdown on SSE disconnect. | `False` |

---

## Web API Reference & SSE Contract

AksaraSight exposes a local REST API and Server-Sent Events (SSE) stream via FastAPI (`web/app.py` and `web/orchestrator.py`). All endpoints enforce loopback origin headers.

### Diagnostics & Server Supervision
- `GET /health`: Health check returning server status, backend mode, and endpoint diagnostics.
- `GET /api/doctor`: Returns 6-stage system diagnostics (configuration, hardware, runtime, server reachability, multimodal probe, layout engine).
- `POST /api/doctor`: Triggers a fresh live system diagnostic re-probe.
- `GET /api/server/status`: Current managed server lifecycle state (`offline`, `starting`, `ready`, `error`).
- `POST /api/server/start`: Launches the managed local `llama-server` process with hardware-optimized arguments.
- `POST /api/server/stop`: Stops the local `llama-server` process gracefully.
- `GET /api/server/logs/stream`: SSE stream broadcasting live `llama-server` process stdout/stderr logs.
- `GET /api/hardware/vram`: Real-time GPU VRAM telemetry via in-process NVML offloaded to a worker thread (`asyncio.to_thread`). Accepts optional `?device_index=int` query parameter.

#### Hardware VRAM Telemetry Schema (`GET /api/hardware/vram`)

Query Parameters:
- `device_index` (optional integer >= 0): Target GPU device index. If omitted (`None`), automatically selects the device with the highest total VRAM.

Execution Details:
- Queries NVIDIA Management Library (`nvml.dll` on Windows, `libnvidia-ml.so.1` on Linux) in-process without spawning child CLI processes.
- Offloaded from the FastAPI async event loop to a worker thread via `await asyncio.to_thread(probe_nvml_vram, device_index=device_index)`.

Success Response (NVIDIA GPU with NVML available):
```json
{
  "available": true,
  "device_name": "NVIDIA GeForce RTX 3050 Laptop GPU",
  "device_index": 0,
  "device_count": 1,
  "total_mb": 6144,
  "used_mb": 1536,
  "free_mb": 4608,
  "usage_percent": 25.0,
  "error": null
}
```

Fallback Response (CPU-only, unsupported GPU, or NVML missing):
```json
{
  "available": false,
  "device_name": null,
  "device_index": null,
  "device_count": null,
  "total_mb": null,
  "used_mb": null,
  "free_mb": null,
  "usage_percent": null,
  "error": "NVML library (nvml.dll / libnvidia-ml.so.1) not found"
}
```

### Settings & Configuration
- `GET /api/settings`: Returns the active configuration dictionary (with sensitive paths sanitized).
- `PATCH /api/settings`: Updates mutable runtime parameters (`backend`, `local_endpoint`, `allow_remote`, `runtime_mode`, `managed_backend_override`, `llama_server_path`, `dpi`, `max_image_dimension`, `max_tokens`, `timeout`, `max_retries`, `auto_start_server`, `model_repo`, `layout_mode`).
- `POST /api/dialog/file`: Triggers a native OS file dialog (WinForms on Windows, `zenity`/`kdialog` on Linux, `osascript` on macOS) to select a `llama-server` executable.

### Document Pipeline & Extraction
- `GET /api/documents`: Lists all uploaded documents in the session queue.
- `POST /api/documents`: Multipart upload for documents (`.pdf`, `.png`, `.jpg`, `.jpeg`, `.tiff`, `.tif`, `.bmp`, `.webp`).
- `GET /api/documents/{job_id}/pages/{page}/preview`: Renders and returns a PNG page image preview.
- `POST /api/documents/{job_id}/extract`: Enqueues document extraction with optional JSON payload `{"prompt_mode": "text"|"table"|"formula", "dpi": int, "layout_mode": "auto"|"two_stage"|"single_stage"}` (`dpi` accepts `50–600`; UI presets offer `100`, `150`, and `200`).
- `POST /api/documents/{job_id}/cancel`: Requests cooperative cancellation of an active extraction job (supports optional `?delete_file=true` to delete uploaded file on cancellation).
- `DELETE /api/documents/{job_id}`: Removes a document from the queue and cleans up cached artifacts.

### Artifact Export & Output Management
- `GET /api/documents/{job_id}/export?format=md|json|docx`: Downloads the converted document in the requested format.
- `GET /api/output`: Lists previously exported files in the designated output folder.
- `POST /api/output/open`: Opens the output folder or reveals a specific artifact in the OS file manager (Windows File Explorer, `xdg-open` on Linux, or `open` on macOS; optional payload `{"path": "filename.md"}`).
- `DELETE /api/output/{filename}`: Deletes an exported artifact from the output directory.

### Model & Runtime Management
- `GET /api/model/status`: Returns downloaded status and integrity of PaddleOCR-VL-1.6 model weights, plus a nested `layout_model` object (`repo`, `revision`, `downloaded`, `path`, `total_bytes`, `is_downloading`, `bytes_downloaded`, `percent`, `active_file`, `error`).
- `POST /api/model/download`: Initiates background download of model weights with SHA-256 verification.
- `POST /api/model/download/cancel`: Cancels an active model download while retaining partial files for resumable download.
- `POST /api/layout-model/download`: Initiates background download of the `PP-DocLayoutV3` ONNX layout model (`PaddlePaddle/PP-DocLayoutV3_onnx`, `inference.onnx`, `130,502,049` B) with SHA-256 verification (returns HTTP 202, or HTTP 409 Conflict if already downloading).
- `GET /api/runtime/status`: Returns detection and installation status of managed `llama-server` binaries.
- `POST /api/runtime/download`: Initiates background download and staging of managed llama.cpp runtime archives.
- `POST /api/runtime/download/cancel`: Returns notice that managed runtime download runs to completion/error and does not support mid-flight cancellation.

### Server-Sent Events (SSE) Contract (`GET /api/events`)
The frontend and external scripts subscribe to real-time events over `GET /api/events`:

| Event Name | Payload Schema | Description |
| --- | --- | --- |
| `queued` | `{"job_id": str}` | Emitted when a document enters the extraction queue. |
| `started` | `{"job_id": str, "filename": str, "pages": int, "run_id": str}` | Emitted when OCR begins for a document. |
| `page_progress` | `{"job_id": str, "page_number": int, "total_pages": int, "text": str, "latency": float, "tokens": int, "truncated": bool, "status": str, "error": Optional[str]}` | Emitted as each page finishes rasterization or OCR (`status` reports outcomes such as `"SUCCESS"`, `"PARTIAL"` for non-truncation partial region failures, or `"FAILED"`). |
| `completed` | `{"job_id": str, "pages": int, "total_pages": int, "status": "success" or "partial", "truncated": bool, "truncated_pages": List[int], "status_note": Optional[str]}` | Emitted when full document finishes processing (`status_note` is `None` on full success or describes truncated/partial pages on `"partial"`). |
| `failed` | `{"job_id": str, "error": str}` | Emitted on unrecoverable processing or server disconnection errors. |
| `cancelled` | `{"job_id": str}` | Emitted when a job is cooperatively halted. |
| `model_download_progress` | `{"downloaded": int, "total": int, "bytes_downloaded": int, "total_bytes": int, "percent": float, "speed": float, "is_downloading": bool, "active_file": Optional[str], "error": Optional[str]}` (Note: `"speed"` defaults to `0.0` as `ModelDownloader.get_status()` omits transfer rate; terminal events add `"status"` as `"completed"`, `"cancelled"`, or `"error"`.) | Emitted during GGUF model file retrieval. |
| `layout_model_download_progress` | `{"bytes_downloaded": int, "total_bytes": int, "percent": float, "active_file": Optional[str], "is_downloading": bool, "error": Optional[str]}` (Terminal events add `"status"` as `"completed"`, `"cancelled"`, or `"error"` plus `"downloaded": bool`, and `"completed"` also adds `"repo": str`, `"revision": str`, `"path": Optional[str]`.) | Emitted during `PP-DocLayoutV3` ONNX layout model download. |
| `runtime_download_progress`| `{"installed": bool, "is_downloading": bool, "tag": str, "backend": str, "executable_path": Optional[str], "expected_path": str, "message": str, "bytes_downloaded": int, "total_bytes": int, "percent": float, "part": Optional[int], "total_parts": Optional[int], "error": Optional[str]}` | Emitted during llama.cpp archive download/extraction. |
| `: ping` (comment) | None (raw comment `: ping\n\n`) | Keep-alive heartbeat comment emitted every 15 seconds. |

---

## Configuration & Environment Variables

Settings are loaded from environment variables or a `.env` file via `config/settings.py`. All canonical variables use the `OCR_` prefix (legacy unprefixed variables work with a deprecation warning).

| Variable | Default | Description |
| --- | --- | --- |
| `OCR_RUNTIME_MODE` | `managed` | `managed` (auto-detect and supervise) or `custom` (manual external server). |
| `OCR_MANAGED_BACKEND_OVERRIDE` | `auto` | Force managed backend: `auto`, `cuda`, `vulkan`, or `cpu`. |
| `OCR_LLAMA_SERVER_PATH` | None | Absolute path to `llama-server.exe` (Windows) or `llama-server` (Linux/macOS) when in `custom` mode. |
| `OCR_MODEL_REPO` | `PaddlePaddle/PaddleOCR-VL-1.6-GGUF` | Hugging Face repository for GGUF model weights. |
| `OCR_AUTO_START_SERVER` | `false` | Automatically start the managed server when the Web UI server starts. |
| `OCR_BACKEND` | `llama-cpp` | Inference engine type: `llama-cpp`, `ollama`, or `vllm`. |
| `OCR_ENDPOINT` | `http://localhost:8080/v1` | Local OpenAI-compatible API endpoint URL. |
| `OCR_TIMEOUT` | `60.0` | Network request timeout in seconds. |
| `OCR_MAX_RETRIES` | `2` | Retry attempts on transient network or 5xx/429 errors. |
| `OCR_ALLOW_REMOTE` | `false` | Opt-in to permit non-loopback endpoints. |
| `OCR_DPI` | `100` | Rasterization DPI for PDF pages. |
| `OCR_MAX_PAGES` | None | Global page cap per document (`None` = all pages). |
| `OCR_MAX_IMAGE_DIMENSION` | `2048` | Longest-edge dimension cap (512–8192 px) to protect VRAM. |
| `OCR_MAX_TOKENS` | `4096` | Maximum completion tokens allocated per OCR page (128–16384). |
| `OCR_LAYOUT_MODE` | `auto` | Layout pipeline mode: `auto` (two-stage when `PP-DocLayoutV3` is available, else single-stage), `two_stage`, or `single_stage`. |
| `OCR_OUTPUT_DIR` | `~/Documents/AksaraSight/output` (fallback `~/AksaraSight/output`) | Web UI export directory read directly by `web/app.py:get_output_dir()` (not managed on `Settings` in `config/settings.py`); CLI uses `-o/--output` or stdout. |
| `AKSARA_ENV_FILE` | None | Optional custom path to load environment variables from. |
| `HF_HOME` | None | Hugging Face cache root to discover existing local model weights. |

> **Per-Job Extraction Overrides**: While `OCR_DPI` and `OCR_LAYOUT_MODE` set global defaults, individual document extraction requests (`POST /api/documents/{job_id}/extract`) accept dynamic `dpi` (`50–600`; UI presets offer `100`, `150`, and `200`), `prompt_mode` (`text`, `table`, or `formula`), and `layout_mode` (`auto`, `two_stage`, or `single_stage`) overrides.

A documented template is provided in [`.env.example`](.env.example).

---

## Custom Runtime & Manual Server Setup

If you maintain an independent `llama.cpp`, Ollama, or vLLM deployment, you can configure AksaraSight to connect to your existing instance.

### Running standalone `llama-server`

PaddleOCR-VL-1.6 is a 0.9B parameter vision-language model (licensed under Apache 2.0) requiring both base model weights and multimodal projector weights (`mmproj`):

```powershell
# Option A: Automatic Hugging Face resolution (llama.cpp b11361+ auto-downloads matching mmproj)
llama-server -hf PaddlePaddle/PaddleOCR-VL-1.6-GGUF --host 127.0.0.1 --port 8080 -ngl 99 -c 8192 --parallel 1

# Option B: Local GGUF files (explicit --mmproj is REQUIRED)
llama-server -m path/to/PaddleOCR-VL-1.6-GGUF.gguf --mmproj path/to/PaddleOCR-VL-1.6-GGUF-mmproj.gguf --host 127.0.0.1 --port 8080 -ngl 99 -c 8192 --parallel 1
```

> **VRAM Configuration Tip**: PaddleOCR-VL-1.6 weights total ~1.82 GB (~1.70 GiB; base ~936 MB + mmproj ~882 MB). While `llama-server` defaults to `n_slots=4` and `n_ctx_slot=40192` (which pre-allocates an extra ~2.0 GB of unified KV cache and balloons VRAM to >4.5 GB), launching with `-c 8192 --parallel 1` caps context to 8k tokens and single-slot concurrency, holding active VRAM consumption to ~3.0 GB.

---

## Security, Network Policy & Process Lifecycles

- **Loopback Restriction by Default**: AksaraSight restricts network requests to loopback interfaces (`127.0.0.1`, `localhost`, `::1`). External endpoints require explicit `--allow-remote` or `OCR_ALLOW_REMOTE=true`.
- **Explicit IPv4 Loopback Binding (`--host 127.0.0.1`)**: When spawning managed `llama-server` instances, `ServerManager` passes `--host 127.0.0.1` (`core/server_manager.py`) so the inference server binds only to the local host interface rather than wildcard `0.0.0.0`.
- **Proxy Bypass Prevention (`trust_env = False`)**: HTTP client sessions in `VisionClient` (`core/client.py`) and `ServerManager` (`core/server_manager.py`) set `trust_env = False` to prevent ambient system proxy environment variables (`HTTP_PROXY`, `HTTPS_PROXY`) from intercepting or redirecting loopback traffic.
- **Win32 Job Object Supervision**: On Windows, the managed `llama-server` process runs inside a Win32 Job Object configured with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE (0x2000)`. If the Web UI or CLI process is terminated, the OS kernel terminates child server processes automatically.
- **Cryptographic Verification**: Managed runtime binaries and CUDA support DLLs downloaded from GitHub release assets are verified against pinned SHA-256 digests prior to archive extraction.
- **Zip-Slip Protection**: Directory extraction asserts canonical path boundaries, rejecting archives containing directory traversal attacks (`../`).
- **Decompression Bomb Protection**: Images and PDF pages exceeding ~89.5 million pixels (`MAX_RASTER_PIXELS`) are rejected before rasterization to prevent memory exhaustion from maliciously crafted files.
- **Atomic File Writes**: Exports write to `.tmp` files first, renaming them into place atomically to prevent partial writes. The exporter relativizes paths in JSON output to prevent leaking username paths.

---

## Output Formats & Data Payloads

- **Markdown (`.md`)**: Raw transcription retaining headings, Markdown pipe tables, list hierarchies, and LaTeX inline equations.
- **Word Document (`.docx`)**: Generated via `core/docx_export.py` using OOXML styling. Tables include repeating header rows (`w:tblHeader`) and row-split prevention (`w:cantSplit`). Document styles map headings to native Word levels (`Heading 1–3`), and page breaks are inserted strictly between non-empty scanned pages.
- **Structured JSON (`.json`)**: Contains complete processing metadata matching `OCRResult.to_dict()`. When `auto` mode falls back to single-stage OCR, the root object includes optional `"layout_fallback_reason": str`:
  ```json
  {
    "file_path": "sample.pdf",
    "status": "SUCCESS",
    "total_duration": 5.4,
    "error": null,
    "aborted": false,
    "cancelled": false,
    "page_count": 2,
    "pages": [
      {
        "page_num": 1,
        "status": "SUCCESS",
        "latency": 2.7,
        "markdown": "# Transcribed Heading\n\nContent...",
        "error": null,
        "raw_json": null,
        "truncated": false
      }
    ]
  }
  ```
  In two-stage layout mode, each page's `raw_json` object records layout telemetry and per-region OCR results:
  ```json
  {
    "usage": {"prompt_tokens": 512, "completion_tokens": 128, "total_tokens": 640},
    "pipeline_mode": "two_stage",
    "layout_model": "PP-DocLayoutV3",
    "layout_latency": 0.14,
    "regions_detected": 3,
    "layout_fallback_reason": null,
    "regions": [
      {
        "index": 1,
        "label": "text",
        "category": "text",
        "bbox": [48, 72, 910, 210],
        "confidence": 0.94,
        "reading_order": 0,
        "prompt": "OCR:",
        "status": "SUCCESS",
        "latency": 0.85,
        "truncated": false,
        "error": null
      }
    ]
  }
  ```
  (`regions_truncated` is included only when greater than `0`.)

---

## Performance, Latency & Known Model Quirks

- **DPI vs. Latency Trade-Off**:
  - `100 DPI` (Default, ~1.7 MP): ~2.7s per page on an NVIDIA RTX 3050 Laptop GPU (60W). Works well on clear, standard printed text.
  - `150 DPI` (~3.8 MP): ~5.6s per page. Recommended for dense small-print receipts or low-resolution scans.
  - `72 DPI`: ~1.5s per page. Faster throughput, but may introduce OCR distortion on fine print.
- **Specialized Prompt Modes & Table Parsing**:
  PaddleOCR-VL-1.6 (0.9B VLM, Apache 2.0) routes document transcription through native prompt presets:
  - `text` (`OCR:`): Standard transcription for documents, correspondence, reports, and receipts into clean Markdown and DOCX.
  - `table` (`Table Recognition:`): Transcribes complex, multi-row, and nested tables using OTSL (Open Table Structure Language). AksaraSight's parser converts OTSL directly into semantic HTML and Markdown pipe tables with cell spanning support.
  - `formula` (`Formula Recognition:`): Transcribes mathematical equations and expressions, rendered offline via KaTeX with `repeat_penalty=1.1` to prevent LaTeX repetition loops.
- **Page-Boundary Cancellation**: Active HTTP vision requests cannot be safely terminated mid-transfer without destroying the underlying HTTP connection pool. Cancelling multi-page jobs completes the current in-flight page before stopping.

---

## Logging Architecture & Runtime Diagnostics

### Application File Logging
When running as a packaged desktop application, runtime logs are written directly to disk:
- **Destination**: `%LOCALAPPDATA%\AksaraSight\logs\app.log` on Windows; `$XDG_STATE_HOME/aksarasight/logs/app.log` (defaulting to `~/.local/state/aksarasight/logs/app.log`) on Linux.
- **Log Level Routing**: The root logger is initialized at `INFO` to record operational lifecycle events. To capture troubleshooting details without polluting logs with high-volume third-party library noise (such as `urllib3` or `PIL`), `DEBUG` logging is enabled for internal application namespaces (`web` and `core`). Unhandled crashes are intercepted via `sys.excepthook` and recorded with full tracebacks.
- **Log Rotation Policy**: Log file growth is bounded using a `RotatingFileHandler` configured with a 5 MB maximum file size (`maxBytes=5242880`) and up to 3 backup archives (`backupCount=3`, preserving `app.log.1`, `app.log.2`, and `app.log.3`).
- **Multi-Instance Concurrency on Windows**: Windows enforces mandatory file locks on open file handles. When two application instances run concurrently and share the same log file, log rotation cannot rename active log files (`PermissionError`). Python's logging handler catches this condition internally, deferring rotation until the secondary process releases its handle. Standard single-instance execution rotates logs cleanly without interruption.

### Hardware Pre-Flight & Cold-Start Diagnostics
PaddleOCR-VL-1.6 inference under the default 8,192 token context window (`-c 8192 --parallel 1`) requires approximately 3.0 GB of GPU VRAM. AksaraSight implements early hardware pre-flight checks to alert users before inference begins:
- **Asynchronous Hardware Pre-Warming**: Both the CLI (`cli/main.py`) and Web UI (`web/app.py`) invoke `start_hardware_prewarm()` on cold start. This initializes hardware detection (querying `nvidia-smi` and Vulkan physical devices) on a background daemon thread, populating an in-memory cache without delaying application startup or blocking UI rendering.
- **Low-VRAM Pre-Flight Warning**: When an NVIDIA GPU is detected with less than 3,000 MB of dedicated VRAM, an advisory warning is logged alerting the user that the server may experience CUDA out-of-memory errors or require partial CPU offloading. Checking cached profiles during server startup avoids blocking locks, so the warning evaluates immediately without delaying launch or freezing UI responsiveness.
- **Diagnostic Recommendations (`--doctor`, `--detect-hardware`)**: System health diagnostics recommend >= 3,000 MB dedicated VRAM to leave headroom for OS display compositing. Values below 3,000 MB log a non-blocking advisory note while permitting normal server startup.

---

## Testing, Build Verification & Portable Packaging

### Running the Test Suite
The test suite is configured via `pytest.ini` (`testpaths = tests`). All tests are headless unit, functional, and integration tests covering document ingestion, formatting, hardware detection, model client, Web API routes, and runtime supervision. The suite runs on both Linux and Windows.

Run tests from the repository root:

```powershell
# Run backend Python tests (unit, functional, integration)
pip install -r requirements-dev.txt
python -m pytest

# Run frontend Vitest test suite
cd frontend
npm test
cd ..
```

### Code Style & Linting
CI lints Python with Ruff (`ruff check .`; no Python static type checker is configured or run) and type-checks the TypeScript frontend with `npm run lint` (`tsc --noEmit` in `frontend/`).

### Build Verification Scripts
For standalone binary distributions created with `scripts/build_portable.py` (supporting both Windows and Linux, with optional `AKSARASIGHT_DIST_DIR` or CLI path override):
- `python scripts/verify_frozen_build.py`: Runs 6 checks validating CLI version output, offline hardware detection, input error handling, Web UI desktop server startup and HTTP endpoints, file logging (`%LOCALAPPDATA%\AksaraSight\logs\app.log` on Windows; `$XDG_STATE_HOME/aksarasight/logs/app.log` on Linux), and CLI `--doctor` Layout Engine runtime initialization (`test_cli_layout_engine_runtime`). `build_portable.spec` declares `core.layout` in `all_hiddenimports`, and `scripts/build_portable.py` verifies that `_internal/onnxruntime/capi/` (`onnxruntime_providers_shared*` and `onnxruntime_pybind11_state*`) is bundled in the frozen distribution.
- `python scripts/verify_frozen_docx.py`: Asserts OOXML table structure, `_internal` asset bundling, and performs a 100% AST parity diff between source and frozen DOCX exports.

### Compiling Standalone Portable Distribution
To bundle the application into a standalone portable distribution:
```powershell
# 1. Build React frontend production bundle
cd frontend && npm ci && npm run build && cd ..

# 2. Package standalone distribution
pip install -r requirements-build.txt
python scripts/build_portable.py
```
This produces `dist/AksaraSight-v<version>-windows-x64.zip` (`AksaraSight.exe`, `AksaraSight-CLI.exe`, `_internal/`) on Windows, or `dist/AksaraSight-v<version>-linux-x64.tar.gz` (`AksaraSight`, `AksaraSight-CLI`, `_internal/`) on Linux. Runtime requirements: Windows requires Microsoft Visual C++ v14 Redistributable (2015–2022 / VS 2017–2026) x64 (`VCRUNTIME140.dll`, `VCRUNTIME140_1.dll`, `MSVCP140.dll`) for `onnxruntime`; Linux requires `glibc >= 2.28` (`manylinux_2_28`, such as Ubuntu 20.04+ or RHEL 8+).

In CI, tagged releases (`v*`) run `.github/workflows/release.yml` across decoupled jobs: `build-frontend` compiles `web/static/`, `build-windows` and `build-linux` (built inside `quay.io/pypa/manylinux_2_28_x86_64` with Python 3.12 via `uv`) each package and run `verify_frozen_build.py` and `verify_frozen_docx.py`, and `publish` generates `SHA256SUMS.txt` and creates or updates a draft GitHub Release with an integrity verification table.
