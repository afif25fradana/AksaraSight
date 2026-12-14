import React from 'react';
import { Upload, PlusCircle } from 'lucide-react';
import type { DocumentItem } from '../../types';
import { QueueItemRow } from './QueueItemRow';

export interface FileQueuePanelProps {
  documents: DocumentItem[];
  selectedDocId: string | null;
  isDragOver?: boolean;
  onSelectDoc: (id: string) => void;
  onOpenFilesDialog: () => void;
  onClearFinished: () => void;
  onOpenSettings: () => void;
  onRetryDoc?: (id: string) => void;
  onRemoveDoc?: (id: string) => void;
  onCancelWait?: (id: string) => void;
}

export const FileQueuePanel: React.FC<FileQueuePanelProps> = ({
  documents,
  selectedDocId,
  isDragOver = false,
  onSelectDoc,
  onOpenFilesDialog,
  onClearFinished,
  onOpenSettings,
  onRetryDoc,
  onRemoveDoc,
  onCancelWait,
}) => {
  const isEmpty = documents.length === 0;
  const finishedCount = documents.filter(
    (d) => d.status === 'Done' || d.status === 'Truncated' || d.status === 'Failed'
  ).length;
  const hasFinished = finishedCount > 0;

  return (
    <div className="flex flex-col bg-[#272727] overflow-hidden h-full transition-colors">
      <div className="h-12 px-4 border-b border-white/8 flex items-center justify-between shrink-0 bg-[#272727]">
        <h2 className="text-[14px] font-semibold text-[#F3F3F3]">File Queue</h2>
        <div className="flex items-center gap-2">
          <span
            className="text-[12px] font-medium tabular-nums text-[#A6A6A6] px-2 py-0.5 rounded-sm bg-white/[0.04] border border-white/8"
            aria-label={`${documents.length} files in queue`}
            aria-live="polite"
          >
            {documents.length} {documents.length === 1 ? 'file' : 'files'}
          </span>
          {!isEmpty && (
            <button
              type="button"
              onClick={onClearFinished}
              disabled={!hasFinished}
              className={`text-[12px] font-medium transition-all duration-150 px-2 py-0.5 rounded-sm min-h-[24px] min-w-[24px] inline-flex items-center justify-center ${
                hasFinished
                  ? 'text-[#A6A6A6] hover:text-[#F3F3F3] bg-white/[0.04] hover:bg-white/[0.08] border border-white/8 cursor-pointer focus-visible:ring-2 focus-visible:ring-[#60CDFF] focus-visible:outline-none'
                  : 'text-[#929292] opacity-40 cursor-not-allowed select-none'
              }`}
              title={
                hasFinished
                  ? `Clear ${finishedCount} finished ${finishedCount === 1 ? 'item' : 'items'} from queue`
                  : 'No finished items to clear'
              }
            >
              Clear Finished
            </button>
          )}
        </div>
      </div>

      {isEmpty ? (
        <div className="flex-1 p-4 flex flex-col">
          <button
            type="button"
            onClick={onOpenFilesDialog}
            aria-label="Add documents"
            className={`flex-1 border-2 border-dashed rounded-md transition-colors p-4 text-center cursor-pointer flex flex-col items-center justify-center focus-visible:ring-2 focus-visible:ring-[#60CDFF] focus-visible:outline-none ${
              isDragOver
                ? 'border-[#60CDFF] bg-[#60CDFF]/10'
                : 'border-white/10 hover:border-[#60CDFF]/50 bg-white/[0.02] hover:bg-[#60CDFF]/[0.03]'
            }`}
          >
            <div className="w-10 h-10 rounded-full bg-[#60CDFF]/15 flex items-center justify-center mb-3 text-[#60CDFF]">
              <Upload className="w-5 h-5 text-[#60CDFF]" aria-hidden="true" />
            </div>
            <p className="font-semibold text-[13.5px] text-[#F3F3F3] mb-1">Add Documents</p>
            <p className="text-[12px] font-medium text-[#A6A6A6] max-w-[200px] leading-relaxed">
              Drag & drop archival files here or click to browse
            </p>
            <span className="text-[11px] text-[#A6A6A6] mt-2 font-mono">
              PDF, PNG, JPG, TIFF, BMP, WEBP
            </span>
          </button>
        </div>
      ) : (
        <>
          <div className="p-3 shrink-0">
            <button
              type="button"
              onClick={onOpenFilesDialog}
              aria-label="Add documents"
              className={`w-full border-2 border-dashed rounded-md transition-colors p-3 text-center cursor-pointer flex flex-col items-center justify-center focus-visible:ring-2 focus-visible:ring-[#60CDFF] focus-visible:outline-none ${
                isDragOver
                  ? 'border-[#60CDFF] bg-[#60CDFF]/10'
                  : 'border-white/10 hover:border-[#60CDFF]/50 bg-white/[0.02] hover:bg-[#60CDFF]/[0.03]'
              }`}
            >
              <div className="flex items-center justify-center gap-1.5 text-[#F3F3F3]">
                <PlusCircle className="w-4 h-4 text-[#60CDFF]" aria-hidden="true" />
                <span className="font-semibold text-[13px] text-[#F3F3F3]">
                  Drop PDF or image files here
                </span>
              </div>
              <p className="text-[12px] font-medium text-[#A6A6A6]">
                Or click to open native file picker
              </p>
            </button>
          </div>

          <div className="flex-1 overflow-y-auto p-2 space-y-1.5" role="list" aria-label="Document queue list">
            {documents.map((doc) => (
              <QueueItemRow
                key={doc.id}
                doc={doc}
                isSelected={doc.id === selectedDocId}
                onSelectDoc={onSelectDoc}
                onOpenSettings={onOpenSettings}
                onRetryDoc={onRetryDoc}
                onRemoveDoc={onRemoveDoc}
                onCancelWait={onCancelWait}
              />
            ))}
          </div>
        </>
      )}
    </div>
  );
};
