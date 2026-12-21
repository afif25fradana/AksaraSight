import React, { useState, useEffect, useRef, useCallback } from 'react';
import { createPortal } from 'react-dom';
import { FolderOpen, CheckCircle2, AlertTriangle, RefreshCw } from 'lucide-react';
import type {
  AppSettings,
  BackendKind,
  DownloadProgressEvent,
  DownloadSnapshot,
  DownloadTarget,
  DpiOption,
  HardwareHint,
  PromptMode,
} from '../../types';
import { useFocusTrap } from '../../hooks/useFocusTrap';
import { ManagedArtifactsSection } from './ManagedArtifactsSection';

export interface SettingsViewProps {
  settings: AppSettings;
  hardwareHint: HardwareHint | null;
  hardwareError?: string | null;
  downloadSnapshot: DownloadSnapshot | null;
  progressByTarget: Partial<Record<DownloadTarget, DownloadProgressEvent>>;
  errorByTarget?: Partial<Record<DownloadTarget, string>>;
  startingByTarget?: Partial<Record<DownloadTarget, boolean>>;
  speedByTarget?: Partial<Record<DownloadTarget, number>>;
  saveError?: string | null;
  onClearSaveError?: () => void;
  isDetectingHardware?: boolean;
  onRedetectHardware?: () => void | Promise<void>;
  onSave: (next: AppSettings) => Promise<boolean>;
  onClose: () => void;
  onDownloadRuntime: (backend: BackendKind, force?: boolean) => void;
  onDownloadVlm: () => void;
  onDownloadLayout: () => void;
  onCancelDownload: (target: DownloadTarget) => void;
  onOpenDataFolder: () => void;
  onOpenLogsFolder: () => void;
}

const BACKEND_OPTIONS: ReadonlyArray<{
  value: BackendKind;
  label: string;
  description: string;
}> = [
  { value: 'cuda', label: 'CUDA', description: 'NVIDIA GPU acceleration' },
  { value: 'vulkan', label: 'Vulkan', description: 'Cross-vendor GPU acceleration' },
  { value: 'cpu', label: 'CPU', description: 'Universal processor fallback' },
];

const DPI_OPTIONS: ReadonlyArray<{
  dpi: DpiOption;
  description: string;
}> = [
  { dpi: 100, description: 'Standard documents and balanced speed' },
  { dpi: 150, description: 'High detail and small fonts (Recommended)' },
  { dpi: 200, description: 'Archival scans and fine manuscript detail' },
];

const PROMPT_MODE_OPTIONS: ReadonlyArray<{
  value: PromptMode;
  label: string;
  promptTag: string;
  description: string;
}> = [
  {
    value: 'text',
    label: 'Full Document',
    promptTag: 'OCR:',
    description: 'General text, headings, and mixed page layouts',
  },
  {
    value: 'table',
    label: 'Single Table Crop',
    promptTag: 'Table Recognition:',
    description: 'Structured tabular grids and cell extraction',
  },
  {
    value: 'formula',
    label: 'Math & Formulas',
    promptTag: 'Formula Recognition:',
    description: 'LaTeX equations and mathematical notation',
  },
];

function formatVramMb(vramMb: number): string {
  return `${(vramMb / 1024).toFixed(1)} GB VRAM`;
}

