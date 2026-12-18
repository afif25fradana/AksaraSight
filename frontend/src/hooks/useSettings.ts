import { useState, useEffect, useCallback, useRef } from 'react';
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
  const [saveError, setSaveError] = useState<string | null>(null);
  const [isDetectingHardware, setIsDetectingHardware] = useState(false);
  const mountedRef = useRef(true);
  const detectingRef = useRef(false);
  const settingsRef = useRef<AppSettings>(DEFAULT_SETTINGS);
  const { toast } = useToastContext();

  useEffect(() => {
    mountedRef.current = true;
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
      settingsRef.current = loaded;
      setSettings(loaded);
      setHardwareHint(hint);
      setIsLoading(false);
    });
    return () => {
      active = false;
      mountedRef.current = false;
    };
  }, [toast]);

  const clearSaveError = useCallback(() => {
    setSaveError(null);
  }, []);

  const handleSaveSettings = useCallback(
    async (next: AppSettings): Promise<boolean> => {
      setSaveError(null);
      try {
        const saved = await saveSettings(next);
        if (mountedRef.current) {
          settingsRef.current = saved;
          setSettings(saved);
        }
        toast.success('Settings saved');
        return true;
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        if (mountedRef.current) {
          setSaveError(msg);
        }
        toast.error(`Failed to save settings: ${msg}`);
        return false;
      }
    },
    [toast]
  );

  const handleDpiChange = useCallback(
    async (dpi: number) => {
      const previous = settingsRef.current;
      const updated = { ...previous, dpi };
      settingsRef.current = updated;
      setSettings(updated);
      try {
        const saved = await saveSettings(updated);
        if (mountedRef.current) {
          settingsRef.current = saved;
          setSettings(saved);
        }
      } catch (err) {
        if (mountedRef.current) {
          settingsRef.current = previous;
          setSettings(previous);
        }
        const msg = err instanceof Error ? err.message : String(err);
        toast.error(`Failed to update DPI: ${msg}`);
      }
    },
    [toast]
  );

  const handleRedetectHardware = useCallback(async () => {
    if (detectingRef.current) return;
    detectingRef.current = true;
    setIsDetectingHardware(true);
    try {
      const hint = await detectHardwareDefault(true);
      if (mountedRef.current) {
        setHardwareHint(hint);
      }
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      toast.error(`Failed to detect hardware: ${msg}`);
    } finally {
      detectingRef.current = false;
      if (mountedRef.current) {
        setIsDetectingHardware(false);
      }
    }
  }, [toast]);

  return {
    settings,
    hardwareHint,
    isLoading,
    saveError,
    clearSaveError,
    isDetectingHardware,
    handleSaveSettings,
    handleDpiChange,
    handleRedetectHardware,
  };
}
