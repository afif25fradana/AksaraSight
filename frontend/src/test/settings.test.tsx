import { describe, it, expect, vi, afterEach } from 'vitest';
import indexHtmlRaw from '../../index.html?raw';
import indexCssRaw from '../index.css?raw';
import { render, screen, fireEvent, waitFor, within } from '@testing-library/react';
import { SettingsView, type SettingsViewProps } from '../components/settings/SettingsView';
import type { AppSettings } from '../types';

const baseSettings: AppSettings = {
  backend: 'cuda',
  dpi: 100,
  prompt_mode: 'text',
  two_stage_layout: true,
  port: 8080,
  max_tokens: 4096,
  max_image_dimension: 2048,
  timeout_secs: 60,
  max_retries: 2,
};

function renderSettings(overrides: Partial<SettingsViewProps> = {}) {
  const props: SettingsViewProps = {
    settings: baseSettings,
    hardwareHint: {
      gpu_name: 'NVIDIA GeForce RTX 4070',
      vram_mb: 12288,
      driver_version: '560.94',
      cuda_supported: true,
      recommended_backend: 'cuda',
    },
    downloadSnapshot: {
      runtime_installed: { cuda: false, vulkan: false, cpu: false },
      active_backend: 'cuda',
      vlm_installed: false,
      vlm_corrupt: null,
      layout_installed: false,
      layout_corrupt: null,
      active_downloads: {},
    },
    progressByTarget: {},
    onSave: vi.fn().mockResolvedValue(true),
    onClose: vi.fn(),
    onDownloadRuntime: vi.fn(),
    onDownloadVlm: vi.fn(),
    onDownloadLayout: vi.fn(),
    onCancelDownload: vi.fn(),
    onOpenDataFolder: vi.fn(),
    onOpenLogsFolder: vi.fn(),
    ...overrides,
  };

  return { props, ...render(<SettingsView {...props} />) };
}

