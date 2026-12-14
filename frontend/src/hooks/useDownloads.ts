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
  const { toast } = useToastContext();
  const mountedRef = useRef(true);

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
      if (ev.done) {
        setProgressByTarget((prev) => {
          const next = { ...prev };
          delete next[ev.target];
          return next;
        });
        if (ev.error) {
          if (ev.stage === 'Cancelled') {
            toast.info('Download cancelled');
          } else {
            toast.error(ev.error);
          }
        } else {
          toast.success(`${ev.target.replace('_', ' ')} download complete`);
        }
        refreshStatus();
      } else {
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
  }, [refreshStatus, toast]);

  const startRuntimeDownload = useCallback(
    async (backend: BackendKind) => {
      try {
        await downloadRuntime(backend);
      } catch (err) {
        toast.error(err instanceof Error ? err.message : String(err));
      }
    },
    [toast]
  );

  const startVlmDownload = useCallback(async () => {
    try {
      await downloadVlmModel();
    } catch (err) {
      toast.error(err instanceof Error ? err.message : String(err));
    }
  }, [toast]);

  const startLayoutDownload = useCallback(async () => {
    try {
      await downloadLayoutModel();
    } catch (err) {
      toast.error(err instanceof Error ? err.message : String(err));
    }
  }, [toast]);

  const handleCancelDownload = useCallback(
    async (target: DownloadTarget) => {
      try {
        await cancelDownload(target);
      } catch (err) {
        toast.error(err instanceof Error ? err.message : String(err));
      }
    },
    [toast]
  );

  return {
    snapshot,
    progressByTarget,
    refreshStatus,
    startRuntimeDownload,
    startVlmDownload,
    startLayoutDownload,
    handleCancelDownload,
  };
}
