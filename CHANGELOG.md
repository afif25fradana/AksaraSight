# Changelog & Project Evolution

A chronological overview of the development, architecture, security hardening, and releases for **AksaraSight**.

---

## [1.4.0] - 2026-12-09

*Focus: Production engine migration to PaddleOCR-VL-1.6, WinUI 3 desktop workbench redesign, borderless Chromium app-mode launcher, in-process NVML GPU telemetry, vector branding, Linux platform support, and concurrency & reliability hardening.*

### Added
- **PaddleOCR-VL-1.6 Production Engine Migration**: Migrated default vision-language OCR model to `PaddlePaddle/PaddleOCR-VL-1.6-GGUF` (commit `ee64973`, 0.9B VLM, Apache 2.0 license, pinned revision `511b0964`, ~1.82 GB total weights: base ~936 MB + mmproj ~882 MB). Features 8,192 context window, standardized task prompts (`OCR:`, `Table Recognition:`, `Formula Recognition:`), and scoped `repeat_penalty=1.1` to prevent LaTeX repetition loops.
- **OTSL Structured Table Extraction**: Implemented Open Table Structure Language (OTSL) parser in `core/formatter.py` using Python standard library, converting tabular vision output into semantic HTML and Markdown pipe tables with cell spanning support.
- **Desktop App Mode Launcher**: Added standalone borderless window launcher via Chromium/Edge `--app` mode (`web/__main__.py`), configured with user profile isolation (`--user-data-dir`) and first-run suppression.
- **SSE Connection-Tracking Auto-Shutdown**: Added `SSEShutdownSupervisor` in `web/app.py` tracking active browser SSE connections, triggering background server termination after a 10-second debounce window when desktop client windows close.
- **WinUI 3 Dark Mode Workbench**: Redesigned Web UI into a layered WinUI 3 desktop workspace featuring a 48px vertical NavRail, top header action bar, flattened settings cards, and view transitions.
- **In-Process NVML GPU VRAM Telemetry**: Implemented `probe_nvml_vram()` in `core/hardware.py` querying NVIDIA Management Library (`nvml.dll` / `libnvidia-ml.so.1`) in-process, exposed via `GET /api/hardware/vram` offloaded to a worker thread (`asyncio.to_thread`), powering a live color-coded status bar VRAM gauge.
- **Collapsible File Queue**: Added collapsible sidebar queue (`Ctrl+B`) with zero-dimension isolation to maximize preview workspace without layout re-wrapping.
- **Global Keyboard Shortcuts**: Implemented global workspace shortcuts (`Ctrl+1` Workspace, `Ctrl+,` Settings, `Ctrl+B` toggle queue, `Ctrl+Shift+L` live server logs) guarded against active form editing.
- **Offline KaTeX Mathematical Rendering**: Added offline KaTeX math formula preview in the workspace, rendering LaTeX equations without external network requests.
- **Brand Iconography & Multi-Resolution Assets**: Integrated calligraphic "AS" vector eye emblem across NavRail, dual web favicons (`favicon.svg`, 7-frame `favicon.ico`), and generated a 2048x2048 master icon with unsharp-masked downsampling for Windows taskbar and titlebar rendering.
- **Linux x86_64 Platform Support**: Added native support for Linux x86_64 distributions and WSL2, covering hardware probing, runtime downloading, process lifecycle management, desktop integration, and portable packaging.
- **Linux x86_64 Architecture Parity**: Established design baselines governing Linux hardware probing, XDG Base Directory specification compliance, safe tarball extraction, POSIX process group containment, Vulkan-first acceleration, dynamic linker prepending, and dual-OS CI matrix rules.
- **Zero-Subprocess DRM sysfs & sysfs Hardware Probes**: Added native Linux GPU vendor and VRAM probing via `/sys/class/drm/card*/device/vendor` (`0x10de` NVIDIA, `0x1002` AMD, `0x8086` Intel) and Python standard library `platform.processor()` / `platform.machine()` for CPU detection, with opportunistic `nvidia-smi` telemetry when installed on PATH.
- **Safe Tarball Extraction with Symlink Quarantine (`safe_extract_tar`)**: Implemented secure `.tar.gz` runtime extraction in `core/runtime_manager.py` with Tar-Slip path traversal defense, pre-existing symlink unlinking in Pass 1, relative symlink boundary enforcement, top-level wrapper unnesting (`llama-b<build>/`), and `0o755` executable permissions for binaries and shared libraries (`.so`, `.so.*`).
- **POSIX Process Group Containment (`ServerManager`)**: Implemented process group isolation using `start_new_session=True` without `preexec_fn` fork hazards, terminating child and grandchild process trees via `os.killpg(pgid, SIGTERM)` with escalation to `SIGKILL` on timeout, guarded by `pgid > 1` and `proc.poll() is None`.
- **Dynamic Linker (`LD_LIBRARY_PATH`) Isolation & Prepending**: Prepended managed runtime binary directories to `LD_LIBRARY_PATH` during server spawn and binary validation with strict sanitization against empty elements (`::`), trailing colons, and relative paths.
- **Linux Desktop & WSL2 Host Integration**: Added native file picker integration via `zenity` (with fallback to `kdialog`), folder reveal via `xdg-open` with return code validation, and headless WSL2 browser host bridging (`wslview -- <url>` and `powershell.exe Start-Process '{safe_url}'` with single-quote escaping and URL scheme validation).
- **Portable Linux `.tar.gz` Packaging (`scripts/build_portable.py`)**: Added automated packaging of Linux ELF portable binaries (`AksaraSight` and `AksaraSight-CLI`) into `AksaraSight-v<version>-linux-x64.tar.gz` rooted at `AksaraSight/` with normalized root ownership (`uid=0, gid=0`) and `0o755` executable modes.
- **Dual-OS CI Matrix & Release Pipeline (`.github/workflows/tests.yml`, `weekly.yml`, `release.yml`)**: Pinned Windows (`test-windows`) and Linux (`test-linux`) CI jobs to Python 3.12 with `--cov-fail-under=89` parity across both `tests.yml` and `weekly.yml`, added `verify-portable-build-linux` in `quay.io/pypa/manylinux_2_28_x86_64` via `uv`, and decoupled `release.yml` into `build-frontend`, parallel `build-windows` and `build-linux` (running `verify_frozen_build.py` and `verify_frozen_docx.py`), and an atomic draft `publish` job generating `SHA256SUMS.txt` (with `workflow_dispatch` support for build-only verification).
- **Dependabot Auto-Merge Hardening (`.github/workflows/dependabot-automerge.yml`)**: Scoped workflow execution to `github.event.pull_request.user.login == 'dependabot[bot]'`, added per-PR concurrency cancellation, and captured `gh pr merge` stderr to warn on benign branch-protection status messages while failing on unexpected errors.
- **Two-Stage `PP-DocLayoutV3` ONNX Layout Pipeline (`core/layout.py`)**: Added optional Stage 1 CPU layout detection using `onnxruntime` (`CPUExecutionProvider`) with `PaddlePaddle/PP-DocLayoutV3_onnx` (`inference.onnx`, `130,502,049` B, pinned revision `46bbdf18`) via `LayoutModelDownloader`, routing detected reading-order regions to Stage 2 VLM OCR with automatic `single_stage` fallback in `auto` mode.
- **Layout Mode Controls (CLI, Web API, Settings UI, & SSE)**: Added `--layout-mode {auto,two_stage,single_stage}` and `--download-layout` CLI flags, `OCR_LAYOUT_MODE` configuration, `layout_mode` support in `PATCH /api/settings` and `POST /api/documents/{job_id}/extract`, `layout_model` status in `GET /api/model/status`, `POST /api/layout-model/download` (HTTP 202 / 409), `layout_model_download_progress` SSE events, and Settings UI controls (`Layout Analysis Mode` selector and `PP-DocLayoutV3` model card).
- **6-Stage Diagnostics & Frozen `onnxruntime` Verification**: Extended `--doctor` and `GET /api/doctor` with Stage 6 (`Layout Engine`), added `onnxruntime/capi` and `core.layout` bundling checks to `scripts/build_portable.py`, and added check `[6/6]` (`test_cli_layout_engine_runtime`) to `scripts/verify_frozen_build.py`.
- **Third-Party Notices & Portable Archive License Bundling**: Added version-agnostic `THIRD_PARTY_NOTICES.txt` covering bundled Python, PyInstaller, and frontend runtime dependencies, and staged `LICENSE` and `THIRD_PARTY_NOTICES.txt` at the root of Windows `.zip` and Linux `.tar.gz` portable archives.