export const SettingsView: React.FC<SettingsViewProps> = ({
  settings,
  hardwareHint,
  hardwareError = null,
  downloadSnapshot,
  progressByTarget,
  errorByTarget = {},
  startingByTarget = {},
  speedByTarget = {},
  saveError = null,
  onClearSaveError,
  isDetectingHardware = false,
  onRedetectHardware,
  onSave,
  onClose,
  onDownloadRuntime,
  onDownloadVlm,
  onDownloadLayout,
  onCancelDownload,
  onOpenDataFolder,
  onOpenLogsFolder,
}) => {
  const [draft, setDraft] = useState<AppSettings>(settings);
  const [isSaving, setIsSaving] = useState(false);
  const [saveSuccess, setSaveSuccess] = useState(false);
  const [showReinstallAlert, setShowReinstallAlert] = useState(false);

  const isMountedRef = useRef(true);
  const savingRef = useRef(false);
  const prevSettingsRef = useRef<AppSettings>(settings);
  const backdropMouseDownRef = useRef(false);
  const saveTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const cancelReinstallBtnRef = useRef<HTMLButtonElement | null>(null);
  const backendRadioRefs = useRef<(HTMLButtonElement | null)[]>([]);
  const promptRadioRefs = useRef<(HTMLButtonElement | null)[]>([]);

  useEffect(() => {
    isMountedRef.current = true;
    return () => {
      isMountedRef.current = false;
      if (saveTimerRef.current !== null) {
        clearTimeout(saveTimerRef.current);
      }
    };
  }, []);

  useEffect(() => {
    const prevSettings = prevSettingsRef.current;
    prevSettingsRef.current = settings;
    setDraft((prev) => {
      const wasDirty =
        prev.backend !== prevSettings.backend ||
        prev.dpi !== prevSettings.dpi ||
        prev.prompt_mode !== prevSettings.prompt_mode ||
        prev.two_stage_layout !== prevSettings.two_stage_layout;
      if (!wasDirty) {
        return settings;
      }
      return {
        ...settings,
        backend: prev.backend !== prevSettings.backend ? prev.backend : settings.backend,
        dpi: prev.dpi !== prevSettings.dpi ? prev.dpi : settings.dpi,
        prompt_mode:
          prev.prompt_mode !== prevSettings.prompt_mode ? prev.prompt_mode : settings.prompt_mode,
        two_stage_layout:
          prev.two_stage_layout !== prevSettings.two_stage_layout
            ? prev.two_stage_layout
            : settings.two_stage_layout,
      };
    });
  }, [settings]);

  const handleCloseReinstallAlert = useCallback(() => {
    setShowReinstallAlert(false);
  }, []);

  const reinstallDialogRef = useFocusTrap<HTMLDivElement>(
    showReinstallAlert,
    handleCloseReinstallAlert
  );

  useEffect(() => {
    if (showReinstallAlert) {
      cancelReinstallBtnRef.current?.focus();
    }
  }, [showReinstallAlert]);

  const isDirty =
    draft.backend !== settings.backend ||
    draft.dpi !== settings.dpi ||
    draft.prompt_mode !== settings.prompt_mode ||
    draft.two_stage_layout !== settings.two_stage_layout;

  const handleSave = async () => {
    if (!isDirty || savingRef.current) return;
    savingRef.current = true;
    setIsSaving(true);
    setSaveSuccess(false);
    try {
      const ok = await onSave(draft);
      if (ok && isMountedRef.current) {
        setSaveSuccess(true);
        if (saveTimerRef.current !== null) {
          clearTimeout(saveTimerRef.current);
        }
        saveTimerRef.current = setTimeout(() => {
          if (isMountedRef.current) {
            setSaveSuccess(false);
          }
        }, 2500);
      }
    } finally {
      savingRef.current = false;
      if (isMountedRef.current) {
        setIsSaving(false);
      }
    }
  };

  const handleCancel = () => {
    setDraft(settings);
    onClose();
  };

  const handleConfirmReinstall = () => {
    setShowReinstallAlert(false);
    onDownloadRuntime(draft.backend, true);
  };

  const handleRadioKeyDown = <T,>(
    e: React.KeyboardEvent,
    index: number,
    options: ReadonlyArray<{ value: T }>,
    refs: React.MutableRefObject<(HTMLButtonElement | null)[]>,
    onSelect: (value: T) => void
  ) => {
    let nextIdx: number | null = null;
    if (e.key === 'ArrowRight' || e.key === 'ArrowDown') {
      nextIdx = (index + 1) % options.length;
    } else if (e.key === 'ArrowLeft' || e.key === 'ArrowUp') {
      nextIdx = (index - 1 + options.length) % options.length;
    } else if (e.key === 'Home') {
      nextIdx = 0;
    } else if (e.key === 'End') {
      nextIdx = options.length - 1;
    }
    if (nextIdx !== null) {
      e.preventDefault();
      onSelect(options[nextIdx].value);
      refs.current[nextIdx]?.focus();
    }
  };

  const hardwareSummary = (() => {
    if (!hardwareHint) {
      if (hardwareError) {
        return `Hardware detection unavailable (${hardwareError})`;
      }
      return 'Detecting local hardware...';
    }
    if (!hardwareHint.gpu_name) {
      return `No NVIDIA GPU detected, Recommended: ${hardwareHint.recommended_backend.toUpperCase()}`;
    }
    const details: string[] = [];
    if (hardwareHint.vram_mb != null) {
      details.push(formatVramMb(hardwareHint.vram_mb));
    }
    if (hardwareHint.driver_version) {
      details.push(`Driver ${hardwareHint.driver_version}`);
    }
    const detailText = details.length > 0 ? ` (${details.join(', ')})` : '';
    return `${hardwareHint.gpu_name}${detailText}`;
  })();

  const selectedDpiOption = DPI_OPTIONS.find((o) => o.dpi === draft.dpi) ?? DPI_OPTIONS[0];
  const selectedPromptOption =
    PROMPT_MODE_OPTIONS.find((o) => o.value === draft.prompt_mode) ?? PROMPT_MODE_OPTIONS[0];
  const activeBackendIdx = Math.max(
    0,
    BACKEND_OPTIONS.findIndex((o) => o.value === draft.backend)
  );
  const activePromptIdx = Math.max(
    0,
    PROMPT_MODE_OPTIONS.findIndex((o) => o.value === draft.prompt_mode)
  );

  const reinstallDialog = showReinstallAlert
    ? createPortal(
        <div
          className="fixed inset-0 z-50 flex items-center justify-center p-4 bg-black/70 backdrop-blur-[4px] animate-modal-backdrop"
          onMouseDown={(e) => {
            backdropMouseDownRef.current = e.target === e.currentTarget;
          }}
          onClick={(e) => {
            const startedOnBackdrop = backdropMouseDownRef.current;
            backdropMouseDownRef.current = false;
            if (startedOnBackdrop && e.target === e.currentTarget) {
              handleCloseReinstallAlert();
            }
          }}
        >
          <div
            ref={reinstallDialogRef}
            role="alertdialog"
            aria-modal="true"
            aria-labelledby="reinstall-runtime-title"
            aria-describedby="reinstall-runtime-desc"
            className="w-full max-w-md bg-[#1E1E1E] rounded-xl shadow-modal border border-white/[0.08] p-5 space-y-4 text-[#F3F3F3] animate-modal-window"
          >
            <div className="flex items-center gap-3">
              <div className="w-10 h-10 rounded-lg bg-amber-500/15 flex items-center justify-center text-[#fcd34d] shrink-0">
                <AlertTriangle className="w-5 h-5 text-[#fcd34d]" aria-hidden="true" />
              </div>
              <div>
                <h3
                  id="reinstall-runtime-title"
                  className="font-semibold text-[15px] text-[#F3F3F3]"
                >
                  Reinstall llama-server Runtime
                </h3>
                <span className="text-[12px] text-[#fcd34d] font-medium">
                  Existing {draft.backend.toUpperCase()} binary will be replaced
                </span>
              </div>
            </div>

            <p id="reinstall-runtime-desc" className="text-[13px] text-[#A6A6A6] leading-relaxed">
              The managed llama-server runtime ({draft.backend.toUpperCase()}) is already installed
              and verified. Reinstalling will force a fresh download and overwrite the existing
              binary.
            </p>

            <div className="flex items-center justify-end gap-2 pt-3 border-t border-white/[0.06]">
              <button
                ref={cancelReinstallBtnRef}
                type="button"
                onClick={handleCloseReinstallAlert}
                className="h-8 px-3.5 text-[12.5px] text-[#E5E5E5] hover:bg-white/[0.06] rounded-lg font-medium cursor-pointer active:scale-[0.98] transition-colors duration-150 focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none"
              >
                Cancel
              </button>
              <button
                type="button"
                onClick={handleConfirmReinstall}
                className="h-8 px-4 text-[12.5px] bg-[#2563EB] hover:bg-[#1D4ED8] text-white rounded-lg shadow-cta font-semibold cursor-pointer active:scale-[0.98] transition-colors duration-150 focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none"
              >
                Reinstall Runtime
              </button>
            </div>
          </div>
        </div>,
        document.body
      )
    : null;

  return (
    <div className="flex-1 bg-[#171717] text-[#F3F3F3] flex flex-col overflow-hidden min-h-0">
      <header className="shrink-0 px-6 sm:px-8 pt-6 pb-4 bg-[#171717]/90 backdrop-blur-md border-b border-white/[0.06]">
        {saveError && (
          <div
            role="alert"
            className="mb-3 p-3 bg-red-500/10 border border-red-500/25 text-[#e58383] rounded-lg text-xs flex items-center justify-between gap-3 max-w-[960px] mx-auto"
          >
            <div className="flex items-center gap-2 min-w-0">
              <AlertTriangle className="w-4 h-4 shrink-0" aria-hidden="true" />
              <span className="break-words">{saveError}</span>
            </div>
            {onClearSaveError && (
              <button
                type="button"
                onClick={onClearSaveError}
                className="min-h-6 px-2 text-xs font-semibold underline cursor-pointer rounded shrink-0 focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none"
              >
                Dismiss
              </button>
            )}
          </div>
        )}

        <div className="flex flex-wrap items-center justify-between gap-3 max-w-[960px] mx-auto">
          <div className="min-w-0">
            <h1 className="text-[20px] font-semibold tracking-tight text-[#F3F3F3]">Settings</h1>
            <p className="text-[13px] text-[#A6A6A6] mt-0.5">
              Configure local inference runtime, model downloads, and OCR defaults
            </p>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            {saveSuccess && (
              <div
                role="status"
                className="px-2.5 py-1 bg-[#78c697]/15 border border-[#78c697]/30 rounded-md inline-flex items-center gap-1.5 text-[#78c697] text-[12px] font-medium"
              >
                <CheckCircle2 className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
                <span>Saved</span>
              </div>
            )}
            <button
              type="button"
              onClick={onOpenDataFolder}
              className="h-8 px-3 rounded-lg border border-white/[0.06] bg-[#121212] hover:bg-[#1E1E1E] text-[12.5px] font-medium text-[#E5E5E5] inline-flex items-center gap-2 cursor-pointer active:scale-[0.98] transition-colors duration-150 focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none"
            >
              <FolderOpen className="w-3.5 h-3.5 text-white/55" aria-hidden="true" />
              <span>Data Folder</span>
            </button>
            <button
              type="button"
              onClick={onOpenLogsFolder}
              className="h-8 px-3 rounded-lg border border-white/[0.06] bg-[#121212] hover:bg-[#1E1E1E] text-[12.5px] font-medium text-[#E5E5E5] inline-flex items-center gap-2 cursor-pointer active:scale-[0.98] transition-colors duration-150 focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none"
            >
              <FolderOpen className="w-3.5 h-3.5 text-white/55" aria-hidden="true" />
              <span>Logs Folder</span>
            </button>
          </div>
        </div>
      </header>

      <div className="flex-1 overflow-y-auto overscroll-contain px-6 sm:px-8 py-6">
        <div className="w-full max-w-[960px] mx-auto space-y-6">
          <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-3 bg-[#121212] rounded-xl border border-white/[0.06]">
            <div className="flex flex-wrap items-center gap-2 min-w-0">
              <span className="relative flex h-2 w-2 shrink-0" aria-hidden="true">
                {isDetectingHardware && (
                  <span className="animate-ping absolute inline-flex h-full w-full rounded-full bg-[#3B82F6] opacity-75" />
                )}
                <span
                  className={`relative inline-flex rounded-full h-2 w-2 ${
                    hardwareError && !hardwareHint ? 'bg-amber-400' : 'bg-[#3B82F6]'
                  }`}
                />
              </span>
              <span className="text-xs font-medium text-white/55 shrink-0">
                Detected Hardware:
              </span>
              <span className="text-xs font-mono font-medium text-[#F3F3F3] break-words">
                {hardwareSummary}
              </span>
              {hardwareHint && hardwareHint.gpu_name && (
                <span className="inline-flex items-center px-2 py-0.5 rounded-md text-[11px] font-mono font-medium bg-[#2563EB]/20 text-[#93C5FD] border border-[#3B82F6]/30">
                  Recommended: {hardwareHint.recommended_backend.toUpperCase()}
                </span>
              )}
            </div>
            <button
              type="button"
              onClick={() => onRedetectHardware?.()}
              disabled={isDetectingHardware}
              className="h-7 px-2.5 rounded-lg text-xs font-medium text-[#E5E5E5] hover:bg-white/[0.06] inline-flex items-center gap-1.5 cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed transition-colors focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none shrink-0"
            >
              <RefreshCw
                className={`w-3.5 h-3.5 text-white/60 ${isDetectingHardware ? 'animate-spin' : ''}`}
                aria-hidden="true"
              />
              <span>Re-detect</span>
            </button>
          </div>

          <section className="space-y-2.5">
            <h2 className="text-[11px] font-semibold uppercase tracking-wider text-white/55 px-1">
              Compute Backend
            </h2>
            <div className="bg-[#121212] rounded-xl border border-white/[0.06] p-4 sm:p-5 space-y-3.5">
              <p className="text-[12.5px] text-[#A6A6A6]">
                Select the compute backend for the managed llama-server runtime.
              </p>
              <div
                className="grid grid-cols-1 sm:grid-cols-3 gap-2.5"
                role="radiogroup"
                aria-label="Compute Backend"
              >
                {BACKEND_OPTIONS.map((option, idx) => {
                  const isSelected = draft.backend === option.value;
                  return (
                    <button
                      key={option.value}
                      ref={(el) => {
                        backendRadioRefs.current[idx] = el;
                      }}
                      type="button"
                      role="radio"
                      aria-checked={isSelected}
                      tabIndex={idx === activeBackendIdx ? 0 : -1}
                      onClick={() => setDraft((prev) => ({ ...prev, backend: option.value }))}
                      onKeyDown={(e) =>
                        handleRadioKeyDown(e, idx, BACKEND_OPTIONS, backendRadioRefs, (backend) =>
                          setDraft((prev) => ({ ...prev, backend }))
                        )
                      }
                      className={`relative flex items-start gap-3 p-3.5 rounded-lg border text-left cursor-pointer transition-colors duration-150 active:scale-[0.99] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:ring-offset-2 focus-visible:ring-offset-[#121212] ${
                        isSelected
                          ? 'border-[#3B82F6]/60 bg-[#2563EB]/10'
                          : 'bg-[#171717] border-white/[0.06] hover:border-white/[0.12] hover:bg-[#1E1E1E]'
                      }`}
                    >
                      <div
                        className={`mt-0.5 w-4 h-4 rounded-full border flex items-center justify-center transition-colors duration-150 shrink-0 ${
                          isSelected
                            ? 'border-[#3B82F6] bg-[#121212]'
                            : 'border-white/30 bg-transparent'
                        }`}
                        aria-hidden="true"
                      >
                        <div
                          className={`w-2 h-2 rounded-full bg-[#3B82F6] transition-transform duration-150 ease-out ${
                            isSelected ? 'scale-100 opacity-100' : 'scale-0 opacity-0'
                          }`}
                        />
                      </div>
                      <div className="min-w-0">
                        <span className="block text-[13.5px] font-medium text-[#F3F3F3]">
                          {option.label}
                        </span>
                        <span
                          className={`block text-[11.5px] mt-0.5 ${
                            isSelected ? 'text-[#E5E5E5]/80' : 'text-[#A6A6A6]'
                          }`}
                        >
                          {option.description}
                        </span>
                      </div>
                    </button>
                  );
                })}
              </div>
            </div>
          </section>

          <ManagedArtifactsSection
            selectedBackend={draft.backend}
            downloadSnapshot={downloadSnapshot}
            progressByTarget={progressByTarget}
            errorByTarget={errorByTarget}
            startingByTarget={startingByTarget}
            speedByTarget={speedByTarget}
            onDownloadRuntime={onDownloadRuntime}
            onRequestReinstallRuntime={() => setShowReinstallAlert(true)}
            onDownloadVlm={onDownloadVlm}
            onDownloadLayout={onDownloadLayout}
            onCancelDownload={onCancelDownload}
          />

          <section className="space-y-2.5" aria-label="OCR Defaults">
            <h2 className="text-[11px] font-semibold uppercase tracking-wider text-white/55 px-1">
              OCR Defaults
            </h2>
            <div className="bg-[#121212] rounded-xl border border-white/[0.06] divide-y divide-white/[0.06]">
              <div className="flex flex-col md:flex-row md:items-center justify-between gap-4 px-4 sm:px-5 py-4 hover:bg-[#1E1E1E]/40 transition-colors">
                <div className="min-w-0">
                  <div className="flex items-center gap-2">
                    <h3 className="text-[13.5px] font-medium text-[#F3F3F3]">Rasterization DPI</h3>
                    <span className="font-mono text-[11px] font-medium text-[#93C5FD] px-1.5 py-0.5 rounded bg-[#2563EB]/20 tabular-nums">
                      {draft.dpi} DPI
                    </span>
                  </div>
                  <p className="text-[12px] text-[#A6A6A6] mt-0.5">
                    {selectedDpiOption.description}
                  </p>
                </div>

                <div
                  className="inline-flex items-center p-0.5 rounded-lg bg-[#1E1E1E] border border-white/[0.06] gap-0.5 self-start md:self-auto shrink-0"
                  role="group"
                  aria-label="Document Render Resolution"
                >
                  {DPI_OPTIONS.map((option) => {
                    const isSelected = draft.dpi === option.dpi;
                    return (
                      <button
                        key={option.dpi}
                        type="button"
                        aria-pressed={isSelected}
                        aria-label={`${option.dpi} DPI`}
                        onClick={() => setDraft((prev) => ({ ...prev, dpi: option.dpi }))}
                        className={`h-8 px-3 rounded-md font-mono text-[12.5px] tabular-nums font-medium cursor-pointer transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 ${
                          isSelected
                            ? 'bg-white/[0.10] text-white'
                            : 'text-white/55 hover:text-[#E5E5E5]'
                        }`}
                      >
                        {option.dpi} DPI
                      </button>
                    );
                  })}
                </div>
              </div>

              <div className="flex flex-col lg:flex-row lg:items-center justify-between gap-4 px-4 sm:px-5 py-4 hover:bg-[#1E1E1E]/40 transition-colors">
                <div className="min-w-0">
                  <div className="flex flex-wrap items-center gap-2">
                    <h3 className="text-[13.5px] font-medium text-[#F3F3F3]">
                      Default Prompt Mode
                    </h3>
                    <span className="font-mono text-[11px] text-[#93C5FD] px-1.5 py-0.5 rounded bg-[#2563EB]/20">
                      {selectedPromptOption.promptTag}
                    </span>
                  </div>
                  <p className="text-[12px] text-[#A6A6A6] mt-0.5">
                    {selectedPromptOption.description}
                  </p>
                </div>

                <div
                  className="inline-flex flex-wrap items-center p-0.5 rounded-lg bg-[#1E1E1E] border border-white/[0.06] gap-0.5 self-start lg:self-auto shrink-0"
                  role="radiogroup"
                  aria-label="Default Prompt Mode"
                >
                  {PROMPT_MODE_OPTIONS.map((option, idx) => {
                    const isSelected = draft.prompt_mode === option.value;
                    return (
                      <button
                        key={option.value}
                        ref={(el) => {
                          promptRadioRefs.current[idx] = el;
                        }}
                        type="button"
                        role="radio"
                        aria-checked={isSelected}
                        tabIndex={idx === activePromptIdx ? 0 : -1}
                        onClick={() =>
                          setDraft((prev) => ({ ...prev, prompt_mode: option.value }))
                        }
                        onKeyDown={(e) =>
                          handleRadioKeyDown(
                            e,
                            idx,
                            PROMPT_MODE_OPTIONS,
                            promptRadioRefs,
                            (prompt_mode) => setDraft((prev) => ({ ...prev, prompt_mode }))
                          )
                        }
                        className={`h-8 px-3 rounded-md text-[12.5px] font-medium cursor-pointer transition-colors whitespace-nowrap focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 ${
                          isSelected
                            ? 'bg-white/[0.10] text-white'
                            : 'text-white/55 hover:text-[#E5E5E5]'
                        }`}
                      >
                        {option.label}
                      </button>
                    );
                  })}
                </div>
              </div>

              <div className="flex items-center justify-between gap-4 px-4 sm:px-5 py-4 hover:bg-[#1E1E1E]/40 transition-colors">
                <div className="min-w-0">
                  <h3 className="text-[13.5px] font-medium text-[#F3F3F3]">
                    Two-Stage Layout Detection (PP-DocLayoutV3)
                  </h3>
                  <p className="text-[12px] text-[#A6A6A6] mt-0.5">
                    Detects reading order, tables, and formulas before VLM cropping. Falls back to
                    single-stage OCR if the ONNX model is not downloaded.
                  </p>
                </div>
                <button
                  type="button"
                  role="switch"
                  aria-checked={draft.two_stage_layout}
                  aria-label="Two-Stage Layout Detection (PP-DocLayoutV3)"
                  onClick={() =>
                    setDraft((prev) => ({ ...prev, two_stage_layout: !prev.two_stage_layout }))
                  }
                  className={`relative inline-flex h-6 w-11 shrink-0 cursor-pointer rounded-full border p-[1px] transition-colors duration-200 ease-in-out focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:ring-offset-2 focus-visible:ring-offset-[#121212] ${
                    draft.two_stage_layout
                      ? 'border-transparent bg-[#2563EB]'
                      : 'border-white/20 bg-[#1E1E1E]'
                  }`}
                >
                  <span
                    aria-hidden="true"
                    className={`pointer-events-none inline-block h-5 w-5 transform rounded-full shadow-xs ring-0 transition duration-200 ease-in-out ${
                      draft.two_stage_layout
                        ? 'translate-x-5 bg-white'
                        : 'translate-x-0 bg-white/80'
                    }`}
                  />
                </button>
              </div>
            </div>
          </section>
        </div>
      </div>

      <footer className="px-6 sm:px-8 py-3.5 bg-[#171717]/90 backdrop-blur-md border-t border-white/[0.06] flex items-center shrink-0">
        <div className="w-full max-w-[960px] mx-auto flex justify-end items-center gap-2.5">
          <button
            type="button"
            onClick={handleCancel}
            className="h-[34px] px-4 text-[13px] font-medium text-[#E5E5E5] hover:bg-white/[0.06] rounded-lg cursor-pointer active:scale-[0.98] transition-colors duration-150 focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none"
          >
            Cancel
          </button>
          <button
            type="button"
            onClick={handleSave}
            disabled={!isDirty || isSaving}
            className={`min-w-[128px] h-[34px] px-4 rounded-lg text-[13px] font-semibold inline-flex items-center justify-center gap-1.5 active:scale-[0.98] transition-colors duration-150 focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none ${
              saveSuccess
                ? 'bg-[#78c697] text-[#121212]'
                : isDirty
                  ? 'bg-[#2563EB] hover:bg-[#1D4ED8] text-white shadow-cta cursor-pointer'
                  : 'bg-white/[0.06] text-white/55 cursor-not-allowed'
            }`}
          >
            {saveSuccess ? (
              <>
                <CheckCircle2 className="w-4 h-4" aria-hidden="true" />
                <span>Saved!</span>
              </>
            ) : isSaving ? (
              <>
                <RefreshCw className="w-3.5 h-3.5 animate-spin" aria-hidden="true" />
                <span>Saving...</span>
              </>
            ) : (
              <span>Save Settings</span>
            )}
          </button>
        </div>
      </footer>

      {reinstallDialog}
    </div>
  );
};
