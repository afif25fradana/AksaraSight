import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
import type {
  DocumentItem,
  DownloadProgressEvent,
  ExtractionFinishedEvent,
  PageExtractedEvent,
  ServerStatusInfo,
} from '../types';
import { isSupportedFilePath } from './commands';

export function onServerStatus(
  handler: (payload: ServerStatusInfo) => void
): Promise<UnlistenFn> {
  return listen<ServerStatusInfo>('server-status', (event) => {
    handler(event.payload);
  });
}

export function onDownloadProgress(
  handler: (payload: DownloadProgressEvent) => void
): Promise<UnlistenFn> {
  return listen<DownloadProgressEvent>('download-progress', (event) => {
    handler(event.payload);
  });
}

export function onQueueUpdated(
  handler: (payload: DocumentItem[]) => void
): Promise<UnlistenFn> {
  return listen<DocumentItem[]>('queue-updated', (event) => {
    handler(event.payload);
  });
}

export function onPageExtracted(
  handler: (payload: PageExtractedEvent) => void
): Promise<UnlistenFn> {
  return listen<PageExtractedEvent>('page-extracted', (event) => {
    handler(event.payload);
  });
}

export function onExtractionFinished(
  handler: (payload: ExtractionFinishedEvent) => void
): Promise<UnlistenFn> {
  return listen<ExtractionFinishedEvent>('extraction-finished', (event) => {
    handler(event.payload);
  });
}

export function onDocumentsRejected(
  handler: (payload: string[]) => void
): Promise<UnlistenFn> {
  return listen<string[]>('documents-rejected', (event) => {
    handler(event.payload);
  });
}

export interface DragDropCallbacks {
  onDragHoverChange: (hovering: boolean) => void;
  onFilesDropped: (paths: string[]) => void;
  onUnsupportedFilesDropped?: (paths: string[]) => void;
}

export function safeUnlisten(fn: UnlistenFn | null | undefined, label: string): void {
  if (!fn) return;
  Promise.resolve()
    .then(() => fn())
    .catch((err) => {
      console.warn(`Failed to unsubscribe from ${label}:`, err);
    });
}

export async function subscribeDragDrop(callbacks: DragDropCallbacks): Promise<UnlistenFn> {
  return getCurrentWebviewWindow().onDragDropEvent((event) => {
    const payload = event.payload;
    if (payload.type === 'enter' || payload.type === 'over') {
      callbacks.onDragHoverChange(true);
    } else if (payload.type === 'leave') {
      callbacks.onDragHoverChange(false);
    } else if (payload.type === 'drop') {
      callbacks.onDragHoverChange(false);
      const validPaths: string[] = [];
      const unsupportedPaths: string[] = [];
      for (const path of payload.paths) {
        if (isSupportedFilePath(path)) {
          validPaths.push(path);
        } else {
          unsupportedPaths.push(path);
        }
      }
      if (unsupportedPaths.length > 0) {
        callbacks.onUnsupportedFilesDropped?.(unsupportedPaths);
      }
      if (validPaths.length > 0) {
        callbacks.onFilesDropped(validPaths);
      }
    }
  });
}