### Changed
- **VRAM Diagnostic Baseline**: Calibrated recommended GPU VRAM threshold to 3.0 GB (3,000 MB) for an 8k context window; updated low-VRAM pre-flight warning to fire when detected VRAM is below 3,000 MB.
- **Model Downloader SHA-256 Digest Alignment**: Pinned cryptographic SHA-256 verification in `core/model_manager.py` to PaddleOCR-VL-1.6 weights, enforcing startup integrity checks and safe legacy model directory pruning.
- **XDG Base Directory Compliance on Linux**: Mapped models and runtime weights to `$XDG_DATA_HOME/aksarasight/` (`~/.local/share/aksarasight/`), application logs to `$XDG_STATE_HOME/aksarasight/logs/app.log`, web uploads to `$XDG_DATA_HOME/aksarasight/web_uploads/`, and frozen settings fallback to `$XDG_CONFIG_HOME/aksarasight/settings.env`.
- **WAI-ARIA APG Tabs Implementation**: Upgraded preview tabs in `ExtractedTextPanel.tsx` to WAI-ARIA APG 1.2 Tabs standard with roving `tabIndex`, cyclic arrow key navigation, and concurrently mounted tabpanels to maintain valid `aria-controls` targets.
- **Platform-Specific Subprocess Kwargs Isolation**: Forwarded `creationflags=CREATE_NO_WINDOW` strictly on Windows (`sys.platform == "win32"`), omitting the keyword on POSIX.
- **Consolidated Asset Resolution**: Removed function aliases `resolve_required_asset_names`, `package_archive`, and `package_zip_archive`, removed unused constant `_EXE_NAME`, and updated test callers across test suites.
- **Host Acceleration Diagnostics**: Added dynamic runtime diagnostics probing `libgomp.so.1` and `libvulkan.so.1` via `ctypes.CDLL` with distro remediation guidance in `core/diagnostics.py`.
- **Non-Truncation `PARTIAL` Page Status Reporting**: Extended `page_progress` SSE payloads with `status` and `error` fields to surface `PARTIAL` page outcomes when individual regions fail in two-stage mode without truncation.

### Fixed
- **SSE Terminal Event Eviction on QueueFull**: Implemented `_safe_enqueue_event` in `web/orchestrator.py` evicting non-terminal events when queue capacity is reached, so terminal `completed`, `failed`, and `cancelled` events are not dropped.
- **Model Download Concurrency Lock (HTTP 409)**: Guarded `POST /api/model/download` with HTTP 409 Conflict when local inference server is starting or ready, preventing Windows NTFS file-lock collisions (`[WinError 32]`).
- **Windows TCP RST on HTTP 404 Requests**: Hoisted `Content-Length` parsing and drained unread incoming request bytes (`self.rfile.read(...)`) on HTTP 404 paths in loopback mock servers (`FakeOpenAIHandler`, `FakeOCRHandler`), eliminating `[WinError 10054]` Winsock resets on Windows.
- **Mock Model Fixture & Frozen DOCX Parity Alignment**: Aligned test fixtures, mock models, and `scripts/verify_frozen_docx.py` `/models` responses to `PaddlePaddle/PaddleOCR-VL-1.6-GGUF` while preserving backwards compatibility across legacy wire helpers and cross-platform frozen binary paths.
- **Shortcut Typing Isolation**: Guarded NavRail keyboard shortcuts against active user typing in input, textarea, select, or contentEditable elements.
- **PID Recycling Guard in POSIX Termination**: Guarded `os.killpg()` against recycled PIDs and invalid groups by requiring `proc.poll() is None` and `target_pgid > 1`.
- **WSL PowerShell Browser Opening Command Injection**: Replaced raw string interpolation with URL scheme validation (`urllib.parse.urlsplit`), control character rejection, and single-quote doubling (`safe_url = url.replace("'", "''")`).
- **Archive Symlink Following & File Overwrite in `safe_extract_tar`**: Prevented pre-existing symlinks in the target directory from being followed during regular file and directory extraction.
- **Unmanaged Stream Resource Leak in Archive Extraction**: Wrapped `f_in` member extraction in a context manager (`with f_in, open(...)`), preventing dangling file descriptors on I/O write failures.
- **Redundant Legacy Model Migration Loop**: Ensured `_migrate_legacy_models` removes empty legacy directories on zero files, preventing redundant filesystem scans on repeated application startup.
- **Read-Only Executable Parent `.env` Detection**: Fixed frozen Linux settings resolution by checking `exe_env.parent.exists() and not os.access(exe_env.parent, os.W_OK)`, preventing XDG fallback when executable directory is not present on disk in mock test environments.
- **Mock-Safe Desktop Shell Return Code Evaluation**: Evaluated `xdg-open` return code safely without breaking under bare `unittest.mock.patch` objects lacking integer return codes.
- **OTSL & DOCX Multi-Table Fidelity**: Hardened OTSL table parsing and DOCX multi-table export fidelity (`core/formatter.py`, `core/docx_export.py`) and aligned `PP-DocLayoutV3` recall threshold, sliver floor, and overlap filtering (`core/layout.py`).
- **Layout Detector Caching & Path Invalidation**: Deferred caching of the layout detector instance until ONNX session initialization succeeds and invalidated cached instances when the model path changes.
- **Layout Inference Error Mapping**: Mapped ONNX Runtime `session.run()` failures to `LayoutUnavailableError`, preserving `single_stage` fallback in `auto` mode and fail-closed behavior in `two_stage` mode.
- **Download State & Cancellation Lock Synchronization**: Synchronized download state initialization and cancellation flag reset under `_state_lock` before returning HTTP `202` on download requests.

