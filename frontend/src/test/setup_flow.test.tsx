import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { render, screen, fireEvent, waitFor, act, within } from '@testing-library/react';
import App from '../App';
import { SetupView } from '../components/setup/SetupView';
import { computeTaskbarProgressState } from '../hooks/useDownloads';
import { ProgressBarStatus, setTaskbarProgress } from '../ipc/window';
import type { DownloadProgressEvent, DownloadSnapshot } from '../types';

const invokeMock = vi.fn();
const isTauriMock = vi.fn(() => true);
const setProgressBarMock = vi.fn<(state: unknown) => Promise<void>>(async () => {});
const listenHandlers: Record<string, Set<(ev: { payload: unknown }) => void>> = {};

vi.mock('@tauri-apps/api/core', () => ({
  invoke: (cmd: string, args?: unknown) => invokeMock(cmd, args),
  isTauri: () => isTauriMock(),
}));

vi.mock('@tauri-apps/api/window', () => ({
  ProgressBarStatus: {
    None: 'none',
    Normal: 'normal',
    Indeterminate: 'indeterminate',
    Paused: 'paused',
    Error: 'error',
  },
  getCurrentWindow: () => ({
    setProgressBar: (state: unknown) => setProgressBarMock(state),
  }),
}));

vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(async (event: string, cb: (ev: { payload: unknown }) => void) => {
    if (!listenHandlers[event]) {
      listenHandlers[event] = new Set();
    }
    listenHandlers[event].add(cb);
    return () => {
      listenHandlers[event]?.delete(cb);
    };
  }),
}));

vi.mock('@tauri-apps/api/webviewWindow', () => ({
  getCurrentWebviewWindow: () => ({
    onDragDropEvent: async () => () => {},
  }),
}));

vi.mock('@tauri-apps/plugin-dialog', () => ({
  open: vi.fn(),
  save: vi.fn(),
}));

function emitListenEvent(event: string, payload: unknown) {
  listenHandlers[event]?.forEach((cb) => cb({ payload }));
}

function makeSnapshot(overrides: Partial<DownloadSnapshot> = {}): DownloadSnapshot {
  return {
    runtime_installed: { cuda: false, vulkan: false, cpu: false },
    active_backend: 'cuda',
    vlm_installed: false,
    vlm_corrupt: null,
    layout_installed: false,
    layout_corrupt: null,
    active_downloads: {},
    ...overrides,
  };
}

function makeProgress(overrides: Partial<DownloadProgressEvent> = {}): DownloadProgressEvent {
  return {
    target: 'runtime',
    stage: 'Downloading llama-b13368-bin-win-cuda-12.4-x64.zip',
    current_file: 'llama-b13368-bin-win-cuda-12.4-x64.zip',
    bytes_downloaded: 500,
    total_bytes: 1000,
    percent: 50,
    done: false,
    error: null,
    ...overrides,
  };
}

function setupDefaultMocks(options?: {
  downloadStatus?: () => Promise<DownloadSnapshot>;
  serverStatus?: 'OFFLINE' | 'READY';
}) {
  const statusFn = options?.downloadStatus ?? (() => Promise.resolve(makeSnapshot()));
  const serverState = options?.serverStatus ?? 'OFFLINE';

  invokeMock.mockImplementation((cmd: string) => {
    switch (cmd) {
      case 'get_settings':
        return Promise.resolve({
          backend: 'cuda',
          dpi: 150,
          prompt_mode: 'text',
          two_stage_layout: true,
          port: 8080,
          max_tokens: 4096,
          max_image_dimension: 2048,
          timeout_secs: 60,
          max_retries: 2,
        });
      case 'detect_hardware_default':
        return Promise.resolve({
          gpu_name: 'RTX 4070',
          vram_mb: 12288,
          driver_version: '560.94',
          cuda_supported: true,
          recommended_backend: 'cuda',
        });
      case 'get_download_status':
        return statusFn();
      case 'get_server_status':
        return Promise.resolve({
          status: serverState,
          message: serverState === 'READY' ? 'Ready' : 'Offline',
          endpoint: 'http://127.0.0.1:8080/v1',
          pid: serverState === 'READY' ? 1010 : null,
          recent_logs: [],
        });
      case 'list_documents':
        return Promise.resolve([]);
      case 'download_runtime':
      case 'download_vlm_model':
      case 'download_layout_model':
        return Promise.resolve();
      case 'cancel_download':
        return Promise.resolve(true);
      default:
        return Promise.reject(new Error(`Unexpected IPC command: ${cmd}`));
    }
  });
}

