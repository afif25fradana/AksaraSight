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
import { onDownloadProgress, safeUnlisten } from '../ipc/events';
import { ProgressBarStatus, setTaskbarProgress, type ProgressBarState } from '../ipc/window';
import { useToastContext } from '../context/ToastContext';
import { isNetworkDownloadStage } from '../utils/formatBytes';

const SPEED_EMA_ALPHA = 0.35;
const MIN_SPEED_SAMPLE_MS = 100;
const STALL_DECAY_MS = 3000;

interface SpeedTrackerEntry {
  currentFile: string;
  lastBytes: number;
  lastSampleTime: number;
  emaBps: number | null;
  stallTimer: ReturnType<typeof setTimeout> | null;
}

export interface BatchDownloadState {
  active: boolean;
  total: number;
  completed: number;
  queue: DownloadTarget[];
}

const EMPTY_BATCH_STATE: BatchDownloadState = {
  active: false,
  total: 0,
  completed: 0,
  queue: [],
};

export function computeTaskbarProgressState(
  progressByTarget: Partial<Record<DownloadTarget, DownloadProgressEvent>>,
  batch: Pick<BatchDownloadState, 'active' | 'total' | 'completed'>
): ProgressBarState {
  const activeEvents = Object.values(progressByTarget).filter(
    (ev): ev is DownloadProgressEvent => Boolean(ev && !ev.done)
  );
  if (activeEvents.length === 0) {
    return { status: ProgressBarStatus.None };
  }
  if (
    activeEvents.some(
      (ev) => /^Verifying\b/i.test(ev.stage) || (ev.total_bytes === 0 && ev.percent === 0)
    )
  ) {
    return { status: ProgressBarStatus.Indeterminate };
  }

  let rawPercent: number;
  if (batch.active && batch.total > 0) {
    const currentPercent =
      activeEvents.reduce((sum, ev) => sum + Math.min(100, Math.max(0, ev.percent)), 0) /
      activeEvents.length;
    rawPercent = (batch.completed * 100 + currentPercent) / batch.total;
  } else if (activeEvents.every((ev) => ev.total_bytes > 0)) {
    const downloaded = activeEvents.reduce((sum, ev) => sum + ev.bytes_downloaded, 0);
    const total = activeEvents.reduce((sum, ev) => sum + ev.total_bytes, 0);
    rawPercent = (downloaded / total) * 100;
  } else {
    rawPercent =
      activeEvents.reduce((sum, ev) => sum + ev.percent, 0) / activeEvents.length;
  }

  return {
    status: ProgressBarStatus.Normal,
    progress: Math.round(Math.min(100, Math.max(0, rawPercent))),
  };
}

interface BatchControlRef {
  active: boolean;
  total: number;
  completed: number;
  queue: DownloadTarget[];
  currentTarget: DownloadTarget | null;
  backend: BackendKind;
  generation: number;
}