---

## Milestones

### v1.3.3: Run-Token Queue Isolation, Client Parameter Snapshotting & Release Automation (November 3, 2026)
*Focus: Run-token queue isolation, in-flight client configuration snapshotting, fail-closed downloader lifecycles, atomic export sanitization, release workflow automation, and modular test decomposition.*

### Added
- **Automated Maintenance Pipeline, Cross-OS Coverage Governance, and CI Bundle Synchronization**: Established CI policies for Dependabot auto-merge workflows, branch protection status check gates, cross-OS coverage thresholds, and decoupled static bundle compilation.
- **Concurrency Governance, Run-Token Queue Isolation, and Wire Contract Synchronization**: Established concurrency invariants for run-token queue tracking, in-flight client parameter isolation, advisory lock retention on Windows NTFS, and fail-closed downloader lifecycles.
- **Modular Web Test Suite Decomposition**: Split the monolithic `tests/test_web_api.py` into 7 modular domain-focused suites (`test_web_security.py`, `test_web_settings.py`, `test_web_downloader.py`, `test_web_server.py`, `test_web_entrypoint.py`, `test_web_export.py`, `test_web_documents.py`) with shared fixtures in `tests/web_fixtures.py`.
- **Downloader Failure & Cancellation Test Coverage**: Added dedicated integration tests in `tests/test_web_downloader.py` covering model download cancellation/error branches and runtime download archive failure paths.
- **Frontend Error Recovery & Preview Tests**: Added Vitest test suites for `ErrorBoundary` component recovery and `DocumentPreviewPanel` zoom bounds, pagination, and raster fallback.
- **Win32 Job Object Failure Branch Tests**: Added unit tests covering Win32 API failure paths (`CreateJobObjectW`, `SetInformationJobObject`, `AssignProcessToJobObject`) and non-Windows stubs in `core/job_object.py`.

### Changed
- **In-Flight Client Parameter Snapshotting & Scoped Settings Guard**: Added optional `endpoint`, `timeout`, and `max_retries` kwargs to `VisionClient.complete()` and snapshotted parameters per document call in `OCREngine.process_document()`. Scoped the HTTP 409 guard on `PATCH /api/settings` strictly to server-restarting configuration keys while jobs are in flight.
- **Release Workflow Hardening & Frontend Freshness Guard**: Inserted `actions/setup-node@v7` (Node.js 22) into `.github/workflows/release.yml` to compile `frontend/` before portable packaging; eliminated multiline argument limits by passing release notes via `--notes-file`; generated clean Unix LF `.sha256` files without UTF-8 BOM; and made release publishing idempotent via `gh release upload --clobber`.
- **Scoped DEBUG Logging Hierarchy**: Configured internal `web` and `core` loggers at `logging.DEBUG` level in `_setup_frozen_logging()` while maintaining `root_logger` at `logging.INFO`.
- **Windows Instance Lock Retention**: Retained the 0-byte `.instance.lock` file on disk during application shutdown, preventing Windows file sharing conflicts (`[WinError 32]`) when restarting the app rapidly.
- **CI Workflow Security & Job Decoupling**: Downgraded `lint` workflow permissions from `contents: write` to `contents: read`, upgraded `astral-sh/ruff-action` to v4.1.0 (running natively on Node.js 24 with immutable releases), calibrated static bundle drift notices for developer pushes, and extracted static asset auto-sync into a separate `sync-static-bundle` job strictly gated on Dependabot push events.
- **Cross-OS Test Coverage Thresholds**: Calibrated test coverage thresholds to 86% across platforms in `.coveragerc` and 89% on Windows CI jobs to account for Win32-specific platform code.
- **SSE Lifecycle Contract Synchronization**: Aligned SSE broadcast schemas in `TECHNICAL.md` with runtime payloads, including `bytes_downloaded` and verified schema field types for model and runtime progress events.
- **Automatic Hardware Prewarming**: Initiated background hardware detection and pre-warming during application lifespan startup in `web/app.py` when loopback is enabled.

### Fixed
- **Queue & Cancellation Races in Web Orchestrator**: Replaced plain string queue tracking with `QueueToken` tuple `(job_id, run_id, cancel_event)` in `web/orchestrator.py`, permitted re-enqueueing during cancelled `PROCESSING`, and guarded `on_progress` updates so dying in-flight page completions cannot corrupt re-enqueued runs.
- **Worker Execution Parameter Snapshotting**: Isolated execution parameters (`run_dpi`, `run_prompt_mode`, `run_cancel_event`) within the worker lock in `web/orchestrator.py`, keeping cancelled jobs and re-enqueued runs isolated in parameters and cancellation tokens.
- **Frozen Windows Entrypoint Multiprocessing Support**: Added `multiprocessing.freeze_support()` at frozen CLI and Web UI entrypoints to prevent spawned helper processes from re-executing `main()`.
- **Downloader Permanent 409 Deadlock**: Wrapped `ModelDownloader._execute_download()` in a top-level `try...except...finally` block resetting `self.is_downloading = False` under all filesystem or network exceptions.
- **Server Ownership Drift & Backend Verification Invalidation**: Synchronized `app.state.server_managed = False` when server ownership transitions away from managed mode, and wired `server_manager.on_lifecycle_change = app_engine.invalidate_backend_verification`.
- **Output Path Leak & Atomic Export Replacement**: Relativized source paths against `target_upload_dir` instead of output directories in JSON exports, wrote exported artifacts atomically via temporary `.tmp` files and `os.replace`, and enforced extension allowlists and symlink rejection on `DELETE /api/output/{filename}`.
- **Page Preview 404 Preflight Alignment & Doctor Check Diagnostics**: Caught `FilePreflightError` alongside `FileNotFoundError` in `GET /api/documents/{job_id}/pages/{page_num}/preview` returning HTTP 404, and normalized `DiagnosticCheck` fallback serialization so `SettingsView.tsx` correctly renders hardware acceleration details.
- **Test Mock Fidelity & State Integrity**: Updated `MockEngine.process_document` to return an aborted `OCRResult` matching production engine behavior rather than raising `ServerOfflineError`, updated `MockModelDownloader` to fail closed and respect cancellation, removed artificial manual status mutations in `test_reextraction_resets_run_id_and_progress`, and eliminated duplicate test cases.
- **Fatal PowerShell Here-String Crash in Release Workflow**: Resolved `WhitespaceBeforeHereStringFooter` syntax error in `.github/workflows/release.yml` by replacing indented here-strings with deterministic file-based table generation.
- **Dependabot GraphQL Auto-Merge Rejection**: Configured GitHub Branch Protection Rules on `main` requiring core status checks with `enforce_admins: false`, allowing deferred auto-merge for non-major updates.
- **Dependabot Auto-Merge Fallback**: Added fallback error handling in `dependabot-automerge.yml` to prevent unhandled GraphQL API errors from halting CI runs.
- **Process-Global Logging State Teardown**: Encapsulated frozen logging test execution within a scoped context manager in `tests/web_fixtures.py`, closing and restoring root and internal loggers and redirected std streams deterministically.

