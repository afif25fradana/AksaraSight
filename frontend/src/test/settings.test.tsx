import { describe, it, expect, vi } from 'vitest';
import { render, screen, fireEvent } from '@testing-library/react';
import { SettingsView } from '../components/settings/SettingsView';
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

describe('SettingsView', () => {
  it('exposes the 5 core settings controls and omits doctor/remote/VRAM', () => {
    const onSave = vi.fn().mockResolvedValue(true);
    const onDownloadRuntime = vi.fn();

    render(
      <SettingsView
        settings={baseSettings}
        hardwareHint={{
          gpu_name: 'NVIDIA GeForce RTX 4070',
          vram_mb: 12288,
          driver_version: '560.94',
          cuda_supported: true,
          recommended_backend: 'cuda',
        }}
        downloadSnapshot={{
          runtime_installed: { cuda: false, vulkan: false, cpu: false },
          active_backend: 'cuda',
          vlm_installed: false,
          layout_installed: false,
          layout_corrupt: null,
          active_downloads: {},
        }}
        progressByTarget={{}}
        onSave={onSave}
        onClose={vi.fn()}
        onDownloadRuntime={onDownloadRuntime}
        onDownloadVlm={vi.fn()}
        onDownloadLayout={vi.fn()}
        onCancelDownload={vi.fn()}
        onOpenDataFolder={vi.fn()}
        onOpenLogsFolder={vi.fn()}
      />
    );

    expect(screen.getByText(/RTX 4070/)).toBeInTheDocument();
    expect(screen.queryByText(/doctor/i)).toBeNull();
    expect(screen.queryByText(/remote/i)).toBeNull();

    fireEvent.click(screen.getByRole('button', { name: /Download Runtime/i }));
    expect(onDownloadRuntime).toHaveBeenCalledWith('cuda');

    fireEvent.change(screen.getByLabelText('Rasterization DPI'), {
      target: { value: '150' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Save Settings' }));
    expect(onSave).toHaveBeenCalledWith(expect.objectContaining({ dpi: 150 }));
  });
});