describe('SettingsView', () => {
  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it('renders all 5 core controls, updates DPI via 150 DPI button, and omits legacy UI', () => {
    const onSave = vi.fn().mockResolvedValue(true);
    const onDownloadRuntime = vi.fn();
    renderSettings({ onSave, onDownloadRuntime });

    // Control 1: Compute Backend
    const backendGroup = screen.getByRole('radiogroup', { name: 'Compute Backend' });
    expect(within(backendGroup).getByRole('radio', { name: /CUDA/i })).toHaveAttribute(
      'aria-checked',
      'true'
    );
    expect(within(backendGroup).getByRole('radio', { name: /Vulkan/i })).toHaveAttribute(
      'aria-checked',
      'false'
    );
    expect(within(backendGroup).getByRole('radio', { name: /CPU/i })).toHaveAttribute(
      'aria-checked',
      'false'
    );

    // Control 2: Managed Runtime & Model Weights
    expect(
      screen.getByRole('heading', { name: 'Managed llama-server Runtime (b13368)' })
    ).toBeInTheDocument();
    expect(screen.getByText('PaddleOCR-VL-1.8-GGUF')).toBeInTheDocument();
    expect(screen.getByText('PP-DocLayoutV4 ONNX')).toBeInTheDocument();

    // Control 3: Rasterization DPI presets
    const dpiGroup = screen.getByRole('group', { name: 'Document Render Resolution' });
    expect(within(dpiGroup).getByRole('button', { name: '100 DPI' })).toHaveAttribute(
      'aria-pressed',
      'true'
    );
    expect(within(dpiGroup).getByRole('button', { name: '150 DPI' })).toHaveAttribute(
      'aria-pressed',
      'false'
    );
    expect(within(dpiGroup).getByRole('button', { name: '200 DPI' })).toHaveAttribute(
      'aria-pressed',
      'false'
    );

    // Control 4: Default Prompt Mode
    const promptGroup = screen.getByRole('radiogroup', { name: 'Default Prompt Mode' });
    expect(within(promptGroup).getByRole('radio', { name: /Full Document/i })).toHaveAttribute(
      'aria-checked',
      'true'
    );
    expect(within(promptGroup).getByRole('radio', { name: /Single Table Crop/i })).toBeInTheDocument();
    expect(within(promptGroup).getByRole('radio', { name: /Math & Formulas/i })).toBeInTheDocument();

    // Control 5: Two-Stage Layout Toggle
    expect(
      screen.getByRole('switch', { name: /Two-Stage Layout Detection/i })
    ).toHaveAttribute('aria-checked', 'true');

    // Legacy controls and excluded options must be absent
    expect(screen.queryByRole('tablist')).toBeNull();
    expect(screen.queryByText(/ollama/i)).toBeNull();
    expect(screen.queryByText(/vllm/i)).toBeNull();
    expect(screen.queryByText(/72 DPI/i)).toBeNull();
    expect(screen.queryByText(/max_tokens|max tokens/i)).toBeNull();
    expect(screen.queryByText(/doctor/i)).toBeNull();
    expect(screen.queryByText(/remote|custom executable/i)).toBeNull();

    fireEvent.click(screen.getByRole('button', { name: /Download Runtime/i }));
    expect(onDownloadRuntime).toHaveBeenCalledWith('cuda');

    fireEvent.click(within(dpiGroup).getByRole('button', { name: '150 DPI' }));
    expect(within(dpiGroup).getByRole('button', { name: '150 DPI' })).toHaveAttribute(
      'aria-pressed',
      'true'
    );

    fireEvent.click(screen.getByRole('button', { name: 'Save Settings' }));
    expect(onSave).toHaveBeenCalledWith(expect.objectContaining({ dpi: 150 }));
  });

  it('renders GPU VRAM in Hardware Banner and triggers onRedetectHardware', () => {
    const onRedetectHardware = vi.fn();
    const { rerender, props } = renderSettings({ onRedetectHardware });

    expect(
      screen.getByText(/NVIDIA GeForce RTX 4070 \(12\.0 GB VRAM, Driver 560\.94\)/)
    ).toBeInTheDocument();
    expect(screen.getByText('Recommended: CUDA')).toBeInTheDocument();

    const redetectBtn = screen.getByRole('button', { name: /Re-detect/i });
    fireEvent.click(redetectBtn);
    expect(onRedetectHardware).toHaveBeenCalledTimes(1);

    rerender(
      <SettingsView
        {...props}
        isDetectingHardware={true}
        hardwareHint={{
          gpu_name: null,
          vram_mb: null,
          driver_version: null,
          cuda_supported: false,
          recommended_backend: 'cpu',
        }}
      />
    );
    expect(screen.getByText(/No NVIDIA GPU detected, Recommended: CPU/)).toBeInTheDocument();
    expect(screen.getByRole('button', { name: /Re-detect/i })).toBeDisabled();
  });

  it('disables Save Settings until mutated, shows Saving/Saved feedback, and renders dismissible saveError', async () => {
    let resolveSave!: (ok: boolean) => void;
    const onSave = vi.fn(
      () =>
        new Promise<boolean>((resolve) => {
          resolveSave = resolve;
        })
    );
    const onClearSaveError = vi.fn();

    renderSettings({
      onSave,
      saveError: 'Permission denied writing settings.json',
      onClearSaveError,
    });

    const alert = screen.getByRole('alert');
    expect(alert).toHaveTextContent('Permission denied writing settings.json');
    fireEvent.click(within(alert).getByRole('button', { name: 'Dismiss' }));
    expect(onClearSaveError).toHaveBeenCalledTimes(1);

    const saveBtn = screen.getByRole('button', { name: 'Save Settings' });
    expect(saveBtn).toBeDisabled();

    fireEvent.click(screen.getByRole('button', { name: '150 DPI' }));
    expect(saveBtn).toBeEnabled();

    fireEvent.click(saveBtn);
    expect(screen.getByRole('button', { name: /Saving\.\.\./i })).toBeDisabled();

    resolveSave(true);
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Saved!/i })).toBeInTheDocument();
    });
    expect(screen.getByRole('status')).toHaveTextContent('Saved');
  });

  it('offers Verify / Repair and Reinstall alertdialog with focus trap, Escape focus restore, and forced confirm', () => {
    const onDownloadRuntime = vi.fn();
    renderSettings({
      downloadSnapshot: {
        runtime_installed: { cuda: true, vulkan: false, cpu: false },
        active_backend: 'cuda',
        vlm_installed: false,
        vlm_corrupt: null,
        layout_installed: false,
        layout_corrupt: null,
        active_downloads: {},
      },
      onDownloadRuntime,
    });

    fireEvent.click(screen.getByRole('button', { name: /Verify \/ Repair/i }));
    expect(onDownloadRuntime).toHaveBeenCalledWith('cuda');
    expect(onDownloadRuntime).toHaveBeenCalledTimes(1);

    const reinstallBtn = screen.getByRole('button', { name: /^Reinstall$/i });
    reinstallBtn.focus();
    expect(reinstallBtn).toHaveFocus();

    fireEvent.click(reinstallBtn);

    const dialog = screen.getByRole('alertdialog');
    expect(dialog).toHaveAttribute('aria-modal', 'true');
    const cancelBtn = within(dialog).getByRole('button', { name: 'Cancel' });
    const confirmBtn = within(dialog).getByRole('button', { name: 'Reinstall Runtime' });
    expect(cancelBtn).toHaveFocus();

    // Focus trap wraps Shift+Tab from Cancel to Reinstall Runtime and Tab back
    fireEvent.keyDown(window, { key: 'Tab', shiftKey: true });
    expect(confirmBtn).toHaveFocus();
    fireEvent.keyDown(window, { key: 'Tab' });
    expect(cancelBtn).toHaveFocus();

    fireEvent.keyDown(window, { key: 'Escape' });
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(reinstallBtn).toHaveFocus();

    fireEvent.click(reinstallBtn);
    const reopenedDialog = screen.getByRole('alertdialog');
    fireEvent.click(within(reopenedDialog).getByRole('button', { name: 'Reinstall Runtime' }));
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(onDownloadRuntime).toHaveBeenLastCalledWith('cuda', true);
  });

  it('renders shimmer progressbar with byte counts, SHA-256 verification stage, Cancel button, and errorByTarget alerts', () => {
    const onCancelDownload = vi.fn();
    renderSettings({
      progressByTarget: {
        vlm_model: {
          target: 'vlm_model',
          stage: 'Downloading PaddleOCR-VL',
          current_file: 'PaddleOCR-VL-1.8-GGUF.gguf',
          bytes_downloaded: 524288,
          total_bytes: 1048576,
          percent: 50,
          done: false,
          error: null,
        },
        runtime: {
          target: 'runtime',
          stage: 'Verifying llama-server-b13368-cuda.zip (SHA-256)...',
          current_file: 'llama-server-b13368-cuda.zip',
          bytes_downloaded: 0,
          total_bytes: 0,
          percent: 100,
          done: false,
          error: null,
        },
      },
      errorByTarget: {
        layout_model: 'SHA-256 verification failed for PP-DocLayoutV4.onnx',
      },
      onCancelDownload,
    });

    const vlmProgress = screen.getByRole('progressbar', {
      name: 'PaddleOCR-VL model download progress',
    });
    expect(vlmProgress).toHaveAttribute('aria-valuenow', '50');
    expect(vlmProgress.querySelector('.animate-shimmer')).not.toBeNull();
    expect(screen.getByText('512.00 KB / 1.00 MB (50%)')).toBeInTheDocument();

    const runtimeProgress = screen.getByRole('progressbar', {
      name: 'llama-server runtime download progress',
    });
    expect(runtimeProgress).toHaveAttribute('aria-valuenow', '100');
    expect(
      screen.getByText('Verifying llama-server-b13368-cuda.zip (SHA-256)...')
    ).toBeInTheDocument();

    const cancelButtons = screen.getAllByRole('button', { name: 'Cancel Download' });
    fireEvent.click(cancelButtons[0]);
    expect(onCancelDownload).toHaveBeenCalledWith('runtime');
    fireEvent.click(cancelButtons[1]);
    expect(onCancelDownload).toHaveBeenCalledWith('vlm_model');

    expect(screen.getByRole('alert')).toHaveTextContent(
      'SHA-256 verification failed for PP-DocLayoutV4.onnx'
    );
  });

  it('renders live download speed, stalled 0 B/s, suppresses speed during verification, and formats unknown total_bytes', () => {
    const vlmDownloading = {
      target: 'vlm_model' as const,
      stage: 'Downloading PaddleOCR-VL',
      current_file: 'PaddleOCR-VL-1.8-GGUF.gguf',
      bytes_downloaded: 524288,
      total_bytes: 1048576,
      percent: 50,
      done: false,
      error: null,
    };
    const runtimeVerifying = {
      target: 'runtime' as const,
      stage: 'Verifying llama-server-b13368-cuda.zip (SHA-256)...',
      current_file: 'llama-server-b13368-cuda.zip',
      bytes_downloaded: 0,
      total_bytes: 0,
      percent: 100,
      done: false,
      error: null,
    };

    const { rerender, props } = renderSettings({
      progressByTarget: {
        vlm_model: vlmDownloading,
        runtime: runtimeVerifying,
      },
      speedByTarget: {
        vlm_model: 8.4 * 1024 * 1024,
        runtime: 8.4 * 1024 * 1024,
      },
    });

    expect(screen.getByText('512.00 KB / 1.00 MB (50%) · 8.4 MB/s')).toBeInTheDocument();
    expect(screen.getAllByText(/8\.4 MB\/s/)).toHaveLength(1);

    rerender(
      <SettingsView
        {...props}
        progressByTarget={{ vlm_model: vlmDownloading }}
        speedByTarget={{ vlm_model: 0 }}
      />
    );
    expect(screen.getByText('512.00 KB / 1.00 MB (50%) · 0 B/s')).toBeInTheDocument();

    rerender(
      <SettingsView
        {...props}
        progressByTarget={{
          vlm_model: {
            ...vlmDownloading,
            total_bytes: 0,
            percent: 0,
          },
        }}
        speedByTarget={{ vlm_model: 420 * 1024 }}
      />
    );
    expect(screen.getByText('512.00 KB · 420 KB/s')).toBeInTheDocument();
  });

  it('toggles Two-Stage Layout Detection switch and updates aria-checked', () => {
    const onSave = vi.fn().mockResolvedValue(true);
    renderSettings({ onSave });

    const layoutSwitch = screen.getByRole('switch', {
      name: /Two-Stage Layout Detection/i,
    });
    expect(layoutSwitch).toHaveAttribute('aria-checked', 'true');

    fireEvent.click(layoutSwitch);
    expect(layoutSwitch).toHaveAttribute('aria-checked', 'false');

    fireEvent.click(screen.getByRole('button', { name: 'Save Settings' }));
    expect(onSave).toHaveBeenCalledWith(expect.objectContaining({ two_stage_layout: false }));
  });

  it('invokes folder action tiles and omits legacy color tokens across default, progress, and dialog states', () => {
    const onOpenDataFolder = vi.fn();
    const onOpenLogsFolder = vi.fn();
    const { container } = renderSettings({
      onOpenDataFolder,
      onOpenLogsFolder,
      downloadSnapshot: {
        runtime_installed: { cuda: true, vulkan: false, cpu: false },
        active_backend: 'cuda',
        vlm_installed: false,
        vlm_corrupt: null,
        layout_installed: false,
        layout_corrupt: null,
        active_downloads: {},
      },
      progressByTarget: {
        vlm_model: {
          target: 'vlm_model',
          stage: 'Downloading PaddleOCR-VL',
          current_file: 'PaddleOCR-VL-1.8-GGUF.gguf',
          bytes_downloaded: 524288,
          total_bytes: 1048576,
          percent: 50,
          done: false,
          error: null,
        },
      },
    });

    fireEvent.click(screen.getByRole('button', { name: 'Data Folder' }));
    fireEvent.click(screen.getByRole('button', { name: 'Logs Folder' }));
    expect(onOpenDataFolder).toHaveBeenCalledTimes(1);
    expect(onOpenLogsFolder).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole('button', { name: /^Reinstall$/i }));
    expect(screen.getByRole('alertdialog')).toBeInTheDocument();

    expect(container.innerHTML).not.toMatch(/#(?:202020|272727|2d2d2d|0091e6|60cdff|4cc2ff)/i);
  });

  it('renders hardwareError fallback instead of infinite Detecting local hardware...', () => {
    renderSettings({
      hardwareHint: null,
      hardwareError: 'NVML probe unavailable',
    });

    expect(screen.queryByText('Detecting local hardware...')).toBeNull();
    expect(screen.getByText(/NVML probe unavailable/i)).toBeInTheDocument();
  });

  it('portals Reinstall alertdialog to document.body and ignores drag-release from dialog onto backdrop', () => {
    const { container } = renderSettings({
      downloadSnapshot: {
        runtime_installed: { cuda: true, vulkan: false, cpu: false },
        active_backend: 'cuda',
        vlm_installed: false,
        vlm_corrupt: null,
        layout_installed: false,
        layout_corrupt: null,
        active_downloads: {},
      },
    });

    fireEvent.click(screen.getByRole('button', { name: /^Reinstall$/i }));
    const dialog = screen.getByRole('alertdialog');
    expect(document.body.contains(dialog)).toBe(true);
    expect(container.contains(dialog)).toBe(false);

    const backdrop = dialog.parentElement as HTMLElement;
    // Simulate drag starting inside dialog and releasing on backdrop
    fireEvent.mouseDown(dialog);
    fireEvent.click(backdrop);
    expect(screen.getByRole('alertdialog')).toBeInTheDocument();

    // True click starting and ending on backdrop closes the dialog
    fireEvent.mouseDown(backdrop);
    fireEvent.click(backdrop);
    expect(screen.queryByRole('alertdialog')).toBeNull();
  });

  it('preserves dirty draft across async settings prop updates and guards Save against synchronous double-submit', async () => {
    let resolveSave!: (ok: boolean) => void;
    const onSave = vi.fn(
      () =>
        new Promise<boolean>((resolve) => {
          resolveSave = resolve;
        })
    );

    const { rerender, props } = renderSettings({ onSave });

    fireEvent.click(screen.getByRole('button', { name: '150 DPI' }));
    expect(screen.getByRole('button', { name: '150 DPI' })).toHaveAttribute('aria-pressed', 'true');

    // Asynchronous settings prop refresh arrives while user has unsaved edits
    rerender(
      <SettingsView
        {...props}
        settings={{
          ...baseSettings,
          timeout_secs: 90,
        }}
      />
    );

    expect(screen.getByRole('button', { name: '150 DPI' })).toHaveAttribute('aria-pressed', 'true');
    const saveBtn = screen.getByRole('button', { name: 'Save Settings' });
    expect(saveBtn).toBeEnabled();

    // Synchronous double-click before re-render must only submit once
    fireEvent.click(saveBtn);
    fireEvent.click(saveBtn);
    expect(onSave).toHaveBeenCalledTimes(1);

    resolveSave(true);
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Saved!/i })).toBeInTheDocument();
    });
  });

  it('supports roving radiogroup Arrow-key navigation, uses h3 artifact headings, and gates hardware ping on detection', () => {
    const { container, rerender, props } = renderSettings({ isDetectingHardware: false });

    // Idle hardware banner must not animate-ping when not actively detecting
    expect(container.querySelector('.animate-ping')).toBeNull();

    rerender(<SettingsView {...props} isDetectingHardware={true} />);
    expect(container.querySelector('.animate-ping')).not.toBeNull();

    // Artifact cards use h3 under h2 section headings (no h2 -> h4 skip)
    const runtimeHeading = screen.getByRole('heading', {
      name: 'Managed llama-server Runtime (b13368)',
    });
    expect(runtimeHeading.tagName).toBe('H3');

    // Compute Backend roving radiogroup navigation
    const backendGroup = screen.getByRole('radiogroup', { name: 'Compute Backend' });
    const backendRadios = within(backendGroup).getAllByRole('radio');
    expect(backendRadios[0]).toHaveAttribute('tabindex', '0');
    expect(backendRadios[1]).toHaveAttribute('tabindex', '-1');

    backendRadios[0].focus();
    fireEvent.keyDown(backendRadios[0], { key: 'ArrowRight' });
    expect(backendRadios[1]).toHaveFocus();
    expect(backendRadios[1]).toHaveAttribute('aria-checked', 'true');

    fireEvent.keyDown(backendRadios[1], { key: 'ArrowDown' });
    expect(backendRadios[2]).toHaveFocus();
    expect(backendRadios[2]).toHaveAttribute('aria-checked', 'true');

    fireEvent.keyDown(backendRadios[2], { key: 'ArrowLeft' });
    expect(backendRadios[1]).toHaveFocus();
    expect(backendRadios[1]).toHaveAttribute('aria-checked', 'true');

    // Default Prompt Mode roving radiogroup navigation
    const promptGroup = screen.getByRole('radiogroup', { name: 'Default Prompt Mode' });
    const promptRadios = within(promptGroup).getAllByRole('radio');
    expect(promptRadios[0]).toHaveAttribute('tabindex', '0');
    expect(promptRadios[1]).toHaveAttribute('tabindex', '-1');

    promptRadios[0].focus();
    fireEvent.keyDown(promptRadios[0], { key: 'ArrowRight' });
    expect(promptRadios[1]).toHaveFocus();
    expect(promptRadios[1]).toHaveAttribute('aria-checked', 'true');

    fireEvent.keyDown(promptRadios[1], { key: 'ArrowUp' });
    expect(promptRadios[0]).toHaveFocus();
    expect(promptRadios[0]).toHaveAttribute('aria-checked', 'true');
  });

  it('contains zero legacy Fluent hex tokens across index.html, index.css, and all src/components files', () => {
    const legacyHexPattern = /#(?:202020|272727|2b2b2b|2d2d2d|232323|60cdff|4cc2ff|0091e6)\b/i;
    const componentSources = import.meta.glob<string>('../components/**/*.{ts,tsx}', {
      query: '?raw',
      import: 'default',
      eager: true,
    });

    const entries: Array<[string, string]> = [
      ['index.html', indexHtmlRaw],
      ['src/index.css', indexCssRaw],
      ...Object.entries(componentSources),
    ];

    expect(entries.length).toBeGreaterThan(10);

    const violations: string[] = [];
    for (const [fileLabel, content] of entries) {
      const match = content.match(legacyHexPattern);
      if (match) {
        violations.push(`${fileLabel}: ${match[0]}`);
      }
    }

    expect(violations).toEqual([]);
  });

  it('renders sliding SegmentedControl indicators for Rasterization DPI and wrapped Default Prompt Mode across click and radiogroup keyboard navigation', () => {
    const originalResizeObserver = globalThis.ResizeObserver;
    class SyncInitialResizeObserver {
      private callback: ResizeObserverCallback;
      constructor(callback: ResizeObserverCallback) {
        this.callback = callback;
      }
      observe(target: Element) {
        this.callback([{ target } as ResizeObserverEntry], this as unknown as ResizeObserver);
      }
      unobserve() {}
      disconnect() {}
    }

    Object.defineProperty(globalThis, 'ResizeObserver', {
      configurable: true,
      writable: true,
      value: SyncInitialResizeObserver,
    });

    const dpiMetrics: Record<string, { left: number; top: number; width: number; height: number }> = {
      '100 DPI': { left: 2, top: 2, width: 72, height: 32 },
      '150 DPI': { left: 76, top: 2, width: 74, height: 32 },
      '200 DPI': { left: 152, top: 2, width: 76, height: 32 },
    };

    const promptMetrics: Record<
      string,
      { left: number; top: number; width: number; height: number }
    > = {
      'Full Document': { left: 2, top: 2, width: 112, height: 32 },
      'Single Table Crop': { left: 116, top: 2, width: 134, height: 32 },
      // Simulates wrapped second row inside flex-wrap radiogroup track
      'Math & Formulas': { left: 2, top: 38, width: 124, height: 32 },
    };

    const lookupMetrics = (el: HTMLElement) => {
      const ariaLabel = el.getAttribute('aria-label') ?? '';
      if (ariaLabel in dpiMetrics) return dpiMetrics[ariaLabel];
      const text = el.textContent?.trim() ?? '';
      if (el.getAttribute('role') === 'radio' && text in promptMetrics) {
        return promptMetrics[text];
      }
      return null;
    };

    const widthSpy = vi.spyOn(HTMLElement.prototype, 'offsetWidth', 'get').mockImplementation(function (
      this: HTMLElement
    ) {
      return lookupMetrics(this)?.width ?? 0;
    });
    const leftSpy = vi.spyOn(HTMLElement.prototype, 'offsetLeft', 'get').mockImplementation(function (
      this: HTMLElement
    ) {
      return lookupMetrics(this)?.left ?? 0;
    });
    const heightSpy = vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockImplementation(function (
      this: HTMLElement
    ) {
      return lookupMetrics(this)?.height ?? 0;
    });
    const topSpy = vi.spyOn(HTMLElement.prototype, 'offsetTop', 'get').mockImplementation(function (
      this: HTMLElement
    ) {
      return lookupMetrics(this)?.top ?? 0;
    });

    try {
      renderSettings();

      // 1. Rasterization DPI (role="group")
      const dpiGroup = screen.getByRole('group', { name: 'Document Render Resolution' });
      const dpiIndicator = dpiGroup.querySelector(
        '[data-segmented-indicator]'
      ) as HTMLElement | null;
      expect(dpiIndicator).not.toBeNull();
      expect(dpiIndicator?.classList.contains('transition-none')).toBe(true);
      expect(dpiIndicator?.style.width).toBe('72px');
      expect(dpiIndicator?.style.transform).toMatch(/^translate3d\(2px,\s*2px,\s*0(px)?\)$/);

      fireEvent.click(within(dpiGroup).getByRole('button', { name: '150 DPI' }));
      expect(dpiIndicator?.classList.contains('transition-[transform,width,height]')).toBe(true);
      expect(dpiIndicator?.classList.contains('duration-[190ms]')).toBe(true);
      expect(dpiIndicator?.classList.contains('ease-tactile')).toBe(true);
      expect(dpiIndicator?.classList.contains('motion-reduce:transition-none')).toBe(true);
      expect(dpiIndicator?.classList.contains('transition-none')).toBe(false);
      expect(dpiIndicator?.style.width).toBe('74px');
      expect(dpiIndicator?.style.transform).toMatch(/^translate3d\(76px,\s*2px,\s*0(px)?\)$/);

      // 2. Default Prompt Mode (role="radiogroup" with wrap)
      const promptGroup = screen.getByRole('radiogroup', { name: 'Default Prompt Mode' });
      expect(promptGroup.classList.contains('flex-wrap')).toBe(true);
      const promptIndicator = promptGroup.querySelector(
        '[data-segmented-indicator]'
      ) as HTMLElement | null;
      expect(promptIndicator).not.toBeNull();
      expect(promptIndicator?.classList.contains('transition-none')).toBe(true);
      expect(promptIndicator?.style.width).toBe('112px');
      expect(promptIndicator?.style.transform).toMatch(/^translate3d\(2px,\s*2px,\s*0(px)?\)$/);

      const promptRadios = within(promptGroup).getAllByRole('radio');
      promptRadios[0].focus();

      // ArrowRight -> Single Table Crop
      fireEvent.keyDown(promptRadios[0], { key: 'ArrowRight' });
      expect(promptRadios[1]).toHaveFocus();
      expect(promptRadios[1]).toHaveAttribute('aria-checked', 'true');
      expect(promptRadios[1]).toHaveAttribute('tabindex', '0');
      expect(promptRadios[0]).toHaveAttribute('tabindex', '-1');
      expect(promptIndicator?.classList.contains('transition-[transform,width,height]')).toBe(true);
      expect(promptIndicator?.classList.contains('duration-[190ms]')).toBe(true);
      expect(promptIndicator?.classList.contains('ease-tactile')).toBe(true);
      expect(promptIndicator?.classList.contains('transition-none')).toBe(false);
      expect(promptIndicator?.style.width).toBe('134px');
      expect(promptIndicator?.style.transform).toMatch(/^translate3d\(116px,\s*2px,\s*0(px)?\)$/);

      // ArrowDown -> Math & Formulas (wrapped row offsetTop: 38px)
      fireEvent.keyDown(promptRadios[1], { key: 'ArrowDown' });
      expect(promptRadios[2]).toHaveFocus();
      expect(promptRadios[2]).toHaveAttribute('aria-checked', 'true');
      expect(promptIndicator?.style.width).toBe('124px');
      expect(promptIndicator?.style.transform).toMatch(/^translate3d\(2px,\s*38px,\s*0(px)?\)$/);

      // ArrowDown wraps around -> Full Document
      fireEvent.keyDown(promptRadios[2], { key: 'ArrowDown' });
      expect(promptRadios[0]).toHaveFocus();
      expect(promptRadios[0]).toHaveAttribute('aria-checked', 'true');
      expect(promptIndicator?.style.transform).toMatch(/^translate3d\(2px,\s*2px,\s*0(px)?\)$/);

      // ArrowLeft wraps around -> Math & Formulas
      fireEvent.keyDown(promptRadios[0], { key: 'ArrowLeft' });
      expect(promptRadios[2]).toHaveFocus();
      expect(promptRadios[2]).toHaveAttribute('aria-checked', 'true');
      expect(promptIndicator?.style.transform).toMatch(/^translate3d\(2px,\s*38px,\s*0(px)?\)$/);

      // ArrowUp -> Single Table Crop
      fireEvent.keyDown(promptRadios[2], { key: 'ArrowUp' });
      expect(promptRadios[1]).toHaveFocus();
      expect(promptRadios[1]).toHaveAttribute('aria-checked', 'true');

      // Home -> Full Document
      fireEvent.keyDown(promptRadios[1], { key: 'Home' });
      expect(promptRadios[0]).toHaveFocus();
      expect(promptRadios[0]).toHaveAttribute('aria-checked', 'true');

      // End -> Math & Formulas (wrapped row)
      fireEvent.keyDown(promptRadios[0], { key: 'End' });
      expect(promptRadios[2]).toHaveFocus();
      expect(promptRadios[2]).toHaveAttribute('aria-checked', 'true');
      expect(promptIndicator?.style.transform).toMatch(/^translate3d\(2px,\s*38px,\s*0(px)?\)$/);

      // Click -> Single Table Crop
      fireEvent.click(promptRadios[1]);
      expect(promptRadios[1]).toHaveAttribute('aria-checked', 'true');
      expect(promptIndicator?.classList.contains('transition-[transform,width,height]')).toBe(true);
      expect(promptIndicator?.classList.contains('transition-none')).toBe(false);
      expect(promptIndicator?.style.transform).toMatch(/^translate3d\(116px,\s*2px,\s*0(px)?\)$/);
    } finally {
      widthSpy.mockRestore();
      leftSpy.mockRestore();
      heightSpy.mockRestore();
      topSpy.mockRestore();
      Object.defineProperty(globalThis, 'ResizeObserver', {
        configurable: true,
        writable: true,
        value: originalResizeObserver,
      });
    }
  });

  it('surfaces vlm_corrupt recovery alert and Repair VLM Model button in ManagedArtifactsSection', () => {
    const onDownloadVlm = vi.fn();
    renderSettings({
      downloadSnapshot: {
        runtime_installed: { cuda: true, vulkan: false, cpu: false },
        active_backend: 'cuda',
        vlm_installed: false,
        vlm_corrupt: 'SHA-256 mismatch for PaddleOCR-VL-1.8-GGUF.gguf',
        layout_installed: false,
        layout_corrupt: null,
        active_downloads: {},
      },
      onDownloadVlm,
    });

    expect(screen.getByText('Corrupt (Repair Required)')).toBeInTheDocument();
    expect(screen.getByRole('alert')).toHaveTextContent(
      'SHA-256 mismatch for PaddleOCR-VL-1.8-GGUF.gguf'
    );
    const repairBtn = screen.getByRole('button', { name: 'Repair VLM Model' });
    fireEvent.click(repairBtn);
    expect(onDownloadVlm).toHaveBeenCalledTimes(1);
  });

  it('renders Status Unavailable and Retry button when downloadSnapshot is null', () => {
    const onRetryDownloads = vi.fn();
    renderSettings({
      downloadSnapshot: null,
      onRetryDownloads,
    });

    const alert = screen.getByRole('alert');
    expect(alert).toHaveTextContent(/could not check installed model status/i);
    expect(screen.getAllByText('Status Unavailable')).toHaveLength(3);
    expect(screen.queryByText('Not Installed')).toBeNull();

    fireEvent.click(within(alert).getByRole('button', { name: /retry/i }));
    expect(onRetryDownloads).toHaveBeenCalledTimes(1);
  });
});