### v1.3.2: Deterministic Cleanup, Path Sanitization & API Resilience (October 29, 2026)
*Focus: Deterministic network and process lifecycle cleanup, local path redaction in exports, event loop offloading, and pre-release stability hardening.*

### Added
- **OCREngine Context Manager Lifecycle**: Implemented `__enter__` and `__exit__` protocols on `OCREngine` in `core/engine.py`, providing automatic session cleanup on scope exit.

### Changed
- **Async Hardware Profiling in Runtime Download**: Offloaded `get_cached_hardware_profile(blocking=True)` inside `post_runtime_download` in `web/app.py` via `await asyncio.to_thread(...)`, preventing event loop latency spikes during cold-start hardware detection.
- **API Documentation Synchronization**: Aligned `TECHNICAL.md` with active mutable settings keys and standardized JSON response models.

### Fixed
- **Local Path Sanitization in Export Notices**: Export notices in Markdown and DOCX documents generated for failed extraction jobs now redact local filesystem paths via `sanitize_export_error()`, matching the path isolation standard of JSON exports.
- **HTTP Header Injection & Protocol Protection**: Stripped carriage return (`\r`) and newline (`\n`) characters from error messages before populating the `X-Output-Persist-Error` response header, preventing ASGI header formatting failures.
- **Graceful Oversized Image Preview Handling**: Added explicit handling for `OversizedImageError` in `GET /api/documents/{job_id}/pages/{page_num}/preview`, returning an HTTP 422 with sanitized diagnostics instead of unhandled 500 tracebacks.
- **Deterministic HTTP Session & Subprocess Pipe Cleanup**:
  - Bound `run_diagnostics()` (`POST /api/doctor`), `cli/main.py`, and application shutdown lifespan in `web/app.py` with explicit `engine.close()` calls in `finally:` blocks, deterministically releasing underlying `requests.Session` socket connection pools.
  - Ensured ephemeral HTTP sessions created during release asset metadata fetching and asset verification in `core/runtime_manager.py` are explicitly closed in `finally:` blocks.
  - Closed `proc.stdout` stream pipes explicitly in `ServerManager.stop()`'s `finally:` block for deterministic subprocess pipe cleanup.
- **Test Harness Output Isolation**: Added session-scoped temporary directory isolation in `tests/conftest.py` with immediate teardown cleanup, preventing test export artifacts from polluting the user's local Documents folder during test runs.

### v1.3.1: Concurrency Hardening, Settings Decoupling & UI Polish (October 23, 2026)
*Focus: Concurrency & thread safety hardening, settings decoupling, SSE lifecycle streaming, zero-dependency focus trapping, and desktop workspace polish.*

### Added
- **Real-Time Model Download SSE Streaming**: Background model downloads now emit a terminal completion event (`model_download_progress`) over Server-Sent Events (SSE). The frontend UI immediately updates the status badge to "Verified Local Weights" without requiring a manual browser refresh.
- **Tailwind CSS v4 Design Tokens**: Registered custom cubic-bezier easing tokens (`--ease-tactile: cubic-bezier(0.16, 1, 0.3, 1)` and `--ease-smooth: cubic-bezier(0.25, 1, 0.5, 1)`) and keyframe definitions (`shimmer`, `modal-window-out`, `dropdown-unpop`) in `@theme`.
- **Micro-Interactions & Visual Polish**: Added animated modal exit transitions for `OutputFolderModal` and `ServerLogsModal`, a raster reveal transition on document preview changes, a rotating `RefreshCw` spinner during server status changes, a pulsing radar dot on engine startup, and an indeterminate translucent shimmer sweep on progress bars.
- **React 19 Error Boundary**: Wrapped the workspace root in an Error Boundary with retry support, preventing unexpected rendering errors from crashing the UI.

### Changed
- **Engine Reconfiguration & Settings Decoupling**: Introduced `OCREngine.reconfigure(settings)` to eliminate router monkey-patching of client internals in `web/app.py`, decoupled circular runtime probes in `config/settings.py` by relocating binary path resolution to `core.runtime_manager.resolve_effective_server_path()`, and offloaded synchronous output file directory scans in `web/app.py` via `await asyncio.to_thread()` to prevent event loop stalls.
- **DPI Resolution Card Buttons**: Replaced the continuous range slider and static text boxes in Settings with a 2x2 grid of tactile Card Buttons (72, 100, 150, 200 DPI). Each card includes a radio indicator, active ring, and `active:scale-[0.98]` depress feedback.
- **Bidirectional Settings Synchronization**: Workspace scan resolution adjustments now synchronize bidirectionally with global settings via `PATCH /api/settings`, keeping workspace controls and configuration options aligned.
- **CI Static Bundle Sync Scoping**: Scoped the GitHub Actions frontend bundle auto-sync workflow strictly to Dependabot PR merges on `main`. Regular developer pushes no longer trigger bot auto-commit loops or cross-OS minification variances.

