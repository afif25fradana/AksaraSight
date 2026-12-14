import { useState, useEffect, useCallback } from 'react';
import type { ServerStatusInfo } from '../types';
import { getServerStatus, startServer, stopServer } from '../ipc/commands';
import { onServerStatus } from '../ipc/events';
import { useToastContext } from '../context/ToastContext';

export function useServerStatus(runningJobDocId: string | null) {
  const [serverStatus, setServerStatus] = useState<ServerStatusInfo | null>(null);
  const [isTransitioning, setIsTransitioning] = useState(false);
  const { toast } = useToastContext();

  useEffect(() => {
    let disposed = false;
    getServerStatus()
      .then((info) => {
        if (!disposed) setServerStatus(info);
      })
      .catch((err) => console.warn('Failed to fetch server status:', err));

    let unlisten: (() => void) | null = null;
    onServerStatus((info) => {
      if (disposed) return;
      setServerStatus(info);
      if (info.status === 'READY' || info.status === 'OFFLINE' || info.status === 'ERROR') {
        setIsTransitioning(false);
      }
    })
      .then((fn) => {
        if (disposed) {
          fn();
        } else {
          unlisten = fn;
        }
      })
      .catch((err) => console.warn('Failed to subscribe to server-status:', err));

    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  const handleToggleServer = useCallback(async () => {
    if (isTransitioning || serverStatus?.status === 'STARTING') {
      return;
    }
    const isRunning = serverStatus?.status === 'READY';
    if (isRunning && runningJobDocId) {
      toast.warning('Cannot stop engine while an extraction is running');
      return;
    }

    setIsTransitioning(true);
    try {
      const next = isRunning ? await stopServer() : await startServer();
      setServerStatus(next);
      if (next.status !== 'STARTING') {
        setIsTransitioning(false);
      }
    } catch (err) {
      setIsTransitioning(false);
      toast.error(err instanceof Error ? err.message : String(err));
    }
  }, [isTransitioning, serverStatus?.status, runningJobDocId, toast]);

  return {
    serverStatus,
    isTransitioning,
    isEngineOnline: serverStatus?.status === 'READY',
    handleToggleServer,
  };
}
