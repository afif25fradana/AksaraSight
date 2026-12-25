import React from 'react';
import {
  Download,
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
  BackendKind,
  DownloadProgressEvent,
  DownloadSnapshot,
  DownloadTarget,
} from '../../types';
import { PINNED_ARTIFACTS } from '../../constants/artifacts';
import { formatTransferProgress, isNetworkDownloadStage } from '../../utils/formatBytes';

interface ArtifactDownloadCardProps {
  icon: React.ReactNode;
  title: string;
  description: string;
  statusBadge: React.ReactNode;
  metadata?: React.ReactNode;
  corruptNotice?: string | null;
  corruptHint?: string;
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
  corruptHint = 'Re-download to repair the local model weights.',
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
            <h3 className="text-[13.5px] font-semibold text-[#F3F3F3]">{title}</h3>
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
            <span className="text-[#E5E5E5]/85">{corruptHint}</span>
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

export interface ManagedArtifactsSectionProps {
  selectedBackend: BackendKind;
  downloadSnapshot: DownloadSnapshot | null;
  progressByTarget: Partial<Record<DownloadTarget, DownloadProgressEvent>>;
  errorByTarget: Partial<Record<DownloadTarget, string>>;
  startingByTarget: Partial<Record<DownloadTarget, boolean>>;
  speedByTarget: Partial<Record<DownloadTarget, number>>;
  onDownloadRuntime: (backend: BackendKind, force?: boolean) => void;
  onRequestReinstallRuntime: () => void;
  onDownloadVlm: () => void;
  onDownloadLayout: () => void;
  onCancelDownload: (target: DownloadTarget) => void;
  onRetryStatus?: () => void;
}

export const ManagedArtifactsSection: React.FC<ManagedArtifactsSectionProps> = ({
  selectedBackend,
  downloadSnapshot,
  progressByTarget,
  errorByTarget,
  startingByTarget,
  speedByTarget,
  onDownloadRuntime,
  onRequestReinstallRuntime,
  onDownloadVlm,
  onDownloadLayout,
  onCancelDownload,
  onRetryStatus,
}) => {
  const isStatusUnavailable = downloadSnapshot === null;
  const runtimeInstalled = Boolean(downloadSnapshot?.runtime_installed?.[selectedBackend]);
  const vlmCorrupt = downloadSnapshot?.vlm_corrupt ?? null;
  const vlmInstalled = Boolean(downloadSnapshot?.vlm_installed);
  const layoutInstalled = Boolean(downloadSnapshot?.layout_installed);
  const layoutCorrupt = downloadSnapshot?.layout_corrupt ?? null;

  const expectedRuntimePath = `%LOCALAPPDATA%\\AksaraSight\\runtimes\\llama-cpp\\${PINNED_ARTIFACTS.runtime.version}-${selectedBackend}\\llama-server.exe`;

  const statusUnavailableBadge = (
    <span className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md text-xs font-medium bg-white/[0.06] text-[#A6A6A6] border border-white/[0.08]">
      <AlertTriangle className="w-3.5 h-3.5 text-[#A6A6A6]" aria-hidden="true" />
      Status Unavailable
    </span>
  );

  return (
    <section className="space-y-2.5" aria-label="Managed Runtime and Model Downloads">
      <div className="px-1">
        <h2 className="text-[11px] font-semibold uppercase tracking-wider text-white/55">
          Managed Runtime & Model Weights
        </h2>
        <p className="text-[12.5px] text-[#A6A6A6] mt-1">
          Download and verify pinned offline binaries and model weights.
        </p>
      </div>

      {isStatusUnavailable && (
        <div
          role="alert"
          className="p-3 bg-amber-400/10 border border-amber-500/25 text-[#fcd34d] rounded-xl text-xs flex items-center justify-between gap-3"
        >
          <div className="flex items-center gap-2 min-w-0">
            <AlertTriangle className="w-4 h-4 shrink-0" aria-hidden="true" />
            <span>Could not check installed model status.</span>
          </div>
          {onRetryStatus && (
            <button
              type="button"
              onClick={onRetryStatus}
              className="h-7 px-2.5 rounded-lg bg-[#1E1E1E] hover:bg-white/[0.08] text-[#F3F3F3] text-xs font-medium shrink-0 cursor-pointer transition-colors focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none"
            >
              Retry
            </button>
          )}
        </div>
      )}

      <div className="bg-[#121212] rounded-xl border border-white/[0.06] divide-y divide-white/[0.06]">
        <ArtifactDownloadCard
          icon={<Cpu className="w-4 h-4 text-[#93C5FD] shrink-0" aria-hidden="true" />}
          title={PINNED_ARTIFACTS.runtime.managedTitle}
          description={`Pinned llama.cpp inference binary for ${selectedBackend.toUpperCase()} execution`}
          statusBadge={
            isStatusUnavailable ? (
              statusUnavailableBadge
            ) : runtimeInstalled ? (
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
          progress={progressByTarget.runtime}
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
                  onClick={() => onDownloadRuntime(selectedBackend)}
                  disabled={Boolean(startingByTarget.runtime)}
                  className="inline-flex items-center gap-1.5 h-8 px-3 rounded-lg text-[#E5E5E5] hover:bg-white/[0.06] text-xs font-medium active:scale-[0.98] transition-colors duration-150 cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none"
                >
                  <CheckCircle2 className="w-3.5 h-3.5 text-white/60" aria-hidden="true" />
                  <span>Verify / Repair</span>
                </button>
                <button
                  type="button"
                  onClick={onRequestReinstallRuntime}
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
                onClick={() => onDownloadRuntime(selectedBackend)}
                disabled={Boolean(startingByTarget.runtime)}
                className="inline-flex items-center gap-1.5 h-8 px-3.5 bg-[#2563EB] hover:bg-[#1D4ED8] text-white rounded-lg text-xs font-semibold active:scale-[0.98] transition-colors duration-150 cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:ring-offset-2 focus-visible:ring-offset-[#121212] focus-visible:outline-none"
              >
                <Download className="w-3.5 h-3.5" aria-hidden="true" />
                <span>Download Runtime</span>
              </button>
            )
          }
        />

        <ArtifactDownloadCard
          icon={<HardDrive className="w-4 h-4 text-[#93C5FD] shrink-0" aria-hidden="true" />}
          title={PINNED_ARTIFACTS.vlm.title}
          description="Offline vision-language model weights required for local OCR inference"
          statusBadge={
            isStatusUnavailable ? (
              statusUnavailableBadge
            ) : vlmCorrupt ? (
              <span className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md text-xs font-medium bg-red-500/15 text-[#e58383] border border-red-500/25">
                <AlertTriangle className="w-3.5 h-3.5 text-[#e58383]" aria-hidden="true" />
                Corrupt (Repair Required)
              </span>
            ) : vlmInstalled ? (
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
                  {PINNED_ARTIFACTS.vlm.name}
                </span>
              </div>
              <div className="min-w-0">
                <span className="text-[#A6A6A6] block font-medium mb-0.5">Repo & Revision</span>
                <span
                  className="font-medium text-[#F3F3F3] font-mono text-[11.5px] truncate block"
                  title={PINNED_ARTIFACTS.vlm.repoRevision}
                >
                  {PINNED_ARTIFACTS.vlm.repoRevision}
                </span>
              </div>
              <div>
                <span className="text-[#A6A6A6] block font-medium mb-0.5">Size</span>
                <span className="font-semibold text-[#F3F3F3] font-mono text-[12.5px] tabular-nums">
                  {PINNED_ARTIFACTS.vlm.sizeLabel}
                </span>
              </div>
            </div>
          }
          corruptNotice={vlmCorrupt}
          corruptHint="Re-download to repair the local GGUF vision-language model."
          error={errorByTarget.vlm_model}
          progress={progressByTarget.vlm_model}
          speedBps={speedByTarget.vlm_model}
          progressAriaLabel="PaddleOCR-VL model download progress"
          target="vlm_model"
          onCancel={onCancelDownload}
          footerStatus={
            vlmCorrupt ? (
              <span className="text-[#fcd34d] font-medium">
                Existing VLM weights failed validation and must be repaired.
              </span>
            ) : vlmInstalled ? (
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
                vlmCorrupt || !vlmInstalled
                  ? 'font-semibold bg-[#2563EB] hover:bg-[#1D4ED8] text-white'
                  : 'font-medium text-[#E5E5E5] hover:bg-white/[0.06]'
              }`}
            >
              {vlmInstalled && !vlmCorrupt ? (
                <>
                  <CheckCircle2 className="w-3.5 h-3.5 text-white/60" aria-hidden="true" />
                  <span>Verify / Repair</span>
                </>
              ) : (
                <>
                  <Download className="w-3.5 h-3.5" aria-hidden="true" />
                  <span>{vlmCorrupt ? 'Repair VLM Model' : 'Download Pinned Model'}</span>
                </>
              )}
            </button>
          }
        />

        <ArtifactDownloadCard
          icon={<LayoutGrid className="w-4 h-4 text-[#93C5FD] shrink-0" aria-hidden="true" />}
          title={PINNED_ARTIFACTS.layout.title}
          description="Optional ONNX layout detector for multi-column, table, and formula region routing"
          statusBadge={
            isStatusUnavailable ? (
              statusUnavailableBadge
            ) : layoutCorrupt ? (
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
                  {PINNED_ARTIFACTS.layout.name}
                </span>
              </div>
              <div className="min-w-0">
                <span className="text-[#A6A6A6] block font-medium mb-0.5">Repo & Revision</span>
                <span
                  className="font-medium text-[#F3F3F3] font-mono text-[11.5px] truncate block"
                  title={PINNED_ARTIFACTS.layout.repoRevision}
                >
                  {PINNED_ARTIFACTS.layout.repoRevision}
                </span>
              </div>
              <div>
                <span className="text-[#A6A6A6] block font-medium mb-0.5">Size</span>
                <span className="font-semibold text-[#F3F3F3] font-mono text-[12.5px] tabular-nums">
                  {PINNED_ARTIFACTS.layout.sizeLabel}
                </span>
              </div>
            </div>
          }
          corruptNotice={layoutCorrupt}
          corruptHint="Re-download to repair the local ONNX layout model."
          error={errorByTarget.layout_model}
          progress={progressByTarget.layout_model}
          speedBps={speedByTarget.layout_model}
          progressAriaLabel={`${PINNED_ARTIFACTS.layout.title} download progress`}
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
                  ? 'font-semibold bg-[#2563EB] hover:bg-[#1D4ED8] text-white'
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
                  <span>{layoutCorrupt ? 'Repair Layout Model' : 'Download Layout Model'}</span>
                </>
              )}
            </button>
          }
        />
      </div>
    </section>
  );
};
