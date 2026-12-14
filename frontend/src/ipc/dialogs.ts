import { open, save } from '@tauri-apps/plugin-dialog';
import type { ExportFormat } from '../types';
import { SUPPORTED_EXTENSIONS } from './commands';

export async function pickDocumentsDialog(): Promise<string[]> {
  const selected = await open({
    title: 'Select Documents for OCR',
    multiple: true,
    filters: [
      {
        name: 'Documents & Images',
        extensions: [...SUPPORTED_EXTENSIONS],
      },
    ],
  });

  if (!selected) return [];
  return Array.isArray(selected) ? selected : [selected];
}

export async function saveExportDialog(
  docName: string,
  format: ExportFormat
): Promise<string | null> {
  const baseName = docName.replace(/\.[^/.]+$/, '') || 'ocr_result';
  const isDocx = format === 'docx';

  return save({
    title: isDocx ? 'Export Word Document' : 'Export Markdown',
    defaultPath: `${baseName}.${format}`,
    filters: [
      {
        name: isDocx ? 'Word Document' : 'Markdown Document',
        extensions: [format],
      },
    ],
  });
}

export async function saveMarkdownDialog(docName: string): Promise<string | null> {
  return saveExportDialog(docName, 'md');
}
