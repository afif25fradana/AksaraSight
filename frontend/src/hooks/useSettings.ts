import { useState, useEffect, useCallback } from 'react';
import type { AppSettings, HardwareHint } from '../types';
import {
  detectHardwareDefault,
  getSettings,
  saveSettings,
} from '../ipc/commands';
import { useToastContext } from '../context/ToastContext';

const DEFAULT_SETTINGS: AppSettings = {
  backend: 'cpu',
  dpi: 100,
  prompt_mode: 'text',
  two_stage_layout: true,
  port: 8080,
  max_tokens: 4096,
  max_image_dimension: 2048,
  timeout_secs: 60.0,
  max_retries: 2,
};

export function useSettings() {
  const [settings, setSettings] = useState<AppSettings>(DEFAULT_SETTINGS);
  const [hardwareHint, setHardwareHint] = useState<HardwareHint | null>(null);
  const [isLoading, setIsLoading] = useState(true);
  const { toast } = useToastContext();

  useEffect(() => {
    let active = true;
    Promise.all([
      getSettings().catch((err) => {
        if (active) {
          toast.warning(err instanceof Error ? err.message : String(err));
        }
        return DEFAULT_SETTINGS;
      }),
      detectHardwareDefault().catch(() => null),
    ]).then(([loaded, hint]) => {
      if (!active) return;
      setSettings(loaded);
      setHardwareHint(hint);
      setIsLoading(false);
    });
    return () => {
      active = false;
    };
  }, [toast]);

  const handleSaveSettings = useCallback(
    async (next: AppSettings): Promise<boolean> => {
      try {
        const saved = await saveSettings(next);
        setSettings(saved);
        toast.success('Settings saved');
        return true;
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        toast.error(`Failed to save settings: ${msg}`);
        return false;
      }
    },
    [toast]
  );

  const handleDpiChange = useCallback(
    async (dpi: number) => {
      const previous = settings;
      const updated = { ...settings, dpi };
      setSettings(updated);
      try {
        const saved = await saveSettings(updated);
        setSettings(saved);
      } catch (err) {
        setSettings(previous);
        const msg = err instanceof Error ? err.message : String(err);
        toast.error(`Failed to update DPI: ${msg}`);
      }
    },
    [settings, toast]
  );

  return {
    settings,
    hardwareHint,
    isLoading,
    handleSaveSettings,
    handleDpiChange,
  };
}