describe('computeTaskbarProgressState', () => {
  it('returns None when no downloads are active', () => {
    expect(computeTaskbarProgressState({}, { active: false, total: 0, completed: 0 })).toEqual({
      status: ProgressBarStatus.None,
    });
  });

  it('returns Indeterminate during SHA-256 verification or unknown size at 0%', () => {
    expect(
      computeTaskbarProgressState(
        {
          vlm_model: makeProgress({
            target: 'vlm_model',
            stage: 'Verifying PaddleOCR-VL-1.8-GGUF.gguf (SHA-256)...',
            bytes_downloaded: 1000,
            total_bytes: 1000,
            percent: 100,
          }),
        },
        { active: true, total: 3, completed: 1 }
      )
    ).toEqual({ status: ProgressBarStatus.Indeterminate });

    expect(
      computeTaskbarProgressState(
        {
          runtime: makeProgress({
            target: 'runtime',
            stage: 'Starting download...',
            bytes_downloaded: 0,
            total_bytes: 0,
            percent: 0,
          }),
        },
        { active: false, total: 0, completed: 0 }
      )
    ).toEqual({ status: ProgressBarStatus.Indeterminate });
  });

  it('computes monotonic integer 0..100 progress during sequential batch', () => {
    const state = computeTaskbarProgressState(
      {
        vlm_model: makeProgress({
          target: 'vlm_model',
          bytes_downloaded: 504,
          total_bytes: 1000,
          percent: 50.4,
        }),
      },
      { active: true, total: 3, completed: 1 }
    );
    expect(state).toEqual({
      status: ProgressBarStatus.Normal,
      progress: 50,
    });
    expect(Number.isInteger(state.progress)).toBe(true);
  });

  it('computes weighted byte ratio or arithmetic mean for standalone downloads', () => {
    const weighted = computeTaskbarProgressState(
      {
        runtime: makeProgress({ target: 'runtime', bytes_downloaded: 100, total_bytes: 200, percent: 50 }),
        vlm_model: makeProgress({ target: 'vlm_model', bytes_downloaded: 200, total_bytes: 800, percent: 25 }),
      },
      { active: false, total: 0, completed: 0 }
    );
    expect(weighted).toEqual({ status: ProgressBarStatus.Normal, progress: 30 });

    const meanFallback = computeTaskbarProgressState(
      {
        runtime: makeProgress({ target: 'runtime', bytes_downloaded: 0, total_bytes: 0, percent: 40 }),
        vlm_model: makeProgress({ target: 'vlm_model', bytes_downloaded: 80, total_bytes: 100, percent: 80 }),
      },
      { active: false, total: 0, completed: 0 }
    );
    expect(meanFallback).toEqual({ status: ProgressBarStatus.Normal, progress: 60 });
  });
});

