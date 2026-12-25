import React from 'react';
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { renderHook, waitFor, act } from '@testing-library/react';
import { ToastProvider, useToastState } from '../context/ToastContext';
import { useDownloads } from '../hooks/useDownloads';
import { useServerStatus } from '../hooks/useServerStatus';
import { useSettings } from '../hooks/useSettings';
import { useExtractionQueue } from '../hooks/useExtractionQueue';
import { subscribeDragDrop } from '../ipc/events';
import type {
  AppSettings,
  DocumentItem,
  DownloadProgressEvent,
  DownloadSnapshot,
  ServerStatusInfo,
} from '../types';

const invokeMock = vi.fn();
const listenHandlers: Record<string, Set<(ev: { payload: unknown }) => void>> = {};
const listenImplRef: {
  current: (event: string, cb: (ev: { payload: unknown }) => void) => Promise<() => void>;
} = { current: async () => () => {} };
const getWebviewWindowImplRef: {
  current: () => {
    onDragDropEvent: (cb: (ev: { payload: unknown }) => void) => Promise<() => void>;
  };
} = {
  current: () => ({
    onDragDropEvent: async () => () => {},
  }),
};

vi.mock('@tauri-apps/api/core', () => ({
  invoke: (cmd: string, args?: unknown) => invokeMock(cmd, args),
  isTauri: () => true,
}));

vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn((event: string, cb: (ev: { payload: unknown }) => void) =>
    listenImplRef.current(event, cb)
  ),
}));

vi.mock('@tauri-apps/api/webviewWindow', () => ({
  getCurrentWebviewWindow: () => getWebviewWindowImplRef.current(),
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
    setProgressBar: vi.fn().mockResolvedValue(undefined),
  }),
}));

vi.mock('@tauri-apps/plugin-dialog', () => ({
  open: vi.fn(),
  save: vi.fn(),
}));

function emitListenEvent(event: string, payload: unknown) {
  listenHandlers[event]?.forEach((cb) => cb({ payload }));
}

function createDeferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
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
    stage: 'Downloading runtime.zip',
    current_file: 'runtime.zip',
    bytes_downloaded: 500,
    total_bytes: 1000,
    percent: 50,
    done: false,
    error: null,
    ...overrides,
  };
}

function makeSettings(overrides: Partial<AppSettings> = {}): AppSettings {
  return {
    backend: 'cuda',
    dpi: 100,
    prompt_mode: 'text',
    two_stage_layout: true,
    port: 8080,
    max_tokens: 4096,
    max_image_dimension: 2048,
    timeout_secs: 60,
    max_retries: 2,
    ...overrides,
  };
}

function makeDoc(overrides: Partial<DocumentItem> = {}): DocumentItem {
  return {
    id: 'doc-1',
    name: 'sample.pdf',
    path: 'C:\\docs\\sample.pdf',
    pages: 3,
    processedPages: 0,
    currentPage: 1,
    size: '1 MB',
    status: 'Not extracted',
    statusNote: null,
    extractedText: '',
    pagesData: {},
    promptMode: 'text',
    queuePosition: null,
    ...overrides,
  };
}

const wrapper = ({ children }: { children: React.ReactNode }) => (
  <ToastProvider>{children}</ToastProvider>
);

