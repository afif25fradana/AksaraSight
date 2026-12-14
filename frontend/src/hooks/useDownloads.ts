import { useState, useEffect, useCallback, useRef } from 'react';
import type {
  BackendKind,
  DownloadProgressEvent,
  DownloadSnapshot,
  DownloadTarget,
} from '../types';
import {
  cancelDownload,
  downloadLayoutModel,
  downloadRuntime,
  downloadVlmModel,
  getDownloadStatus,
} from '../ipc/commands';
import { onDownloadProgress } from '../ipc/events';
import { useToastContext } from '../context/ToastContext';

export function useDownloads() {
  const [snapshot, setSnapshot] = useState<DownloadSnapshot | null>(null);
  const [progressByTarget, setProgressByTarget] = useState<
    Partial<Record<DownloadTarget, DownloadProgressEvent>>
  >({});
  const [errorByTarget, setErrorByTarget] = useState<Partial<Record<DownloadTarget, string>>>({});
  const [startingByTarget, setStartingByTarget] = useState<
    Partial<Record<DownloadTarget, boolean>>
  >({});
  const { toast } = useToastContext();
  const mountedRef = useRef(true);
  const startingRef = useRef<Partial<Record<DownloadTarget, boolean>>>({});

  const clearTargetError = useCallback((target: DownloadTarget) => {
    setErrorByTarget((prev) => {
      if (!(target in prev)) return prev;
      const next = { ...prev };
      delete next[target];
      return next;
    });
  }, []);

  const setTargetError = useCallback((target: DownloadTarget, message: string) => {
    setErrorByTarget((prev) => ({ ...prev, [target]: message }));
  }, []);

  const setTargetStarting = useCallback((target: DownloadTarget, active: boolean) => {
    startingRef.current[target] = active;
    setStartingByTarget((prev) => {
      if (active) {
        return { ...prev, [target]: true };
      }
      if (!(target in prev)) return prev;
      const next = { ...prev };
      delete next[target];
      return next;
    });
  }, []);

  const refreshStatus = useCallback(async () => {
    try {
      const snap = await getDownloadStatus();
      if (!mountedRef.current) return;
      setSnapshot(snap);
      if (snap.active_downloads) {
        setProgressByTarget(
          snap.active_downloads as Partial<Record<DownloadTarget, DownloadProgressEvent>>
        );
      }
    } catch (err) {
      console.warn('Failed to fetch download status:', err);
    }
  }, []);

  useEffect(() => {
    mountedRef.current = true;
    let disposed = false;
    refreshStatus();
    let unlisten: (() => void) | null = null;
    onDownloadProgress((ev) => {
      if (disposed) return;
      setTargetStarting(ev.target, false);
      if (ev.done) {
        setProgressByTarget((prev) => {
          const next = { ...prev };
          delete next[ev.target];
          return next;
        });
        if (ev.error) {
          if (ev.stage === 'Cancelled') {
            clearTargetError(ev.target);
            toast.info('Download cancelled');
          } else {
            setTargetError(ev.target, ev.error);
            toast.error(ev.error);
          }
        } else {
          clearTargetError(ev.target);
          toast.success(`${ev.target.replace('_', ' ')} download complete`);
        }
        refreshStatus();
      } else {
        clearTargetError(ev.target);
        setProgressByTarget((prev) => ({ ...prev, [ev.target]: ev }));
      }
    })
      .then((fn) => {
        if (disposed) {
          fn();
        } else {
          unlisten = fn;
        }
      })
      .catch((err) => console.warn('Failed to subscribe to download-progress:', err));

    return () => {
      disposed = true;
      mountedRef.current = false;
      unlisten?.();
    };
  }, [refreshStatus, toast, clearTargetError, setTargetError, setTargetStarting]);

  const startRuntimeDownload = useCallback(
    async (backend: BackendKind, force?: boolean) => {
      if (startingRef.current.runtime) return;
      setTargetStarting('runtime', true);
      clearTargetError('runtime');
      try {
        await downloadRuntime(backend, force);
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        if (mountedRef.current) {
          setTargetStarting('runtime', false);
          setTargetError('runtime', msg);
        } else {
          startingRef.current.runtime = false;
        }
        toast.error(msg);
      }
    },
    [toast, clearTargetError, setTargetError, setTargetStarting]
  );

  const startVlmDownload = useCallback(async () => {
    if (startingRef.current.vlm_model) return;
    setTargetStarting('vlm_model', true);
    clearTargetError('vlm_model');
    try {
      await downloadVlmModel();
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      if (mountedRef.current) {
        setTargetStarting('vlm_model', false);
        setTargetError('vlm_model', msg);
      } else {
        startingRef.current.vlm_model = false;
      }
      toast.error(msg);
    }
  }, [toast, clearTargetError, setTargetError, setTargetStarting]);

  const startLayoutDownload = useCallback(async () => {
    if (startingRef.current.layout_model) return;
    setTargetStarting('layout_model', true);
    clearTargetError('layout_model');
    try {
      await downloadLayoutModel();
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      if (mountedRef.current) {
        setTargetStarting('layout_model', false);
        setTargetError('layout_model', msg);
      } else {
        startingRef.current.layout_model = false;
      }
      toast.error(msg);
    }
  }, [toast, clearTargetError, setTargetError, setTargetStarting]);

  const handleCancelDownload = useCallback(
    async (target: DownloadTarget) => {
      setTargetStarting(target, false);
      clearTargetError(target);
      try {
        await cancelDownload(target);
      } catch (err) {
        toast.error(err instanceof Error ? err.message : String(err));
      }
    },
    [toast, clearTargetError, setTargetStarting]
  );

  return {
    snapshot,
    progressByTarget,
    errorByTarget,
    startingByTarget,
    refreshStatus,
    startRuntimeDownload,
    startVlmDownload,
    startLayoutDownload,
    handleCancelDownload,
  };
}
