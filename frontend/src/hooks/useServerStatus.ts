import { useState, useEffect, useCallback, useRef } from 'react';
import type { ServerStatusInfo } from '../types';
import { getServerStatus, startServer, stopServer } from '../ipc/commands';
import { onServerStatus, safeUnlisten } from '../ipc/events';
import { useToastContext } from '../context/ToastContext';

export type ServerTransitionState = 'starting' | 'stopping' | null;

export function useServerStatus(runningJobDocId: string | null) {
  const [serverStatus, setServerStatus] = useState<ServerStatusInfo | null>(null);
  const [transitionState, setTransitionState] = useState<ServerTransitionState>(null);
  const mountedRef = useRef(true);
  const transitionStateRef = useRef<ServerTransitionState>(null);
  const opSeqRef = useRef(0);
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
      const activeTransition = transitionStateRef.current;
      if (
        (activeTransition === 'starting' &&
          (info.status === 'READY' || info.status === 'ERROR')) ||
        (activeTransition === 'stopping' &&
          (info.status === 'OFFLINE' || info.status === 'ERROR'))
      ) {
        transitionStateRef.current = null;
        setTransitionState(null);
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
    if (transitionStateRef.current !== null) {
      return;
    }
    const isStoppable = serverStatus?.status === 'READY' || serverStatus?.status === 'STARTING';
    if (isStoppable && runningJobDocId) {
      toast.warning('Cannot stop engine while an extraction is running');
      return;
    }

    const seq = ++opSeqRef.current;
    const nextTransition: ServerTransitionState = isStoppable ? 'stopping' : 'starting';
    transitionStateRef.current = nextTransition;
    setTransitionState(nextTransition);
    const liveSeqBefore = liveStatusSeqRef.current;
    try {
      const next = isStoppable ? await stopServer() : await startServer();
      if (!mountedRef.current) return;
      const hasNewerLiveEvent = liveStatusSeqRef.current !== liveSeqBefore;
      if (!hasNewerLiveEvent) {
        setServerStatus(next);
      }
    } catch (err) {
      if (mountedRef.current) {
        toast.error(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (opSeqRef.current === seq) {
        transitionStateRef.current = null;
        if (mountedRef.current) {
          setTransitionState(null);
        }
      }
    }
  }, [serverStatus?.status, runningJobDocId, toast]);

  return {
    serverStatus,
    transitionState,
    isTransitioning: transitionState !== null,
    isEngineOnline: serverStatus?.status === 'READY',
    handleToggleServer,
  };
}
