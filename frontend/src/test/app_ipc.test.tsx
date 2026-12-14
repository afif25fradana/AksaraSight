import { StrictMode } from 'react';
import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor, act } from '@testing-library/react';
import App from '../App';

const invokeMock = vi.fn();
const listenHandlers: Record<string, Set<(ev: { payload: unknown }) => void>> = {};
const dragDropHandlers = new Set<(ev: { payload: unknown }) => void>();
let listenerDelayMs = 0;
const openDialogMock = vi.fn();
const saveDialogMock = vi.fn();

vi.mock('@tauri-apps/api/core', () => ({
  invoke: (cmd: string, args?: unknown) => invokeMock(cmd, args),
}));

vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(async (event: string, cb: (ev: { payload: unknown }) => void) => {
    if (listenerDelayMs > 0) {
      await new Promise((resolve) => setTimeout(resolve, listenerDelayMs));
    }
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
    onDragDropEvent: async (cb: (ev: { payload: unknown }) => void) => {
      if (listenerDelayMs > 0) {
        await new Promise((resolve) => setTimeout(resolve, listenerDelayMs));
      }
      dragDropHandlers.add(cb);
      return () => {
        dragDropHandlers.delete(cb);
      };
    },
  }),
}));

function emitListenEvent(event: string, payload: unknown) {
  listenHandlers[event]?.forEach((cb) => cb({ payload }));
}

function emitDragDropEvent(payload: unknown) {
  dragDropHandlers.forEach((cb) => cb({ payload }));
}

vi.mock('@tauri-apps/plugin-dialog', () => ({
  open: (...args: unknown[]) => openDialogMock(...args),
  save: (...args: unknown[]) => saveDialogMock(...args),
}));

vi.mock('@tauri-apps/plugin-opener', () => ({
  openPath: vi.fn(),
}));

