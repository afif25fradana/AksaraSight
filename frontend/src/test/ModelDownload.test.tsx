import React from 'react';
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { render, screen, waitFor, act, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import App from '../App';
import { SettingsView } from '../components/settings/SettingsView';
import { ModelStatusInfo } from '../types';
import { ServerEventsProvider } from '../context/ServerEventsContext';

class MockEventSource {
  static instances: MockEventSource[] = [];
  listeners: Record<string, ((event: any) => void)[]> = {};
  onmessage: ((event: any) => void) | null = null;
  onopen: any = null;
  onerror: any = null;
  close = vi.fn();

  constructor(public url: string) {
    MockEventSource.instances.push(this);
  }

  addEventListener(type: string, listener: (event: any) => void) {
    if (!this.listeners[type]) this.listeners[type] = [];
    this.listeners[type].push(listener);
  }

  removeEventListener(type: string, listener: (event: any) => void) {
    if (this.listeners[type]) {
      this.listeners[type] = this.listeners[type].filter((l) => l !== listener);
    }
  }

  emit(type: string, data: any) {
    const event = { data: typeof data === 'string' ? data : JSON.stringify(data) };
    if (this.listeners[type]) {
      this.listeners[type].forEach((l) => l(event));
    }
    if (type === 'message' && this.onmessage) {
      this.onmessage(event);
    }
  }
}

const mockDownloadedStatus: ModelStatusInfo = {
  repo: 'PaddlePaddle/PaddleOCR-VL-1.6-GGUF',
  revision: '511b0964',
  downloaded: true,
  model_path: 'C:\\Users\\TestUser\\AppData\\Local\\AksaraSight\\models\\PaddleOCR-VL-1.6-GGUF.gguf',
  mmproj_path: 'C:\\Users\\TestUser\\AppData\\Local\\AksaraSight\\models\\PaddleOCR-VL-1.6-GGUF-mmproj.gguf',
  total_bytes: 1817539616,
  is_downloading: false,
  bytes_downloaded: 1817539616,
  percent: 100,
  active_file: null,
  error: null,
};

const mockNotDownloadedStatus: ModelStatusInfo = {
  repo: 'PaddlePaddle/PaddleOCR-VL-1.6-GGUF',
  revision: '511b0964',
  downloaded: false,
  model_path: null,
  mmproj_path: null,
  total_bytes: 1817539616,
  is_downloading: false,
  bytes_downloaded: 0,
  percent: 0,
  active_file: null,
  error: null,
};

const mockDownloadingStatus: ModelStatusInfo = {
  repo: 'PaddlePaddle/PaddleOCR-VL-1.6-GGUF',
  revision: '511b0964',
  downloaded: false,
  model_path: null,
  mmproj_path: null,
  total_bytes: 1817539616,
  is_downloading: true,
  bytes_downloaded: 908769808,
  percent: 50,
  active_file: 'PaddleOCR-VL-1.6-GGUF.gguf',
  error: null,
};

describe('Model Weights Management UI and Download Workflow', () => {
  const originalFetch = global.fetch;
  const originalEventSource = global.EventSource;

  beforeEach(() => {
    vi.restoreAllMocks();
    MockEventSource.instances = [];
    global.EventSource = MockEventSource as any;

    globalThis.fetch = window.fetch = vi.fn().mockImplementation((url: string) => {
      const urlStr = String(url);
      if (urlStr.includes('/api/model/status')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => mockNotDownloadedStatus,
        } as Response);
      }
      if (urlStr.includes('/api/server/status')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({
            status: 'offline',
            ownership: 'none',
            managed_by_web: false,
            message: 'Server offline',
            endpoint: 'http://127.0.0.1:8080',
            pid: null,
            recent_logs: [],
          }),
        } as Response);
      }
      if (urlStr.includes('/api/settings')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({}),
        } as Response);
      }
      if (urlStr.includes('/api/doctor')) {
        return Promise.resolve({
          ok: false,
          status: 404,
          json: async () => ({ report: null }),
        } as Response);
      }
      if (urlStr.includes('/api/documents')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => [],
        } as Response);
      }
      if (urlStr.includes('/health')) {
        return Promise.resolve({
          ok: false,
          status: 503,
          json: async () => ({ status: 'offline' }),
        } as Response);
      }
      return Promise.resolve({
        ok: true,
        status: 200,
        json: async () => ({}),
      } as Response);
    });
  });

  afterEach(() => {
    global.fetch = originalFetch;
    global.EventSource = originalEventSource;
  });

  // Test 1: renders model status from GET /api/model/status and displays downloaded badge
  it('renders model status from GET /api/model/status and displays downloaded badge', async () => {
    globalThis.fetch = window.fetch = vi.fn().mockImplementation((url: string) => {
      const urlStr = String(url);
      if (urlStr.includes('/api/model/status')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => mockDownloadedStatus,
        } as Response);
      }
      if (urlStr.includes('/api/settings')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({}),
        } as Response);
      }
      if (urlStr.includes('/api/doctor')) {
        return Promise.resolve({
          ok: false,
          status: 404,
          json: async () => ({ report: null }),
        } as Response);
      }
      return Promise.resolve({
        ok: true,
        status: 200,
        json: async () => ({}),
      } as Response);
    });

    render(<SettingsView />);

    // Wait for model status to load and verify downloaded badge
    const badge = await screen.findByText(/Downloaded \(Verified Local Weights\)/i);
    expect(badge).toBeInTheDocument();
    expect(badge).toHaveClass('text-[#78c697]');
    expect(badge).toHaveClass('bg-[#78c697]/15');

    // Verify metadata
    expect(screen.getByText('PaddleOCR-VL-1.6')).toBeInTheDocument();
    expect(screen.getByText(/PaddlePaddle\/PaddleOCR-VL-1.6-GGUF/)).toBeInTheDocument();
    expect(screen.getByText(/511b0964/)).toBeInTheDocument();
    expect(screen.getByText('1.69 GB')).toBeInTheDocument();

    // Verify Re-download button text when already downloaded
    expect(screen.getByRole('button', { name: /Re-download Weights/i })).toBeInTheDocument();
    expect(screen.getByText('Model verified & ready for offline inference.')).toBeInTheDocument();
  });

  // Test 2: displays "Not Downloaded (Download required)" when not downloaded
  it('displays "Not Downloaded (Download required)" when not downloaded', async () => {
    render(<SettingsView modelStatus={mockNotDownloadedStatus} />);

    const badge = await screen.findByText(/Not Downloaded \(Download required\)/i);
    expect(badge).toBeInTheDocument();
    expect(badge).toHaveClass('text-amber-300');
    expect(badge).toHaveClass('bg-amber-400/15');

    // Verify "Download Pinned Model" action button
    expect(screen.getByRole('button', { name: 'Download Pinned Model' })).toBeInTheDocument();
  });

  // Test 3: clicking "Download Pinned Model" calls POST /api/model/download
  it('clicking "Download Pinned Model" calls POST /api/model/download', async () => {
    const user = userEvent.setup();
    let downloadCalled = false;

    global.fetch = vi.fn().mockImplementation((url: string, init?: RequestInit) => {
      const urlStr = String(url);
      if (urlStr.includes('/api/model/download') && init?.method === 'POST') {
        downloadCalled = true;
        return Promise.resolve({
          ok: true,
          status: 202,
          json: async () => ({ started: true, message: 'Model download initiated' }),
        } as Response);
      }
      if (urlStr.includes('/api/model/status')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => mockNotDownloadedStatus,
        } as Response);
      }
      return Promise.resolve({
        ok: true,
        status: 200,
        json: async () => ({}),
      } as Response);
    });

    render(<SettingsView modelStatus={mockNotDownloadedStatus} />);

    const downloadBtn = await screen.findByRole('button', { name: 'Download Pinned Model' });
    await user.click(downloadBtn);

    await waitFor(() => {
      expect(downloadCalled).toBe(true);
    });
  });

  // Test 4: renders progress bar and Cancel button when is_downloading is true
  it('renders progress bar and Cancel button when is_downloading is true', async () => {
    render(<SettingsView modelStatus={mockDownloadingStatus} />);

    // Verify progress text and active file
    expect(await screen.findByText('PaddleOCR-VL-1.6-GGUF.gguf')).toBeInTheDocument();
    expect(screen.getByText(/50%/)).toBeInTheDocument();

    // Verify Cancel button is present
    const cancelBtn = screen.getByRole('button', { name: 'Cancel Download' });
    expect(cancelBtn).toBeInTheDocument();

    // Verify progress bar style width is 50%
    const progressBar = document.querySelector('div[style*="width: 50%"]');
    expect(progressBar).toBeInTheDocument();

    // Verify "Download Pinned Model" button is NOT rendered while downloading
    expect(screen.queryByRole('button', { name: 'Download Pinned Model' })).not.toBeInTheDocument();
  });

  // Test 5: clicking "Cancel Download" calls POST /api/model/download/cancel
  it('clicking "Cancel Download" calls POST /api/model/download/cancel', async () => {
    const user = userEvent.setup();
    let cancelCalled = false;

    global.fetch = vi.fn().mockImplementation((url: string, init?: RequestInit) => {
      const urlStr = String(url);
      if (urlStr.includes('/api/model/download/cancel') && init?.method === 'POST') {
        cancelCalled = true;
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({ cancelled: true, message: 'Download cancellation requested' }),
        } as Response);
      }
      if (urlStr.includes('/api/model/status')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => mockDownloadingStatus,
        } as Response);
      }
      return Promise.resolve({
        ok: true,
        status: 200,
        json: async () => ({}),
      } as Response);
    });

    render(<SettingsView modelStatus={mockDownloadingStatus} />);

    const cancelBtn = await screen.findByRole('button', { name: 'Cancel Download' });
    await user.click(cancelBtn);

    await waitFor(() => {
      expect(cancelCalled).toBe(true);
    });
  });


  // Test 6: App integration receives model_download_progress SSE event and updates SettingsView
  it('App integration: receives model_download_progress SSE event and updates SettingsView', async () => {
    const user = userEvent.setup();

    globalThis.fetch = window.fetch = vi.fn().mockImplementation((url: string) => {
      const urlStr = String(url);
      if (urlStr === '/api/server/status') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({
            status: 'ready',
            ownership: 'managed',
            managed_by_web: true,
            message: 'Ready',
            endpoint: 'http://127.0.0.1:8080',
            pid: 1234,
            recent_logs: [],
          }),
        } as Response);
      }
      if (urlStr === '/api/documents') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => [],
        } as Response);
      }
      if (urlStr === '/api/model/status') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => mockNotDownloadedStatus,
        } as Response);
      }
      if (urlStr === '/health') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({ status: 'ok' }),
        } as Response);
      }
      if (urlStr.includes('/api/doctor')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({
            overall_status: 'ok',
            checks: [
              { name: 'Hardware Acceleration', status: 'ok', message: 'NVIDIA RTX 4090' },
            ],
          }),
        } as Response);
      }
      if (urlStr.includes('/api/doctor')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({ checks: [] }),
        } as Response);
      }
      return Promise.resolve({
        ok: true,
        status: 200,
        json: async () => ({}),
      } as Response);
    });

    render(<App />);

    // Navigate to Settings
    const settingsNavBtn = await screen.findByRole('button', { name: 'Settings' });
    await user.click(settingsNavBtn);

    // Initial state: Not Downloaded
    expect(await screen.findByText(/Not Downloaded \(Download required\)/i)).toBeInTheDocument();

    // Broadcast SSE progress event
    const sseInstance = MockEventSource.instances[0];
    expect(sseInstance).toBeDefined();

    act(() => {
      sseInstance.emit('model_download_progress', {
        is_downloading: true,
        bytes_downloaded: 908769808,
        total_bytes: 1817539616,
        percent: 50,
        active_file: 'PaddleOCR-VL-1.6-GGUF.gguf',
        error: null,
      });
    });

    // Verify progress UI appears in SettingsView
    expect(await screen.findByText('Cancel Download')).toBeInTheDocument();
    expect(screen.getByText('PaddleOCR-VL-1.6-GGUF.gguf')).toBeInTheDocument();
    expect(screen.getByText(/50%/)).toBeInTheDocument();
  });

  // Test 7: clicking "Re-download Weights" opens in-DOM alertdialog and aborts when Cancel is clicked
  it('clicking "Re-download Weights" opens in-DOM alertdialog and aborts when Cancel is clicked', async () => {
    const user = userEvent.setup();
    let downloadCalled = false;

    global.fetch = vi.fn().mockImplementation((url: string, init?: RequestInit) => {
      const urlStr = String(url);
      if (urlStr.includes('/api/model/download') && init?.method === 'POST') {
        downloadCalled = true;
        return Promise.resolve({
          ok: true,
          status: 202,
          json: async () => ({ started: true }),
        } as Response);
      }
      return Promise.resolve({
        ok: true,
        status: 200,
        json: async () => mockDownloadedStatus,
      } as Response);
    });

    render(<SettingsView modelStatus={mockDownloadedStatus} />);

    const redownloadBtn = await screen.findByRole('button', { name: 'Re-download Weights' });
    await user.click(redownloadBtn);

    const dialog = screen.getByRole('alertdialog');
    expect(dialog).toBeInTheDocument();
    expect(within(dialog).getByText('Re-download Model Weights')).toBeInTheDocument();
    expect(
      within(dialog).getByText(
        'Model weights are already verified and installed locally. Do you want to re-download the ~1.82 GB model from Hugging Face?'
      )
    ).toBeInTheDocument();

    const cancelBtn = within(dialog).getByRole('button', { name: 'Cancel' });
    await user.click(cancelBtn);

    expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument();
    expect(downloadCalled).toBe(false);
  });

  // Test 8: clicking "Re-download Weights" opens in-DOM alertdialog and proceeds when confirmed
  it('clicking "Re-download Weights" opens in-DOM alertdialog and proceeds when confirmed', async () => {
    const user = userEvent.setup();
    let downloadCalled = false;

    global.fetch = vi.fn().mockImplementation((url: string, init?: RequestInit) => {
      const urlStr = String(url);
      if (urlStr.includes('/api/model/download') && init?.method === 'POST') {
        downloadCalled = true;
        return Promise.resolve({
          ok: true,
          status: 202,
          json: async () => ({ started: true }),
        } as Response);
      }
      if (urlStr.includes('/api/model/status')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => mockDownloadedStatus,
        } as Response);
      }
      return Promise.resolve({
        ok: true,
        status: 200,
        json: async () => ({}),
      } as Response);
    });

    render(<SettingsView modelStatus={mockDownloadedStatus} />);

    const redownloadBtn = await screen.findByRole('button', { name: 'Re-download Weights' });
    await user.click(redownloadBtn);

    const dialog = screen.getByRole('alertdialog');
    expect(dialog).toBeInTheDocument();

    const confirmBtn = within(dialog).getByRole('button', { name: 'Re-download Weights' });
    await user.click(confirmBtn);

    expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument();
    await waitFor(() => {
      expect(downloadCalled).toBe(true);
    });
  });

  // Test 9: App integration: model download completion event updates status badge immediately to Downloaded without refresh
  it('App integration: model download completion event updates status badge immediately to Downloaded without refresh', async () => {
    const user = userEvent.setup();
    let currentStatus = mockNotDownloadedStatus;

    globalThis.fetch = window.fetch = vi.fn().mockImplementation((url: string) => {
      const urlStr = String(url);
      if (urlStr === '/api/server/status') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({
            status: 'ready',
            ownership: 'managed',
            managed_by_web: true,
            message: 'Ready',
            endpoint: 'http://127.0.0.1:8080',
            pid: 1234,
            recent_logs: [],
          }),
        } as Response);
      }
      if (urlStr === '/api/documents') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => [],
        } as Response);
      }
      if (urlStr === '/api/model/status') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => currentStatus,
        } as Response);
      }
      if (urlStr === '/api/settings') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({ dpi: 100 }),
        } as Response);
      }
      if (urlStr === '/health') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({ status: 'ok' }),
        } as Response);
      }
      if (urlStr.includes('/api/doctor')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({
            overall_status: 'ok',
            checks: [
              { name: 'Hardware Acceleration', status: 'ok', message: 'NVIDIA RTX 4090' },
            ],
          }),
        } as Response);
      }
      return Promise.resolve({
        ok: true,
        status: 200,
        json: async () => ({}),
      } as Response);
    });

    render(<App />);

    const settingsNavBtn = await screen.findByRole('button', { name: 'Settings' });
    await user.click(settingsNavBtn);

    expect(await screen.findByText(/Not Downloaded \(Download required\)/i)).toBeInTheDocument();

    const sseInstance = MockEventSource.instances[0];
    expect(sseInstance).toBeDefined();

    currentStatus = mockDownloadedStatus;
    act(() => {
      sseInstance.emit('model_download_progress', {
        status: 'completed',
        is_downloading: false,
        bytes_downloaded: 1817539616,
        total_bytes: 1817539616,
        percent: 100,
        downloaded: true,
        active_file: null,
        error: null,
      });
    });

    expect(await screen.findByText(/Downloaded \(Verified Local Weights\)/i)).toBeInTheDocument();
    await waitFor(() => expect(globalThis.fetch).toHaveBeenCalledWith('/api/doctor'));
    await waitFor(() => expect(globalThis.fetch).toHaveBeenCalledWith('/api/settings'));
  });

  // Test 10: PP-DocLayoutV3 card renders not-downloaded and downloaded states and triggers direct POST without modal or cancel button
  it('renders PP-DocLayoutV3 layout model card and triggers POST /api/layout-model/download directly without modal', async () => {
    const user = userEvent.setup();
    let layoutDownloadCalls = 0;

    const statusWithLayoutNotDownloaded: any = {
      ...mockDownloadedStatus,
      layout_model: {
        repo: 'PaddlePaddle/PP-DocLayoutV3_onnx',
        revision: '46bbdf188bb0a772c08aed74882ce7e51a8f1ea6',
        downloaded: false,
        path: null,
        total_bytes: 130502049,
        is_downloading: false,
        bytes_downloaded: 0,
        percent: 0,
        active_file: null,
        error: null,
      },
    };

    const statusWithLayoutDownloaded: any = {
      ...mockDownloadedStatus,
      layout_model: {
        ...statusWithLayoutNotDownloaded.layout_model,
        downloaded: true,
        path: 'C:\\models\\inference.onnx',
        bytes_downloaded: 130502049,
        percent: 100,
      },
    };

    let currentStatus = statusWithLayoutNotDownloaded;

    globalThis.fetch = window.fetch = vi.fn().mockImplementation((url: string, init?: RequestInit) => {
      const urlStr = String(url);
      if (urlStr.includes('/api/layout-model/download') && init?.method === 'POST') {
        layoutDownloadCalls += 1;
        currentStatus = statusWithLayoutDownloaded;
        return Promise.resolve({
          ok: true,
          status: 202,
          json: async () => ({ started: true }),
        } as Response);
      }
      if (urlStr.includes('/api/model/status')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => currentStatus,
        } as Response);
      }
      if (urlStr.includes('/api/settings')) {
        return Promise.resolve({ ok: true, status: 200, json: async () => ({}) } as Response);
      }
      if (urlStr.includes('/api/doctor')) {
        return Promise.resolve({ ok: false, status: 404, json: async () => ({}) } as Response);
      }
      return Promise.resolve({ ok: true, status: 200, json: async () => ({}) } as Response);
    });

    render(<SettingsView />);

    expect(await screen.findByText(/Layout Detection Model \(PP-DocLayoutV3\)/i)).toBeInTheDocument();
    expect(screen.getByText('PP-DocLayoutV3')).toBeInTheDocument();
    expect(screen.getByText('124.46 MB')).toBeInTheDocument();
    expect(screen.getByText(/Optional \(Not Downloaded\)/i)).toBeInTheDocument();

    const downloadLayoutBtn = screen.getByRole('button', { name: 'Download Layout Model' });
    await user.click(downloadLayoutBtn);

    await waitFor(() => {
      expect(layoutDownloadCalls).toBe(1);
    });
    expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument();
    expect(await screen.findByText(/Layout Model Ready/i)).toBeInTheDocument();

    // Re-download Layout Model also triggers directly without modal
    const redownloadLayoutBtn = screen.getByRole('button', { name: 'Re-download Layout Model' });
    await user.click(redownloadLayoutBtn);
    expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument();
    await waitFor(() => {
      expect(layoutDownloadCalls).toBe(2);
    });
  });

  // Test 11: Standalone SettingsView subscribes to layout_model_download_progress SSE and refreshes on terminal event
  it('standalone SettingsView updates layout model progress via SSE without Cancel button and refreshes on completion', async () => {
    const eventListeners: Record<string, ((e: MessageEvent) => void)[]> = {};
    const mockEventSource = {
      addEventListener: vi.fn((event: string, cb: (e: MessageEvent) => void) => {
        if (!eventListeners[event]) eventListeners[event] = [];
        eventListeners[event].push(cb);
      }),
      removeEventListener: vi.fn(),
      close: vi.fn(),
    };

    let modelStatusFetchCount = 0;
    let currentLayoutDownloaded = false;

    globalThis.fetch = window.fetch = vi.fn().mockImplementation((url: string) => {
      const urlStr = String(url);
      if (urlStr.includes('/api/model/status')) {
        modelStatusFetchCount += 1;
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({
            ...mockDownloadedStatus,
            layout_model: {
              repo: 'PaddlePaddle/PP-DocLayoutV3_onnx',
              revision: '46bbdf188bb0a772c08aed74882ce7e51a8f1ea6',
              downloaded: currentLayoutDownloaded,
              path: currentLayoutDownloaded ? 'C:\\models\\inference.onnx' : null,
              total_bytes: 130502049,
              is_downloading: false,
              bytes_downloaded: currentLayoutDownloaded ? 130502049 : 0,
              percent: currentLayoutDownloaded ? 100 : 0,
              active_file: null,
              error: null,
            },
          }),
        } as Response);
      }
      if (urlStr.includes('/api/settings')) {
        return Promise.resolve({ ok: true, status: 200, json: async () => ({}) } as Response);
      }
      if (urlStr.includes('/api/doctor')) {
        return Promise.resolve({ ok: false, status: 404, json: async () => ({}) } as Response);
      }
      return Promise.resolve({ ok: true, status: 200, json: async () => ({}) } as Response);
    });

    render(
      <ServerEventsProvider eventSource={mockEventSource}>
        <SettingsView />
      </ServerEventsProvider>
    );

    expect(await screen.findByText(/Optional \(Not Downloaded\)/i)).toBeInTheDocument();
    expect(modelStatusFetchCount).toBe(1);

    const layoutHandler = eventListeners['layout_model_download_progress']?.[0];
    expect(layoutHandler).toBeDefined();

    act(() => {
      layoutHandler!({
        data: JSON.stringify({
          is_downloading: true,
          bytes_downloaded: 65251024,
          total_bytes: 130502049,
          percent: 50,
          active_file: 'inference.onnx',
          error: null,
        }),
      } as MessageEvent);
    });

    expect(await screen.findByText('inference.onnx')).toBeInTheDocument();
    expect(screen.getByText(/50%/)).toBeInTheDocument();
    // No Cancel button for layout model download
    expect(screen.queryByRole('button', { name: /Cancel Download/i })).not.toBeInTheDocument();

    currentLayoutDownloaded = true;
    act(() => {
      layoutHandler!({
        data: JSON.stringify({
          status: 'completed',
          downloaded: true,
          is_downloading: false,
          bytes_downloaded: 130502049,
          total_bytes: 130502049,
          percent: 100,
          active_file: null,
          error: null,
        }),
      } as MessageEvent);
    });

    expect(await screen.findByText(/Layout Model Ready/i)).toBeInTheDocument();
    await waitFor(() => {
      expect(modelStatusFetchCount).toBe(2);
    });
  });

  // Test 12: App integration re-fetches /api/model/status on SSE reconnect and on Settings open while download is active
  it('App integration: re-fetches /api/model/status on SSE reconnect and on Settings open when download is active', async () => {
    const user = userEvent.setup();
    let modelStatusFetches = 0;

    globalThis.fetch = window.fetch = vi.fn().mockImplementation((url: string) => {
      const urlStr = String(url);
      if (urlStr === '/api/server/status') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({
            status: 'ready',
            ownership: 'managed',
            managed_by_web: true,
            message: 'Ready',
            endpoint: 'http://127.0.0.1:8080',
            pid: 1234,
            recent_logs: [],
          }),
        } as Response);
      }
      if (urlStr === '/api/documents') {
        return Promise.resolve({ ok: true, status: 200, json: async () => [] } as Response);
      }
      if (urlStr === '/api/model/status') {
        modelStatusFetches += 1;
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({
            ...mockDownloadedStatus,
            layout_model: {
              repo: 'PaddlePaddle/PP-DocLayoutV3_onnx',
              revision: '46bbdf188bb0a772c08aed74882ce7e51a8f1ea6',
              downloaded: false,
              path: null,
              total_bytes: 130502049,
              is_downloading: true,
              bytes_downloaded: 65251024,
              percent: 50,
              active_file: 'inference.onnx',
              error: null,
            },
          }),
        } as Response);
      }
      if (urlStr === '/api/settings') {
        return Promise.resolve({ ok: true, status: 200, json: async () => ({ dpi: 100 }) } as Response);
      }
      return Promise.resolve({ ok: true, status: 200, json: async () => ({}) } as Response);
    });

    render(<App />);

    await waitFor(() => expect(modelStatusFetches).toBe(1));
    const sseInstance = MockEventSource.instances[0];
    expect(sseInstance).toBeDefined();

    // Initial open -> no duplicate fetch; disconnect -> reconnect -> triggers fetchModelStatus
    act(() => {
      sseInstance.emit('open', {});
    });
    expect(modelStatusFetches).toBe(1);

    act(() => {
      sseInstance.emit('error', {});
    });
    act(() => {
      sseInstance.emit('open', {});
    });

    await waitFor(() => expect(modelStatusFetches).toBe(2));

    // Opening Settings while layout download is active triggers fetchModelStatus re-sync
    const settingsNavBtn = await screen.findByRole('button', { name: 'Settings' });
    await user.click(settingsNavBtn);

    await waitFor(() => expect(modelStatusFetches).toBe(3));
    expect(await screen.findByText('inference.onnx')).toBeInTheDocument();
  });
});
