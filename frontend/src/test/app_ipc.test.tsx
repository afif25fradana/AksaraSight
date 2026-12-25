import { StrictMode } from 'react';
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { render, renderHook, screen, fireEvent, waitFor, act, within } from '@testing-library/react';
import App from '../App';
import { ToastProvider, useToastContext, useToastState } from '../context/ToastContext';
import { useServerStatus } from '../hooks/useServerStatus';
import { saveExportDialog } from '../ipc/dialogs';
import tauriConf from '../../../src-tauri/tauri.conf.json';

const invokeMock = vi.fn();
const listenHandlers: Record<string, Set<(ev: { payload: unknown }) => void>> = {};
const dragDropHandlers = new Set<(ev: { payload: unknown }) => void>();
let deferListeners = false;
const pendingListenerResolvers: Array<() => void> = [];
const openDialogMock = vi.fn();
const saveDialogMock = vi.fn();

function flushDeferredListeners() {
  while (pendingListenerResolvers.length > 0) {
    pendingListenerResolvers.shift()?.();
  }
}

vi.mock('@tauri-apps/api/core', () => ({
  invoke: (cmd: string, args?: unknown) => invokeMock(cmd, args),
}));

vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(async (event: string, cb: (ev: { payload: unknown }) => void) => {
    if (deferListeners) {
      await new Promise<void>((resolve) => {
        pendingListenerResolvers.push(resolve);
      });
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
      if (deferListeners) {
        await new Promise<void>((resolve) => {
          pendingListenerResolvers.push(resolve);
        });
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

describe('App Tauri IPC Integration', () => {
  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  beforeEach(() => {
    invokeMock.mockReset();
    openDialogMock.mockReset();
    saveDialogMock.mockReset();
    for (const k of Object.keys(listenHandlers)) delete listenHandlers[k];
    dragDropHandlers.clear();
    deferListeners = false;
    pendingListenerResolvers.length = 0;

    invokeMock.mockImplementation((cmd: string, args?: unknown) => {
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
            vlm_corrupt: null,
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
          return Promise.resolve(
            (args as { destPath?: string } | undefined)?.destPath ?? 'C:\\exports\\invoice.md'
          );
        case 'enqueue_extraction':
        case 'download_runtime':
          return Promise.resolve();
        case 'save_settings':
          return Promise.resolve((args as { settings: unknown }).settings);
        default:
          return Promise.reject(new Error(`Unexpected IPC command: ${cmd}`));
      }
    });
  });

  it('registers native drag-drop files, receives extraction events, and exports .md and .docx', async () => {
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

    // Simulate backend queue-updated with 2-page Done document
    await act(async () => {
      emitListenEvent('queue-updated', [
        {
          id: 'doc-99',
          name: 'invoice.pdf',
          path: 'C:\\docs\\invoice.pdf',
          pages: 2,
          processedPages: 2,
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
            2: {
              pageNumber: 2,
              text: '# Receipt\n\nPaid in full',
              isTruncated: false,
              error: null,
              status: 'SUCCESS',
              latency: 0.3,
              tokens: 12,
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

    // Default .docx export omits pageNumber and includePageBreaks keys
    saveDialogMock.mockResolvedValueOnce('C:\\exports\\invoice.docx');
    fireEvent.click(screen.getByRole('button', { name: /^Export$/i }));
    const docxDialog = screen.getByRole('dialog');
    fireEvent.click(within(docxDialog).getByRole('button', { name: 'Save' }));

    await waitFor(() => {
      expect(saveDialogMock).toHaveBeenCalledWith({
        title: 'Export Word Document',
        defaultPath: 'invoice.docx',
        filters: [{ name: 'Word Document', extensions: ['docx'] }],
      });
      expect(invokeMock).toHaveBeenCalledWith('export_document', {
        docId: 'doc-99',
        format: 'docx',
        destPath: 'C:\\exports\\invoice.docx',
      });
      expect(
        screen.getByText('Exported Word document to C:\\exports\\invoice.docx')
      ).toBeInTheDocument();
      expect(screen.queryByRole('dialog')).toBeNull();
    });

    // Scoped .md export forwards pageNumber and includePageBreaks: false
    saveDialogMock.mockResolvedValueOnce('C:\\exports\\invoice.md');
    fireEvent.click(screen.getByRole('button', { name: /^Export$/i }));
    const mdDialog = screen.getByRole('dialog');
    fireEvent.click(within(mdDialog).getByRole('radio', { name: /Markdown/i }));
    fireEvent.click(within(mdDialog).getByRole('switch', { name: 'Page breaks' }));
    fireEvent.click(within(mdDialog).getByRole('button', { name: 'Page 1' }));
    fireEvent.click(within(mdDialog).getByRole('button', { name: 'Save' }));

    await waitFor(() => {
      expect(saveDialogMock).toHaveBeenCalledWith({
        title: 'Export Markdown',
        defaultPath: 'invoice.md',
        filters: [{ name: 'Markdown Document', extensions: ['md'] }],
      });
      expect(invokeMock).toHaveBeenCalledWith('export_document', {
        docId: 'doc-99',
        format: 'md',
        destPath: 'C:\\exports\\invoice.md',
        pageNumber: 1,
        includePageBreaks: false,
      });
      expect(screen.getByText('Exported Markdown to C:\\exports\\invoice.md')).toBeInTheDocument();
      expect(screen.queryByRole('dialog')).toBeNull();
    });

    // Save As cancel (null) skips invoke and keeps modal open
    const exportCountBeforeCancel = invokeMock.mock.calls.filter(
      ([cmd]) => cmd === 'export_document'
    ).length;
    saveDialogMock.mockResolvedValueOnce(null);
    fireEvent.click(screen.getByRole('button', { name: /^Export$/i }));
    const cancelDialog = screen.getByRole('dialog');
    fireEvent.click(within(cancelDialog).getByRole('button', { name: 'Save' }));

    await waitFor(() => {
      expect(saveDialogMock).toHaveBeenCalledTimes(3);
    });
    expect(
      invokeMock.mock.calls.filter(([cmd]) => cmd === 'export_document')
    ).toHaveLength(exportCountBeforeCancel);
    expect(screen.getByRole('dialog')).toBeInTheDocument();
  });

  it('cleans up async Tauri listeners under StrictMode without duplicating drag-drop', async () => {
    deferListeners = true;
    render(
      <StrictMode>
        <App />
      </StrictMode>
    );

    await waitFor(() => {
      expect(pendingListenerResolvers.length).toBeGreaterThan(0);
    });

    await act(async () => {
      flushDeferredListeners();
      await Promise.resolve();
    });

    await waitFor(() => {
      expect(dragDropHandlers.size).toBe(1);
    });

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
          vlm_corrupt: null,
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

    const nav = screen.getByRole('navigation', { name: 'Application Navigation' });
    fireEvent.click(within(nav).getByRole('button', { name: 'Settings' }));

    await waitFor(() => {
      const progressbar = screen.getByRole('progressbar', {
        name: 'PaddleOCR-VL model download progress',
      });
      expect(progressbar).toHaveAttribute('aria-valuenow', '50');
      expect(screen.getByText('500 B / 1000 B (50%)')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    fireEvent.click(screen.getByRole('button', { name: '150 DPI' }));

    await waitFor(() => {
      expect(screen.getByText('Failed to update DPI: Disk write protected')).toBeInTheDocument();
    });
    expect(screen.getByRole('button', { name: '100 DPI' })).toHaveAttribute('aria-pressed', 'true');
  });

  it('cleans up ToastContext timers on manual dismiss, eviction, and unmount', () => {
    vi.useFakeTimers();

    function ToastHarness() {
      const toasts = useToastState();
      const { toast, removeToast } = useToastContext();
      return (
        <div>
          <button type="button" onClick={() => toast.info('Auto toast', 3000)}>
            Add Auto
          </button>
          <button type="button" onClick={() => toast.warning('Dismiss toast', 4000)}>
            Add Dismiss
          </button>
          {toasts.map((item) => (
            <div key={item.id}>
              <span>{item.message}</span>
              <button type="button" onClick={() => removeToast(item.id)}>
                Remove {item.message}
              </button>
            </div>
          ))}
        </div>
      );
    }

    const { unmount } = render(
      <ToastProvider>
        <ToastHarness />
      </ToastProvider>
    );

    fireEvent.click(screen.getByRole('button', { name: 'Add Auto' }));
    expect(screen.getByText('Auto toast')).toBeInTheDocument();
    expect(vi.getTimerCount()).toBe(1);

    act(() => {
      vi.advanceTimersByTime(3000);
    });
    expect(screen.queryByText('Auto toast')).toBeNull();
    expect(vi.getTimerCount()).toBe(0);

    fireEvent.click(screen.getByRole('button', { name: 'Add Dismiss' }));
    expect(vi.getTimerCount()).toBe(1);
    fireEvent.click(screen.getByRole('button', { name: 'Remove Dismiss toast' }));
    expect(screen.queryByText('Dismiss toast')).toBeNull();
    expect(vi.getTimerCount()).toBe(0);

    for (let i = 1; i <= 6; i += 1) {
      fireEvent.click(screen.getByRole('button', { name: 'Add Auto' }));
    }
    expect(vi.getTimerCount()).toBe(5);
    unmount();
    expect(vi.getTimerCount()).toBe(0);
  });

  it('invokes download_runtime and detect_hardware_default with force: true from SettingsView', async () => {
    render(<App />);

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('get_download_status', undefined);
    });

    const nav = screen.getByRole('navigation', { name: 'Application Navigation' });
    fireEvent.click(within(nav).getByRole('button', { name: 'Settings' }));

    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Re-detect/i })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Re-detect/i }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('detect_hardware_default', { force: true });
    });

    fireEvent.click(screen.getByRole('button', { name: /^Reinstall$/i }));
    const dialog = screen.getByRole('alertdialog');
    fireEvent.click(within(dialog).getByRole('button', { name: 'Reinstall Runtime' }));

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('download_runtime', {
        backend: 'cuda',
        force: true,
      });
    });
  });

  it('passes .md and .docx filters in saveExportDialog', async () => {
    saveDialogMock.mockResolvedValue('C:\\exports\\report.md');
    const mdPath = await saveExportDialog('report.pdf', 'md');
    expect(mdPath).toBe('C:\\exports\\report.md');
    expect(saveDialogMock).toHaveBeenCalledWith({
      title: 'Export Markdown',
      defaultPath: 'report.md',
      filters: [{ name: 'Markdown Document', extensions: ['md'] }],
    });

    saveDialogMock.mockResolvedValue('C:\\exports\\report.docx');
    const docxPath = await saveExportDialog('report.pdf', 'docx');
    expect(docxPath).toBe('C:\\exports\\report.docx');
    expect(saveDialogMock).toHaveBeenCalledWith({
      title: 'Export Word Document',
      defaultPath: 'report.docx',
      filters: [{ name: 'Word Document', extensions: ['docx'] }],
    });
  });

  it('permits stopping a STARTING server in Sidebar and useServerStatus', async () => {
    const baseImpl = invokeMock.getMockImplementation()!;
    invokeMock.mockImplementation((cmd: string, args?: unknown) => {
      if (cmd === 'get_server_status') {
        return Promise.resolve({
          status: 'STARTING',
          message: 'Booting llama-server...',
          endpoint: 'http://127.0.0.1:8080/v1',
          pid: null,
          recent_logs: [],
        });
      }
      if (cmd === 'stop_server') {
        return Promise.resolve({
          status: 'OFFLINE',
          message: 'Stopped',
          endpoint: 'http://127.0.0.1:8080/v1',
          pid: null,
          recent_logs: [],
        });
      }
      return baseImpl(cmd, args);
    });

    render(<App />);

    const stopBtn = await screen.findByRole('button', { name: 'Stop Engine' });
    expect(stopBtn).toHaveTextContent('Stop');
    expect(stopBtn).toBeEnabled();
    fireEvent.click(stopBtn);

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('stop_server', undefined);
    });

    const wrapper = ({ children }: { children: React.ReactNode }) => (
      <ToastProvider>{children}</ToastProvider>
    );
    const { result } = renderHook(() => useServerStatus(null), { wrapper });

    await waitFor(() => {
      expect(result.current.serverStatus?.status).toBe('STARTING');
    });

    await act(async () => {
      await result.current.handleToggleServer();
    });

    expect(invokeMock.mock.calls.filter(([cmd]) => cmd === 'stop_server')).toHaveLength(2);
    expect(invokeMock.mock.calls.some(([cmd]) => cmd === 'start_server')).toBe(false);
  });

  it('carries lifted prompt mode from IntakeView to Result View, preserves explicit + New Intake View on queue updates, and restores focus after Lightbox Escape', async () => {
    render(<App />);

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('get_settings', undefined);
      expect(invokeMock).toHaveBeenCalledWith('list_documents', undefined);
      expect(dragDropHandlers.size).toBeGreaterThan(0);
    });

    // Select Table mode in IntakeView before dropping a new file
    fireEvent.click(await screen.findByRole('button', { name: 'Table' }));
    expect(screen.getByRole('button', { name: 'Table' })).toHaveAttribute('aria-pressed', 'true');

    await act(async () => {
      emitDragDropEvent({
        type: 'drop',
        paths: ['C:\\docs\\invoice.pdf'],
        position: { x: 0, y: 0 },
      });
    });

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('register_documents', {
        paths: ['C:\\docs\\invoice.pdf'],
      });
    });

    // Backend queue-updated arrives with default promptMode 'text' and status 'Not extracted'
    await act(async () => {
      emitListenEvent('queue-updated', [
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
    });

    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Extraction Options' })).toBeInTheDocument();
    });

    // Selected prompt mode must remain 'table' (Single Table Crop)
    expect(screen.getByRole('button', { name: 'Extraction Options' })).toHaveTextContent(
      'Single Table Crop'
    );
    fireEvent.click(screen.getByRole('button', { name: 'Extract Document' }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith('enqueue_extraction', {
        docId: 'doc-99',
        promptMode: 'table',
        dpi: 100,
      });
    });

    // Open Lightbox and verify Escape closes dialog and restores focus to trigger
    const lightboxTrigger = screen.getByRole('button', { name: 'Open preview lightbox' });
    lightboxTrigger.focus();
    fireEvent.click(lightboxTrigger);
    expect(screen.getByRole('dialog', { name: /Document preview: invoice\.pdf/i })).toBeInTheDocument();
    fireEvent.keyDown(window, { key: 'Escape' });
    expect(screen.queryByRole('dialog', { name: /Document preview: invoice\.pdf/i })).toBeNull();
    expect(lightboxTrigger).toHaveFocus();

    // Switching away from Workspace resets Lightbox so it does not reopen on return
    fireEvent.click(lightboxTrigger);
    expect(screen.getByRole('dialog', { name: /Document preview: invoice\.pdf/i })).toBeInTheDocument();
    const nav = screen.getByRole('navigation', { name: 'Application Navigation' });
    fireEvent.click(within(nav).getByRole('button', { name: 'Settings' }));
    expect(screen.queryByRole('dialog', { name: /Document preview: invoice\.pdf/i })).toBeNull();
    fireEvent.click(screen.getByText('invoice.pdf'));
    expect(screen.getByRole('button', { name: 'Open preview lightbox' })).toBeInTheDocument();
    expect(screen.queryByRole('dialog', { name: /Document preview: invoice\.pdf/i })).toBeNull();

    // Click + New to enter Intake View and emit queue-updated with existing docs
    fireEvent.click(within(nav).getByRole('button', { name: 'New document' }));
    expect(screen.getByRole('button', { name: /Drop PDF or image files here/i })).toBeInTheDocument();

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
          extractedText: '# Invoice',
          pagesData: {},
          promptMode: 'table',
          queuePosition: null,
        },
      ]);
    });

    // Explicit Intake View must remain open
    expect(screen.getByRole('button', { name: /Drop PDF or image files here/i })).toBeInTheDocument();
  });

  it('routes directly from startup loading to SetupView without flashing IntakeView when required artifacts are missing', async () => {
    const baseImpl = invokeMock.getMockImplementation()!;
    invokeMock.mockImplementation((cmd: string, args?: unknown) => {
      if (cmd === 'get_download_status') {
        return Promise.resolve({
          runtime_installed: { cuda: false, vulkan: false, cpu: false },
          active_backend: 'cuda',
          vlm_installed: false,
          vlm_corrupt: null,
          layout_installed: false,
          layout_corrupt: null,
          active_downloads: {},
        });
      }
      return baseImpl(cmd, args);
    });

    let workspaceFlashed = false;
    const observer = new MutationObserver((records) => {
      for (const record of records) {
        if (
          record.type === 'attributes' &&
          record.target instanceof HTMLElement &&
          record.target.id === 'view-workspace'
        ) {
          workspaceFlashed = true;
        }
        for (const node of record.addedNodes) {
          if (
            node instanceof HTMLElement &&
            (node.id === 'view-workspace' || node.querySelector('#view-workspace') !== null)
          ) {
            workspaceFlashed = true;
          }
        }
      }
    });

    const host = document.createElement('div');
    document.body.appendChild(host);
    observer.observe(host, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: ['id'],
    });

    try {
      render(<App />, { container: host });

      await waitFor(() => {
        expect(host.querySelector('#view-setup')).not.toBeNull();
      });

      expect(workspaceFlashed).toBe(false);
    } finally {
      observer.disconnect();
      host.remove();
    }
  });

  it('syncs post-boot default_prompt_mode changes saved in Settings into active workspace prompt mode', async () => {
    render(<App />);

    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Text' })).toHaveAttribute('aria-pressed', 'true');
    });

    const nav = screen.getByRole('navigation', { name: 'Application Navigation' });
    fireEvent.click(within(nav).getByRole('button', { name: 'Settings' }));
    await waitFor(() => {
      expect(screen.getByLabelText(/settings view/i)).toBeInTheDocument();
    });

    const promptGroup = screen.getByRole('radiogroup', { name: 'Default Prompt Mode' });
    fireEvent.click(within(promptGroup).getByRole('radio', { name: /Math & Formulas/i }));
    fireEvent.click(screen.getByRole('button', { name: 'Save Settings' }));

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        'save_settings',
        expect.objectContaining({
          settings: expect.objectContaining({ prompt_mode: 'formula' }),
        })
      );
    });

    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Formula' })).toHaveAttribute(
        'aria-pressed',
        'true'
      );
    });
  });

  it('enforces hardened CSP directives in tauri.conf.json without img-src data: or blob:', () => {
    const csp = tauriConf.app.security.csp;
    const directives = new Map(
      csp
        .split(';')
        .map((part) => part.trim())
        .filter(Boolean)
        .map((part) => {
          const [name, ...values] = part.split(/\s+/);
          return [name, values] as const;
        })
    );

    expect(directives.get('base-uri')).toEqual(["'self'"]);
    expect(directives.get('form-action')).toEqual(["'none'"]);
    expect(directives.get('frame-ancestors')).toEqual(["'none'"]);
    expect(directives.get('object-src')).toEqual(["'none'"]);
    expect(directives.get('style-src')).toEqual(["'self'", "'unsafe-inline'"]);

    const imgSrc = directives.get('img-src') ?? [];
    expect(imgSrc).toContain("'self'");
    expect(imgSrc).toContain('http://aksara.localhost');
    expect(imgSrc).not.toContain('data:');
    expect(imgSrc).not.toContain('blob:');
  });

  it('surfaces an error toast when manual Retry download status fails in Settings', async () => {
    const baseImpl = invokeMock.getMockImplementation()!;
    invokeMock.mockImplementation((cmd: string, args?: unknown) => {
      if (cmd === 'get_download_status') {
        return Promise.reject(new Error('IPC backend offline'));
      }
      return baseImpl(cmd, args);
    });

    render(<App />);

    await waitFor(() => {
      expect(
        screen.getByText(
          'Could not check installed models. You can manage downloads in Settings.'
        )
      ).toBeInTheDocument();
    });

    const nav = screen.getByRole('navigation', { name: 'Application Navigation' });
    fireEvent.click(within(nav).getByRole('button', { name: 'Settings' }));

    const retryBtn = await screen.findByRole('button', { name: /^Retry$/i });
    fireEvent.click(retryBtn);

    await waitFor(() => {
      expect(
        screen.getByText(/Failed to check download status: IPC backend offline/i)
      ).toBeInTheDocument();
    });
  });
});