describe('Hook Lifecycle & Async IPC Races', () => {
  beforeEach(() => {
    invokeMock.mockReset();
    for (const k of Object.keys(listenHandlers)) delete listenHandlers[k];
    listenImplRef.current = async (event: string, cb: (ev: { payload: unknown }) => void) => {
      if (!listenHandlers[event]) listenHandlers[event] = new Set();
      listenHandlers[event].add(cb);
      return () => {
        listenHandlers[event]?.delete(cb);
      };
    };
    getWebviewWindowImplRef.current = () => ({
      onDragDropEvent: async () => () => {},
    });
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it('ignores stale refreshStatus active_downloads when live progress or cancel occurs in flight', async () => {
    const staleRefresh = createDeferred<DownloadSnapshot>();
    const staleAfterCancel = createDeferred<DownloadSnapshot>();
    let statusCalls = 0;

    invokeMock.mockImplementation((cmd: string) => {
      switch (cmd) {
        case 'get_download_status':
          statusCalls += 1;
          if (statusCalls === 1) return Promise.resolve(makeSnapshot());
          if (statusCalls === 2) return staleRefresh.promise;
          if (statusCalls === 3) return staleAfterCancel.promise;
          return Promise.resolve(makeSnapshot({ active_downloads: {} }));
        case 'cancel_download':
          return Promise.resolve(true);
        default:
          return Promise.reject(new Error(`Unexpected IPC command: ${cmd}`));
      }
    });

    const { result } = renderHook(() => useDownloads(), { wrapper });
    await waitFor(() => expect(result.current.isInitialLoading).toBe(false));

    // Start refresh #2 (will return stale 10% progress)
    let refreshPromise!: Promise<void>;
    act(() => {
      refreshPromise = result.current.refreshStatus(false);
    });

    // Live 75% progress arrives before refresh #2 resolves
    act(() => {
      emitListenEvent(
        'download-progress',
        makeProgress({ target: 'runtime', bytes_downloaded: 750, total_bytes: 1000, percent: 75 })
      );
    });
    expect(result.current.progressByTarget.runtime?.percent).toBe(75);

    // Resolve stale refresh #2 with 10%
    await act(async () => {
      staleRefresh.resolve(
        makeSnapshot({
          active_downloads: {
            runtime: makeProgress({ target: 'runtime', bytes_downloaded: 100, total_bytes: 1000, percent: 10 }),
          },
        })
      );
      await refreshPromise;
    });

    // Live 75% progress must not be overwritten by stale 10%
    expect(result.current.progressByTarget.runtime?.percent).toBe(75);

    // Start refresh #3, then cancel runtime before refresh #3 resolves
    let refreshAfterCancelPromise!: Promise<void>;
    act(() => {
      refreshAfterCancelPromise = result.current.refreshStatus(false);
    });

    await act(async () => {
      await result.current.handleCancelDownload('runtime');
      emitListenEvent(
        'download-progress',
        makeProgress({ target: 'runtime', stage: 'Cancelled', done: true, error: 'Cancelled' })
      );
    });
    expect(result.current.progressByTarget.runtime).toBeUndefined();

    // Resolve stale refresh #3 that still listed runtime as active
    await act(async () => {
      staleAfterCancel.resolve(
        makeSnapshot({
          active_downloads: {
            runtime: makeProgress({ target: 'runtime', bytes_downloaded: 750, total_bytes: 1000, percent: 75 }),
          },
        })
      );
      await refreshAfterCancelPromise;
    });

    // Cancelled target must not be resurrected
    expect(result.current.progressByTarget.runtime).toBeUndefined();
  });

  it('clears speed and 3s stall timer for dropped targets on refreshStatus', async () => {
    let statusCalls = 0;
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === 'get_download_status') {
        statusCalls += 1;
        return Promise.resolve(makeSnapshot({ active_downloads: {} }));
      }
      return Promise.reject(new Error(`Unexpected IPC command: ${cmd}`));
    });

    const { result } = renderHook(() => useDownloads(), { wrapper });
    await waitFor(() => expect(result.current.isInitialLoading).toBe(false));

    vi.useFakeTimers();
    const MB = 1024 * 1024;

    act(() => {
      emitListenEvent(
        'download-progress',
        makeProgress({ target: 'runtime', bytes_downloaded: 0, total_bytes: 100 * MB, percent: 0 })
      );
    });
    act(() => {
      vi.advanceTimersByTime(500);
      emitListenEvent(
        'download-progress',
        makeProgress({ target: 'runtime', bytes_downloaded: 4 * MB, total_bytes: 100 * MB, percent: 4 })
      );
    });

    expect(result.current.speedByTarget.runtime).toBeGreaterThan(0);
    expect(vi.getTimerCount()).toBe(1);

    // Refresh with no active downloads and no intervening live events drops runtime
    await act(async () => {
      await result.current.refreshStatus(false);
    });

    expect(statusCalls).toBe(2);
    expect(result.current.speedByTarget.runtime).toBeUndefined();
    expect(vi.getTimerCount()).toBe(0);
  });

  it('guards startBatchDownload double-click and halts batch on per-item Stop', async () => {
    invokeMock.mockImplementation((cmd: string) => {
      switch (cmd) {
        case 'get_download_status':
          return Promise.resolve(makeSnapshot());
        case 'download_runtime':
        case 'download_vlm_model':
          return Promise.resolve();
        case 'cancel_download':
          return Promise.resolve(true);
        default:
          return Promise.reject(new Error(`Unexpected IPC command: ${cmd}`));
      }
    });

    const { result } = renderHook(() => useDownloads(), { wrapper });
    await waitFor(() => expect(result.current.isInitialLoading).toBe(false));

    // Double-click startBatchDownload synchronously
    await act(async () => {
      result.current.startBatchDownload(['runtime', 'vlm_model'], 'cuda');
      result.current.startBatchDownload(['runtime', 'vlm_model'], 'cuda');
      await Promise.resolve();
    });

    expect(result.current.batchState.active).toBe(true);
    expect(result.current.batchState.total).toBe(2);
    expect(invokeMock.mock.calls.filter(([cmd]) => cmd === 'download_runtime')).toHaveLength(1);

    // Per-item Stop on currentTarget must halt batch synchronously
    await act(async () => {
      await result.current.handleCancelDownload('runtime');
    });
    expect(result.current.batchState.active).toBe(false);

    // Trailing done: true for runtime must NOT start vlm_model
    await act(async () => {
      emitListenEvent(
        'download-progress',
        makeProgress({ target: 'runtime', stage: 'Completed', percent: 100, done: true })
      );
      await Promise.resolve();
    });
    expect(invokeMock).not.toHaveBeenCalledWith('download_vlm_model', undefined);
  });

  it('prevents double-click startServer and ignores stale STARTING resolution after live READY', async () => {
    const startDeferred = createDeferred<ServerStatusInfo>();
    invokeMock.mockImplementation((cmd: string) => {
      switch (cmd) {
        case 'get_server_status':
          return Promise.resolve({
            status: 'OFFLINE',
            message: 'Offline',
            endpoint: 'http://127.0.0.1:8080/v1',
            pid: null,
            recent_logs: [],
          });
        case 'start_server':
          return startDeferred.promise;
        default:
          return Promise.reject(new Error(`Unexpected IPC command: ${cmd}`));
      }
    });

    const { result } = renderHook(() => useServerStatus(null), { wrapper });
    await waitFor(() => expect(result.current.serverStatus?.status).toBe('OFFLINE'));

    // Synchronous double-click must only invoke start_server once
    let firstToggle!: Promise<void>;
    act(() => {
      firstToggle = result.current.handleToggleServer();
      void result.current.handleToggleServer();
    });
    expect(invokeMock.mock.calls.filter(([cmd]) => cmd === 'start_server')).toHaveLength(1);

    // Live READY arrives before start_server resolves
    act(() => {
      emitListenEvent('server-status', {
        status: 'READY',
        message: 'Ready',
        endpoint: 'http://127.0.0.1:8080/v1',
        pid: 4242,
        recent_logs: [],
      });
    });
    expect(result.current.serverStatus?.status).toBe('READY');
    expect(result.current.isTransitioning).toBe(false);

    // Stale start_server resolves with STARTING — must NOT regress READY
    await act(async () => {
      startDeferred.resolve({
        status: 'STARTING',
        message: 'Starting...',
        endpoint: 'http://127.0.0.1:8080/v1',
        pid: null,
        recent_logs: [],
      });
      await firstToggle;
    });

    expect(result.current.serverStatus?.status).toBe('READY');
    expect(result.current.isTransitioning).toBe(false);
  });

  it('serializes DPI saves, rolls back to committed state on error, and ignores stale startup getSettings', async () => {
    const startupSettings = createDeferred<AppSettings>();
    const save150 = createDeferred<AppSettings>();
    const save200 = createDeferred<AppSettings>();
    const saveOrder: number[] = [];

    invokeMock.mockImplementation((cmd: string, args?: unknown) => {
      switch (cmd) {
        case 'get_settings':
          return startupSettings.promise;
        case 'detect_hardware_default':
          return Promise.resolve({
            gpu_name: 'RTX 4070',
            vram_mb: 12288,
            driver_version: '560.94',
            cuda_supported: true,
            recommended_backend: 'cuda',
          });
        case 'save_settings': {
          const payload = (args as { settings: AppSettings }).settings;
          saveOrder.push(payload.dpi);
          if (payload.dpi === 150) return save150.promise;
          if (payload.dpi === 200) return save200.promise;
          return Promise.resolve(payload);
        }
        default:
          return Promise.reject(new Error(`Unexpected IPC command: ${cmd}`));
      }
    });

    const { result } = renderHook(() => useSettings(), { wrapper });

    // Trigger two rapid DPI changes before startup get_settings settles
    let p1!: Promise<void>;
    let p2!: Promise<void>;
    act(() => {
      p1 = result.current.handleDpiChange(150);
      p2 = result.current.handleDpiChange(200);
    });

    // Stale startup get_settings resolves with dpi: 100 — must be ignored since saveSeq > 0
    await act(async () => {
      startupSettings.resolve(makeSettings({ dpi: 100 }));
      await Promise.resolve();
    });
    expect(result.current.settings.dpi).toBe(200);

    // Second save must NOT have started while first save is still in flight
    expect(saveOrder).toEqual([150]);

    // First save succeeds (commits dpi: 150)
    await act(async () => {
      save150.resolve(makeSettings({ dpi: 150 }));
      await p1;
    });

    await waitFor(() => expect(saveOrder).toEqual([150, 200]));

    // Second save fails -> must roll back to committed dpi: 150 (not 100 or 200)
    await act(async () => {
      save200.reject(new Error('Disk write failed'));
      await p2;
    });

    expect(result.current.settings.dpi).toBe(150);
  });

  it('guards listDocuments vs live queue, prunes currentPageByDoc, toasts empty-error Failed, keeps documents ref stable, and hides handleRegisterPaths', async () => {
    const listDeferred = createDeferred<DocumentItem[]>();
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === 'list_documents') return listDeferred.promise;
      return Promise.reject(new Error(`Unexpected IPC command: ${cmd}`));
    });

    const { result } = renderHook(
      () => ({
        queue: useExtractionQueue(100),
        toasts: useToastState(),
      }),
      { wrapper }
    );

    await waitFor(() => expect(listenHandlers['queue-updated']?.size).toBe(1));

    expect('handleRegisterPaths' in result.current.queue).toBe(false);

    // Live queue-updated arrives before initial list_documents resolves
    const liveDoc = makeDoc({ id: 'doc-live', name: 'live.pdf', pages: 3 });
    act(() => {
      emitListenEvent('queue-updated', [liveDoc]);
    });
    expect(result.current.queue.documents.map((d) => d.id)).toEqual(['doc-live']);

    // Stale list_documents resolves with older doc — must NOT clobber live queue
    await act(async () => {
      listDeferred.resolve([makeDoc({ id: 'doc-stale', name: 'stale.pdf' })]);
      await Promise.resolve();
    });
    expect(result.current.queue.documents.map((d) => d.id)).toEqual(['doc-live']);

    // Select liveDoc and flip pages: documents array reference must stay stable
    act(() => {
      result.current.queue.setSelectedDocId('doc-live');
    });
    const docsRefBeforeFlip = result.current.queue.documents;
    act(() => {
      result.current.queue.handlePageChange(3);
    });
    expect(result.current.queue.documents).toBe(docsRefBeforeFlip);
    expect(result.current.queue.selectedDocument?.currentPage).toBe(3);

    // Removing doc-live and re-adding it must prune stale page 3 back to page 1
    act(() => {
      emitListenEvent('queue-updated', []);
    });
    act(() => {
      emitListenEvent('queue-updated', [liveDoc]);
      result.current.queue.setSelectedDocId('doc-live');
    });
    expect(result.current.queue.selectedDocument?.currentPage).toBe(1);

    // Failed extraction with empty error text must still emit a fallback error toast
    act(() => {
      emitListenEvent('extraction-finished', {
        doc_id: 'doc-live',
        status: 'Failed',
        error: '',
      });
    });
    expect(
      result.current.toasts.some((t) => t.type === 'error' && t.message.length > 0)
    ).toBe(true);
  });

  it('decouples detectHardwareDefault from settings loading and exposes hardwareError', async () => {
    const hwDeferred = createDeferred<never>();
    invokeMock.mockImplementation((cmd: string) => {
      switch (cmd) {
        case 'get_settings':
          return Promise.resolve(makeSettings({ backend: 'vulkan' }));
        case 'detect_hardware_default':
          return hwDeferred.promise;
        default:
          return Promise.reject(new Error(`Unexpected IPC command: ${cmd}`));
      }
    });

    const { result } = renderHook(() => useSettings(), { wrapper });

    // Settings load must complete without waiting for detectHardwareDefault
    await waitFor(() => expect(result.current.isLoading).toBe(false));
    expect(result.current.settings.backend).toBe('vulkan');

    // Hardware failure exposes hardwareError
    await act(async () => {
      hwDeferred.reject(new Error('NVML probe unavailable'));
      await Promise.resolve();
    });

    await waitFor(() => {
      expect(result.current.hardwareError).toContain('NVML probe unavailable');
    });
  });

  it('rejects asynchronously in subscribeDragDrop on sync throw, isolates safeUnlisten teardown, and toasts subscription failures', async () => {
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {});

    // 1. subscribeDragDrop must return a rejected promise instead of throwing synchronously
    getWebviewWindowImplRef.current = () => {
      throw new Error('Webview window unavailable');
    };
    let returnedPromise: Promise<unknown> | undefined;
    expect(() => {
      returnedPromise = subscribeDragDrop({
        onDragHoverChange: () => {},
        onFilesDropped: () => {},
      });
    }).not.toThrow();
    await expect(returnedPromise).rejects.toThrow('Webview window unavailable');

    // 2. Teardown isolation: throwing unlisten on first listener must not skip subsequent unlisten
    getWebviewWindowImplRef.current = () => ({
      onDragDropEvent: async () => () => {},
    });
    const secondUnlisten = vi.fn();
    listenImplRef.current = async (event: string) => {
      if (event === 'queue-updated') {
        return () => {
          throw new Error('unlisten boom');
        };
      }
      return secondUnlisten;
    };
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === 'list_documents') return Promise.resolve([]);
      return Promise.reject(new Error(`Unexpected IPC command: ${cmd}`));
    });

    const { unmount } = renderHook(() => useExtractionQueue(100), { wrapper });
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith('list_documents', undefined));
    expect(() => unmount()).not.toThrow();
    await waitFor(() => expect(secondUnlisten).toHaveBeenCalled());

    // 3. Subscription failure surfaces a user-visible warning toast
    listenImplRef.current = async () => {
      throw new Error('IPC event bus offline');
    };
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === 'get_download_status') return Promise.resolve(makeSnapshot());
      return Promise.reject(new Error(`Unexpected IPC command: ${cmd}`));
    });

    const { result } = renderHook(
      () => ({
        downloads: useDownloads(),
        toasts: useToastState(),
      }),
      { wrapper }
    );
    await waitFor(() =>
      expect(
        result.current.toasts.some((t) => t.type === 'warning' || t.type === 'error')
      ).toBe(true)
    );

    warnSpy.mockRestore();
  });

  it('handles start_server and stop_server success/failure paths and live server-status transitions', async () => {
    let failNextStart = false;
    let failNextStop = false;

    invokeMock.mockImplementation((cmd: string) => {
      switch (cmd) {
        case 'get_server_status':
          return Promise.resolve({
            status: 'OFFLINE',
            message: 'Offline',
            endpoint: 'http://127.0.0.1:8080/v1',
            pid: null,
            recent_logs: [],
          });
        case 'start_server':
          if (failNextStart) {
            return Promise.reject(new Error('Port 8080 already in use'));
          }
          return Promise.resolve({
            status: 'READY',
            message: 'Ready',
            endpoint: 'http://127.0.0.1:8080/v1',
            pid: 5150,
            recent_logs: [],
          });
        case 'stop_server':
          if (failNextStop) {
            return Promise.reject(new Error('Process terminate denied'));
          }
          return Promise.resolve({
            status: 'OFFLINE',
            message: 'Stopped',
            endpoint: 'http://127.0.0.1:8080/v1',
            pid: null,
            recent_logs: [],
          });
        default:
          return Promise.reject(new Error(`Unexpected IPC command: ${cmd}`));
      }
    });

    const { result, rerender } = renderHook(
      ({ activeJob }: { activeJob: string | null }) => ({
        server: useServerStatus(activeJob),
        toasts: useToastState(),
      }),
      { wrapper, initialProps: { activeJob: null as string | null } }
    );

    await waitFor(() => expect(result.current.server.serverStatus?.status).toBe('OFFLINE'));
    expect(result.current.server.isEngineOnline).toBe(false);

    // start_server failure resets transition and surfaces error toast
    failNextStart = true;
    await act(async () => {
      await result.current.server.handleToggleServer();
    });
    expect(result.current.server.isTransitioning).toBe(false);
    expect(result.current.server.isEngineOnline).toBe(false);
    expect(
      result.current.toasts.some(
        (t) => t.type === 'error' && t.message.includes('Port 8080 already in use')
      )
    ).toBe(true);

    // start_server success transitions to READY
    failNextStart = false;
    await act(async () => {
      await result.current.server.handleToggleServer();
    });
    expect(result.current.server.serverStatus?.status).toBe('READY');
    expect(result.current.server.isEngineOnline).toBe(true);
    expect(result.current.server.isTransitioning).toBe(false);

    // Stopping while an extraction is running is blocked with warning toast
    rerender({ activeJob: 'doc-running' });
    await act(async () => {
      await result.current.server.handleToggleServer();
    });
    expect(invokeMock.mock.calls.filter(([cmd]) => cmd === 'stop_server')).toHaveLength(0);
    expect(
      result.current.toasts.some(
        (t) => t.type === 'warning' && t.message.includes('Cannot stop engine')
      )
    ).toBe(true);

    // stop_server failure resets transition and surfaces error toast
    rerender({ activeJob: null });
    failNextStop = true;
    await act(async () => {
      await result.current.server.handleToggleServer();
    });
    expect(result.current.server.isTransitioning).toBe(false);
    expect(result.current.server.serverStatus?.status).toBe('READY');
    expect(
      result.current.toasts.some(
        (t) => t.type === 'error' && t.message.includes('Process terminate denied')
      )
    ).toBe(true);

    // stop_server success transitions back to OFFLINE
    failNextStop = false;
    await act(async () => {
      await result.current.server.handleToggleServer();
    });
    expect(result.current.server.serverStatus?.status).toBe('OFFLINE');
    expect(result.current.server.isEngineOnline).toBe(false);

    // Live server-status events drive ERROR and READY states deterministically
    act(() => {
      emitListenEvent('server-status', {
        status: 'ERROR',
        message: 'CUDA out of memory',
        endpoint: 'http://127.0.0.1:8080/v1',
        pid: null,
        recent_logs: ['OOM'],
      });
    });
    expect(result.current.server.serverStatus?.status).toBe('ERROR');
    expect(result.current.server.serverStatus?.message).toBe('CUDA out of memory');
    expect(result.current.server.isEngineOnline).toBe(false);
  });

  it('merges page-extracted payloads into matching documents and routes extraction-finished statuses to toasts', async () => {
    const initialDoc: DocumentItem = {
      id: 'doc-ev-1',
      name: 'contract.pdf',
      path: 'C:\\docs\\contract.pdf',
      pages: 2,
      processedPages: 0,
      currentPage: 1,
      size: '240 KB',
      status: 'Processing',
      statusNote: null,
      extractedText: '',
      pagesData: {},
      promptMode: 'text',
      queuePosition: 1,
    };

    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === 'list_documents') return Promise.resolve([initialDoc]);
      return Promise.reject(new Error(`Unexpected IPC command: ${cmd}`));
    });

    const { result } = renderHook(
      () => ({
        queue: useExtractionQueue(100),
        toasts: useToastState(),
      }),
      { wrapper }
    );

    await waitFor(() => expect(result.current.queue.documents).toHaveLength(1));

    // Emit page-extracted for matching doc and verify processedPages + pagesData update
    act(() => {
      emitListenEvent('page-extracted', {
        doc_id: 'doc-ev-1',
        page_num: 1,
        page: {
          pageNumber: 1,
          text: '# Clause 1',
          isTruncated: false,
          error: null,
          status: 'SUCCESS',
          latency: 0.42,
          tokens: 18,
        },
      });
      // Unrelated doc_id must be ignored without corrupting tracked documents
      emitListenEvent('page-extracted', {
        doc_id: 'doc-unknown',
        page_num: 1,
        page: {
          pageNumber: 1,
          text: 'Ignored',
          isTruncated: false,
          error: null,
          status: 'SUCCESS',
          latency: 0.1,
          tokens: 2,
        },
      });
    });

    expect(result.current.queue.documents[0].processedPages).toBe(1);
    expect(result.current.queue.documents[0].pagesData[1]?.text).toBe('# Clause 1');

    // Verify extraction-finished status routing: Done, Done with notice, Truncated, Failed
    act(() => {
      emitListenEvent('extraction-finished', { doc_id: 'doc-ev-1', status: 'Done', error: null });
      emitListenEvent('extraction-finished', {
        doc_id: 'doc-ev-1',
        status: 'Done',
        error: 'Fallback to single-stage OCR',
      });
      emitListenEvent('extraction-finished', {
        doc_id: 'doc-ev-1',
        status: 'Truncated',
        error: 'Max tokens reached on page 2',
      });
      emitListenEvent('extraction-finished', {
        doc_id: 'doc-ev-1',
        status: 'Failed',
        error: 'Engine crashed mid-page',
      });
    });

    expect(
      result.current.toasts.some(
        (t) => t.type === 'success' && t.message === 'Document extraction completed'
      )
    ).toBe(true);
    expect(
      result.current.toasts.some(
        (t) => t.type === 'warning' && t.message.includes('Fallback to single-stage OCR')
      )
    ).toBe(true);
    expect(
      result.current.toasts.some(
        (t) => t.type === 'warning' && t.message.includes('Max tokens reached on page 2')
      )
    ).toBe(true);
    expect(
      result.current.toasts.some(
        (t) => t.type === 'error' && t.message.includes('Engine crashed mid-page')
      )
    ).toBe(true);
  });

  it('tracks transitionState direction and only clears on matching terminal server-status events', async () => {
    const startDeferred = createDeferred<ServerStatusInfo>();
    const stopDeferred = createDeferred<ServerStatusInfo>();

    invokeMock.mockImplementation((cmd: string) => {
      switch (cmd) {
        case 'get_server_status':
          return Promise.resolve({
            status: 'OFFLINE',
            message: 'Offline',
            endpoint: 'http://127.0.0.1:8080/v1',
            pid: null,
            recent_logs: [],
          });
        case 'start_server':
          return startDeferred.promise;
        case 'stop_server':
          return stopDeferred.promise;
        default:
          return Promise.reject(new Error(`Unexpected IPC command: ${cmd}`));
      }
    });

    const { result } = renderHook(() => useServerStatus(null), { wrapper });
    await waitFor(() => expect(result.current.serverStatus?.status).toBe('OFFLINE'));
    expect(result.current.transitionState).toBeNull();

    // Start transition: stale OFFLINE and intermediate STARTING must not clear 'starting'
    let startPromise!: Promise<void>;
    act(() => {
      startPromise = result.current.handleToggleServer();
    });
    expect(result.current.transitionState).toBe('starting');
    expect(result.current.isTransitioning).toBe(true);

    act(() => {
      emitListenEvent('server-status', {
        status: 'OFFLINE',
        message: 'Stale offline',
        endpoint: 'http://127.0.0.1:8080/v1',
        pid: null,
        recent_logs: [],
      });
    });
    expect(result.current.transitionState).toBe('starting');
    expect(result.current.isTransitioning).toBe(true);

    act(() => {
      emitListenEvent('server-status', {
        status: 'STARTING',
        message: 'Starting...',
        endpoint: 'http://127.0.0.1:8080/v1',
        pid: 1234,
        recent_logs: [],
      });
    });
    expect(result.current.transitionState).toBe('starting');
    expect(result.current.isTransitioning).toBe(true);

    act(() => {
      emitListenEvent('server-status', {
        status: 'READY',
        message: 'Ready',
        endpoint: 'http://127.0.0.1:8080/v1',
        pid: 1234,
        recent_logs: [],
      });
    });
    expect(result.current.transitionState).toBeNull();
    expect(result.current.isTransitioning).toBe(false);

    await act(async () => {
      startDeferred.resolve({
        status: 'READY',
        message: 'Ready',
        endpoint: 'http://127.0.0.1:8080/v1',
        pid: 1234,
        recent_logs: [],
      });
      await startPromise;
    });

    // Stop transition: stale READY and intermediate STARTING must not clear 'stopping'
    let stopPromise!: Promise<void>;
    act(() => {
      stopPromise = result.current.handleToggleServer();
    });
    expect(result.current.transitionState).toBe('stopping');
    expect(result.current.isTransitioning).toBe(true);

    act(() => {
      emitListenEvent('server-status', {
        status: 'READY',
        message: 'Stale ready',
        endpoint: 'http://127.0.0.1:8080/v1',
        pid: 1234,
        recent_logs: [],
      });
    });
    expect(result.current.transitionState).toBe('stopping');
    expect(result.current.isTransitioning).toBe(true);

    act(() => {
      emitListenEvent('server-status', {
        status: 'STARTING',
        message: 'Stale starting',
        endpoint: 'http://127.0.0.1:8080/v1',
        pid: 1234,
        recent_logs: [],
      });
    });
    expect(result.current.transitionState).toBe('stopping');
    expect(result.current.isTransitioning).toBe(true);

    act(() => {
      emitListenEvent('server-status', {
        status: 'OFFLINE',
        message: 'Stopped',
        endpoint: 'http://127.0.0.1:8080/v1',
        pid: null,
        recent_logs: [],
      });
    });
    expect(result.current.transitionState).toBeNull();
    expect(result.current.isTransitioning).toBe(false);

    await act(async () => {
      stopDeferred.resolve({
        status: 'OFFLINE',
        message: 'Stopped',
        endpoint: 'http://127.0.0.1:8080/v1',
        pid: null,
        recent_logs: [],
      });
      await stopPromise;
    });
  });
});