### Fixed
- **Job Cancellation Race Condition & Resource Lifecycle**: Synchronized job cancellation and worker state transitions under `self._lock` in `web/orchestrator.py`, converted `_PDFIUM_LOCK` to `threading.RLock()` in `core/pipeline.py` to prevent generator GC deadlocks, pinned `nvcuda.dll` loading to System32 in `core/hardware.py`, and ensured explicit subprocess pipe and Win32 Job Object cleanup on termination in `core/server_manager.py`.
- **Server Start/Stop Event Loop Non-Blocking Execution**: Wrapped synchronous `ServerManager.start()` and `stop()` in `web/app.py` (both in `/api/server/stop` and `PATCH /api/settings`) with `await asyncio.to_thread(...)`, preventing brief event loop freezes during inference engine startup, shutdown, and settings re-configuration.
- **Orchestrator Page Data Thread Synchronization**: Guarded `job.pages_data` mutations with `self._lock` and snapshot iterations with safe shallow `list()` copies in `WebOrchestrator`, preventing concurrent dictionary mutation race conditions during active extractions.
- **Subprocess Environment Isolation & Proxy Purging**: Explicitly sanitized child process environment in `core/server_manager.py` by purging host proxy variables (`HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`) and enforcing `NO_PROXY="*"`.
- **Modal Dialog Keyboard Focus Trapping & Return Focus**: Implemented a lightweight zero-dependency `useFocusTrap` hook across `OutputFolderModal`, `ServerLogsModal`, and `SettingsView`, enforcing WAI-ARIA tab containment, initial focus, and return focus upon dialog dismissal (WCAG 2.1.2 & 2.4.3).
- **Exported Files Keyboard Accessibility**: Enabled keyboard focus and selection (`Enter` and `Space`) on exported output file items in `OutputFolderModal.tsx`.
- **Responsive Workspace Panel Scrolling**: Configured `<main>` with `overflow-y-auto lg:overflow-hidden` and added minimum heights on workspace panels, preventing preview and text panels from being clipped on screen widths narrower than 1024px.
- **Theme Toggle View Transition Collision**: Fixed an issue where explicit `viewTransitionName: 'tab-view'` on `<main>` and settings containers caused browser View Transitions to clip and tear the document-wide circular ripple mask. The View Transitions API is now reserved exclusively for the full-viewport theme toggle.
- **Theme Switch Knob Glide**: Re-synchronized `.theme-checkbox::before` translation timing (`0.35s ease`) with the switch background gradient, restoring smooth knob motion.
- **Export Dropdown Hover Stability**: Removed an aggressive `onMouseLeave` auto-collapse listener on the Export dropdown in `ExtractedTextPanel`, keeping the menu open until option selection, Esc key, or click-outside.
- **WCAG AA Color Contrast**: Adjusted muted text and badge color tokens in dark mode to achieve 12.5:1 contrast ratios, exceeding WCAG AA minimums (4.5:1).

---

### v1.3.0: Web UI & Portable Distribution (October 20, 2026)
*Focus: Browser-based local workspace Web UI, managed runtime downloader, per-job DPI routing, and portable Windows distribution.*