export function useDownloads() {
  const [snapshot, setSnapshot] = useState<DownloadSnapshot | null>(null);
  const [isInitialLoading, setIsInitialLoading] = useState(true);
  const [progressByTarget, setProgressByTarget] = useState<
    Partial<Record<DownloadTarget, DownloadProgressEvent>>
  >({});
  const [errorByTarget, setErrorByTarget] = useState<Partial<Record<DownloadTarget, string>>>({});
  const [startingByTarget, setStartingByTarget] = useState<
    Partial<Record<DownloadTarget, boolean>>
  >({});
  const [speedByTarget, setSpeedByTarget] = useState<Partial<Record<DownloadTarget, number>>>({});
  const [batchState, setBatchState] = useState<BatchDownloadState>(EMPTY_BATCH_STATE);
  const { toast } = useToastContext();
  const mountedRef = useRef(true);
  const startingRef = useRef<Partial<Record<DownloadTarget, boolean>>>({});
  const progressByTargetRef = useRef<Partial<Record<DownloadTarget, DownloadProgressEvent>>>({});
  const speedTrackerRef = useRef<Map<DownloadTarget, SpeedTrackerEntry>>(new Map());
  const refreshSeqRef = useRef(0);
  const liveEventEpochRef = useRef(0);
  const batchRef = useRef<BatchControlRef>({
    active: false,
    total: 0,
    completed: 0,
    queue: [],
    currentTarget: null,
    backend: 'cpu',
    generation: 0,
  });
  const lastTaskbarKeyRef = useRef<string>(`${ProgressBarStatus.None}:`);

  progressByTargetRef.current = progressByTarget;

  const clearTargetError = useCallback((target: DownloadTarget) => {
    setErrorByTarget((prev) => {
      if (!(target in prev)) return prev;
      const next = { ...prev };
      delete next[target];
      return next;
    });
  }, []);

  const clearTargetSpeed = useCallback((target: DownloadTarget) => {
    const entry = speedTrackerRef.current.get(target);
    if (entry?.stallTimer != null) {
      clearTimeout(entry.stallTimer);
    }
    speedTrackerRef.current.delete(target);
    setSpeedByTarget((prev) => {
      if (!(target in prev)) return prev;
      const next = { ...prev };
      delete next[target];
      return next;
    });
  }, []);

  const armStallTimer = useCallback((target: DownloadTarget): ReturnType<typeof setTimeout> => {
    return setTimeout(() => {
      if (!mountedRef.current) return;
      const entry = speedTrackerRef.current.get(target);
      if (!entry) return;
      entry.emaBps = 0;
      entry.stallTimer = null;
      setSpeedByTarget((prev) => (prev[target] === 0 ? prev : { ...prev, [target]: 0 }));
    }, STALL_DECAY_MS);
  }, []);

  const updateTargetSpeed = useCallback(
    (ev: DownloadProgressEvent) => {
      if (ev.done || !isNetworkDownloadStage(ev.stage)) {
        clearTargetSpeed(ev.target);
        return;
      }

      const now = Date.now();
      const prev = speedTrackerRef.current.get(ev.target);
      if (!prev || prev.currentFile !== ev.current_file || ev.bytes_downloaded < prev.lastBytes) {
        if (prev?.stallTimer != null) {
          clearTimeout(prev.stallTimer);
        }
        speedTrackerRef.current.set(ev.target, {
          currentFile: ev.current_file,
          lastBytes: ev.bytes_downloaded,
          lastSampleTime: now,
          emaBps: null,
          stallTimer: armStallTimer(ev.target),
        });
        setSpeedByTarget((prevSpeeds) => {
          if (!(ev.target in prevSpeeds)) return prevSpeeds;
          const next = { ...prevSpeeds };
          delete next[ev.target];
          return next;
        });
        return;
      }

      const deltaBytes = ev.bytes_downloaded - prev.lastBytes;
      const dtMs = now - prev.lastSampleTime;
      if (deltaBytes > 0 && dtMs >= MIN_SPEED_SAMPLE_MS) {
        const instantBps = (deltaBytes * 1000) / dtMs;
        const nextEma =
          prev.emaBps === null || prev.emaBps === 0
            ? instantBps
            : SPEED_EMA_ALPHA * instantBps + (1 - SPEED_EMA_ALPHA) * prev.emaBps;
        if (prev.stallTimer != null) {
          clearTimeout(prev.stallTimer);
        }
        prev.lastBytes = ev.bytes_downloaded;
        prev.lastSampleTime = now;
        prev.emaBps = nextEma;
        prev.stallTimer = armStallTimer(ev.target);
        setSpeedByTarget((prevSpeeds) => ({ ...prevSpeeds, [ev.target]: nextEma }));
      }
    },
    [clearTargetSpeed, armStallTimer]
  );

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

  const resetBatchSync = useCallback(() => {
    batchRef.current = {
      active: false,
      total: 0,
      completed: 0,
      queue: [],
      currentTarget: null,
      backend: batchRef.current.backend,
      generation: batchRef.current.generation + 1,
    };
    setBatchState(EMPTY_BATCH_STATE);
  }, []);

  const refreshStatus = useCallback(
    async (isInitial = false, notifyOnError = false) => {
      const seq = ++refreshSeqRef.current;
      const startEpoch = liveEventEpochRef.current;
      try {
        const snap = await getDownloadStatus();
        if (!mountedRef.current || seq !== refreshSeqRef.current) return;
        setSnapshot(snap);
        if (snap.active_downloads && startEpoch === liveEventEpochRef.current) {
          const nextActive = snap.active_downloads as Partial<
            Record<DownloadTarget, DownloadProgressEvent>
          >;
          for (const target of Array.from(speedTrackerRef.current.keys())) {
            if (!(target in nextActive)) {
              clearTargetSpeed(target);
            }
          }
          setProgressByTarget(nextActive);
        }
      } catch (err) {
        console.warn('Failed to fetch download status:', err);
        if (mountedRef.current) {
          if (isInitial) {
            toast.warning('Could not check installed models. You can manage downloads in Settings.');
          } else if (notifyOnError) {
            const msg = err instanceof Error ? err.message : String(err);
            toast.error(`Failed to check download status: ${msg}`);
          }
        }
      } finally {
        if (isInitial && mountedRef.current) {
          setIsInitialLoading(false);
        }
      }
    },
    [toast, clearTargetSpeed]
  );

  const startTargetDownload = useCallback(
    async (target: DownloadTarget, invokeDownload: () => Promise<void>): Promise<boolean> => {
      if (startingRef.current[target]) return false;
      setTargetStarting(target, true);
      clearTargetError(target);
      try {
        await invokeDownload();
        return true;
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        if (mountedRef.current) {
          setTargetStarting(target, false);
          setTargetError(target, msg);
        } else {
          startingRef.current[target] = false;
        }
        toast.error(msg);
        return false;
      }
    },
    [toast, clearTargetError, setTargetError, setTargetStarting]
  );

  const startRuntimeDownload = useCallback(
    (backend: BackendKind, force?: boolean): Promise<boolean> =>
      startTargetDownload('runtime', () => downloadRuntime(backend, force)),
    [startTargetDownload]
  );

  const startVlmDownload = useCallback(
    (): Promise<boolean> => startTargetDownload('vlm_model', () => downloadVlmModel()),
    [startTargetDownload]
  );

  const startLayoutDownload = useCallback(
    (): Promise<boolean> => startTargetDownload('layout_model', () => downloadLayoutModel()),
    [startTargetDownload]
  );

  const launchBatchTarget = useCallback(
    async (target: DownloadTarget, backend: BackendKind, generation: number) => {
      let started = false;
      if (target === 'runtime') {
        started = await startRuntimeDownload(backend);
      } else if (target === 'vlm_model') {
        started = await startVlmDownload();
      } else {
        started = await startLayoutDownload();
      }
      if (!started && batchRef.current.generation === generation) {
        resetBatchSync();
      }
    },
    [startRuntimeDownload, startVlmDownload, startLayoutDownload, resetBatchSync]
  );

  const startBatchDownload = useCallback(
    (targets: DownloadTarget[], backend: BackendKind) => {
      if (batchRef.current.active) return;
      const uniqueTargets = Array.from(new Set(targets));
      if (uniqueTargets.length === 0) return;

      const [first, ...rest] = uniqueTargets;
      const nextGeneration = batchRef.current.generation + 1;
      batchRef.current = {
        active: true,
        total: uniqueTargets.length,
        completed: 0,
        queue: rest,
        currentTarget: first,
        backend,
        generation: nextGeneration,
      };
      setBatchState({
        active: true,
        total: uniqueTargets.length,
        completed: 0,
        queue: rest,
      });
      void launchBatchTarget(first, backend, nextGeneration);
    },
    [launchBatchTarget]
  );

  useEffect(() => {
    mountedRef.current = true;
    let disposed = false;
    void refreshStatus(true);
    let unlisten: (() => void) | null = null;
    onDownloadProgress((ev) => {
      if (disposed) return;
      liveEventEpochRef.current += 1;
      setTargetStarting(ev.target, false);
      updateTargetSpeed(ev);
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

        const currentBatch = batchRef.current;
        if (currentBatch.active && currentBatch.currentTarget === ev.target) {
          if (ev.error || ev.stage === 'Cancelled') {
            resetBatchSync();
          } else {
            const nextCompleted = currentBatch.completed + 1;
            const [nextTarget, ...restQueue] = currentBatch.queue;
            if (nextTarget) {
              batchRef.current = {
                ...currentBatch,
                completed: nextCompleted,
                queue: restQueue,
                currentTarget: nextTarget,
              };
              setBatchState({
                active: true,
                total: currentBatch.total,
                completed: nextCompleted,
                queue: restQueue,
              });
              void launchBatchTarget(nextTarget, currentBatch.backend, currentBatch.generation);
            } else {
              resetBatchSync();
            }
          }
        }

        void refreshStatus(false);
      } else {
        clearTargetError(ev.target);
        setProgressByTarget((prev) => ({ ...prev, [ev.target]: ev }));
      }
    })
      .then((fn) => {
        if (disposed) {
          safeUnlisten(fn, 'download-progress');
        } else {
          unlisten = fn;
        }
      })
      .catch((err) => {
        console.warn('Failed to subscribe to download-progress:', err);
        if (!disposed) {
          toast.warning('Live download progress updates are unavailable. Restart the app if this persists.');
        }
      });

    return () => {
      disposed = true;
      mountedRef.current = false;
      for (const entry of speedTrackerRef.current.values()) {
        if (entry.stallTimer != null) {
          clearTimeout(entry.stallTimer);
        }
      }
      speedTrackerRef.current.clear();
      safeUnlisten(unlisten, 'download-progress');
    };
  }, [
    refreshStatus,
    toast,
    clearTargetError,
    setTargetError,
    setTargetStarting,
    updateTargetSpeed,
    resetBatchSync,
    launchBatchTarget,
  ]);

  useEffect(() => {
    const nextState = computeTaskbarProgressState(progressByTarget, batchState);
    const nextKey = `${nextState.status}:${nextState.progress ?? ''}`;
    if (lastTaskbarKeyRef.current === nextKey) return;
    lastTaskbarKeyRef.current = nextKey;
    void setTaskbarProgress(nextState);
  }, [progressByTarget, batchState]);

  useEffect(() => {
    return () => {
      if (lastTaskbarKeyRef.current !== `${ProgressBarStatus.None}:`) {
        lastTaskbarKeyRef.current = `${ProgressBarStatus.None}:`;
        void setTaskbarProgress({ status: ProgressBarStatus.None });
      }
    };
  }, []);

  const handleCancelDownload = useCallback(
    async (target: DownloadTarget) => {
      liveEventEpochRef.current += 1;
      if (batchRef.current.active && batchRef.current.currentTarget === target) {
        resetBatchSync();
      }
      setTargetStarting(target, false);
      clearTargetError(target);
      clearTargetSpeed(target);
      try {
        await cancelDownload(target);
      } catch (err) {
        toast.error(err instanceof Error ? err.message : String(err));
      }
    },
    [toast, resetBatchSync, clearTargetError, clearTargetSpeed, setTargetStarting]
  );

  const cancelBatchDownload = useCallback(async () => {
    liveEventEpochRef.current += 1;
    const targetsToCancel = new Set<DownloadTarget>();
    for (const target of Object.keys(progressByTargetRef.current) as DownloadTarget[]) {
      targetsToCancel.add(target);
    }
    for (const target of Object.keys(startingRef.current) as DownloadTarget[]) {
      if (startingRef.current[target]) {
        targetsToCancel.add(target);
      }
    }
    if (batchRef.current.currentTarget) {
      targetsToCancel.add(batchRef.current.currentTarget);
    }

    // Clear batch queue and state synchronously before IPC cancel so trailing done events cannot advance the queue.
    resetBatchSync();
    if (targetsToCancel.size > 0) {
      for (const target of targetsToCancel) {
        clearTargetSpeed(target);
      }
      setProgressByTarget((prev) => {
        const next = { ...prev };
        for (const target of targetsToCancel) {
          delete next[target];
        }
        return next;
      });
    }

    await Promise.allSettled(
      Array.from(targetsToCancel).map((target) => handleCancelDownload(target))
    );
  }, [resetBatchSync, clearTargetSpeed, handleCancelDownload]);

  return {
    snapshot,
    isInitialLoading,
    progressByTarget,
    errorByTarget,
    startingByTarget,
    speedByTarget,
    batchState,
    refreshStatus,
    startRuntimeDownload,
    startVlmDownload,
    startLayoutDownload,
    startBatchDownload,
    cancelBatchDownload,
    handleCancelDownload,
  };
}