describe('setTaskbarProgress (ipc/window.ts)', () => {
  beforeEach(() => {
    isTauriMock.mockReset();
    setProgressBarMock.mockReset();
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it('no-ops cleanly when isTauri() is false', async () => {
    isTauriMock.mockReturnValue(false);
    await setTaskbarProgress({ status: ProgressBarStatus.Normal, progress: 50 });
    expect(setProgressBarMock).not.toHaveBeenCalled();
  });

  it('clamps and rounds progress to integer 0..100 and omits undefined progress', async () => {
    isTauriMock.mockReturnValue(true);
    await setTaskbarProgress({ status: ProgressBarStatus.Normal, progress: 42.7 });
    expect(setProgressBarMock).toHaveBeenLastCalledWith({
      status: ProgressBarStatus.Normal,
      progress: 43,
    });

    await setTaskbarProgress({ status: ProgressBarStatus.Normal, progress: 140 });
    expect(setProgressBarMock).toHaveBeenLastCalledWith({
      status: ProgressBarStatus.Normal,
      progress: 100,
    });

    await setTaskbarProgress({ status: ProgressBarStatus.Normal, progress: -12 });
    expect(setProgressBarMock).toHaveBeenLastCalledWith({
      status: ProgressBarStatus.Normal,
      progress: 0,
    });

    await setTaskbarProgress({ status: ProgressBarStatus.None });
    expect(setProgressBarMock).toHaveBeenLastCalledWith({
      status: ProgressBarStatus.None,
    });
    const lastArg = setProgressBarMock.mock.calls.at(-1)?.[0] as Record<string, unknown>;
    expect('progress' in lastArg).toBe(false);
  });

  it('logs console.warn instead of throwing when setProgressBar rejects', async () => {
    isTauriMock.mockReturnValue(true);
    const err = new Error('taskbar IPC failed');
    setProgressBarMock.mockRejectedValueOnce(err);
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {});

    await expect(
      setTaskbarProgress({ status: ProgressBarStatus.Indeterminate })
    ).resolves.toBeUndefined();
    expect(warnSpy).toHaveBeenCalledWith('[taskbar] setProgressBar failed:', err);
  });
});

describe('First-Run Model Setup & Taskbar Progress Integration', () => {
  beforeEach(() => {
    invokeMock.mockReset();
    isTauriMock.mockReset();
    isTauriMock.mockReturnValue(true);
    setProgressBarMock.mockReset();
    setProgressBarMock.mockResolvedValue(undefined);
    for (const k of Object.keys(listenHandlers)) delete listenHandlers[k];
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it('prevents startup flash while get_download_status is pending, then auto-opens Setup with zero auto-download', async () => {
    let resolveStatus!: (snap: DownloadSnapshot) => void;
    const pendingStatus = new Promise<DownloadSnapshot>((resolve) => {
      resolveStatus = resolve;
    });
    setupDefaultMocks({ downloadStatus: () => pendingStatus });

    render(<App />);

    expect(screen.queryByRole('region', { name: /model setup/i })).not.toBeInTheDocument();
    expect(screen.queryByRole('region', { name: /document intake/i })).not.toBeInTheDocument();

    await act(async () => {
      resolveStatus(makeSnapshot());
    });

    await waitFor(() => {
      expect(screen.getByRole('region', { name: /model setup/i })).toBeInTheDocument();
    });

    const downloadCalls = invokeMock.mock.calls.filter(([cmd]) =>
      ['download_runtime', 'download_vlm_model', 'download_layout_model'].includes(String(cmd))
    );
    expect(downloadCalls).toHaveLength(0);
  });

  it('skips straight to Workspace when required artifacts are already installed', async () => {
    setupDefaultMocks({
      downloadStatus: () =>
        Promise.resolve(
          makeSnapshot({
            runtime_installed: { cuda: true, vulkan: false, cpu: false },
            vlm_installed: true,
            layout_installed: false,
          })
        ),
    });

    render(<App />);

    await waitFor(() => {
      expect(screen.getByRole('region', { name: /document intake/i })).toBeInTheDocument();
    });
    expect(screen.queryByRole('region', { name: /model setup/i })).not.toBeInTheDocument();
  });

  it('fails open to Workspace with warning toast if get_download_status rejects', async () => {
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {});
    setupDefaultMocks({
      downloadStatus: () => Promise.reject(new Error('IPC status unavailable')),
    });

    render(<App />);

    await waitFor(() => {
      expect(screen.getByRole('region', { name: /document intake/i })).toBeInTheDocument();
    });
    expect(screen.queryByRole('region', { name: /model setup/i })).not.toBeInTheDocument();
    expect(screen.getByText(/could not check installed models/i)).toBeInTheDocument();
    warnSpy.mockRestore();
  });

  it('runs sequential batch download (runtime -> vlm_model -> layout_model) and syncs taskbar progress', async () => {
    let currentSnap = makeSnapshot();
    setupDefaultMocks({ downloadStatus: () => Promise.resolve(currentSnap) });

    render(<App />);

    const downloadBtn = await screen.findByRole('button', { name: /download/i });
    fireEvent.click(downloadBtn);

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('download_runtime', { backend: 'cuda' });
    });
    expect(invokeMock).not.toHaveBeenCalledWith('download_vlm_model', undefined);
    expect(invokeMock).not.toHaveBeenCalledWith('download_layout_model', undefined);

    act(() => {
      emitListenEvent(
        'download-progress',
        makeProgress({ target: 'runtime', bytes_downloaded: 600, total_bytes: 1000, percent: 60 })
      );
    });

    await waitFor(() => {
      expect(setProgressBarMock).toHaveBeenLastCalledWith({
        status: ProgressBarStatus.Normal,
        progress: 20,
      });
    });

    act(() => {
      emitListenEvent(
        'download-progress',
        makeProgress({
          target: 'runtime',
          stage: 'Verifying llama-b13368-bin-win-cuda-12.4-x64.zip (SHA-256)...',
          bytes_downloaded: 1000,
          total_bytes: 1000,
          percent: 100,
        })
      );
    });

    await waitFor(() => {
      expect(setProgressBarMock).toHaveBeenLastCalledWith({
        status: ProgressBarStatus.Indeterminate,
      });
    });

    currentSnap = makeSnapshot({ runtime_installed: { cuda: true, vulkan: false, cpu: false } });
    act(() => {
      emitListenEvent(
        'download-progress',
        makeProgress({ target: 'runtime', stage: 'Completed', percent: 100, done: true })
      );
    });

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('download_vlm_model', undefined);
    });
    expect(invokeMock).not.toHaveBeenCalledWith('download_layout_model', undefined);

    currentSnap = makeSnapshot({
      runtime_installed: { cuda: true, vulkan: false, cpu: false },
      vlm_installed: true,
    });
    act(() => {
      emitListenEvent(
        'download-progress',
        makeProgress({ target: 'vlm_model', stage: 'Completed', percent: 100, done: true })
      );
    });

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('download_layout_model', undefined);
    });

    currentSnap = makeSnapshot({
      runtime_installed: { cuda: true, vulkan: false, cpu: false },
      vlm_installed: true,
      layout_installed: true,
    });
    act(() => {
      emitListenEvent(
        'download-progress',
        makeProgress({ target: 'layout_model', stage: 'Completed', percent: 100, done: true })
      );
    });

    await waitFor(() => {
      expect(setProgressBarMock).toHaveBeenLastCalledWith({
        status: ProgressBarStatus.None,
      });
    });

    const continueBtn = await screen.findByRole('button', { name: /continue to workspace/i });
    fireEvent.click(continueBtn);

    await waitFor(() => {
      expect(screen.getByRole('region', { name: /document intake/i })).toBeInTheDocument();
    });
  });

  it('cancels active batch synchronously so a trailing done: true cannot start the next target and clears taskbar', async () => {
    setupDefaultMocks();

    render(<App />);

    fireEvent.click(await screen.findByRole('button', { name: /download/i }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('download_runtime', { backend: 'cuda' });
    });

    act(() => {
      emitListenEvent(
        'download-progress',
        makeProgress({ target: 'runtime', bytes_downloaded: 300, total_bytes: 1000, percent: 30 })
      );
    });

    const cancelBtn = await screen.findByRole('button', { name: /^cancel$/i });
    fireEvent.click(cancelBtn);

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('cancel_download', { target: 'runtime' });
    });

    // Trailing done: true without error must NOT trigger vlm_model
    act(() => {
      emitListenEvent(
        'download-progress',
        makeProgress({ target: 'runtime', stage: 'Completed', percent: 100, done: true })
      );
    });

    await waitFor(() => {
      expect(setProgressBarMock).toHaveBeenLastCalledWith({
        status: ProgressBarStatus.None,
      });
    });
    expect(invokeMock).not.toHaveBeenCalledWith('download_vlm_model', undefined);
  });

  it('cancels safely during startingRef window before first download-progress event arrives', async () => {
    setupDefaultMocks();

    render(<App />);

    fireEvent.click(await screen.findByRole('button', { name: /download/i }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('download_runtime', { backend: 'cuda' });
    });

    // Cancel immediately while runtime is still in startingRef window (no progress event yet)
    const cancelBtn = await screen.findByRole('button', { name: /^cancel$/i });
    fireEvent.click(cancelBtn);

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('cancel_download', { target: 'runtime' });
    });

    // Trailing done: true from cancelled start must not advance batch
    act(() => {
      emitListenEvent(
        'download-progress',
        makeProgress({ target: 'runtime', stage: 'Completed', percent: 100, done: true })
      );
    });

    await waitFor(() => {
      expect(screen.getByRole('button', { name: /^download$/i })).toBeInTheDocument();
    });
    expect(setProgressBarMock).not.toHaveBeenCalled();
    expect(invokeMock).not.toHaveBeenCalledWith('download_vlm_model', undefined);
  });

  it('halts batch on download error and clears taskbar to None', async () => {
    setupDefaultMocks();

    render(<App />);

    fireEvent.click(await screen.findByRole('button', { name: /download/i }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('download_runtime', { backend: 'cuda' });
    });

    act(() => {
      emitListenEvent(
        'download-progress',
        makeProgress({ target: 'runtime', bytes_downloaded: 200, total_bytes: 1000, percent: 20 })
      );
    });

    act(() => {
      emitListenEvent(
        'download-progress',
        makeProgress({
          target: 'runtime',
          stage: 'Failed',
          percent: 20,
          done: true,
          error: 'Network timeout while fetching runtime',
        })
      );
    });

    await waitFor(() => {
      expect(setProgressBarMock).toHaveBeenLastCalledWith({
        status: ProgressBarStatus.None,
      });
    });
    expect(invokeMock).not.toHaveBeenCalledWith('download_vlm_model', undefined);
  });

  it('clears taskbar to None on unmount during active download', async () => {
    setupDefaultMocks();

    const { unmount } = render(<App />);

    fireEvent.click(await screen.findByRole('button', { name: /download/i }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('download_runtime', { backend: 'cuda' });
    });

    act(() => {
      emitListenEvent(
        'download-progress',
        makeProgress({ target: 'runtime', bytes_downloaded: 450, total_bytes: 1000, percent: 45 })
      );
    });

    await waitFor(() => {
      expect(setProgressBarMock).toHaveBeenLastCalledWith({
        status: ProgressBarStatus.Normal,
        progress: 15,
      });
    });

    unmount();

    await waitFor(() => {
      expect(setProgressBarMock).toHaveBeenLastCalledWith({
        status: ProgressBarStatus.None,
      });
    });
  });

  it('allows Skip to Workspace, shows Open Model Setup re-entry link, and returns to SetupView', async () => {
    setupDefaultMocks();

    render(<App />);

    const skipBtn = await screen.findByRole('button', { name: /skip/i });
    fireEvent.click(skipBtn);

    await waitFor(() => {
      expect(screen.getByRole('region', { name: /document intake/i })).toBeInTheDocument();
    });

    const reopenBtn = await screen.findByRole('button', { name: /open model setup/i });
    fireEvent.click(reopenBtn);

    await waitFor(() => {
      expect(screen.getByRole('region', { name: /model setup/i })).toBeInTheDocument();
    });
  });

  it('dismisses SetupView even if Skip is clicked before the initial auto-route effect flushes', async () => {
    setupDefaultMocks();

    const { container } = render(<App />);
    let clicked = false;
    const observer = new MutationObserver(() => {
      if (clicked) return;
      const skipBtn = screen.queryByRole('button', { name: /skip/i });
      if (skipBtn) {
        clicked = true;
        observer.disconnect();
        fireEvent.click(skipBtn);
      }
    });
    observer.observe(container, { childList: true, subtree: true });

    try {
      await waitFor(() => {
        expect(clicked).toBe(true);
        expect(screen.getByRole('region', { name: /document intake/i })).toBeInTheDocument();
      });
    } finally {
      observer.disconnect();
    }
  });

  it('waits for get_settings and uses resolved CUDA backend even if get_download_status returned stale cpu', async () => {
    let resolveSettings!: (settings: Record<string, unknown>) => void;
    const pendingSettings = new Promise<Record<string, unknown>>((resolve) => {
      resolveSettings = resolve;
    });

    invokeMock.mockImplementation((cmd: string) => {
      switch (cmd) {
        case 'get_settings':
          return pendingSettings;
        case 'detect_hardware_default':
          return Promise.resolve({
            gpu_name: 'RTX 3050',
            vram_mb: 8192,
            driver_version: '560.94',
            cuda_supported: true,
            recommended_backend: 'cuda',
          });
        case 'get_download_status':
          return Promise.resolve(makeSnapshot({ active_backend: 'cpu' }));
        case 'get_server_status':
          return Promise.resolve({
            status: 'OFFLINE',
            message: 'Offline',
            endpoint: 'http://127.0.0.1:8080/v1',
            pid: null,
            recent_logs: [],
          });
        case 'list_documents':
          return Promise.resolve([]);
        case 'download_runtime':
        case 'download_vlm_model':
        case 'download_layout_model':
          return Promise.resolve();
        default:
          return Promise.reject(new Error(`Unexpected IPC command: ${cmd}`));
      }
    });

    render(<App />);

    // While get_settings is pending, SetupView must not flash stale CPU build.
    await act(async () => {
      await Promise.resolve();
    });
    expect(screen.queryByRole('region', { name: /model setup/i })).not.toBeInTheDocument();

    await act(async () => {
      resolveSettings({
        backend: 'cuda',
        dpi: 150,
        prompt_mode: 'text',
        two_stage_layout: true,
        port: 8080,
        max_tokens: 4096,
        max_image_dimension: 2048,
        timeout_secs: 60,
        max_retries: 2,
      });
    });

    await waitFor(() => {
      expect(screen.getByRole('region', { name: /model setup/i })).toBeInTheDocument();
    });
    expect(screen.getByText('CUDA build')).toBeInTheDocument();
    expect(screen.queryByText('CPU build')).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /^download$/i }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('download_runtime', { backend: 'cuda' });
    });
  });

  it('updates missing-artifact detection and SetupView immediately after switching backend in Settings', async () => {
    const staleCpuSnapshot = makeSnapshot({
      active_backend: 'cpu',
      runtime_installed: { cuda: false, vulkan: false, cpu: true },
      vlm_installed: true,
      layout_installed: true,
    });

    invokeMock.mockImplementation((cmd: string, args?: unknown) => {
      switch (cmd) {
        case 'get_settings':
          return Promise.resolve({
            backend: 'cpu',
            dpi: 150,
            prompt_mode: 'text',
            two_stage_layout: true,
            port: 8080,
            max_tokens: 4096,
            max_image_dimension: 2048,
            timeout_secs: 60,
            max_retries: 2,
          });
        case 'save_settings': {
          const payload = args as { settings: Record<string, unknown> };
          return Promise.resolve(payload.settings);
        }
        case 'detect_hardware_default':
          return Promise.resolve({
            gpu_name: 'RTX 3050',
            vram_mb: 8192,
            driver_version: '560.94',
            cuda_supported: true,
            recommended_backend: 'cuda',
          });
        case 'get_download_status':
          return Promise.resolve(staleCpuSnapshot);
        case 'get_server_status':
          return Promise.resolve({
            status: 'OFFLINE',
            message: 'Offline',
            endpoint: 'http://127.0.0.1:8080/v1',
            pid: null,
            recent_logs: [],
          });
        case 'list_documents':
          return Promise.resolve([]);
        case 'download_runtime':
          return Promise.resolve();
        default:
          return Promise.reject(new Error(`Unexpected IPC command: ${cmd}`));
      }
    });

    render(<App />);

    await waitFor(() => {
      expect(screen.getByRole('region', { name: /document intake/i })).toBeInTheDocument();
    });
    expect(screen.queryByRole('button', { name: /open model setup/i })).not.toBeInTheDocument();

    // Switch to Settings, pick CUDA, save, and return to Workspace.
    fireEvent.click(screen.getByRole('button', { name: /^settings$/i }));
    await waitFor(() => {
      expect(screen.getByLabelText(/settings view/i)).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('radio', { name: /cuda/i }));
    fireEvent.click(screen.getByRole('button', { name: /save settings/i }));

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        'save_settings',
        expect.objectContaining({
          settings: expect.objectContaining({ backend: 'cuda' }),
        })
      );
    });

    fireEvent.click(screen.getByRole('button', { name: /^cancel$/i }));

    // Even with staleCpuSnapshot.active_backend === 'cpu', missing CUDA runtime must surface immediately.
    const reopenBtn = await screen.findByRole('button', { name: /open model setup/i });
    fireEvent.click(reopenBtn);

    await waitFor(() => {
      expect(screen.getByRole('region', { name: /model setup/i })).toBeInTheDocument();
    });
    expect(screen.getByText('CUDA build')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /^download$/i }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('download_runtime', { backend: 'cuda' });
    });
  });

  it('anchors baseline without resume spike, displays live speed in item row and aggregate bar, decays to 0 B/s on stall, and hides speed during verification', async () => {
    setupDefaultMocks();

    render(<App />);

    fireEvent.click(await screen.findByRole('button', { name: /^download$/i }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('download_runtime', { backend: 'cuda' });
    });

    vi.useFakeTimers();

    const MB = 1024 * 1024;
    act(() => {
      emitListenEvent(
        'download-progress',
        makeProgress({
          target: 'runtime',
          bytes_downloaded: 100 * MB,
          total_bytes: 200 * MB,
          percent: 50,
        })
      );
    });

    expect(screen.getByText('100.00 MB / 200.00 MB')).toBeInTheDocument();
    expect(screen.queryByText(/\/s/)).toBeNull();

    act(() => {
      vi.advanceTimersByTime(500);
      emitListenEvent(
        'download-progress',
        makeProgress({
          target: 'runtime',
          bytes_downloaded: 104 * MB,
          total_bytes: 200 * MB,
          percent: 52,
        })
      );
    });

    expect(screen.getByText('104.00 MB / 200.00 MB · 8.0 MB/s')).toBeInTheDocument();
    expect(screen.getByText('8.0 MB/s · 17%')).toBeInTheDocument();

    // Zero-byte duplicate event must not reset the 3000ms stall timer.
    act(() => {
      vi.advanceTimersByTime(1500);
      emitListenEvent(
        'download-progress',
        makeProgress({
          target: 'runtime',
          bytes_downloaded: 104 * MB,
          total_bytes: 200 * MB,
          percent: 52,
        })
      );
    });

    expect(screen.getByText('104.00 MB / 200.00 MB · 8.0 MB/s')).toBeInTheDocument();

    act(() => {
      vi.advanceTimersByTime(1500);
    });

    expect(screen.getByText('104.00 MB / 200.00 MB · 0 B/s')).toBeInTheDocument();
    expect(screen.getByText('0 B/s · 17%')).toBeInTheDocument();

    act(() => {
      emitListenEvent(
        'download-progress',
        makeProgress({
          target: 'runtime',
          stage: 'Verifying llama-b13368-bin-win-cuda-12.4-x64.zip (SHA-256)...',
          bytes_downloaded: 200 * MB,
          total_bytes: 200 * MB,
          percent: 100,
        })
      );
    });

    expect(screen.queryByText(/\/s/)).toBeNull();
  });

  it('re-anchors on current_file transition without speed spike and leaves zero timers on unmount', async () => {
    setupDefaultMocks();

    const { unmount } = render(<App />);

    fireEvent.click(await screen.findByRole('button', { name: /^download$/i }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('download_runtime', { backend: 'cuda' });
    });

    vi.useFakeTimers();

    const MB = 1024 * 1024;
    act(() => {
      emitListenEvent(
        'download-progress',
        makeProgress({
          target: 'runtime',
          current_file: 'part-1.bin',
          bytes_downloaded: 0,
          total_bytes: 100 * MB,
          percent: 0,
        })
      );
    });

    act(() => {
      vi.advanceTimersByTime(500);
      emitListenEvent(
        'download-progress',
        makeProgress({
          target: 'runtime',
          current_file: 'part-1.bin',
          bytes_downloaded: 4 * MB,
          total_bytes: 100 * MB,
          percent: 4,
        })
      );
    });

    expect(screen.getByText('4.00 MB / 100.00 MB · 8.0 MB/s')).toBeInTheDocument();

    act(() => {
      vi.advanceTimersByTime(500);
      emitListenEvent(
        'download-progress',
        makeProgress({
          target: 'runtime',
          current_file: 'part-2.bin',
          bytes_downloaded: 50 * MB,
          total_bytes: 100 * MB,
          percent: 50,
        })
      );
    });

    expect(screen.getByText('50.00 MB / 100.00 MB')).toBeInTheDocument();
    expect(screen.queryByText(/\/s/)).toBeNull();

    unmount();
    expect(vi.getTimerCount()).toBe(0);
  });

  it('displays live speed next to Working... without 0% when total_bytes is 0', async () => {
    setupDefaultMocks();

    render(<App />);

    fireEvent.click(await screen.findByRole('button', { name: /^download$/i }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('download_runtime', { backend: 'cuda' });
    });

    vi.useFakeTimers();

    const MB = 1024 * 1024;
    act(() => {
      emitListenEvent(
        'download-progress',
        makeProgress({
          target: 'runtime',
          bytes_downloaded: 0,
          total_bytes: 0,
          percent: 0,
        })
      );
    });

    act(() => {
      vi.advanceTimersByTime(500);
      emitListenEvent(
        'download-progress',
        makeProgress({
          target: 'runtime',
          bytes_downloaded: 4 * MB,
          total_bytes: 0,
          percent: 0,
        })
      );
    });

    expect(screen.getByText('8.0 MB/s · Working...')).toBeInTheDocument();
    expect(screen.getByText('4.00 MB · 8.0 MB/s')).toBeInTheDocument();
    expect(screen.queryByText(/\b0%/)).toBeNull();
  });

  it('surfaces layout_corrupt recovery alerts in SetupView and Settings and invokes download_layout_model on repair', async () => {
    const corruptReason = 'SHA-256 mismatch for pp_doclayout_v4.onnx';
    setupDefaultMocks({
      downloadStatus: () =>
        Promise.resolve(
          makeSnapshot({
            runtime_installed: { cuda: false, vulkan: false, cpu: false },
            vlm_installed: false,
            vlm_corrupt: null,
            layout_installed: false,
            layout_corrupt: corruptReason,
          })
        ),
    });

    render(<App />);

    const alert = await screen.findByRole('alert');
    expect(alert).toHaveTextContent(corruptReason);
    expect(screen.queryByText('Ready')).toBeNull();

    const retryLayoutBtn = screen.getByRole('button', { name: /Retry PP-DocLayoutV4/i });
    fireEvent.click(retryLayoutBtn);

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('download_layout_model', undefined);
    });

    // Settle the in-flight layout download before re-triggering repair from Settings
    act(() => {
      emitListenEvent(
        'download-progress',
        makeProgress({
          target: 'layout_model',
          stage: 'Failed',
          done: true,
          error: 'Network interrupted',
        })
      );
    });

    // Open Settings and verify ManagedArtifactsSection exposes repair controls
    const setupRegion = screen.getByRole('region', { name: 'Model setup' });
    fireEvent.click(within(setupRegion).getByRole('button', { name: 'Settings' }));
    await waitFor(() => {
      expect(screen.getByText('Corrupt (Repair Required)')).toBeInTheDocument();
    });
    expect(
      screen.getByText('Existing ONNX weights failed validation and must be repaired.')
    ).toBeInTheDocument();

    const repairBtn = screen.getByRole('button', { name: 'Repair Layout Model' });
    fireEvent.click(repairBtn);

    await waitFor(() => {
      expect(
        invokeMock.mock.calls.filter(([cmd]) => cmd === 'download_layout_model')
      ).toHaveLength(2);
    });
  });

  it('surfaces vlm_corrupt recovery alerts in SetupView and Settings and invokes download_vlm_model on repair', async () => {
    const corruptReason = 'SHA-256 mismatch for PaddleOCR-VL-1.8-GGUF.gguf';
    setupDefaultMocks({
      downloadStatus: () =>
        Promise.resolve(
          makeSnapshot({
            runtime_installed: { cuda: true, vulkan: false, cpu: false },
            vlm_installed: false,
            vlm_corrupt: corruptReason,
            layout_installed: false,
            layout_corrupt: null,
          })
        ),
    });

    render(<App />);

    const alert = await screen.findByRole('alert');
    expect(alert).toHaveTextContent(corruptReason);

    const retryVlmBtn = screen.getByRole('button', { name: /Retry PaddleOCR-VL-1\.8-GGUF/i });
    fireEvent.click(retryVlmBtn);

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('download_vlm_model', undefined);
    });

    act(() => {
      emitListenEvent(
        'download-progress',
        makeProgress({
          target: 'vlm_model',
          stage: 'Failed',
          done: true,
          error: 'Network interrupted',
        })
      );
    });

    const setupRegion = screen.getByRole('region', { name: 'Model setup' });
    fireEvent.click(within(setupRegion).getByRole('button', { name: 'Settings' }));
    await waitFor(() => {
      expect(screen.getByText('Corrupt (Repair Required)')).toBeInTheDocument();
    });
    expect(
      screen.getByText('Existing VLM weights failed validation and must be repaired.')
    ).toBeInTheDocument();

    const repairBtn = screen.getByRole('button', { name: 'Repair VLM Model' });
    fireEvent.click(repairBtn);

    await waitFor(() => {
      expect(
        invokeMock.mock.calls.filter(([cmd]) => cmd === 'download_vlm_model')
      ).toHaveLength(2);
    });
  });

  it('distinguishes downloadSnapshot === null with Retry UI in Settings and reloads status on click', async () => {
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {});
    let shouldFail = true;
    setupDefaultMocks({
      downloadStatus: () =>
        shouldFail
          ? Promise.reject(new Error('IPC status unavailable'))
          : Promise.resolve(
              makeSnapshot({
                runtime_installed: { cuda: true, vulkan: false, cpu: false },
                vlm_installed: true,
                vlm_corrupt: null,
                layout_installed: false,
                layout_corrupt: null,
              })
            ),
    });

    render(<App />);

    await waitFor(() => {
      expect(screen.getByRole('region', { name: /document intake/i })).toBeInTheDocument();
    });

    const nav = screen.getByRole('navigation', { name: 'Application Navigation' });
    fireEvent.click(within(nav).getByRole('button', { name: 'Settings' }));

    const managedRegion = await screen.findByRole('region', {
      name: 'Managed Runtime and Model Downloads',
    });
    const alert = within(managedRegion).getByRole('alert');
    expect(alert).toHaveTextContent(/could not check installed model status/i);
    expect(within(managedRegion).getAllByText('Status Unavailable')).toHaveLength(3);

    shouldFail = false;
    fireEvent.click(within(alert).getByRole('button', { name: /retry/i }));

    await waitFor(() => {
      expect(within(managedRegion).queryByText('Status Unavailable')).toBeNull();
    });
    expect(within(managedRegion).getAllByText('Installed (Verified)')).toHaveLength(2);
    warnSpy.mockRestore();
  });

  it('renders Status Unavailable and Retry button in SetupView when downloadSnapshot is null', () => {
    const onRetryStatus = vi.fn();
    render(
      <SetupView
        settings={{
          backend: 'cuda',
          dpi: 150,
          prompt_mode: 'text',
          two_stage_layout: true,
          port: 8080,
          max_tokens: 4096,
          max_image_dimension: 2048,
          timeout_secs: 60,
          max_retries: 2,
        }}
        hardwareHint={null}
        downloadSnapshot={null}
        progressByTarget={{}}
        errorByTarget={{}}
        startingByTarget={{}}
        batchState={{ active: false, total: 0, completed: 0, queue: [] }}
        onDownloadAll={vi.fn()}
        onCancelAll={vi.fn()}
        onDownloadRuntime={vi.fn()}
        onDownloadVlm={vi.fn()}
        onDownloadLayout={vi.fn()}
        onCancelDownload={vi.fn()}
        onRetryStatus={onRetryStatus}
        onContinueToWorkspace={vi.fn()}
        onOpenSettings={vi.fn()}
      />
    );

    const alert = screen.getByRole('alert');
    expect(alert).toHaveTextContent(/could not check installed model status/i);
    expect(screen.getAllByText('Status Unavailable')).toHaveLength(3);
    expect(screen.getByRole('button', { name: /^download$/i })).toBeDisabled();

    fireEvent.click(within(alert).getByRole('button', { name: /retry/i }));
    expect(onRetryStatus).toHaveBeenCalledTimes(1);
  });
});
