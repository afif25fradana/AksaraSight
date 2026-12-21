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
  const [hardwareError, setHardwareError] = useState<string | null>(null);
  const [isLoading, setIsLoading] = useState(true);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [isDetectingHardware, setIsDetectingHardware] = useState(false);
  const mountedRef = useRef(true);
  const detectingRef = useRef(false);
  const settingsRef = useRef<AppSettings>(DEFAULT_SETTINGS);
  const committedSettingsRef = useRef<AppSettings>(DEFAULT_SETTINGS);
  const saveSeqRef = useRef(0);
  const saveQueueRef = useRef<Promise<void>>(Promise.resolve());
  const { toast } = useToastContext();

  useEffect(() => {
    mountedRef.current = true;
    let active = true;

    getSettings()
      .then((loaded) => {
        if (!active) return;
        if (saveSeqRef.current === 0) {
          committedSettingsRef.current = loaded;
          settingsRef.current = loaded;
          setSettings(loaded);
        }
      })
      .catch((err) => {
        if (!active) return;
        toast.warning(err instanceof Error ? err.message : String(err));
      })
      .finally(() => {
        if (active) {
          setIsLoading(false);
        }
      });

    setIsDetectingHardware(true);
    detectHardwareDefault()
      .then((hint) => {
        if (!active) return;
        setHardwareHint(hint);
        setHardwareError(null);
      })
      .catch((err) => {
        if (!active) return;
        setHardwareError(err instanceof Error ? err.message : String(err));
      })
      .finally(() => {
        if (active && !detectingRef.current) {
          setIsDetectingHardware(false);
        }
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
      const seq = ++saveSeqRef.current;
      if (mountedRef.current) {
        setSaveError(null);
      }

      const run = async (): Promise<boolean> => {
        try {
          const saved = await saveSettings(next);
          committedSettingsRef.current = saved;
          if (mountedRef.current && seq === saveSeqRef.current) {
            settingsRef.current = saved;
            setSettings(saved);
            setSaveError(null);
          }
          toast.success('Settings saved');
          return true;
        } catch (err) {
          const msg = err instanceof Error ? err.message : String(err);
          if (mountedRef.current && seq === saveSeqRef.current) {
            setSaveError(msg);
            settingsRef.current = committedSettingsRef.current;
            setSettings(committedSettingsRef.current);
          }
          toast.error(`Failed to save settings: ${msg}`);
          return false;
        }
      };

      const resultPromise = saveQueueRef.current.then(run, run);
      saveQueueRef.current = resultPromise.then(
        () => undefined,
        () => undefined
      );
      return resultPromise;
    },
    [toast]
  );

  const handleDpiChange = useCallback(
    async (dpi: number) => {
      const seq = ++saveSeqRef.current;
      const optimistic = { ...settingsRef.current, dpi };
      settingsRef.current = optimistic;
      if (mountedRef.current) {
        setSettings(optimistic);
      }

      const run = async () => {
        const payload = { ...committedSettingsRef.current, dpi };
        try {
          const saved = await saveSettings(payload);
          committedSettingsRef.current = saved;
          if (mountedRef.current && seq === saveSeqRef.current) {
            settingsRef.current = saved;
            setSettings(saved);
          }
        } catch (err) {
          if (mountedRef.current && seq === saveSeqRef.current) {
            settingsRef.current = committedSettingsRef.current;
            setSettings(committedSettingsRef.current);
          }
          const msg = err instanceof Error ? err.message : String(err);
          toast.error(`Failed to update DPI: ${msg}`);
        }
      };

      const resultPromise = saveQueueRef.current.then(run, run);
      saveQueueRef.current = resultPromise.then(
        () => undefined,
        () => undefined
      );
      return resultPromise;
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
        setHardwareError(null);
      }
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      if (mountedRef.current) {
        setHardwareError(msg);
      }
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
    hardwareError,
    isLoading,
    saveError,
    clearSaveError,
    isDetectingHardware,
    handleSaveSettings,
    handleDpiChange,
    handleRedetectHardware,
  };
}
