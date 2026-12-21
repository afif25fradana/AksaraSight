import React from 'react';
import { Upload, RefreshCw } from 'lucide-react';
import type { DpiOption, PromptMode } from '../../types';
import { SegmentedControl } from '../common/SegmentedControl';

export interface IntakeViewProps {
  selectedPromptMode: PromptMode;
  selectedDpi: number;
  isDragOver?: boolean;
  isEngineOnline: boolean;
  isTransitioning?: boolean;
  isMissingRequiredArtifacts?: boolean;
  onOpenSetup?: () => void;
  onPromptModeChange: (mode: PromptMode) => void;
  onDpiChange: (dpi: number) => void;
  onOpenFilesDialog: () => void;
  onStartEngine: () => void;
}

const PROMPT_MODE_OPTIONS: { value: PromptMode; label: string }[] = [
  { value: 'text', label: 'Text' },
  { value: 'table', label: 'Table' },
  { value: 'formula', label: 'Formula' },
];

const DPI_OPTIONS: { value: DpiOption; label: string; ariaLabel: string }[] = [
  { value: 100, label: '100', ariaLabel: '100 DPI' },
  { value: 150, label: '150', ariaLabel: '150 DPI' },
  { value: 200, label: '200', ariaLabel: '200 DPI' },
];

export const IntakeView: React.FC<IntakeViewProps> = ({
  selectedPromptMode,
  selectedDpi,
  isDragOver = false,
  isEngineOnline,
  isTransitioning = false,
  isMissingRequiredArtifacts = false,
  onOpenSetup,
  onPromptModeChange,
  onDpiChange,
  onOpenFilesDialog,
  onStartEngine,
}) => {
  return (
    <section
      aria-label="Document intake"
      className="flex-1 min-w-0 min-h-0 bg-[#171717] flex flex-col items-center justify-center p-6 overflow-y-auto"
    >
      <h1 className="sr-only">Document Intake</h1>
      <div className="w-full max-w-[520px] flex flex-col items-center gap-5">
        <button
          type="button"
          onClick={onOpenFilesDialog}
          className={`group w-full min-h-[240px] px-8 py-12 rounded-xl border border-dashed flex flex-col items-center justify-center text-center cursor-pointer transition-colors duration-150 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:ring-offset-2 focus-visible:ring-offset-[#171717] ${
            isDragOver
              ? 'border-[#2563EB] bg-[#2563EB]/10'
              : 'border-white/[0.12] bg-[#121212]/50 shadow-recessed hover:border-white/[0.24] hover:bg-[#1E1E1E]/60'
          }`}
        >
          <span
            className={`w-12 h-12 rounded-full border flex items-center justify-center mb-4 transition-[color,background-color,border-color,transform] duration-150 ease-tactile ${
              isDragOver
                ? 'bg-[#2563EB]/15 border-[#3B82F6]/40 text-[#3B82F6] scale-[1.04]'
                : 'bg-[#1E1E1E] border-white/[0.06] text-white/70 group-hover:border-white/[0.16] group-hover:text-[#F3F3F3] group-hover:scale-[1.04]'
            }`}
          >
            <Upload className="w-5 h-5" aria-hidden="true" />
          </span>
          <span className="text-[16px] font-semibold text-[#F3F3F3] mb-1">
            Drop PDF or image files here
          </span>
          <span className="text-[13px] text-white/55">
            or click to browse your files
          </span>
          <span className="text-[11.5px] font-mono text-white/55 mt-4">
            PDF, PNG, JPG, TIFF, BMP, WEBP
          </span>
        </button>

        <div className="flex flex-wrap items-center justify-center gap-3">
          <SegmentedControl
            options={PROMPT_MODE_OPTIONS}
            value={selectedPromptMode}
            onChange={onPromptModeChange}
            ariaLabel="Extraction mode"
            role="group"
            size="md"
            trackVariant="elevated"
          />

          <div className="hidden sm:block w-px h-5 bg-white/[0.08]" aria-hidden="true" />

          <div className="flex items-center gap-2">
            <span className="text-[12px] text-white/55 select-none" aria-hidden="true">
              DPI
            </span>
            <SegmentedControl
              options={DPI_OPTIONS}
              value={selectedDpi as DpiOption}
              onChange={onDpiChange}
              ariaLabel="Scan resolution"
              role="group"
              size="md"
              trackVariant="elevated"
              buttonClassName="px-2.5 font-mono tabular-nums"
            />
          </div>
        </div>

        {!isEngineOnline && (
          isMissingRequiredArtifacts && onOpenSetup ? (
            <p className="text-[12.5px] text-white/55 flex items-center gap-2 text-center">
              <span className="w-1.5 h-1.5 rounded-full bg-amber-400/90 shrink-0" aria-hidden="true" />
              <span>Required OCR runtime or model weights are not installed.</span>
              <button
                type="button"
                onClick={onOpenSetup}
                className="min-h-7 px-1.5 text-[#E5E5E5] hover:text-white underline underline-offset-2 font-medium inline-flex items-center gap-1 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 rounded-sm"
              >
                <span>Open Model Setup</span>
              </button>
            </p>
          ) : (
            <p className="text-[12.5px] text-white/55 flex items-center gap-2 text-center">
              <span className="w-1.5 h-1.5 rounded-full bg-red-400/90 shrink-0" aria-hidden="true" />
              <span>Local OCR engine is offline.</span>
              <button
                type="button"
                onClick={onStartEngine}
                disabled={isTransitioning}
                className="min-h-7 px-1.5 text-[#E5E5E5] hover:text-white underline underline-offset-2 font-medium inline-flex items-center gap-1 cursor-pointer disabled:opacity-60 disabled:cursor-not-allowed focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 rounded-sm"
              >
                {isTransitioning && (
                  <RefreshCw className="w-3 h-3 animate-spin" aria-hidden="true" />
                )}
                <span>{isTransitioning ? 'Starting...' : 'Start Engine'}</span>
              </button>
            </p>
          )
        )}
      </div>
    </section>
  );
};
