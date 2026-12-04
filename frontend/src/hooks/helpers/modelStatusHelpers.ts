import { LayoutModelStatusInfo, ModelStatusInfo } from '../../types';

export const TOTAL_LAYOUT_MODEL_BYTES = 130502049;
export const DEFAULT_LAYOUT_MODEL_REPO = 'PaddlePaddle/PP-DocLayoutV3_onnx';
export const DEFAULT_LAYOUT_MODEL_REVISION = '46bbdf188bb0a772c08aed74882ce7e51a8f1ea6';

export function isLayoutTerminalEvent(data: any): boolean {
  return (
    data?.status === 'completed' ||
    data?.status === 'error' ||
    data?.status === 'cancelled' ||
    (data?.is_downloading === false && ((data?.percent ?? 0) >= 100 || Boolean(data?.error)))
  );
}

export function applyLayoutModelProgress(
  prev: ModelStatusInfo | null,
  data: any
): ModelStatusInfo {
  const isCompleted =
    data?.status === 'completed' ||
    (!data?.is_downloading && (data?.percent ?? 0) >= 100 && !data?.error);
  const isTerminal = isLayoutTerminalEvent(data);

  const base: ModelStatusInfo = prev ?? {
    repo: 'PaddlePaddle/PaddleOCR-VL-1.6-GGUF',
    revision: 'main',
    downloaded: false,
    model_path: null,
    mmproj_path: null,
    total_bytes: 0,
    is_downloading: false,
    bytes_downloaded: 0,
    percent: 0,
    active_file: null,
    error: null,
  };

  const prevLayout = base.layout_model;
  const nextLayout: LayoutModelStatusInfo = {
    repo: data?.repo ?? prevLayout?.repo ?? DEFAULT_LAYOUT_MODEL_REPO,
    revision: data?.revision ?? prevLayout?.revision ?? DEFAULT_LAYOUT_MODEL_REVISION,
    downloaded:
      isCompleted || data?.downloaded === true
        ? true
        : data?.downloaded === false
          ? false
          : (prevLayout?.downloaded ?? false),
    path: data?.path !== undefined ? data.path : (prevLayout?.path ?? null),
    total_bytes: data?.total_bytes ?? prevLayout?.total_bytes ?? TOTAL_LAYOUT_MODEL_BYTES,
    is_downloading: data?.is_downloading ?? !isTerminal,
    bytes_downloaded: data?.bytes_downloaded ?? prevLayout?.bytes_downloaded ?? 0,
    percent: data?.percent ?? prevLayout?.percent ?? 0,
    active_file: data?.active_file !== undefined ? data.active_file : (prevLayout?.active_file ?? null),
    error: data?.error !== undefined ? data.error : null,
  };

  return {
    ...base,
    layout_model: nextLayout,
  };
}