describe('App Tauri IPC Integration', () => {
  beforeEach(() => {
    invokeMock.mockReset();
    openDialogMock.mockReset();
    saveDialogMock.mockReset();
    for (const k of Object.keys(listenHandlers)) delete listenHandlers[k];
    dragDropHandlers.clear();
    listenerDelayMs = 0;

    invokeMock.mockImplementation((cmd: string) => {
      switch (cmd) {
        case 'get_settings':
          return Promise.resolve({
            backend: 'cuda',
            dpi: 100,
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
          return Promise.resolve({
            runtime_installed: { cuda: true, vulkan: false, cpu: false },
            active_backend: 'cuda',
            vlm_installed: true,
            layout_installed: true,
            layout_corrupt: null,
            active_downloads: {},
          });
        case 'get_server_status':
          return Promise.resolve({
            status: 'READY',
            message: 'Ready',
            endpoint: 'http://127.0.0.1:8080/v1',
            pid: 1010,
            recent_logs: [],
          });
        case 'list_documents':
          return Promise.resolve([]);
        case 'register_documents':
          return Promise.resolve([
            {
              id: 'doc-99',
              name: 'invoice.pdf',
              path: 'C:\\docs\\invoice.pdf',
              pages: 1,
              processedPages: 0,
              currentPage: 1,
              size: '512 KB',
              status: 'Not extracted',
              statusNote: null,
              extractedText: '',
              pagesData: {},
              promptMode: 'text',
              queuePosition: null,
            },
          ]);
        case 'export_document':
          return Promise.resolve('C:\\exports\\invoice.md');
        default:
          return Promise.resolve(null);
      }
    });
  });

  it('registers native drag-drop files, receives extraction events, and exports .md', async () => {
    render(<App />);

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('get_settings', undefined);
      expect(invokeMock).toHaveBeenCalledWith('get_server_status', undefined);
    });

    // Simulate OS drag-drop with one unsupported .txt and one valid .pdf
    await act(async () => {
      emitDragDropEvent({
        type: 'drop',
        paths: ['C:\\docs\\ignore.txt', 'C:\\docs\\invoice.pdf'],
        position: { x: 0, y: 0 },
      });
    });

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('register_documents', {
        paths: ['C:\\docs\\invoice.pdf'],
      });
    });

    // Simulate backend queue-updated with Done document
    await act(async () => {
      emitListenEvent('queue-updated', [
        {
          id: 'doc-99',
          name: 'invoice.pdf',
          path: 'C:\\docs\\invoice.pdf',
          pages: 1,
          processedPages: 1,
          currentPage: 1,
          size: '512 KB',
          status: 'Done',
          statusNote: null,
          extractedText: '# Invoice\n\nTotal: $50',
          pagesData: {
            1: {
              pageNumber: 1,
              text: '# Invoice\n\nTotal: $50',
              isTruncated: false,
              error: null,
              status: 'SUCCESS',
              latency: 0.3,
              tokens: 15,
            },
          },
          promptMode: 'text',
          queuePosition: null,
        },
      ]);
    });

    await waitFor(() => {
      expect(screen.getByText('Invoice')).toBeInTheDocument();
    });

    saveDialogMock.mockResolvedValue('C:\\exports\\invoice.md');
    fireEvent.click(screen.getByRole('button', { name: /Export \.md/i }));

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('export_document', {
        docId: 'doc-99',
        format: 'md',
        destPath: 'C:\\exports\\invoice.md',
      });
    });
  });

  it('cleans up async Tauri listeners under StrictMode without duplicating drag-drop', async () => {
    listenerDelayMs = 5;
    render(
      <StrictMode>
        <App />
      </StrictMode>
    );

    await waitFor(() => {
      expect(dragDropHandlers.size).toBeGreaterThan(0);
    });
    // Allow delayed listener promises from mount 1 and mount 2 to settle
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 25));
    });

    expect(dragDropHandlers.size).toBe(1);

    await act(async () => {
      emitDragDropEvent({
        type: 'drop',
        paths: ['C:\\docs\\invoice.pdf'],
        position: { x: 0, y: 0 },
      });
    });

    await waitFor(() => {
      expect(
        invokeMock.mock.calls.filter(([cmd]) => cmd === 'register_documents')
      ).toHaveLength(1);
    });
  });

  it('surfaces warnings for unsupported drag-drops, documents-rejected events, and corrupt settings.json', async () => {
    const baseImpl = invokeMock.getMockImplementation()!;
    invokeMock.mockImplementation((cmd: string, args?: unknown) => {
      if (cmd === 'get_settings') {
        return Promise.reject(new Error('Corrupt settings.json: invalid JSON'));
      }
      return baseImpl(cmd, args);
    });

    render(<App />);

    await waitFor(() => {
      expect(screen.getByText(/Corrupt settings\.json: invalid JSON/)).toBeInTheDocument();
    });

    await waitFor(() => {
      expect(listenHandlers['documents-rejected']?.size ?? 0).toBe(1);
    });

    await act(async () => {
      emitListenEvent('documents-rejected', ['bad.txt: unsupported extension']);
    });

    await waitFor(() => {
      expect(screen.getByText('bad.txt: unsupported extension')).toBeInTheDocument();
    });

    await act(async () => {
      emitDragDropEvent({
        type: 'drop',
        paths: ['C:\\docs\\ignore.txt'],
        position: { x: 0, y: 0 },
      });
    });

    await waitFor(() => {
      expect(screen.getByText('Unsupported file skipped: ignore.txt')).toBeInTheDocument();
    });
  });

  it('hydrates active_downloads on refresh and rolls back DPI on save failure', async () => {
    const baseImpl = invokeMock.getMockImplementation()!;
    invokeMock.mockImplementation((cmd: string, args?: unknown) => {
      if (cmd === 'get_download_status') {
        return Promise.resolve({
          runtime_installed: { cuda: true, vulkan: false, cpu: false },
          active_backend: 'cuda',
          vlm_installed: false,
          layout_installed: true,
          layout_corrupt: null,
          active_downloads: {
            vlm_model: {
              target: 'vlm_model',
              stage: 'Downloading',
              current_file: 'model.gguf',
              bytes_downloaded: 500,
              total_bytes: 1000,
              percent: 50.0,
              done: false,
              error: null,
            },
          },
        });
      }
      if (cmd === 'save_settings') {
        return Promise.reject(new Error('Disk write protected'));
      }
      return baseImpl(cmd, args);
    });

    render(<App />);

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('get_download_status', undefined);
    });

    fireEvent.click(screen.getByRole('button', { name: 'Settings' }));

    await waitFor(() => {
      expect(screen.getByText('Downloading (50.0%)')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Back to Workspace' }));
    fireEvent.click(screen.getByRole('button', { name: 'Extraction Options' }));
    fireEvent.click(screen.getByText('High Detail (150 DPI)'));

    await waitFor(() => {
      expect(screen.getByText('Failed to update DPI: Disk write protected')).toBeInTheDocument();
    });
    expect(screen.getByText('100 DPI')).toBeInTheDocument();
  });
});
