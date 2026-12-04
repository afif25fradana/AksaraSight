import React from 'react';
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { render, screen, waitFor, within, act } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { SettingsView } from '../components/settings/SettingsView';
import { ServerEventsProvider } from '../context/ServerEventsContext';
import { BackendSettings } from '../types';

const mockDefaultSettings: BackendSettings = {
  backend: 'llama-cpp',
  local_endpoint: 'http://127.0.0.1:8080/v1',
  runtime_mode: 'managed',
  managed_backend_override: 'cuda',
  dpi: 100,
  max_image_dimension: 2048,
  max_tokens: 4096,
  timeout: 60,
  max_retries: 2,
  auto_start_server: false,
  model_repo: 'PaddlePaddle/PaddleOCR-VL-1.6-GGUF',
  layout_mode: 'auto',
  allow_remote: false,
  llama_server_path: null,
};

const mockRuntimeStatus = {
  installed: false,
  is_downloading: false,
  active_tag: 'b11361',
  recommended_backend: 'cpu',
};

const mockModelStatusResponse = {
  ok: true,
  status: 200,
  json: async () => ({
    downloaded: true,
    repo: 'PaddlePaddle/PaddleOCR-VL-1.6-GGUF',
    model_path: 'C:\\models\\model.gguf',
    mmproj_path: 'C:\\models\\mmproj.gguf',
    is_downloading: false,
  }),
} as Response;

