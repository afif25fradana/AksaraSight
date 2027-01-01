export type BackendKind = 'cuda' | 'vulkan' | 'cpu';

export type PromptMode = 'text' | 'table' | 'formula';

export type DpiOption = 100 | 150 | 200;

export interface AppSettings {
  backend: BackendKind;
  dpi: number;
  prompt_mode: PromptMode;
  two_stage_layout: boolean;
  port: number;
  max_tokens: number;
  max_image_dimension: number;
  timeout_secs: number;
  max_retries: number;
}

export interface HardwareHint {
  gpu_name: string | null;
  vram_mb: number | null;
  driver_version: string | null;
  cuda_supported: boolean;
  recommended_backend: BackendKind;
}

export type DownloadTarget = 'runtime' | 'vlm_model' | 'layout_model';

export interface DownloadProgressEvent {
  target: DownloadTarget;
  stage: string;
  current_file: string;
  bytes_downloaded: number;
  total_bytes: number;
  percent: number;
  done: boolean;
  error: string | null;
}

export interface DownloadSnapshot {
  runtime_installed: Record<string, boolean>;
  active_backend: BackendKind;
  vlm_installed: boolean;
  vlm_corrupt: string | null;
  layout_installed: boolean;
  layout_corrupt: string | null;
  active_downloads: Record<string, DownloadProgressEvent>;
}

export type ServerStatus = 'OFFLINE' | 'STARTING' | 'READY' | 'ERROR';

export interface ServerStatusInfo {
  status: ServerStatus;
  message: string;
  endpoint: string;
  pid: number | null;
  recent_logs: string[];
}

export type QueueDocStatus =
  | 'Not extracted'
  | 'Waiting'
  | 'Processing'
  | 'Done'
  | 'Truncated'
  | 'Failed';

export interface PageExtraction {
  pageNumber: number;
  text: string;
  isTruncated: boolean;
  error?: string | null;
  status: 'SUCCESS' | 'PARTIAL' | 'FAILED' | 'CANCELLED';
  latency: number;
  tokens: number;
  embeddedImageCount?: number;
}

export interface DocumentItem {
  id: string;
  name: string;
  path: string;
  pages: number;
  processedPages: number;
  currentPage: number;
  size: string;
  status: QueueDocStatus;
  statusNote?: string | null;
  extractedText: string;
  pagesData: Record<number, PageExtraction>;
  promptMode: PromptMode;
  queuePosition?: number | null;
  previewImageUrl?: string;
}

export interface PageExtractedEvent {
  doc_id: string;
  page_num: number;
  total_pages: number;
  page: PageExtraction;
}

export interface ExtractionFinishedEvent {
  doc_id: string;
  status: QueueDocStatus;
  error: string | null;
}

export type ExportFormat = 'md' | 'docx';

export type ToastType = 'info' | 'success' | 'warning' | 'error';

export interface ToastItem {
  id: string;
  type: ToastType;
  message: string;
}

export function isNonTruncationPartial(doc: DocumentItem): boolean {
  if (doc.status !== 'Truncated') return false;
  const pages = Object.values(doc.pagesData || {});
  if (pages.some((p) => Boolean(p.isTruncated))) return false;
  const hasNonTruncPageIssue = pages.some(
    (p) => !p.isTruncated && (Boolean(p.error) || p.status === 'PARTIAL' || p.status === 'FAILED')
  );
  if (hasNonTruncPageIssue) return true;
  if (doc.statusNote && /truncat|token limit|ceiling reached/i.test(doc.statusNote)) {
    return false;
  }
  return Boolean(doc.statusNote);
}
