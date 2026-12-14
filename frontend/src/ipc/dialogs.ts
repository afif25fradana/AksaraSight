import { open, save } from '@tauri-apps/plugin-dialog';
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

export async function saveMarkdownDialog(docName: string): Promise<string | null> {
  const baseName = docName.replace(/\.[^/.]+$/, '') || 'ocr_result';
  return save({
    title: 'Export Markdown',
    defaultPath: `${baseName}.md`,
    filters: [
      {
        name: 'Markdown Document',
        extensions: ['md'],
      },
    ],
  });
}