- **Local Web UI (`web/`, `frontend/`)**: Added browser-based local workspace powered by FastAPI and React. Serves from loopback (`http://127.0.0.1:8000`) with real-time SSE progress streaming, multi-file queue ingestion, side-by-side original scan inspection, and batch artifact export (.md, .json, .docx).
- **Per-Job Extraction Options (`frontend/`, `web/`)**: Added popover options to configure extraction prompt mode (`text`, `table`, `formula`) and rasterization resolution (`100 DPI` default, `150 DPI` high detail) per document.
- **Retired Native Desktop GUI (`gui/`)**: Removed legacy CustomTkinter desktop interface (`gui/`) and Tkinter dependencies (`customtkinter`, `tkinterdnd2`) from `main`. The native desktop GUI remains preserved on the `release/1.2` branch.
- **Managed Runtime**: Bumped pinned llama.cpp runtime from `b10930` to `b11361` for Windows (CUDA 12.4, CPU, Vulkan) with SHA-256 verification, fail-closed staging, and actionable missing-VC++ detection. Users upgrading from v1.2.x must click "Download Runtime" once in Settings to install the new build. Existing `b10930-cuda` folders in `%LOCALAPPDATA%\AksaraSight\runtimes\llama-cpp\` are retained on disk and can be removed manually to reclaim space.
- **Portable Distribution**: Self-contained Windows portable package (`AksaraSight-v1.3.0-windows-x64.zip`) bundling both `AksaraSight.exe` (Web UI launcher) and `AksaraSight-CLI.exe` (console tool) with zero Python prerequisites.
- **Security & Port Pinning**: Strict loopback security middleware enforcing 127.0.0.1 binding, DNS rebinding protection, Sec-Fetch-Site origin verification, and dev port whitelisting (5173).
- **Reliability & Queue Hardening**: Guarded background orchestrator worker thread against silent loop exit, added SSE error broadcasting for background model download failures, and eliminated mock state handlers.
- **Python Floor**: Raised minimum supported Python version from 3.10 to 3.12 following Python 3.10 EOL; updated CI test matrix to Python 3.12 and 3.14.
- **CI & Workflow Modernization**: Removed Xvfb and Tkinter dependencies from Linux CI matrix legs; headless test suite now runs directly under Python.
- **Dependencies**: Updated `requests` to `~=2.34.2` and `python-dotenv` to `~=1.2.4`.

### v1.2.1: Diagnostics & Maintenance Update (October 5, 2026)
*Focus: Runtime diagnostics, logging architecture, hardware pre-flight warnings, export collision isolation, and configuration persistence.*
- **Added**: A startup warning when a CUDA graphics card reports less than ~2.2 GB of total video memory, so likely out-of-memory problems are easier to spot. It doesn't slow down app launch.
- **Added**: When connecting to an already-running local server, AksaraSight now warns if that server is serving a different model than the one configured.
- **Added**: Desktop diagnostic logs rotate automatically (5 MB per file, up to 3 backups) and include more detail from the app itself.
- **Improved**: When starting its own local server, AksaraSight now prefers the vision projector file that matches the model's quantization.
- **Fixed**: Export file names are only checked against existing files of the same format, so other file types in the folder no longer cause unexpected numbered suffixes.
- **Fixed**: Saving settings now correctly handles values containing apostrophes.
- **Fixed**: Window minimum size and action bar layout now prevent buttons and banners from clipping when the window is resized to its minimum width.

---

### v1.2.0: GUI Modularization, Architecture Consolidation & Test Expansion (October 1, 2026)
*Focus: Desktop GUI modularization into dedicated controllers, test suite expansion, server manager lifecycle lock hardening, and documentation sanitization. (Architectural consolidation; no breaking changes).*
- **Modular GUI Controllers (`gui/`)**: Extracted 7 dedicated, testable controller modules from `gui/app.py`:
  - `QueueManager` (`gui/queue_manager.py`): Queue item state, list selection, and batch ingestion.
  - `ExportController` (`gui/export_controller.py`): Single and batch artifact exports, cooldown state machines, and export threads.
  - `ServerUIController` (`gui/server_controller.py`): Health polling cadence, status pill visual states, and server actions.
  - `WorkerCoordinator` (`gui/worker_coordinator.py`): Background task dequeueing, boundary settings staging, and result dispatch.
  - `ImagePreviewController` (`gui/image_preview.py`): On-demand page preview rendering, pagination, and rasterization.
  - `MarkdownHighlighter` (`gui/preview_highlighter.py`): Real-time preview syntax highlighting.
  - `SecurityConfirmationDialog` (`gui/security_dialog.py`): Remote endpoint opt-in confirmation.
  - Core helper `Win32JobObject` (`core/job_object.py`): OS process containment with `KILL_ON_JOB_CLOSE`.
  - Reduced `gui/app.py` from ~2,700 lines down to 1,497 lines, with all temporary migration facades cleanly removed.
- **Test Suite Expansion**: Expanded automated test coverage across dedicated controller unit tests and build hygiene tests, passing across Windows (Python 3.10 & 3.14) and Linux headless matrix legs.
- **Server Lifecycle Concurrency Hardening (`core/server_manager.py`)**: Introduced `_lifecycle_lock` to serialize process start/stop lifecycles across blocking process termination, freeing `_lock` to guard state snapshots without deadlock risk during concurrent stdout draining.
- **DOCX Nested List & Image Node Support (`core/docx_export.py`)**: Added recursive AST rendering for deeply nested bullet/ordered lists with depth indentation, and converted image AST nodes into clean visible placeholders.
- **CI Matrix & Dependency Pinning**: Added Python 3.10 to the GitHub Actions test matrix alongside 3.14; pinned direct dependencies across runtime, dev, and build manifests.
- **Documentation**: Cleaned up module docstrings and updated technical architecture guides.

---

### v1.1.1: Maintenance, Test-Suite Hardening & Documentation Synchronization (September 22, 2026)
*Focus: Release readiness, version alignment, batch CLI assertion hardening, and documentation synchronization. (Patch/hardening; no breaking changes).*
- **Version Alignment (`core/constants.py`)**: Bumped single-source-of-truth application version to `1.1.1` across runtime, CLI version banner, frozen executable metadata, and verification suites.
- **Batch CLI Fast-Fail Assertion (`cli/main.py`)**: Replaced unreachable dead exit code check (`if has_aborted: return 1`) following the batch execution loop with an explicit assertion (`assert not has_aborted, "unreachable: aborted batch jobs must fail fast and return early"`), so aborted batch runs exit early.
- **Documentation**: Updated test counts and documentation across repository guides following recent test additions.

---

### Test Suite Improvements & Golden Fixtures (September 20, 2026)
*Focus: End-to-end integration testing, downstream mock alignment to real GLM-OCR wire responses, batch CLI fast-fail verification, and Word (.docx) export AST coverage. (Internal/test infrastructure; no user-facing behavior change).*
- **Shared Wire Fixture Helpers (`tests/fixture_helpers.py`)**: Centralized wire-accurate GLM-OCR completion response generation via `load_real_glm_ocr_response()` and `load_real_glm_ocr_error_response()`, aligning downstream mocks across `tests/test_engine.py` and `tests/test_cli.py` with real wire schema.
- **Batch CLI Functional Coverage (`tests/test_cli.py`)**: Added test coverage for multi-file progress banner reporting (`[1/3] ... -> SUCCESS`), fail-fast abort on server disconnection (preventing subsequent documents from starting), quiet flag banner suppression, single-file zero-page stderr reporting, missing stdout buffer error handling, and recursive directory discovery.
- **True End-to-End Loopback TCP Integration Test (`tests/test_engine.py`)**: Implemented unmocked E2E integration test exercising `pypdfium2` PDF synthesis -> `OCREngine` -> `VisionClient` -> live TCP loopback `HTTPServer` -> atomic disk export via `save_artifacts()`. Achieved 100% statement coverage on `core/engine.py` alongside `engine.close()` lifecycle coverage.
- **DOCX CommonMark/GFM AST Fidelity Coverage (`tests/test_docx_export.py`)**: Added targeted unit tests covering GFM table cell horizontal alignment (`WD_ALIGN_PARAGRAPH.LEFT/CENTER/RIGHT`), rich inline cell styling (bold, italic, strikethrough, code run), paragraph softbreak vs hardbreak separation, empty and 0-column table handling, unrecognized AST node fallback, and mixed-status multi-page break boundary fidelity.
- **Gitignore Coverage Pattern Tightening (`.gitignore`)**: Tightened coverage exclusion pattern to `.coverage` and `.coverage.*`, keeping `.coveragerc` tracked.

---

### Retry Handling & Golden Response Fixtures (September 20, 2026)
*Focus: Test suite cleanup, dead code removal, live GLM-OCR response fixture capture, and mock schema alignment. (Internal/test infrastructure; no user-facing behavior change).*
- **Cleaned Up Retry Loop (`core/client.py`)**: Removed unreachable fallback code and unused variables after the retry loop, and added an assertion for unexpected loop exits.
- **Live GLM-OCR Response Fixtures (`tests/fixtures/`)**: Spun up local managed `llama-server` (CUDA b10930) with `GLM-OCR-Q8_0.gguf` and `mmproj`; captured empirical wire responses (`real_glm_ocr_response.json` and HTTP 400 error `real_glm_ocr_error_response.json`) to serve as golden references for test mocks.
- **GUI Mock Schema Alignment (`tests/test_gui.py`)**: Corrected mock `VisionClient.complete()` return value from an invalid `{"choices": []}` array to a valid single-choice response schema matching real wire output.

---

### v1.1.0: Microsoft Word (.docx) Export & GFM Table Prompt Hardening (September 17, 2026)
*Focus: Native Word document generation from OCR CommonMark/GFM AST, tabular formatting fidelity, write-path sanitization widening, and frozen bundle distribution. (Additive; no breaking changes).*
- **Native DOCX Export Engine (`core/docx_export.py`)**: Implemented pure-Python CommonMark and GFM AST converter (`python-docx` + `markdown-it-py`) translating OCR Markdown into clean Word documents with styled headings, inline formatting (bold, italic, inline code), blockquotes, lists, verbatim code blocks, and full table support (including header repeat across pages `w:tblHeader` and row split prevention `w:cantSplit`). Multi-page OCR documents insert page breaks strictly between pages.
- **GFM Table Prompt Instruction (`core/models.py`)**: Updated default text transcription prompt preset (`PROMPT_PRESETS["text"]`) to explicitly instruct GLM-OCR to format tabular, grid, or checklist content (including checkbox columns) using GFM pipe tables (`| ... |`), directly feeding table AST nodes to the DOCX converter.
- **Write-Path Exception Sanitization Widening (`core/formatter.py`)**: Unified exception handling across all three export formats (`markdown`, `json`, `docx`) with `_reconstruct_sanitized_exception()`, so filesystem path redaction on disk write errors preserves `errno` without causing `TypeError`.
- **CLI & GUI Integration**: Added `-f docx` to `cli/main.py` supporting stdout piping (with TTY safety check) and directory exports. Added 2-option export selector (Markdown & JSON vs Word Document) in GUI Studio (`gui/app.py`) with per-document fault isolation during batch export.
- **Portable Distribution & Verification Tooling**: Bundled `docx` and `markdown_it` templates in PyInstaller spec (`build_portable.spec`), added template existence checks to `scripts/build_portable.py`, and implemented permanent empirical test suite `scripts/verify_frozen_docx.py` confirming 100% source vs frozen output parity.

---

### v1.0.0: 100% Local Vision OCR Studio (September 16, 2026)
*Focus: 100% local vision OCR engine, CustomTkinter desktop studio, streaming CLI, and zero-setup Windows portable package.*

- **100% Local Inference**: Runs GLM-OCR (0.9B) locally via `llama-server` on loopback (`127.0.0.1`), eliminating cloud API dependencies and preventing remote data exfiltration.
- **Desktop Studio (`gui/`)**: CustomTkinter desktop application with drag-and-drop document ingestion, real-time per-page progress, and 4-tab live preview (Markdown, Formatted Text, Page Images, JSON Tree).
- **Automation CLI (`cli/`)**: Command-line interface with streaming stdout, directory batch conversion, and structured exit codes.
- **Hardware Acceleration**: Automatic GPU probe supporting NVIDIA CUDA 12.4+, Vulkan, and CPU fallback.
- **Portable Windows Distribution**: Self-contained `AksaraSight-v1.0.0-windows-x64.zip` packaging executables with zero Python installation prerequisites.

---

### Initial Development & Foundation Milestones (v1.0.0 Lifecycle)
*Focus: Defense-in-depth isolation, loopback binding enforcement, proxy interception prevention, and path sanitization in JSON exports.*
- **Explicit Loopback Host Binding**: Added explicit `"--host", "127.0.0.1"` to `llama-server` subprocess launch in `core/server_manager.py`, eliminating reliance on upstream binary default host behavior.
- **Proxy Interception Defense**: Set `trust_env = False` on `requests.Session` instances in `core/client.py` and `core/server_manager.py`, preventing OS-level proxy environment variables (`HTTP_PROXY`/`HTTPS_PROXY`) from intercepting local loopback inference traffic.
- **JSON Export Path & Error Sanitization**: Added `sanitize_export_error()` to `core/formatter.py` to redact absolute local filesystem paths embedded within error messages (`data["error"]` and `page["error"]`) when `sanitize_path=True`. Ensured single-file CLI JSON output routes through `format_output()`.

---

### CLI Diagnostic Health-Check (`--doctor`)
*Focus: Operational self-diagnostics, hardware capability reporting, runtime validation, and end-to-end vision probing.*
- **Standalone Diagnostic Flag**: Added `--doctor` flag to `AksaraSight-CLI` (`AksaraSight-CLI.exe` / `python -m cli.main`).
- **Health Checks**: Evaluates configuration sanity, hardware/GPU detection (`detect_hardware()`), runtime installation status (managed build vs custom binary), server reachability (`probe_server_health()`), and end-to-end multimodal inference (`OCREngine.verify_backend()` with 1x1 test image probe).
- **Executable Rebrand**: Renamed CLI target to `AksaraSight-CLI.exe` in `build_portable.spec` and `scripts/build_portable.py` for branding consistency.

---

### Serving Configuration & Multimodal Self-Test Hardening
*Focus: Verified serving arguments, 1x1 multimodal probe, session caching, and local-GGUF mmproj safeguard.*
- **Multimodal Startup Probe**: Added `VisionClient.verify_multimodal_support()` using a 1x1 test PNG to detect text-only servers (e.g. missing `mmproj`) before document processing.
- **Session Caching & Lifecycle Invalidation**: Cached probe result in `OCREngine._multimodal_verified`; wired invalidation to `ServerManager.start()`/`stop()`, external server adoption, settings changes, and server status transitions.
- **Local GGUF mmproj Safeguard**: Added auto-detection for adjacent `*mmproj*.gguf` files in `core/server_manager.py` with an explicit warning if missing.
- **CLI & GUI Wiring**: Wired `verify_backend()` to run once prior to batch processing in CLI and before first job in GUI session.
- **Documentation Refinements**: Softened absolute claims in `README.md`, clarified SHA-256 digest scope for Managed Runtime binaries vs model weights, and documented explicit manual server commands.

---

### Accessibility & UI Improvements
*Focus: First-run clarity, keyboard accessibility, preview accuracy, and visual polish.*
- **Friendly Error Messages**: Added `_friendly_err()` in the GUI to translate raw OS exceptions (`WinError 2`, `ConnectionError`) into human-readable footer notices while preserving full stack traces in diagnostic logs.
- **Keyboard Navigation**: Bound `<Escape>` to cleanly dismiss `SettingsWindow` and `SecurityConfirmationDialog`.
- **Processed DPI Tracking**: Added `QueueItem.processed_dpi` to record exact render resolution; displays a dynamic staleness warning (`⚠ processed @... DPI`) if global settings are changed after processing.
- **Indeterminate Progress Lifecycle**: Animated progress bar pulses in indeterminate mode during initial page rasterization before switching smoothly to determinate per-page fractions.
- **Preview Disclaimer**: Added explanatory note clarifying the difference between styled Text Preview and exact Raw Markdown.
- **A11y Verification**: Re-verified WCAG 2.1 AA contrast compliance across UI theme color pairs.

---

### Test Coverage & Error Handling Improvements
*Focus: Unmocked subprocess execution, end-to-end integration, and boundary testing.*
- **PDF Downscaling Guard**: Enforced `max_image_dimension` downscaling on rendered PDF rasters in `_process_pdf()`, preventing oversized blueprint PDFs from exceeding memory limits.
- **Subprocess Smoke Tests**: Added automated tests verifying isolated package launches: `python -m gui -h`, `python -m cli.main --help`, and `scripts/smoke_test_gui.py`.
- **Real Loopback Integration**: Added live TCP socket integration test verifying `ServerManager` health probing against an active server.
- **Atomic Persistence Edge Cases**: Added fault-injection tests validating `.tmp` file cleanup on disk write failures.

---

### Data Integrity & Edge Case Fixes
*Focus: Elimination of silent failures, boundary state preservation, and disk atomicity.*
- **Null-Content Handling**: Refactored `_parse_response()` in `core/client.py` so null model messages raise `ResponseParsingError` rather than silently emitting blank successful pages.
- **Boundary-Staged Settings**: Settings changed mid-document in Preferences are safely queued and only applied at clean document boundaries; unified CLI/GUI `JobConfig` parity.
- **Atomic File Exports**: Artifact exports write to `.md.tmp` and `.json.tmp` before performing atomic `Path.replace()`, preventing corrupt or partial files on interrupted writes.
- **Zero-Page Guard**: Empty document results explicitly resolve to `JobStatus.FAILED`.

---

### GUI Design Refinement & Theme Architecture
*Focus: Elimination of rendering artifacts and clean module DAG.*
- **Theme Decoupling**: Moved UI color tokens into independent `gui/theme.py` to prevent a circular import when invoking `python -m gui.app`.
- **Segmented Control Polish**: Removed default Tkinter grey borders (`border_width=0`) and aligned canvas background colors (`align_segmented_button_corners()`), eliminating 1px outer corner clipping on high-DPI Windows displays.

---

### Managed Runtime Support
*Focus: Zero-setup local inference without requiring manual llama.cpp installation.*
- **Hardware Detection**: Implemented `core/hardware.py` with zero-dependency NVIDIA GPU detection (`nvidia-smi` + `nvcuda.dll` ctypes probe with strict CUDA 12.4+ driver checks) and Vulkan discrete GPU detection (`vulkan-1.dll`). Added `--detect-hardware` CLI flag.
- **Verified Downloader**: Implemented `core/runtime_manager.py` downloading pinned release build `b10930`. Added streaming download to `.part` files, strict SHA-256 digest validation against pinned known hashes, Zip-Slip path traversal protection, staging directories, and atomic installation to `%LOCALAPPDATA%\AksaraSight\runtimes\`.
- **GUI Supervision Integration**: Added *Runtime Source* segmented control (`Managed (Auto)` vs `Custom Path`), live status badges, download progress bar, force-reinstall capability, and interactive hardware refresh.
- **Subprocess Security Hardening**: Enforced explicit subprocess CWD isolation to prevent DLL search hijacking on Windows, prioritized `System32` for `nvidia-smi`, enforced fail-closed pinned hash verification, and added post-install `.zip` cleanup.

---

### Code Simplification & Cleanup
*Focus: Elimination of speculative abstractions, dead code, and over-engineering.*
- **Refactoring & Deduplication**: Deduplicated single- vs multi-frame image loading, consolidated theme palettes, standardized on JPEG base64 encoding, removed pass-through wrapper methods and obsolete method aliases, inlined unique stem resolution, and pruned unused imports.
- **Ingestion & Environment Cleanup**: Removed unused in-memory bytes/buffer ingestion paths across pipeline and engine (enforcing clean filesystem paths), pruned base64 image retention plumbing from memory in favor of on-demand rasterization, and established canonical `OCR_*` environment variable precedence with deprecation logging for legacy names.

---

### Performance Improvements
*Focus: Memory bounding, responsive GUI threading, and lazy rendering.*
- **Pipeline & Ingestion**: Wired runtime DPI end-to-end, introduced configurable `max_image_dimension: int = 2048` cap with Lanczos downscaling (reducing VRAM by 60% with 100% text match), replaced unbounded CLI batch memory accumulation with streaming booleans, and deduplicated Markdown serialization.
- **GUI Memory & Rendering**: Refactored preview pane to lazily render only the active tab on-demand, implemented on-demand disk rasterization for image previews (`retain_images=False`), and cached formatted file sizes.
- **Responsiveness & Polling**: Implemented adaptive polling backoff (50ms → 250ms for worker queue; 2s → 10s for server health), background daemon thread discovery for dropped folders, 25-item chunked UI insertion, background export thread with concurrency locking, and cross-thread Tkinter condition-lock routing via `_ui_callback_queue`.

---

### Security Hardening & Process Isolation
*Focus: OS process isolation, race conditions, and configuration persistence.*
- **Win32 Job Object**: Bound managed `llama-server.exe` subprocesses to a Windows Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE (0x2000)`, terminating child processes if the parent application crashes.
- **Settings Propagation**: Fixed client endpoint synchronization and implemented safe inter-document boundary settings staging.
- **Safe .env Round-Tripping**: Single-quoted string serialization in `Settings.save_to_env()`, so paths with spaces, `#`, or apostrophes round-trip cleanly without backslash corruption on Windows.
- **Process Cleanup**: Added `atexit` hooks and active launch cancellation during server startup.

