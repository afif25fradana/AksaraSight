export type DocumentStatus = 'Done' | 'Processing' | 'Truncated' | 'Waiting' | 'Failed' | 'Not extracted';

export type LayoutMode = 'auto' | 'two_stage' | 'single_stage';

export interface PageExtraction {
  pageNumber: number;
  text: string;
  isTruncated?: boolean;
  error?: string | null;
  status?: string | null;
  table?: string;
  formula?: string;
  latency?: number;
  tokens?: number;
}

export interface SSECompletedEventData {
  job_id: string;
  pages: number;
  total_pages: number;
  status: 'success' | 'partial';
  truncated: boolean;
  truncated_pages?: number[];
  status_note?: string | null;
}

export type PromptMode = 'text' | 'table' | 'formula';

export interface DocumentItem {
  id: string;
  name: string;
  pages: number;
  size?: string;
  status: DocumentStatus;
  statusNote?: string;
  queuePosition?: number;
  isReExtractionQueued?: boolean;
  processedPages?: number;
  currentPage: number; // page being viewed in preview
  extractedText: string; // document-level concatenated text
  pagesData?: Record<number, PageExtraction>; // per-page extracted data
  extractedTable?: string;
  extractedFormula?: string;
  promptMode?: PromptMode;
  docType: 'legal-agreement' | 'invoice' | 'historical-paper' | 'financial' | 'custom-image';
  previewImageUrl?: string;
  runId?: string;
}

export interface BackendSettings {
  backend: string;
  local_endpoint: string;
  runtime_mode: string;
  managed_backend_override?: string | null;
  dpi: number;
  max_image_dimension: number;
  max_tokens: number;
  timeout: number;
  max_retries: number;
  auto_start_server: boolean;
  model_repo: string;
  layout_mode: LayoutMode;
  allow_remote?: boolean;
  llama_server_path?: string | null;
}

export interface EngineSettings extends Partial<BackendSettings> {
  status: 'running' | 'offline';
  backend: string;
  runtimeSource?: 'managed' | 'custom';
  customLlamaServerPath?: string;
  targetBackend?: 'auto' | 'cuda' | 'vulkan' | 'cpu';
  autoStart?: boolean;
  renderDpi?: number; // 72, 100, 150, 200
  maxImageSize?: number;
  maxTokensPerPage?: number;
  maxPagesPerDoc?: string;
  endpointUrl?: string;
  allowRemote?: boolean;
  timeout?: number;
  retries?: number;
  modelRepo?: string;
  // Backend canonical fields
  dpi?: number;
  max_image_dimension?: number;
  max_tokens?: number;
  max_retries?: number;
  auto_start_server?: boolean;
  local_endpoint?: string;
  runtime_mode?: string;
  managed_backend_override?: string | null;
  model_repo?: string;
  layout_mode?: LayoutMode;
}

export interface DoctorCheckItem {
  category: string;
  title: string;
  status: 'PASS' | 'WARN' | 'FAIL' | string;
  details?: string | string[] | null;
  remediation?: string | null;
}

export interface DoctorReport {
  status: string;
  exit_code: number;
  total_checks: number;
  failed_checks: number;
  checks: DoctorCheckItem[];
  text?: string;
}

export type OutputFormatType = 'docx' | 'md' | 'json' | 'both';

export interface ExportedFile {
  id: string;
  filename: string;
  type: 'md' | 'docx' | 'json' | 'both';
  timestamp: string;
  content: string;
  size: string;
  localPath?: string;
}

export interface ServerStatusInfo {
  status: 'offline' | 'starting' | 'ready' | 'error' | 'OFFLINE' | 'STARTING' | 'READY' | 'ERROR';
  ownership: 'none' | 'managed' | 'external' | 'NONE' | 'MANAGED' | 'EXTERNAL';
  managed_by_web: boolean;
  message: string;
  endpoint: string;
  pid: number | null;
  recent_logs: string[];
}

export interface LayoutModelStatusInfo {
  repo: string;
  revision: string;
  downloaded: boolean;
  path: string | null;
  total_bytes: number;
  is_downloading: boolean;
  bytes_downloaded: number;
  percent: number;
  active_file: string | null;
  error: string | null;
}

export interface ModelStatusInfo {
  repo: string;
  revision: string;
  downloaded: boolean;
  model_path: string | null;
  mmproj_path: string | null;
  total_bytes: number;
  is_downloading: boolean;
  bytes_downloaded: number;
  percent: number;
  active_file: string | null;
  error: string | null;
  layout_model?: LayoutModelStatusInfo;
}

export interface RuntimeStatusInfo {
  installed: boolean;
  is_downloading: boolean;
  tag: string;
  backend: string;
  executable_path: string | null;
  expected_path: string;
  message: string;
  bytes_downloaded: number;
  total_bytes: number;
  percent: number;
  part?: number;
  total_parts?: number;
  error: string | null;
}

export interface VramTelemetry {
  available: boolean;
  device_name?: string | null;
  device_index?: number | null;
  device_count?: number;
  total_mb?: number;
  used_mb?: number;
  free_mb?: number;
  usage_percent?: number;
  error?: string | null;
}

export type ToastType = 'info' | 'success' | 'warning' | 'error';

export interface ToastItem {
  id: string;
  message: string;
  type: ToastType;
  duration?: number;
}