describe('SettingsView backend integration and security', () => {
  const originalFetch = global.fetch;

  beforeEach(() => {
    vi.restoreAllMocks();
  });

  afterEach(() => {
    global.fetch = originalFetch;
  });

  it('renders mutable backend radios, runtime mode pills, and allows custom binary selection via browse dialog', async () => {
    global.fetch = vi.fn().mockImplementation((url: string, init?: RequestInit) => {
      const urlStr = String(url);
      if (urlStr.includes('/api/settings') && (!init || !init.method || init.method === 'GET')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => mockDefaultSettings,
        } as Response);
      }
      if (urlStr.includes('/api/runtime/status')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => mockRuntimeStatus,
        } as Response);
      }
      if (urlStr.includes('/api/doctor') && (!init || !init.method || init.method === 'GET')) {
        return Promise.resolve({
          ok: false,
          status: 404,
          json: async () => ({ report: null }),
        } as Response);
      }
      if (urlStr.includes('/api/dialog/file') && init?.method === 'POST') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({ path: 'C:\\tools\\llama-server.exe' }),
        } as Response);
      }
      if (urlStr.includes('/api/model/status')) {
        return Promise.resolve(mockModelStatusResponse);
      }
      return Promise.reject(new Error(`Unhandled fetch: ${urlStr}`));
    });

    render(<SettingsView />);

    // Wait for backend settings to load
    expect(await screen.findByText('llama-cpp')).toBeInTheDocument();

    // Verify Read-Only badges are completely removed
    expect(screen.queryByText('Read-Only')).not.toBeInTheDocument();

    // Verify backend radios are rendered and selectable
    const llamaRadio = screen.getByRole('radio', { name: /llama-cpp/i });
    const ollamaRadio = screen.getByRole('radio', { name: /ollama/i });
    expect(llamaRadio).toBeChecked();
    expect(ollamaRadio).not.toBeChecked();

    await userEvent.click(ollamaRadio);
    expect(ollamaRadio).toBeChecked();

    // Verify runtime mode segmented buttons
    const managedBtn = screen.getByRole('button', { name: 'Managed Local Runtime' });
    const customBtn = screen.getByRole('button', { name: 'Custom Executable Path' });
    expect(managedBtn).toBeInTheDocument();
    expect(customBtn).toBeInTheDocument();

    // Switch to Custom Executable Path
    await userEvent.click(customBtn);

    // Custom path input and Browse button should now appear
    const customPathInput = screen.getByLabelText(/Custom llama-server Executable Path/i);
    expect(customPathInput).toBeInTheDocument();

    const browseBtn = screen.getByRole('button', { name: /Browse\.\.\./i });
    expect(browseBtn).toBeInTheDocument();

    // Click Browse...
    await userEvent.click(browseBtn);
    await waitFor(() => {
      expect(customPathInput).toHaveValue('C:\\tools\\llama-server.exe');
    });
    expect(screen.getByText('Custom llama-server binary configured')).toBeInTheDocument();
  }, 15000);

  it('renders Advanced tab with editable endpoint, model repo, and remote security confirmation modal', async () => {
    global.fetch = vi.fn().mockImplementation((url: string, init?: RequestInit) => {
      const urlStr = String(url);
      if (urlStr.includes('/api/settings') && (!init || !init.method || init.method === 'GET')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => mockDefaultSettings,
        } as Response);
      }
      if (urlStr.includes('/api/runtime/status')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => mockRuntimeStatus,
        } as Response);
      }
      if (urlStr.includes('/api/doctor') && (!init || !init.method || init.method === 'GET')) {
        return Promise.resolve({
          ok: false,
          status: 404,
          json: async () => ({ report: null }),
        } as Response);
      }
      if (urlStr.includes('/api/model/status')) {
        return Promise.resolve(mockModelStatusResponse);
      }
      return Promise.reject(new Error(`Unhandled fetch: ${urlStr}`));
    });

    render(<SettingsView />);
    await screen.findByText('llama-cpp');

    // Switch to Advanced & Network tab
    const advancedTab = screen.getByRole('tab', { name: /Advanced/i });
    await userEvent.click(advancedTab);

    // Verify endpoint input is editable
    const endpointInput = screen.getByLabelText(/Local Engine HTTP Endpoint URL/i);
    expect(endpointInput).toHaveValue('http://127.0.0.1:8080/v1');
    await userEvent.clear(endpointInput);
    await userEvent.type(endpointInput, 'http://127.0.0.1:9090/v1');
    expect(endpointInput).toHaveValue('http://127.0.0.1:9090/v1');

    // Verify model_repo input is editable
    const modelRepoInput = screen.getByLabelText(/Hugging Face Model Repository/i);
    expect(modelRepoInput).toHaveValue('PaddlePaddle/PaddleOCR-VL-1.6-GGUF');
    await userEvent.clear(modelRepoInput);
    await userEvent.type(modelRepoInput, 'custom-org/model-gguf');
    expect(modelRepoInput).toHaveValue('custom-org/model-gguf');

    // Verify remote endpoint toggle opens security modal
    const remoteSwitch = screen.getByRole('switch', { name: /Allow Non-Loopback \(Remote\) Endpoints/i });
    expect(remoteSwitch).toHaveAttribute('aria-checked', 'false');

    // Click toggle to turn remote ON -> should open Security Confirmation Modal
    await userEvent.click(remoteSwitch);

    const modal = screen.getByRole('alertdialog');
    expect(modal).toBeInTheDocument();
    expect(screen.getByText('Security Notice: Remote Endpoint')).toBeInTheDocument();
    expect(screen.getByText('Violates 100% Local Guarantee')).toBeInTheDocument();

    // Cancel modal first
    const cancelModalBtn = within(modal).getByRole('button', { name: 'Cancel' });
    await userEvent.click(cancelModalBtn);
    expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument();
    expect(remoteSwitch).toHaveAttribute('aria-checked', 'false');

    // Click toggle again and confirm
    await userEvent.click(remoteSwitch);
    const modalAfter = screen.getByRole('alertdialog');
    const confirmBtn = within(modalAfter).getByRole('button', { name: 'I understand, enable remote' });
    await userEvent.click(confirmBtn);

    expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument();
    expect(remoteSwitch).toHaveAttribute('aria-checked', 'true');

    // Clicking switch again disables remote directly without modal
    await userEvent.click(remoteSwitch);
    expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument();
    expect(remoteSwitch).toHaveAttribute('aria-checked', 'false');
  });

  it('modifying multiple mutable settings and saving triggers PATCH /api/settings with all modified mutable fields', async () => {
    let patchBody: any = null;

    global.fetch = vi.fn().mockImplementation((url: string, init?: RequestInit) => {
      const urlStr = String(url);
      if (urlStr.includes('/api/settings')) {
        if (init?.method === 'PATCH') {
          patchBody = JSON.parse(String(init.body));
          return Promise.resolve({
            ok: true,
            status: 200,
            json: async () => ({
              updated: true,
              settings: { ...mockDefaultSettings, ...patchBody },
            }),
          } as Response);
        }
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => mockDefaultSettings,
        } as Response);
      }
      if (urlStr.includes('/api/runtime/status')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => mockRuntimeStatus,
        } as Response);
      }
      if (urlStr.includes('/api/doctor')) {
        return Promise.resolve({
          ok: false,
          status: 404,
          json: async () => ({ report: null }),
        } as Response);
      }
      if (urlStr.includes('/api/model/status')) {
        return Promise.resolve(mockModelStatusResponse);
      }
      return Promise.reject(new Error(`Unhandled fetch: ${urlStr}`));
    });

    render(<SettingsView />);
    await screen.findByText('llama-cpp');

    // 1. In Engine tab: change backend to 'vllm'
    const vllmRadio = screen.getByRole('radio', { name: /vllm/i });
    await userEvent.click(vllmRadio);

    // 2. In Processing & Quality tab: change DPI to 150
    const processingTab = screen.getByRole('tab', { name: /Processing/i });
    await userEvent.click(processingTab);
    const dpi150Btn = screen.getByRole('button', { name: '150 DPI' });
    await userEvent.click(dpi150Btn);

    // 3. In Advanced & Network tab: change local_endpoint and enable remote
    const advancedTab = screen.getByRole('tab', { name: /Advanced/i });
    await userEvent.click(advancedTab);
    const endpointInput = screen.getByLabelText(/Local Engine HTTP Endpoint URL/i);
    await userEvent.clear(endpointInput);
    await userEvent.type(endpointInput, 'http://192.168.1.100:8000/v1');

    const remoteSwitch = screen.getByRole('switch', { name: /Allow Non-Loopback \(Remote\) Endpoints/i });
    await userEvent.click(remoteSwitch);
    const confirmBtn = screen.getByRole('button', { name: 'I understand, enable remote' });
    await userEvent.click(confirmBtn);

    // Click Save Settings button
    const saveButton = screen.getByRole('button', { name: /Save Settings/i });
    expect(saveButton).not.toBeDisabled();
    await userEvent.click(saveButton);

    // Verify PATCH was called
    await waitFor(() => {
      expect(patchBody).not.toBeNull();
    });

    expect(patchBody).toEqual({
      backend: 'vllm',
      dpi: 150,
      local_endpoint: 'http://192.168.1.100:8000/v1',
      allow_remote: true,
    });

    // Verify success banner appears
    expect(await screen.findByText('Settings saved successfully')).toBeInTheDocument();
  });

  it('clicking "Run Doctor" triggers POST /api/doctor and renders actual returned check items', async () => {
    const mockDoctorResponse = {
      status: 'HEALTHY',
      exit_code: 0,
      total_checks: 2,
      failed_checks: 0,
      checks: [
        {
          category: 'Configuration',
          title: 'Configuration Valid',
          status: 'PASS',
          details: 'Backend parameters and local loopback endpoint verified',
          remediation: null,
        },
        {
          category: 'Hardware',
          title: 'Hardware Detection Probe',
          status: 'PASS',
          details: 'NVIDIA RTX 4090 GPU detected with CUDA support',
          remediation: null,
        },
      ],
      text: 'Diagnostic passed',
    };

    let postDoctorCalled = false;

    global.fetch = vi.fn().mockImplementation((url: string, init?: RequestInit) => {
      const urlStr = String(url);
      if (urlStr.includes('/api/settings')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => mockDefaultSettings,
        } as Response);
      }
      if (urlStr.includes('/api/runtime/status')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => mockRuntimeStatus,
        } as Response);
      }
      if (urlStr.includes('/api/doctor')) {
        if (init?.method === 'POST') {
          postDoctorCalled = true;
          return Promise.resolve({
            ok: true,
            status: 200,
            json: async () => mockDoctorResponse,
          } as Response);
        }
        return Promise.resolve({
          ok: false,
          status: 404,
          json: async () => ({ report: null }),
        } as Response);
      }
      if (urlStr.includes('/api/model/status')) {
        return Promise.resolve(mockModelStatusResponse);
      }
      return Promise.reject(new Error(`Unhandled fetch: ${urlStr}`));
    });

    render(<SettingsView />);
    await screen.findByText('llama-cpp');

    // Click Run Doctor button
    const runDoctorBtn = screen.getByRole('button', { name: /Run Doctor/i });
    await userEvent.click(runDoctorBtn);

    expect(postDoctorCalled).toBe(true);

    // Verify check items are rendered
    expect(await screen.findByText('Hardware Detection Probe')).toBeInTheDocument();
    expect(screen.getAllByText('NVIDIA RTX 4090 GPU detected with CUDA support').length).toBeGreaterThanOrEqual(1);
    expect(screen.getByText('Configuration Valid')).toBeInTheDocument();
  });

  it('handles PATCH /api/settings error by showing error message', async () => {
    global.fetch = vi.fn().mockImplementation((url: string, init?: RequestInit) => {
      const urlStr = String(url);
      if (urlStr.includes('/api/settings')) {
        if (init?.method === 'PATCH') {
          return Promise.resolve({
            ok: false,
            status: 400,
            json: async () => ({
              detail: "Invalid value for setting 'dpi'.",
            }),
          } as Response);
        }
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => mockDefaultSettings,
        } as Response);
      }
      if (urlStr.includes('/api/runtime/status')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => mockRuntimeStatus,
        } as Response);
      }
      if (urlStr.includes('/api/doctor')) {
        return Promise.resolve({
          ok: false,
          status: 404,
          json: async () => ({ report: null }),
        } as Response);
      }
      if (urlStr.includes('/api/model/status')) {
        return Promise.resolve(mockModelStatusResponse);
      }
      return Promise.reject(new Error(`Unhandled fetch: ${urlStr}`));
    });

    render(<SettingsView />);
    await screen.findByText('llama-cpp');

    // Switch to Processing & Quality tab
    const processingTab = screen.getByRole('tab', { name: /Processing/i });
    await userEvent.click(processingTab);

    // Change DPI to 200
    const dpi200Btn = screen.getByRole('button', { name: '200 DPI' });
    await userEvent.click(dpi200Btn);

    // Click Save Settings
    const saveButton = screen.getByRole('button', { name: /Save Settings/i });
    await userEvent.click(saveButton);

    // Verify inline error banner appears with returned error detail
    const alertBanner = await screen.findByRole('alert');
    expect(alertBanner).toBeInTheDocument();
    expect(alertBanner).toHaveTextContent("Invalid value for setting 'dpi'.");
  });

  it('renders auto_start_server switch with updated Web UI copy', async () => {
    global.fetch = vi.fn().mockImplementation((url: string, init?: RequestInit) => {
      const urlStr = String(url);
      if (urlStr.includes('/api/settings') && (!init || !init.method || init.method === 'GET')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => mockDefaultSettings,
        } as Response);
      }
      if (urlStr.includes('/api/runtime/status')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => mockRuntimeStatus,
        } as Response);
      }
      if (urlStr.includes('/api/doctor') && (!init || !init.method || init.method === 'GET')) {
        return Promise.resolve({
          ok: false,
          status: 404,
          json: async () => ({ report: null }),
        } as Response);
      }
      if (urlStr.includes('/api/model/status')) {
        return Promise.resolve(mockModelStatusResponse);
      }
      return Promise.reject(new Error(`Unhandled fetch: ${urlStr}`));
    });

    render(<SettingsView />);
    expect(await screen.findByText('Start engine automatically with Web UI')).toBeInTheDocument();
    expect(screen.getByRole('switch', { name: 'Start engine automatically with Web UI' })).toBeInTheDocument();
    expect(screen.queryByText(/with GUI/i)).not.toBeInTheDocument();
  });

  it('displays multi-part download progress indicator when runtime download is in progress', async () => {
    const downloadingStatus = {
      installed: false,
      is_downloading: true,
      tag: 'b11361',
      backend: 'cuda',
      executable_path: null,
      expected_path: 'C:\\runtimes\\llama-server.exe',
      message: 'Downloading cudart-llama-bin-win-cuda-12.4-x64.zip...',
      bytes_downloaded: 10485760,
      total_bytes: 20971520,
      percent: 50.0,
      part: 1,
      total_parts: 2,
      error: null,
    };

    global.fetch = vi.fn().mockImplementation((url: string, init?: RequestInit) => {
      const urlStr = String(url);
      if (urlStr.includes('/api/settings') && (!init || !init.method || init.method === 'GET')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => mockDefaultSettings,
        } as Response);
      }
      if (urlStr.includes('/api/runtime/status')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => downloadingStatus,
        } as Response);
      }
      if (urlStr.includes('/api/doctor')) {
        return Promise.resolve({
          ok: false,
          status: 404,
          json: async () => ({ report: null }),
        } as Response);
      }
      if (urlStr.includes('/api/model/status')) {
        return Promise.resolve(mockModelStatusResponse);
      }
      return Promise.reject(new Error(`Unhandled fetch: ${urlStr}`));
    });

    render(<SettingsView />);
    expect(await screen.findByText('Downloading cudart-llama-bin-win-cuda-12.4-x64.zip...')).toBeInTheDocument();
    expect(screen.getByText('Part 1 of 2')).toBeInTheDocument();
  });

  it('triggers POST /api/runtime/download when Download Runtime is clicked and updates on SSE progress', async () => {
    let runtimeStatus = {
      installed: false,
      is_downloading: false,
      active_tag: 'b11361',
      recommended_backend: 'cuda',
      executable_path: null,
      expected_path: 'C:\\runtimes\\llama-server.exe',
      message: '',
      bytes_downloaded: 0,
      total_bytes: 0,
      percent: 0,
      error: null,
    };

    let downloadPostCalled = false;
    const eventListeners: Record<string, ((e: MessageEvent) => void)[]> = {};

    const mockEventSource = {
      addEventListener: vi.fn((event: string, cb: (e: MessageEvent) => void) => {
        if (!eventListeners[event]) eventListeners[event] = [];
        eventListeners[event].push(cb);
      }),
      removeEventListener: vi.fn(),
      close: vi.fn(),
    };

    global.fetch = vi.fn().mockImplementation((url: string, init?: RequestInit) => {
      const urlStr = String(url);
      if (urlStr.includes('/api/settings')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => mockDefaultSettings,
        } as Response);
      }
      if (urlStr.includes('/api/runtime/status')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => runtimeStatus,
        } as Response);
      }
      if (urlStr.includes('/api/runtime/download') && init?.method === 'POST') {
        downloadPostCalled = true;
        runtimeStatus = { ...runtimeStatus, is_downloading: true };
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({ status: 'started' }),
        } as Response);
      }
      if (urlStr.includes('/api/doctor')) {
        return Promise.resolve({
          ok: false,
          status: 404,
          json: async () => ({ report: null }),
        } as Response);
      }
      if (urlStr.includes('/api/model/status')) {
        return Promise.resolve(mockModelStatusResponse);
      }
      return Promise.reject(new Error(`Unhandled fetch: ${urlStr}`));
    });

    render(
      <ServerEventsProvider eventSource={mockEventSource}>
        <SettingsView />
      </ServerEventsProvider>
    );

    // Wait for Download Runtime button to appear
    const downloadBtn = await screen.findByRole('button', { name: /download runtime/i });
    expect(downloadBtn).toBeInTheDocument();

    await userEvent.click(downloadBtn);
    expect(downloadPostCalled).toBe(true);

    // Simulate runtime_download_progress SSE event
    const sseHandler = eventListeners['runtime_download_progress']?.[0];
    expect(sseHandler).toBeDefined();

    if (sseHandler) {
      act(() => {
        sseHandler({
          data: JSON.stringify({
            is_downloading: true,
            bytes_downloaded: 5242880,
            total_bytes: 10485760,
            percent: 50.0,
            message: 'Extracting runtime archive...',
          }),
        } as MessageEvent);
      });
    }

    expect(await screen.findByText('Extracting runtime archive...')).toBeInTheDocument();
  });

  it('F-04: renders keyboard focus-visible ring on backend radio labels and settings tabpanel', async () => {
    global.fetch = vi.fn().mockImplementation((url: string) => {
      const urlStr = String(url);
      if (urlStr.includes('/api/settings')) {
        return Promise.resolve({ ok: true, status: 200, json: async () => mockDefaultSettings } as Response);
      }
      if (urlStr.includes('/api/runtime/status')) {
        return Promise.resolve({ ok: true, status: 200, json: async () => mockRuntimeStatus } as Response);
      }
      if (urlStr.includes('/api/doctor')) {
        return Promise.resolve({ ok: false, status: 404, json: async () => ({ report: null }) } as Response);
      }
      if (urlStr.includes('/api/model/status')) {
        return Promise.resolve(mockModelStatusResponse);
      }
      return Promise.reject(new Error(`Unhandled fetch: ${urlStr}`));
    });

    render(<SettingsView />);
    await screen.findByText('llama-cpp');

    const llamaRadio = screen.getByRole('radio', { name: /llama-cpp/i });
    const radioLabel = llamaRadio.closest('label');
    expect(radioLabel).not.toBeNull();
    expect(radioLabel?.className).toContain('relative');
    expect(radioLabel?.className).toContain('has-focus-visible:ring-2');
    expect(radioLabel?.className).toContain('has-focus-visible:ring-[#60CDFF]');
    expect(radioLabel?.className).toContain('has-focus-visible:ring-offset-2');
    expect(radioLabel?.className).toContain('has-focus-visible:ring-offset-[#202020]');

    const tabpanel = screen.getByRole('tabpanel');
    expect(tabpanel).toHaveAttribute('tabindex', '0');
    expect(tabpanel.className).not.toMatch(/(^|\s)focus:outline-none(\s|$)/);
    expect(tabpanel.className).toContain('focus-visible:outline-none');
    expect(tabpanel.className).toContain('focus-visible:ring-2');
    expect(tabpanel.className).toContain('focus-visible:ring-inset');
    expect(tabpanel.className).toContain('focus-visible:ring-[#60CDFF]');
  });

  it('Wave 3: useSettingsLifecycle stays quiet on 404 /api/doctor and warns on 500', async () => {
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {});
    try {
      global.fetch = vi.fn().mockImplementation((url: string) => {
        const urlStr = String(url);
        if (urlStr.includes('/api/settings')) {
          return Promise.resolve({ ok: true, status: 200, json: async () => mockDefaultSettings } as Response);
        }
        if (urlStr.includes('/api/runtime/status')) {
          return Promise.resolve({ ok: true, status: 200, json: async () => mockRuntimeStatus } as Response);
        }
        if (urlStr.includes('/api/doctor')) {
          return Promise.resolve({ ok: false, status: 404, json: async () => ({ detail: 'Not found' }) } as Response);
        }
        if (urlStr.includes('/api/model/status')) {
          return Promise.resolve(mockModelStatusResponse);
        }
        return Promise.reject(new Error(`Unhandled fetch: ${urlStr}`));
      });

      const { unmount } = render(<SettingsView />);
      await screen.findByText('llama-cpp');
      await act(async () => {
        await Promise.resolve();
      });

      const doctorWarnsOn404 = warnSpy.mock.calls.filter((args) =>
        String(args[0]).includes('diagnostic report')
      );
      expect(doctorWarnsOn404).toHaveLength(0);
      unmount();

      warnSpy.mockClear();
      global.fetch = vi.fn().mockImplementation((url: string) => {
        const urlStr = String(url);
        if (urlStr.includes('/api/settings')) {
          return Promise.resolve({ ok: true, status: 200, json: async () => mockDefaultSettings } as Response);
        }
        if (urlStr.includes('/api/runtime/status')) {
          return Promise.resolve({ ok: true, status: 200, json: async () => mockRuntimeStatus } as Response);
        }
        if (urlStr.includes('/api/doctor')) {
          return Promise.resolve({ ok: false, status: 500, json: async () => ({ detail: 'Server error' }) } as Response);
        }
        if (urlStr.includes('/api/model/status')) {
          return Promise.resolve(mockModelStatusResponse);
        }
        return Promise.reject(new Error(`Unhandled fetch: ${urlStr}`));
      });

      render(<SettingsView />);
      await screen.findByText('llama-cpp');
      await waitFor(() => {
        const doctorWarnsOn500 = warnSpy.mock.calls.filter((args) =>
          String(args[0]).includes('diagnostic report')
        );
        expect(doctorWarnsOn500.length).toBeGreaterThanOrEqual(1);
      });
    } finally {
      warnSpy.mockRestore();
    }
  });

  it('Wave 3: enforces segmented group/aria-pressed/borders, switch geometry, SC 1.4.11 borders, focus rings, and alertdialog aria-describedby + Cancel autoFocus', async () => {
    const user = userEvent.setup();
    global.fetch = vi.fn().mockImplementation((url: string, init?: RequestInit) => {
      const urlStr = String(url);
      if (urlStr.includes('/api/settings') && init?.method === 'PATCH') {
        return Promise.resolve({ ok: false, status: 500, json: async () => ({ detail: 'Save boom' }) } as Response);
      }
      if (urlStr.includes('/api/settings')) {
        return Promise.resolve({ ok: true, status: 200, json: async () => mockDefaultSettings } as Response);
      }
      if (urlStr.includes('/api/runtime/status')) {
        return Promise.resolve({ ok: true, status: 200, json: async () => mockRuntimeStatus } as Response);
      }
      if (urlStr.includes('/api/doctor')) {
        return Promise.resolve({ ok: false, status: 404, json: async () => ({ report: null }) } as Response);
      }
      if (urlStr.includes('/api/model/status')) {
        return Promise.resolve(mockModelStatusResponse);
      }
      return Promise.reject(new Error(`Unhandled fetch: ${urlStr}`));
    });

    render(<SettingsView />);
    await screen.findByText('llama-cpp');

    // Runtime Mode group & aria-pressed & active pill border
    const runtimeGroup = screen.getByRole('group', { name: 'Runtime Mode' });
    const managedBtn = within(runtimeGroup).getByRole('button', { name: 'Managed Local Runtime' });
    const customBtn = within(runtimeGroup).getByRole('button', { name: 'Custom Executable Path' });
    expect(managedBtn).toHaveAttribute('aria-pressed', 'true');
    expect(customBtn).toHaveAttribute('aria-pressed', 'false');
    const runtimePill = runtimeGroup.querySelector('div[aria-hidden="true"]');
    expect(runtimePill).not.toBeNull();
    expect(runtimePill?.className).toContain('border-white/30');
    expect(runtimeGroup.parentElement?.className).toContain('flex-wrap');
    expect(runtimeGroup.parentElement?.className).toContain('gap-3');

    // Hardware Acceleration group, aria-pressed, min-h-6, pill border
    const hwGroup = screen.getByRole('group', { name: 'Hardware Acceleration' });
    const cudaBtn = within(hwGroup).getByRole('button', { name: 'cuda' });
    const cpuBtn = within(hwGroup).getByRole('button', { name: 'cpu' });
    expect(cudaBtn).toHaveAttribute('aria-pressed', 'true');
    expect(cpuBtn).toHaveAttribute('aria-pressed', 'false');
    expect(cudaBtn.className).toContain('min-h-6');
    const hwPill = hwGroup.querySelector('div[aria-hidden="true"]');
    expect(hwPill).not.toBeNull();
    expect(hwPill?.className).toContain('border-white/30');
    expect(hwGroup.parentElement?.className).toContain('flex-wrap');
    expect(hwGroup.parentElement?.className).toContain('gap-3');

    // Re-detect and Download Runtime focus rings & hit target
    const redetectBtn = screen.getByRole('button', { name: /Re-detect/i });
    expect(redetectBtn.className).toContain('min-h-6');
    expect(redetectBtn.className).toContain('px-1.5');
    expect(redetectBtn.className).toContain('focus-visible:ring-2');
    expect(redetectBtn.className).toContain('focus-visible:ring-[#60CDFF]');

    const downloadBtn = screen.getByRole('button', { name: /Download Runtime/i });
    expect(downloadBtn.className).toContain('focus-visible:ring-2');
    expect(downloadBtn.className).toContain('focus-visible:ring-[#60CDFF]');

    // Engine switch geometry (unchecked -> checked) and unselected radio circle
    const autoStartSwitch = screen.getByRole('switch', { name: 'Start engine automatically with Web UI' });
    expect(autoStartSwitch.className).toContain('border-white/40');
    expect(autoStartSwitch.className).toContain('p-[1px]');
    expect(autoStartSwitch.className).not.toContain('ring-1');
    expect(autoStartSwitch.className).not.toContain('ring-inset');
    expect(autoStartSwitch.className).toContain('focus-visible:ring-offset-[#272727]');
    expect(autoStartSwitch.querySelector('span')).toHaveAttribute('aria-hidden', 'true');

    await user.click(autoStartSwitch);
    expect(autoStartSwitch.className).toContain('border-transparent');
    expect(autoStartSwitch.className).toContain('bg-[#60CDFF]');

    const ollamaLabel = screen.getByRole('radio', { name: /ollama/i }).closest('label');
    expect(ollamaLabel?.querySelector('div[aria-hidden="true"]')?.className).toContain('border-white/40');

    // Custom server path input border
    await user.click(customBtn);
    const customPathInput = screen.getByLabelText(/Custom llama-server Executable Path/i);
    expect(customPathInput.className).toContain('border-white/40');

    // Processing tab SC 1.4.11 borders
    await user.click(screen.getByRole('tab', { name: /Processing/i }));
    const dpi200Btn = screen.getByRole('button', { name: '200 DPI' });
    expect(dpi200Btn.querySelector('.rounded-full')?.className).toContain('border-white/40');
    expect(screen.getByLabelText(/Max Image Dimension/i).className).toContain('border-white/40');
    expect(screen.getByLabelText(/Max Tokens Per Page/i).className).toContain('border-white/40');

    // Advanced tab switch, inputs, and security alertdialog
    await user.click(screen.getByRole('tab', { name: /Advanced/i }));
    expect(screen.getByLabelText(/Local Engine HTTP Endpoint URL/i).className).toContain('border-white/40');
    expect(screen.getByLabelText(/HTTP Request Timeout/i).className).toContain('border-white/40');
    expect(screen.getByLabelText(/Max Retry Attempts/i).className).toContain('border-white/40');
    expect(screen.getByLabelText(/Hugging Face Model Repository/i).className).toContain('border-white/40');

    const remoteSwitch = screen.getByRole('switch', { name: /Allow Non-Loopback \(Remote\) Endpoints/i });
    expect(remoteSwitch.className).toContain('border-white/40');
    expect(remoteSwitch.className).toContain('p-[1px]');
    expect(remoteSwitch.className).toContain('focus-visible:ring-offset-[#272727]');
    expect(remoteSwitch.querySelector('span')).toHaveAttribute('aria-hidden', 'true');

    await user.click(remoteSwitch);
    const alertDialog = screen.getByRole('alertdialog');
    expect(alertDialog).toHaveAttribute('aria-describedby', 'security-warning-desc');
    const descEl = document.getElementById('security-warning-desc');
    expect(descEl).not.toBeNull();
    const cancelBtn = within(alertDialog).getByRole('button', { name: 'Cancel' });
    await waitFor(() => {
      expect(document.activeElement).toBe(cancelBtn);
    });
    await user.click(cancelBtn);

    // Trigger Save Settings error to verify Dismiss button hit target & focus ring
    await user.click(screen.getByRole('button', { name: /Save Settings/i }));
    const dismissBtn = await screen.findByRole('button', { name: 'Dismiss' });
    expect(dismissBtn.className).toContain('min-h-6');
    expect(dismissBtn.className).toContain('px-1.5');
    expect(dismissBtn.className).toContain('focus-visible:ring-2');
    expect(dismissBtn.className).toContain('focus-visible:ring-[#60CDFF]');
  });

  it('Wave 2: Processing tab renders layout_mode group with SC 1.4.11 styling, normalizes partial /api/settings, and saves layout_mode', async () => {
    const user = userEvent.setup();
    let patchBody: any = null;

    global.fetch = vi.fn().mockImplementation((url: string, init?: RequestInit) => {
      const urlStr = String(url);
      if (urlStr.includes('/api/settings')) {
        if (init?.method === 'PATCH') {
          patchBody = JSON.parse(String(init.body));
          return Promise.resolve({
            ok: true,
            status: 200,
            json: async () => ({
              updated: true,
              settings: { ...mockDefaultSettings, ...patchBody },
            }),
          } as Response);
        }
        // Partial payload intentionally omitting layout_mode
        const { ...partialSettings } = mockDefaultSettings as any;
        delete partialSettings.layout_mode;
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => partialSettings,
        } as Response);
      }
      if (urlStr.includes('/api/runtime/status')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => mockRuntimeStatus,
        } as Response);
      }
      if (urlStr.includes('/api/doctor')) {
        return Promise.resolve({
          ok: false,
          status: 404,
          json: async () => ({ report: null }),
        } as Response);
      }
      if (urlStr.includes('/api/model/status')) {
        return Promise.resolve(mockModelStatusResponse);
      }
      return Promise.reject(new Error(`Unhandled fetch: ${urlStr}`));
    });

    render(<SettingsView />);
    await screen.findByText('llama-cpp');

    // Partial payload must normalize savedSettings so Save Settings stays disabled initially
    const saveButton = screen.getByRole('button', { name: /Save Settings/i });
    expect(saveButton).toBeDisabled();

    // Switch to Processing & Quality tab
    const processingTab = screen.getByRole('tab', { name: /Processing/i });
    await user.click(processingTab);

    const layoutGroup = screen.getByRole('group', { name: 'Layout Analysis Mode' });
    const autoBtn = within(layoutGroup).getByRole('button', { name: 'Auto (Recommended)' });
    const twoStageBtn = within(layoutGroup).getByRole('button', { name: 'Two-Stage (Layout + VLM)' });
    const singleStageBtn = within(layoutGroup).getByRole('button', { name: 'Single-Stage (VLM Only)' });

    expect(autoBtn).toHaveAttribute('aria-pressed', 'true');
    expect(twoStageBtn).toHaveAttribute('aria-pressed', 'false');
    expect(singleStageBtn).toHaveAttribute('aria-pressed', 'false');
    expect(twoStageBtn.className).toContain('focus-visible:ring-2');
    expect(twoStageBtn.className).toContain('focus-visible:ring-[#60CDFF]');
    expect(twoStageBtn.querySelector('.rounded-full')?.className).toContain('border-white/40');

    await user.click(twoStageBtn);
    expect(twoStageBtn).toHaveAttribute('aria-pressed', 'true');
    expect(autoBtn).toHaveAttribute('aria-pressed', 'false');

    expect(saveButton).not.toBeDisabled();
    await user.click(saveButton);

    await waitFor(() => {
      expect(patchBody).toEqual({ layout_mode: 'two_stage' });
    });
  });
});