---

### GUI Redesign & Server Supervision
*Focus: Professional desktop studio experience and server lifecycle management.*
- **Dark Theme**: Replaced high-contrast theme with dark palette (`#121417`, `#1a1d21`, `#2e6e91`), colored-dot status badges (`●`), and on-device privacy guarantee.
- **4-Tab Preview Pane**: Restructured previews into Raw Markdown, rich Text Preview, paginated Image Preview, and structured JSON Tree.
- **Real Per-Page Progress**: Wired engine progress callbacks thread-safely to a responsive progress bar.
- **Server Manager**: Implemented headless `ServerManager` with non-blocking health probing and dynamic status controls (`● READY`, `● STARTING`, `● OFFLINE`, `● ERROR`).
- **Preferences Modal**: Created `SettingsWindow` and custom dark-themed `SecurityConfirmationDialog`.

---

### Initial Security Hardening
*Focus: Attack surface reduction, loopback boundaries, and path privacy.*
- **Enforced Loopback**: Default endpoint allowlist restricted strictly to `localhost`, `127.0.0.1`, and `::1`; non-loopback addresses require explicit `--allow-remote` opt-in.
- **Sanitized Filenames**: Stripped illegal characters and sanitized legacy Windows reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1-9`, `LPT1-9`).
- **Decompression-Bomb Defense**: Implemented `MAX_RASTER_PIXELS` (89,478,485 px) dimension preflight in PDF rasterization.
- **Cooperative Cancellation**: Added inter-page cancellation (`threading.Event`) and `--max-pages` cap.
- **Privacy Sanitization**: Automatically relativized file paths in exported `.json` artifacts against working/home directories.

---

### Local Backend Integration
*Focus: Empirical hardware validation and baseline establishment.*
- Verified live inference against local `llama-server` (build 10930) and `ggml-org/GLM-OCR-GGUF` on NVIDIA RTX 3050 Laptop GPU (6GB VRAM).
- Established default `-c 8192 --parallel 1` configuration, capping active VRAM to 2.18 GB (well below the 3.5 GB target).
- Standardized default rasterization at 100 DPI (~2.7s/page) to balance latency and character fidelity.
- Documented GLM-OCR model limitation with unclosed inline LaTeX math delimiters on `$DIGIT` currency amounts.

---

### Desktop GUI Studio
*Focus: Desktop interface implementation.*
- Implemented CustomTkinter desktop interface (`gui/app.py`) with native drag-and-drop (`tkinterdnd2`), Tcl 9 Windows path escape normalization, thread-safe background queue worker, scrollable queue manager, and artifact export actions.

---

### Command-Line Interface (CLI)
*Focus: Headless automation and pipeline integration.*
- Implemented scriptable CLI (`cli/main.py`) powered by `argparse`, supporting stdout streaming (`-q`), recursive batch processing (`-o`), format selection (`-f markdown|json|both`), and structured exit codes (`0`, `1`, `2`).

---

### Core Engine & Pipeline Foundation
*Focus: Local inference foundation.*
- Implemented `config/settings.py` (dataclass with `.env` loading and validation) and `core/models.py` (`JobStatus`, `OutputFormat`, `JobConfig`, `PageResult`, `OCRResult`).
- Implemented `core/pipeline.py` (two-stage image validation, `pypdfium2` PDF rasterization with thread locks, RGB base64 conversion).
- Implemented `core/client.py` (universal OpenAI-compatible Vision API client with persistent connection pooling and exponential jitter backoff).
- Implemented `core/engine.py` (`OCREngine` orchestrator with per-page fault isolation) and `core/formatter.py` (Markdown/JSON artifact disk exporters).
