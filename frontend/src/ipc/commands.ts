import { invoke } from '@tauri-apps/api/core';
import type {
  AppSettings,
  BackendKind,
  DocumentItem,
  DownloadSnapshot,
  DownloadTarget,
  ExportFormat,
  HardwareHint,
  PromptMode,
  ServerStatusInfo,
} from '../types';

export const SUPPORTED_EXTENSIONS = [
  'png',
  'jpg',
  'jpeg',
  'tiff',
  'tif',
  'bmp',
  'webp',
  'pdf',
] as const;

export function isSupportedFilePath(filePath: string): boolean {
  const dot = filePath.lastIndexOf('.');
  if (dot < 0) return false;
  const ext = filePath.slice(dot + 1).toLowerCase();
  return (SUPPORTED_EXTENSIONS as readonly string[]).includes(ext);
}

export function getPreviewUrl(docId: string, pageNum: number, dpi = 100): string {
  return `http://aksara.localhost/preview/${encodeURIComponent(docId)}/${pageNum}?dpi=${dpi}`;
}

export function getSettings(): Promise<AppSettings> {
  return invoke<AppSettings>('get_settings');
}

export function saveSettings(settings: AppSettings): Promise<AppSettings> {
  return invoke<AppSettings>('save_settings', { settings });
}

export function detectHardwareDefault(force?: boolean): Promise<HardwareHint> {
  return force !== undefined
    ? invoke<HardwareHint>('detect_hardware_default', { force })
    : invoke<HardwareHint>('detect_hardware_default');
}

export function openLogsFolder(): Promise<void> {
  return invoke<void>('open_logs_folder');
}

export function openDataFolder(): Promise<void> {
  return invoke<void>('open_data_folder');
}

export function getDownloadStatus(): Promise<DownloadSnapshot> {
  return invoke<DownloadSnapshot>('get_download_status');
}

export function downloadRuntime(backend: BackendKind, force?: boolean): Promise<void> {
  return invoke<void>(
    'download_runtime',
    force !== undefined ? { backend, force } : { backend }
  );
}

export function downloadVlmModel(): Promise<void> {
  return invoke<void>('download_vlm_model');
}

export function downloadLayoutModel(): Promise<void> {
  return invoke<void>('download_layout_model');
}

export function cancelDownload(target: DownloadTarget): Promise<boolean> {
  return invoke<boolean>('cancel_download', { target });
}

export function getServerStatus(): Promise<ServerStatusInfo> {
  return invoke<ServerStatusInfo>('get_server_status');
}

export function startServer(): Promise<ServerStatusInfo> {
  return invoke<ServerStatusInfo>('start_server');
}

export function stopServer(): Promise<ServerStatusInfo> {
  return invoke<ServerStatusInfo>('stop_server');
}

export function registerDocuments(paths: string[]): Promise<DocumentItem[]> {
  return invoke<DocumentItem[]>('register_documents', { paths });
}

export function listDocuments(): Promise<DocumentItem[]> {
  return invoke<DocumentItem[]>('list_documents');
}

export function removeDocument(docId: string): Promise<boolean> {
  return invoke<boolean>('remove_document', { docId });
}

export function clearFinishedDocuments(): Promise<number> {
  return invoke<number>('clear_finished_documents');
}

export function enqueueExtraction(
  docId: string,
  promptMode: PromptMode,
  dpi: number
): Promise<void> {
  return invoke<void>('enqueue_extraction', { docId, promptMode, dpi });
}

export function cancelExtraction(docId: string): Promise<boolean> {
  return invoke<boolean>('cancel_extraction', { docId });
}

export interface ExportDocumentOptions {
  pageNumber?: number;
  includePageBreaks?: boolean;
}

export function exportDocument(
  docId: string,
  format: ExportFormat,
  destPath: string,
  options?: ExportDocumentOptions
): Promise<string> {
  const payload: {
    docId: string;
    format: ExportFormat;
    destPath: string;
    pageNumber?: number;
    includePageBreaks?: boolean;
  } = { docId, format, destPath };
  if (options?.pageNumber !== undefined) {
    payload.pageNumber = options.pageNumber;
  }
  if (options?.includePageBreaks !== undefined) {
    payload.includePageBreaks = options.includePageBreaks;
  }
  return invoke<string>('export_document', payload);
}
