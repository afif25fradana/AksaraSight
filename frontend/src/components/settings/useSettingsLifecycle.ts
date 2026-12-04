import { useState, useEffect, useMemo, useCallback, useRef } from 'react';
import { BackendSettings, DoctorReport, ModelStatusInfo, RuntimeStatusInfo } from '../../types';
import { useServerEvents } from '../../context/ServerEventsContext';
import { DEFAULT_SETTINGS } from './settingsDefaults';
import { applyLayoutModelProgress, isLayoutTerminalEvent } from '../../hooks/helpers/modelStatusHelpers';

export interface UseSettingsLifecycleProps {
  propRuntimeStatus?: RuntimeStatusInfo | null;
  modelStatus?: ModelStatusInfo | null;
  setFormData: React.Dispatch<React.SetStateAction<BackendSettings>>;
  setSavedSettings: React.Dispatch<React.SetStateAction<BackendSettings | null>>;
  isMountedRef: React.MutableRefObject<boolean>;
}

export function useSettingsLifecycle({
  propRuntimeStatus,
  modelStatus,
  setFormData,
  setSavedSettings,
  isMountedRef,
}: UseSettingsLifecycleProps) {
  const { subscribe } = useServerEvents();
  const [internalModelStatus, setInternalModelStatus] = useState<ModelStatusInfo | null>(null);
  const [internalRuntimeStatus, setInternalRuntimeStatus] = useState<RuntimeStatusInfo | null>(null);
  const [doctorReport, setDoctorReport] = useState<DoctorReport | null>(null);
  const modelStatusRef = useRef(modelStatus);
  modelStatusRef.current = modelStatus;

  const effectiveModelStatus = useMemo(() => {
    if (!modelStatus && !internalModelStatus) return null;
    if (!modelStatus) return internalModelStatus;
    if (!internalModelStatus) return modelStatus;
    const mergedLayoutModel =
      modelStatus.layout_model || internalModelStatus.layout_model
        ? {
            ...internalModelStatus.layout_model,
            ...modelStatus.layout_model,
            repo: modelStatus.layout_model?.repo ?? internalModelStatus.layout_model?.repo ?? '',
            revision: modelStatus.layout_model?.revision ?? internalModelStatus.layout_model?.revision ?? '',
            downloaded: Boolean(
              modelStatus.layout_model?.downloaded || internalModelStatus.layout_model?.downloaded
            ),
            path: modelStatus.layout_model?.path ?? internalModelStatus.layout_model?.path ?? null,
            total_bytes:
              modelStatus.layout_model?.total_bytes ??
              internalModelStatus.layout_model?.total_bytes ??
              0,
            is_downloading:
              modelStatus.layout_model?.is_downloading ??
              internalModelStatus.layout_model?.is_downloading ??
              false,
            bytes_downloaded:
              modelStatus.layout_model?.bytes_downloaded ??
              internalModelStatus.layout_model?.bytes_downloaded ??
              0,
            percent:
              modelStatus.layout_model?.percent ??
              internalModelStatus.layout_model?.percent ??
              0,
            active_file:
              modelStatus.layout_model?.active_file ??
              internalModelStatus.layout_model?.active_file ??
              null,
            error:
              modelStatus.layout_model?.error ??
              internalModelStatus.layout_model?.error ??
              null,
          }
        : undefined;
    return {
      ...internalModelStatus,
      ...modelStatus,
      downloaded: modelStatus.downloaded || internalModelStatus.downloaded,
      is_downloading: modelStatus.is_downloading ?? internalModelStatus.is_downloading,
      percent: modelStatus.percent || internalModelStatus.percent,
      bytes_downloaded: modelStatus.bytes_downloaded || internalModelStatus.bytes_downloaded,
      active_file: modelStatus.active_file || internalModelStatus.active_file,
      ...(mergedLayoutModel !== undefined ? { layout_model: mergedLayoutModel } : {}),
    };
  }, [modelStatus, internalModelStatus]);

  const effectiveRuntimeStatus = useMemo(() => {
    if (!propRuntimeStatus && !internalRuntimeStatus) return null;
    if (!propRuntimeStatus) return internalRuntimeStatus;
    if (!internalRuntimeStatus) return propRuntimeStatus;
    return {
      ...propRuntimeStatus,
      ...internalRuntimeStatus,
    };
  }, [propRuntimeStatus, internalRuntimeStatus]);

  const fetchRuntimeStatus = useCallback(async () => {
    try {
      const r = await fetch('/api/runtime/status');
      if (!r.ok) throw new Error(`HTTP ${r.status}`);
      const d = await r.json();
      if (isMountedRef.current && d) {
        setInternalRuntimeStatus(d);
      }
      return d;
    } catch (err) {
      console.warn('Could not fetch runtime status:', err);
    }
  }, [isMountedRef]);

  const fetchModelStatus = useCallback(async () => {
    try {
      const r = await fetch('/api/model/status');
      if (!r.ok) throw new Error(`HTTP ${r.status}`);
      const d = await r.json();
      if (isMountedRef.current && d) {
        setInternalModelStatus(d);
      }
      return d;
    } catch (err) {
      console.warn('Could not fetch model status:', err);
    }
  }, [isMountedRef]);

  // Decoupled mount-only effect: fetches settings, doctor report, and initial status once.
  // Incoming SSE ticks and prop updates will NOT re-fetch settings or clobber user form edits.
  useEffect(() => {
    fetch('/api/settings')
      .then((r) => {
        if (!r.ok) throw new Error(`HTTP ${r.status}`);
        return r.json();
      })
      .then((d) => {
        if (isMountedRef.current && d) {
          setFormData((p) => ({ ...p, ...d }));
          setSavedSettings({ ...DEFAULT_SETTINGS, ...d });
        }
      })
      .catch((err) => {
        console.warn('Could not fetch settings on mount:', err);
      });

    fetch('/api/doctor')
      .then((r) => {
        if (r.status === 404) return null;
        if (!r.ok) throw new Error(`HTTP ${r.status}`);
        return r.json();
      })
      .then((d) => {
        if (isMountedRef.current && d?.checks) {
          setDoctorReport(d);
        }
      })
      .catch((err) => {
        console.warn('Could not fetch diagnostic report on mount:', err);
      });

    if (propRuntimeStatus === undefined) {
      fetchRuntimeStatus();
    }

    if (modelStatus === undefined) {
      fetchModelStatus();
    }
  }, []);

  useEffect(() => {
    const unsubRuntime = subscribe('runtime_download_progress', (data: any) => {
      setInternalRuntimeStatus((prev) => ({
        ...prev,
        ...data,
        installed: data.installed ?? prev?.installed ?? false,
        is_downloading: data.is_downloading ?? true,
      }));
    });
    const unsubModel = subscribe('model_download_progress', (data: any) => {
      setInternalModelStatus((prev) => ({
        ...prev,
        ...data,
        downloaded: (data.status === 'completed' || data.downloaded) ? true : prev?.downloaded ?? false,
        is_downloading: data.is_downloading ?? (data.status !== 'completed'),
      }));
    });
    const unsubLayoutModel = subscribe('layout_model_download_progress', (data: any) => {
      setInternalModelStatus((prev) => applyLayoutModelProgress(prev, data));
      if (modelStatusRef.current === undefined && isLayoutTerminalEvent(data)) {
        fetchModelStatus();
      }
    });
    return () => {
      unsubRuntime();
      unsubModel();
      unsubLayoutModel();
    };
  }, [subscribe, fetchModelStatus]);

  return {
    effectiveModelStatus,
    effectiveRuntimeStatus,
    doctorReport,
    setDoctorReport,
    setInternalModelStatus,
    setInternalRuntimeStatus,
    fetchRuntimeStatus,
    fetchModelStatus,
  };
}
