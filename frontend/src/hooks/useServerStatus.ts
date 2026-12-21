import { useState, useEffect, useCallback, useRef } from 'react';
import type { ServerStatusInfo } from '../types';
import { getServerStatus, startServer, stopServer } from '../ipc/commands';
import { onServerStatus, safeUnlisten } from '../ipc/events';
import { useToastContext } from '../context/ToastContext';

export function useServerStatus(runningJobDocId: string | null) {
  const [serverStatus, setServerStatus] = useState<ServerStatusInfo | null>(null);
  const [isTransitioning, setIsTransitioning] = useState(false);
  const mountedRef = useRef(true);
  const transitioningRef = useRef(false);
  const receivedLiveStatusRef = useRef(false);
  const liveStatusSeqRef = useRef(0);
  const { toast } = useToastContext();

  useEffect(() => {
    mountedRef.current = true;
    receivedLiveStatusRef.current = false;
    let disposed = false;

    getServerStatus()
      .then((info) => {
        if (!disposed && !receivedLiveStatusRef.current) {
          setServerStatus(info);
        }
      })
      .catch((err) => console.warn('Failed to fetch server status:', err));

    let unlisten: (() => void) | null = null;
    onServerStatus((info) => {
      if (disposed) return;
      receivedLiveStatusRef.current = true;
      liveStatusSeqRef.current += 1;
      setServerStatus(info);
      if (info.status === 'READY' || info.status === 'OFFLINE' || info.status === 'ERROR') {
        transitioningRef.current = false;
        setIsTransitioning(false);
      }
    })
      .then((fn) => {
        if (disposed) {
          safeUnlisten(fn, 'server-status');
        } else {
          unlisten = fn;
        }
      })
      .catch((err) => {
        console.warn('Failed to subscribe to server-status:', err);
        if (!disposed) {
          toast.warning('Live engine status updates are unavailable. Restart the app if this persists.');
        }
      });

    return () => {
      disposed = true;
      mountedRef.current = false;
      safeUnlisten(unlisten, 'server-status');
    };
  }, [toast]);

  const handleToggleServer = useCallback(async () => {
    if (transitioningRef.current || isTransitioning || serverStatus?.status === 'STARTING') {
      return;
    }
    const isRunning = serverStatus?.status === 'READY';
    if (isRunning && runningJobDocId) {
      toast.warning('Cannot stop engine while an extraction is running');
      return;
    }

    transitioningRef.current = true;
    setIsTransitioning(true);
    const liveSeqBefore = liveStatusSeqRef.current;
    try {
      const next = isRunning ? await stopServer() : await startServer();
      if (!mountedRef.current) return;
      const hasNewerLiveEvent = liveStatusSeqRef.current !== liveSeqBefore;
      if (!hasNewerLiveEvent) {
        setServerStatus(next);
        if (next.status !== 'STARTING') {
          transitioningRef.current = false;
          setIsTransitioning(false);
        }
      } else if (next.status !== 'STARTING') {
        transitioningRef.current = false;
        setIsTransitioning(false);
      }
    } catch (err) {
      transitioningRef.current = false;
      if (mountedRef.current) {
        setIsTransitioning(false);
      }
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
