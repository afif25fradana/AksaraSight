import React, { useState, useEffect, useRef, useCallback } from 'react';
import {
  Download,
  FolderOpen,
  CheckCircle2,
  AlertTriangle,
  X,
  Cpu,
  HardDrive,
  LayoutGrid,
  RefreshCw,
  RotateCcw,
} from 'lucide-react';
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
import { formatTransferProgress, isNetworkDownloadStage } from '../../utils/formatBytes';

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

interface ArtifactDownloadCardProps {
  icon: React.ReactNode;
  title: string;
  description: string;
  statusBadge: React.ReactNode;
  metadata?: React.ReactNode;
  corruptNotice?: string | null;
  error?: string;
  progress?: DownloadProgressEvent;
  speedBps?: number;
  progressAriaLabel: string;
  target: DownloadTarget;
  onCancel: (target: DownloadTarget) => void;
  footerStatus: React.ReactNode;
  actions: React.ReactNode;
}

const ArtifactDownloadCard: React.FC<ArtifactDownloadCardProps> = ({
  icon,
  title,
  description,
  statusBadge,
  metadata,
  corruptNotice,
  error,
  progress,
  speedBps,
  progressAriaLabel,
  target,
  onCancel,
  footerStatus,
  actions,
}) => {
  const clampedPercent = progress
    ? Math.min(100, Math.max(0, Number.isFinite(progress.percent) ? progress.percent : 0))
    : 0;
  const roundedPercent = Math.round(clampedPercent);
  const stageLabel = progress ? progress.stage || progress.current_file || 'Downloading...' : '';
  const liveSpeedBps =
    progress && !progress.done && isNetworkDownloadStage(progress.stage) ? speedBps : undefined;
  const progressMetrics = progress
    ? (formatTransferProgress(progress.bytes_downloaded, progress.total_bytes, liveSpeedBps, {
        percent: roundedPercent,
      }) ?? `${roundedPercent}%`)
    : `${roundedPercent}%`;

  return (
    <div className="p-4 sm:p-5 space-y-3.5">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0">
          <div className="flex items-center gap-2">
            {icon}
            <h4 className="text-[13.5px] font-semibold text-[#F3F3F3]">{title}</h4>
          </div>
          <p className="text-[12px] text-[#A6A6A6] mt-0.5">{description}</p>
        </div>
        <div className="shrink-0">{statusBadge}</div>
      </div>

      {metadata}

      {corruptNotice && (
        <div
          role="alert"
          className="p-2.5 bg-amber-400/10 border border-amber-500/25 text-[#fcd34d] rounded-lg text-xs flex items-start gap-2"
        >
          <AlertTriangle className="w-4 h-4 shrink-0 mt-0.5 text-[#fcd34d]" aria-hidden="true" />
          <div className="min-w-0">
            <span className="font-semibold block">Corrupt model detected: {corruptNotice}</span>
            <span className="text-[#E5E5E5]/85">
              Re-download to repair the local ONNX layout model.
            </span>
          </div>
        </div>
      )}

      {error && (
        <div
          role="alert"
          className="p-2.5 bg-red-500/10 border border-red-500/25 text-[#e58383] rounded-lg text-xs flex items-center gap-2"
        >
          <AlertTriangle className="w-4 h-4 shrink-0 text-[#e58383]" aria-hidden="true" />
          <span className="min-w-0 break-words">{error}</span>
        </div>
      )}

      {progress ? (
        <div className="space-y-2 pt-0.5">
          <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
            <div
              className="flex items-center gap-1.5 font-mono text-[11.5px] text-[#A6A6A6] truncate max-w-full sm:max-w-[65%]"
              title={progress.current_file || stageLabel}
            >
              <RefreshCw
                className="w-3.5 h-3.5 animate-spin text-[#3B82F6] shrink-0"
                aria-hidden="true"
              />
              <span className="truncate">{stageLabel}</span>
            </div>
            <div className="font-mono text-[11.5px] text-[#F3F3F3] font-semibold shrink-0 tabular-nums">
              {progressMetrics}
            </div>
          </div>

          <div
            role="progressbar"
            aria-label={progressAriaLabel}
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={roundedPercent}
            className="w-full bg-white/[0.06] h-2 rounded-full overflow-hidden relative"
          >
            <div
              className="bg-[#3B82F6] h-full transition-all duration-200 rounded-full relative overflow-hidden"
              style={{ width: `${clampedPercent}%` }}
            >
              <div className="absolute inset-0 bg-gradient-to-r from-transparent via-white/35 to-transparent animate-shimmer" />
            </div>
          </div>

          <div className="flex justify-end pt-1">
            <button
              type="button"
              onClick={() => onCancel(target)}
              className="h-8 px-3 rounded-lg bg-red-500/10 hover:bg-red-500/20 text-[#e58383] border border-red-500/25 text-xs font-medium inline-flex items-center gap-1.5 cursor-pointer active:scale-[0.98] transition-colors duration-150 focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none"
            >
              <X className="w-3.5 h-3.5" aria-hidden="true" />
              <span>Cancel Download</span>
            </button>
          </div>
        </div>
      ) : (
        <div className="flex flex-wrap items-center justify-between gap-3 pt-0.5">
          <div className="text-xs text-[#A6A6A6] min-w-0">{footerStatus}</div>
          <div className="flex flex-wrap items-center gap-2 shrink-0">{actions}</div>
        </div>
      )}
    </div>
  );
};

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
  const saveTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const cancelReinstallBtnRef = useRef<HTMLButtonElement | null>(null);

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
    setDraft(settings);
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

  const runtimeInstalled = Boolean(downloadSnapshot?.runtime_installed?.[draft.backend]);
  const vlmInstalled = Boolean(downloadSnapshot?.vlm_installed);
  const layoutInstalled = Boolean(downloadSnapshot?.layout_installed);
  const layoutCorrupt = downloadSnapshot?.layout_corrupt ?? null;

  const runtimeProg = progressByTarget.runtime;
  const vlmProg = progressByTarget.vlm_model;
  const layoutProg = progressByTarget.layout_model;

  const expectedRuntimePath = `%LOCALAPPDATA%\\AksaraSight\\runtimes\\llama-cpp\\b11361-${draft.backend}\\llama-server.exe`;

  const handleSave = async () => {
    if (!isDirty || isSaving) return;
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
          {/* Hardware detection banner */}
          <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-3 bg-[#121212] rounded-xl border border-white/[0.06]">
            <div className="flex flex-wrap items-center gap-2 min-w-0">
              <span className="relative flex h-2 w-2 shrink-0" aria-hidden="true">
                {!(hardwareError && !hardwareHint && !isDetectingHardware) && (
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
                <span className="inline-flex items-center px-2 py-0.5 rounded-md text-[11px] font-mono font-medium bg-[#2563EB]/15 text-[#E5E5E5] border border-[#3B82F6]/30">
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

          {/* Control 1: Compute Backend */}
          <section className="space-y-2.5">
            <h2 className="text-[11px] font-semibold uppercase tracking-wider text-white/45 px-1">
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
                {BACKEND_OPTIONS.map((option) => {
                  const isSelected = draft.backend === option.value;
                  return (
                    <button
                      key={option.value}
                      type="button"
                      role="radio"
                      aria-checked={isSelected}
                      onClick={() => setDraft((prev) => ({ ...prev, backend: option.value }))}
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

          {/* Control 2: Managed Runtime & Model Downloads */}
          <section className="space-y-2.5" aria-label="Managed Runtime and Model Downloads">
            <div className="px-1">
              <h2 className="text-[11px] font-semibold uppercase tracking-wider text-white/45">
                Managed Runtime & Model Weights
              </h2>
              <p className="text-[12.5px] text-[#A6A6A6] mt-1">
                Download and verify pinned offline binaries and model weights.
              </p>
            </div>

            <div className="bg-[#121212] rounded-xl border border-white/[0.06] divide-y divide-white/[0.06]">
              <ArtifactDownloadCard
                icon={<Cpu className="w-4 h-4 text-[#3B82F6] shrink-0" aria-hidden="true" />}
                title={`Managed llama-server Runtime (b11361)`}
                description={`Pinned llama.cpp inference binary for ${draft.backend.toUpperCase()} execution`}
                statusBadge={
                  runtimeInstalled ? (
                    <span className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md text-xs font-medium bg-[#78c697]/15 text-[#78c697] border border-[#78c697]/25">
                      <CheckCircle2 className="w-3.5 h-3.5 text-[#78c697]" aria-hidden="true" />
                      Installed (Verified)
                    </span>
                  ) : (
                    <span className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md text-xs font-medium bg-amber-400/10 text-[#fcd34d] border border-amber-500/25">
                      <AlertTriangle className="w-3.5 h-3.5 text-[#fcd34d]" aria-hidden="true" />
                      Not Installed
                    </span>
                  )
                }
                metadata={
                  <div>
                    <span className="block text-[11.5px] font-medium text-[#A6A6A6] mb-1">
                      Executable Location
                    </span>
                    <div
                      className="font-mono text-[11.5px] text-[#A6A6A6] truncate bg-[#171717] px-3 py-2 rounded-lg border border-white/[0.06]"
                      title={expectedRuntimePath}
                    >
                      {expectedRuntimePath}
                    </div>
                  </div>
                }
                error={errorByTarget.runtime}
                progress={runtimeProg}
                speedBps={speedByTarget.runtime}
                progressAriaLabel="llama-server runtime download progress"
                target="runtime"
                onCancel={onCancelDownload}
                footerStatus={
                  runtimeInstalled ? (
                    <span className="inline-flex items-center gap-1.5 text-[#78c697] font-medium">
                      <CheckCircle2 className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
                      <span>Managed llama-server binary verified and ready.</span>
                    </span>
                  ) : (
                    <span>Download the pinned llama-server build for local inference.</span>
                  )
                }
                actions={
                  runtimeInstalled ? (
                    <>
                      <button
                        type="button"
                        onClick={() => onDownloadRuntime(draft.backend)}
                        disabled={Boolean(startingByTarget.runtime)}
                        className="inline-flex items-center gap-1.5 h-8 px-3 rounded-lg text-[#E5E5E5] hover:bg-white/[0.06] text-xs font-medium active:scale-[0.98] transition-colors duration-150 cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none"
                      >
                        <CheckCircle2 className="w-3.5 h-3.5 text-white/60" aria-hidden="true" />
                        <span>Verify / Repair</span>
                      </button>
                      <button
                        type="button"
                        onClick={() => setShowReinstallAlert(true)}
                        disabled={Boolean(startingByTarget.runtime)}
                        className="inline-flex items-center gap-1.5 h-8 px-3 rounded-lg border border-amber-500/25 bg-amber-400/10 hover:bg-amber-400/15 text-[#fcd34d] text-xs font-medium active:scale-[0.98] transition-colors duration-150 cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none"
                      >
                        <RotateCcw className="w-3.5 h-3.5" aria-hidden="true" />
                        <span>Reinstall</span>
                      </button>
                    </>
                  ) : (
                    <button
                      type="button"
                      onClick={() => onDownloadRuntime(draft.backend)}
                      disabled={Boolean(startingByTarget.runtime)}
                      className="inline-flex items-center gap-1.5 h-8 px-3.5 bg-[#2563EB] hover:bg-[#3B82F6] text-white rounded-lg text-xs font-semibold active:scale-[0.98] transition-colors duration-150 cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:ring-offset-2 focus-visible:ring-offset-[#121212] focus-visible:outline-none"
                    >
                      <Download className="w-3.5 h-3.5" aria-hidden="true" />
                      <span>Download Runtime</span>
                    </button>
                  )
                }
              />

              <ArtifactDownloadCard
                icon={<HardDrive className="w-4 h-4 text-[#3B82F6] shrink-0" aria-hidden="true" />}
                title="PaddleOCR-VL-1.6-GGUF"
                description="Offline vision-language model weights required for local OCR inference"
                statusBadge={
                  vlmInstalled ? (
                    <span className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md text-xs font-medium bg-[#78c697]/15 text-[#78c697] border border-[#78c697]/25">
                      <CheckCircle2 className="w-3.5 h-3.5 text-[#78c697]" aria-hidden="true" />
                      Installed (Verified)
                    </span>
                  ) : (
                    <span className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md text-xs font-medium bg-amber-400/10 text-[#fcd34d] border border-amber-500/25">
                      <AlertTriangle className="w-3.5 h-3.5 text-[#fcd34d]" aria-hidden="true" />
                      Not Installed
                    </span>
                  )
                }
                metadata={
                  <div className="grid grid-cols-1 sm:grid-cols-[1fr_2fr_auto] gap-3 text-xs p-3 rounded-lg border border-white/[0.06] bg-[#171717]">
                    <div className="min-w-0">
                      <span className="text-[#A6A6A6] block font-medium mb-0.5">Model</span>
                      <span className="font-semibold text-[#F3F3F3] font-mono text-[12.5px]">
                        PaddleOCR-VL-1.6
                      </span>
                    </div>
                    <div className="min-w-0">
                      <span className="text-[#A6A6A6] block font-medium mb-0.5">
                        Repo & Revision
                      </span>
                      <span
                        className="font-medium text-[#F3F3F3] font-mono text-[11.5px] truncate block"
                        title="PaddlePaddle/PaddleOCR-VL-1.6-GGUF (511b096)"
                      >
                        PaddlePaddle/PaddleOCR-VL-1.6-GGUF (511b096)
                      </span>
                    </div>
                    <div>
                      <span className="text-[#A6A6A6] block font-medium mb-0.5">Size</span>
                      <span className="font-semibold text-[#F3F3F3] font-mono text-[12.5px] tabular-nums">
                        1.69 GB
                      </span>
                    </div>
                  </div>
                }
                error={errorByTarget.vlm_model}
                progress={vlmProg}
                speedBps={speedByTarget.vlm_model}
                progressAriaLabel="PaddleOCR-VL model download progress"
                target="vlm_model"
                onCancel={onCancelDownload}
                footerStatus={
                  vlmInstalled ? (
                    <span className="inline-flex items-center gap-1.5 text-[#78c697] font-medium">
                      <CheckCircle2 className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
                      <span>Model verified and ready for offline OCR inference.</span>
                    </span>
                  ) : (
                    <span>Download pinned GGUF weights to run OCR completely offline.</span>
                  )
                }
                actions={
                  <button
                    type="button"
                    onClick={onDownloadVlm}
                    disabled={Boolean(startingByTarget.vlm_model)}
                    className={`inline-flex items-center gap-1.5 h-8 px-3.5 rounded-lg text-xs active:scale-[0.98] transition-colors duration-150 cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:ring-offset-2 focus-visible:ring-offset-[#121212] focus-visible:outline-none ${
                      vlmInstalled
                        ? 'font-medium text-[#E5E5E5] hover:bg-white/[0.06]'
                        : 'font-semibold bg-[#2563EB] hover:bg-[#3B82F6] text-white'
                    }`}
                  >
                    {vlmInstalled ? (
                      <>
                        <CheckCircle2 className="w-3.5 h-3.5 text-white/60" aria-hidden="true" />
                        <span>Verify / Repair</span>
                      </>
                    ) : (
                      <>
                        <Download className="w-3.5 h-3.5" aria-hidden="true" />
                        <span>Download Pinned Model</span>
                      </>
                    )}
                  </button>
                }
              />

              <ArtifactDownloadCard
                icon={<LayoutGrid className="w-4 h-4 text-[#3B82F6] shrink-0" aria-hidden="true" />}
                title="PP-DocLayoutV3 ONNX"
                description="Optional ONNX layout detector for multi-column, table, and formula region routing"
                statusBadge={
                  layoutCorrupt ? (
                    <span className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md text-xs font-medium bg-red-500/15 text-[#e58383] border border-red-500/25">
                      <AlertTriangle className="w-3.5 h-3.5 text-[#e58383]" aria-hidden="true" />
                      Corrupt (Repair Required)
                    </span>
                  ) : layoutInstalled ? (
                    <span className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md text-xs font-medium bg-[#78c697]/15 text-[#78c697] border border-[#78c697]/25">
                      <CheckCircle2 className="w-3.5 h-3.5 text-[#78c697]" aria-hidden="true" />
                      Installed (Verified)
                    </span>
                  ) : (
                    <span className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md text-xs font-medium bg-amber-400/10 text-[#fcd34d] border border-amber-500/25">
                      <AlertTriangle className="w-3.5 h-3.5 text-[#fcd34d]" aria-hidden="true" />
                      Optional (Not Installed)
                    </span>
                  )
                }
                metadata={
                  <div className="grid grid-cols-1 sm:grid-cols-[1fr_2fr_auto] gap-3 text-xs p-3 rounded-lg border border-white/[0.06] bg-[#171717]">
                    <div className="min-w-0">
                      <span className="text-[#A6A6A6] block font-medium mb-0.5">Model</span>
                      <span className="font-semibold text-[#F3F3F3] font-mono text-[12.5px]">
                        PP-DocLayoutV3
                      </span>
                    </div>
                    <div className="min-w-0">
                      <span className="text-[#A6A6A6] block font-medium mb-0.5">
                        Repo & Revision
                      </span>
                      <span
                        className="font-medium text-[#F3F3F3] font-mono text-[11.5px] truncate block"
                        title="PaddlePaddle/PP-DocLayoutV3_onnx (46bbdf1)"
                      >
                        PaddlePaddle/PP-DocLayoutV3_onnx (46bbdf1)
                      </span>
                    </div>
                    <div>
                      <span className="text-[#A6A6A6] block font-medium mb-0.5">Size</span>
                      <span className="font-semibold text-[#F3F3F3] font-mono text-[12.5px] tabular-nums">
                        124.5 MB
                      </span>
                    </div>
                  </div>
                }
                corruptNotice={layoutCorrupt}
                error={errorByTarget.layout_model}
                progress={layoutProg}
                speedBps={speedByTarget.layout_model}
                progressAriaLabel="PP-DocLayoutV3 ONNX download progress"
                target="layout_model"
                onCancel={onCancelDownload}
                footerStatus={
                  layoutCorrupt ? (
                    <span className="text-[#fcd34d] font-medium">
                      Existing ONNX weights failed validation and must be repaired.
                    </span>
                  ) : layoutInstalled ? (
                    <span className="inline-flex items-center gap-1.5 text-[#78c697] font-medium">
                      <CheckCircle2 className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
                      <span>ONNX layout detector ready for two-stage reading-order routing.</span>
                    </span>
                  ) : (
                    <span>Falls back to single-stage OCR automatically when not installed.</span>
                  )
                }
                actions={
                  <button
                    type="button"
                    onClick={onDownloadLayout}
                    disabled={Boolean(startingByTarget.layout_model)}
                    className={`inline-flex items-center gap-1.5 h-8 px-3.5 rounded-lg text-xs active:scale-[0.98] transition-colors duration-150 cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:ring-offset-2 focus-visible:ring-offset-[#121212] focus-visible:outline-none ${
                      layoutCorrupt || !layoutInstalled
                        ? 'font-semibold bg-[#2563EB] hover:bg-[#3B82F6] text-white'
                        : 'font-medium text-[#E5E5E5] hover:bg-white/[0.06]'
                    }`}
                  >
                    {layoutInstalled && !layoutCorrupt ? (
                      <>
                        <CheckCircle2 className="w-3.5 h-3.5 text-white/60" aria-hidden="true" />
                        <span>Verify / Repair</span>
                      </>
                    ) : (
                      <>
                        <Download className="w-3.5 h-3.5" aria-hidden="true" />
                        <span>
                          {layoutCorrupt ? 'Repair Layout Model' : 'Download Layout Model'}
                        </span>
                      </>
                    )}
                  </button>
                }
              />
            </div>
          </section>

          {/* Controls 3, 4 & 5: Grouped OCR Defaults */}
          <section className="space-y-2.5" aria-label="OCR Defaults">
            <h2 className="text-[11px] font-semibold uppercase tracking-wider text-white/45 px-1">
              OCR Defaults
            </h2>
            <div className="bg-[#121212] rounded-xl border border-white/[0.06] divide-y divide-white/[0.06]">
              {/* Control 3: Rasterization DPI */}
              <div className="flex flex-col md:flex-row md:items-center justify-between gap-4 px-4 sm:px-5 py-4 hover:bg-[#1E1E1E]/40 transition-colors">
                <div className="min-w-0">
                  <div className="flex items-center gap-2">
                    <h3 className="text-[13.5px] font-medium text-[#F3F3F3]">Rasterization DPI</h3>
                    <span className="font-mono text-[11px] font-medium text-[#E5E5E5] px-1.5 py-0.5 rounded bg-white/[0.06] tabular-nums">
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

              {/* Control 4: Default Prompt Mode */}
              <div className="flex flex-col lg:flex-row lg:items-center justify-between gap-4 px-4 sm:px-5 py-4 hover:bg-[#1E1E1E]/40 transition-colors">
                <div className="min-w-0">
                  <div className="flex flex-wrap items-center gap-2">
                    <h3 className="text-[13.5px] font-medium text-[#F3F3F3]">
                      Default Prompt Mode
                    </h3>
                    <span className="font-mono text-[11px] text-white/60 px-1.5 py-0.5 rounded bg-white/[0.05]">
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
                  {PROMPT_MODE_OPTIONS.map((option) => {
                    const isSelected = draft.prompt_mode === option.value;
                    return (
                      <button
                        key={option.value}
                        type="button"
                        role="radio"
                        aria-checked={isSelected}
                        onClick={() =>
                          setDraft((prev) => ({ ...prev, prompt_mode: option.value }))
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

              {/* Control 5: Two-Stage Layout Toggle */}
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

      {/* Sticky frosted footer */}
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
                  ? 'bg-[#2563EB] hover:bg-[#3B82F6] text-white cursor-pointer'
                  : 'bg-white/[0.06] text-white/35 cursor-not-allowed'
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

      {/* Runtime Reinstall Confirmation Alert Dialog */}
      {showReinstallAlert && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center p-4 bg-black/70 backdrop-blur-[4px] animate-modal-backdrop"
          onClick={handleCloseReinstallAlert}
        >
          <div
            ref={reinstallDialogRef}
            role="alertdialog"
            aria-modal="true"
            aria-labelledby="reinstall-runtime-title"
            aria-describedby="reinstall-runtime-desc"
            onClick={(e) => e.stopPropagation()}
            className="w-full max-w-md bg-[#1E1E1E] rounded-xl shadow-xl border border-white/[0.08] p-5 space-y-4 text-[#F3F3F3] animate-modal-window"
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
                className="h-8 px-4 text-[12.5px] bg-[#2563EB] hover:bg-[#3B82F6] text-white rounded-lg font-semibold cursor-pointer active:scale-[0.98] transition-colors duration-150 focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none"
              >
                Reinstall Runtime
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
};
