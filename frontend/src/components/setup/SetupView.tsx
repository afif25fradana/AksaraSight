import React from 'react';
import { AlertCircle, CheckCircle2, Download, Loader2, SlidersHorizontal, X } from 'lucide-react';
import type {
  AppSettings,
  BackendKind,
  DownloadProgressEvent,
  DownloadSnapshot,
  DownloadTarget,
  HardwareHint,
} from '../../types';
import {
  computeTaskbarProgressState,
  type BatchDownloadState,
} from '../../hooks/useDownloads';
import { ProgressBarStatus } from '../../ipc/window';
import { PINNED_ARTIFACTS } from '../../constants/artifacts';
import {
  formatSpeed,
  formatTransferProgress,
  isNetworkDownloadStage,
} from '../../utils/formatBytes';

export interface SetupViewProps {
  settings: AppSettings;
  hardwareHint: HardwareHint | null;
  downloadSnapshot: DownloadSnapshot | null;
  progressByTarget: Partial<Record<DownloadTarget, DownloadProgressEvent>>;
  errorByTarget: Partial<Record<DownloadTarget, string>>;
  startingByTarget: Partial<Record<DownloadTarget, boolean>>;
  speedByTarget?: Partial<Record<DownloadTarget, number>>;
  batchState: BatchDownloadState;
  onDownloadAll: () => void;
  onCancelAll: () => void;
  onDownloadRuntime: (backend: BackendKind, force?: boolean) => void;
  onDownloadVlm: () => void;
  onDownloadLayout: () => void;
  onCancelDownload: (target: DownloadTarget) => void;
  onRetryStatus?: () => void;
  onContinueToWorkspace: () => void;
  onOpenSettings: () => void;
}

function formatBackendLabel(backend: BackendKind): string {
  if (backend === 'cuda') return 'CUDA';
  if (backend === 'vulkan') return 'Vulkan';
  return 'CPU';
}

export const SetupView: React.FC<SetupViewProps> = ({
  settings,
  hardwareHint,
  downloadSnapshot,
  progressByTarget,
  errorByTarget,
  startingByTarget,
  speedByTarget = {},
  batchState,
  onDownloadAll,
  onCancelAll,
  onDownloadRuntime,
  onDownloadVlm,
  onDownloadLayout,
  onCancelDownload,
  onRetryStatus,
  onContinueToWorkspace,
  onOpenSettings,
}) => {
  const activeBackend: BackendKind = settings.backend;
  const isStatusUnavailable = downloadSnapshot === null;
  const runtimeReady = Boolean(downloadSnapshot?.runtime_installed[activeBackend]);
  const vlmCorrupt = downloadSnapshot?.vlm_corrupt ?? null;
  const vlmReady = Boolean(downloadSnapshot?.vlm_installed && !vlmCorrupt);
  const layoutCorrupt = downloadSnapshot?.layout_corrupt ?? null;
  const layoutReady = Boolean(downloadSnapshot?.layout_installed && !layoutCorrupt);

  const isRequiredReady = runtimeReady && vlmReady;
  const isAnyDownloading =
    batchState.active ||
    Object.keys(progressByTarget).length > 0 ||
    Object.values(startingByTarget).some(Boolean);

  const aggregateState = computeTaskbarProgressState(progressByTarget, batchState);
  const isIndeterminate =
    aggregateState.status === ProgressBarStatus.Indeterminate ||
    (isAnyDownloading && aggregateState.status === ProgressBarStatus.None);
  const aggregatePercent =
    aggregateState.status === ProgressBarStatus.Normal ? (aggregateState.progress ?? 0) : 0;

  const activeEvents = Object.values(progressByTarget).filter(
    (ev): ev is DownloadProgressEvent => Boolean(ev && !ev.done)
  );
  const activeStageText =
    activeEvents[0]?.stage ?? (isAnyDownloading ? 'Starting download...' : null);
  const speedEntries = activeEvents.filter(
    (ev) => isNetworkDownloadStage(ev.stage) && speedByTarget[ev.target] !== undefined
  );
  const hasAggregateSpeed = speedEntries.length > 0;
  const aggregateSpeedBps = speedEntries.reduce(
    (sum, ev) => sum + (speedByTarget[ev.target] ?? 0),
    0
  );

  const items: Array<{
    target: DownloadTarget;
    title: string;
    sizeLabel: string;
    required: boolean;
    ready: boolean;
    corruptReason: string | null;
    onDownload: () => void;
  }> = [
    {
      target: 'runtime',
      title: PINNED_ARTIFACTS.runtime.label,
      sizeLabel: `${formatBackendLabel(activeBackend)} build`,
      required: true,
      ready: runtimeReady,
      corruptReason: null,
      onDownload: () => onDownloadRuntime(activeBackend),
    },
    {
      target: 'vlm_model',
      title: PINNED_ARTIFACTS.vlm.setupTitle,
      sizeLabel: PINNED_ARTIFACTS.vlm.sizeLabel,
      required: true,
      ready: vlmReady,
      corruptReason: vlmCorrupt,
      onDownload: onDownloadVlm,
    },
    {
      target: 'layout_model',
      title: PINNED_ARTIFACTS.layout.title,
      sizeLabel: PINNED_ARTIFACTS.layout.sizeLabel,
      required: false,
      ready: layoutReady,
      corruptReason: layoutCorrupt,
      onDownload: onDownloadLayout,
    },
  ];

  const heading = isAnyDownloading
    ? 'Downloading local OCR components'
    : isRequiredReady
      ? 'Local OCR models ready'
      : 'Set up local OCR models';

  const hardwareSummary = hardwareHint?.gpu_name
    ? `${formatBackendLabel(activeBackend)} · ${hardwareHint.gpu_name}`
    : `${formatBackendLabel(activeBackend)} backend`;

  return (
    <section
      aria-label="Model setup"
      className="flex-1 min-w-0 min-h-0 bg-[#171717] flex flex-col items-center justify-center p-6 overflow-y-auto"
    >
      <div className="w-full max-w-[600px] rounded-xl bg-[#121212] border border-white/[0.06] p-6 flex flex-col gap-5">
        <div className="flex items-start justify-between gap-4">
          <div className="space-y-1">
            <p className="text-[11px] font-semibold uppercase tracking-[0.12em] text-[#A6A6A6]">
              SETUP
            </p>
            <h1 className="text-[20px] font-semibold tracking-tight text-[#F3F3F3]">{heading}</h1>
            <p className="text-[13px] text-[#A6A6A6]">
              {hardwareSummary}
            </p>
          </div>
          <button
            type="button"
            onClick={onOpenSettings}
            className="h-8 px-2.5 rounded-md bg-[#1E1E1E] hover:bg-white/[0.08] border border-white/[0.06] text-[#E5E5E5] text-xs font-medium inline-flex items-center gap-1.5 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 transition-colors shrink-0"
          >
            <SlidersHorizontal className="w-3.5 h-3.5 text-[#A6A6A6]" aria-hidden="true" />
            <span>Settings</span>
          </button>
        </div>

        {isStatusUnavailable && (
          <div
            role="alert"
            className="p-3 rounded-lg bg-amber-400/10 border border-amber-500/25 text-[#fcd34d] text-xs flex items-center justify-between gap-3"
          >
            <div className="flex items-center gap-2 min-w-0">
              <AlertCircle className="w-4 h-4 shrink-0" aria-hidden="true" />
              <span>Could not check installed model status.</span>
            </div>
            {onRetryStatus && (
              <button
                type="button"
                onClick={onRetryStatus}
                className="h-7 px-2.5 rounded-md bg-[#1E1E1E] hover:bg-white/[0.08] text-[#F3F3F3] text-xs font-medium shrink-0 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 transition-colors"
              >
                Retry
              </button>
            )}
          </div>
        )}

        {(isAnyDownloading || isRequiredReady) && (
          <div className="space-y-1.5">
            <div className="flex items-center justify-between text-xs">
              <span className="text-[#E5E5E5] truncate">
                {activeStageText ?? 'All required artifacts verified'}
              </span>
              <span className="font-mono tabular-nums text-[#A6A6A6] shrink-0">
                {isIndeterminate
                  ? hasAggregateSpeed
                    ? `${formatSpeed(aggregateSpeedBps)} · Working...`
                    : 'Working...'
                  : isAnyDownloading
                    ? hasAggregateSpeed
                      ? `${formatSpeed(aggregateSpeedBps)} · ${aggregatePercent}%`
                      : `${aggregatePercent}%`
                    : '100%'}
              </span>
            </div>
            <div
              role="progressbar"
              aria-label="Setup download progress"
              aria-valuemin={0}
              aria-valuemax={100}
              aria-valuenow={isIndeterminate ? undefined : isAnyDownloading ? aggregatePercent : 100}
              className="h-1.5 w-full rounded-full bg-[#1E1E1E] overflow-hidden"
            >
              <div
                className={`h-full rounded-full transition-all duration-200 ${
                  isIndeterminate
                    ? 'w-1/3 bg-[#3B82F6] animate-pulse'
                    : isRequiredReady && !isAnyDownloading
                      ? 'bg-[#78c697]'
                      : 'bg-[#2563EB]'
                }`}
                style={
                  isIndeterminate
                    ? undefined
                    : { width: `${isAnyDownloading ? aggregatePercent : 100}%` }
                }
              />
            </div>
          </div>
        )}

        <ul className="divide-y divide-white/[0.06] rounded-lg border border-white/[0.06] bg-[#171717]/60">
          {items.map((item) => {
            const ev = progressByTarget[item.target];
            const isStarting = Boolean(startingByTarget[item.target]);
            const isActive = Boolean((ev && !ev.done) || isStarting);
            const errorMsg = errorByTarget[item.target];
            const isVerifying = Boolean(ev && /^Verifying\b/i.test(ev.stage));
            const itemPercent = ev ? Math.round(Math.min(100, Math.max(0, ev.percent))) : 0;
            const itemSpeed =
              ev && isNetworkDownloadStage(ev.stage) ? speedByTarget[item.target] : undefined;
            const transferLabel =
              isActive && ev
                ? formatTransferProgress(ev.bytes_downloaded, ev.total_bytes, itemSpeed)
                : null;

            return (
              <li key={item.target} className="p-3.5 flex flex-col gap-2">
                <div className="flex items-center justify-between gap-3">
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-2 flex-wrap">
                      <span className="text-[13.5px] font-medium text-[#F3F3F3] truncate">
                        {item.title}
                      </span>
                      <span className="text-[11px] font-medium px-1.5 py-0.5 rounded bg-[#1E1E1E] text-[#A6A6A6] border border-white/[0.06]">
                        {item.required ? 'Required' : 'Optional'}
                      </span>
                    </div>
                    <p className="text-[12px] text-[#A6A6A6] mt-0.5">
                      {item.sizeLabel}
                      {isActive && (
                        <span className="text-[#E5E5E5]">
                          {' · '}
                          {ev?.stage ?? 'Starting download...'}
                        </span>
                      )}
                    </p>
                  </div>

                  <div className="flex items-center gap-2 shrink-0">
                    {isStatusUnavailable && !isActive ? (
                      <span className="text-xs font-medium text-[#A6A6A6]">Status Unavailable</span>
                    ) : item.ready && !isActive ? (
                      <span className="inline-flex items-center gap-1 text-xs font-medium text-[#78c697]">
                        <CheckCircle2 className="w-3.5 h-3.5" aria-hidden="true" />
                        <span>Ready</span>
                      </span>
                    ) : isActive ? (
                      <button
                        type="button"
                        onClick={() => onCancelDownload(item.target)}
                        aria-label={`Cancel ${item.title}`}
                        className="h-7 px-2.5 rounded-md bg-[#1E1E1E] hover:bg-white/[0.08] text-[#E5E5E5] text-xs font-medium inline-flex items-center gap-1 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 transition-colors"
                      >
                        <X className="w-3 h-3" aria-hidden="true" />
                        <span>Stop</span>
                      </button>
                    ) : (
                      <button
                        type="button"
                        onClick={item.onDownload}
                        disabled={batchState.active}
                        aria-label={`${errorMsg || item.corruptReason ? 'Retry' : 'Install'} ${item.title}`}
                        className="h-7 px-2.5 rounded-md bg-[#1E1E1E] hover:bg-white/[0.08] text-[#E5E5E5] text-xs font-medium inline-flex items-center gap-1 cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 transition-colors"
                      >
                        <Download className="w-3 h-3" aria-hidden="true" />
                        <span>{errorMsg || item.corruptReason ? 'Retry' : 'Install'}</span>
                      </button>
                    )}
                  </div>
                </div>

                {isActive && (
                  <div className="space-y-1.5">
                    {transferLabel && ev && (
                      <div className="flex items-center justify-between text-[11.5px] font-mono tabular-nums text-[#A6A6A6]">
                        <span>{transferLabel}</span>
                        <span>
                          {isVerifying || isStarting || ev.total_bytes <= 0 ? '' : `${itemPercent}%`}
                        </span>
                      </div>
                    )}
                    <div className="h-1 w-full rounded-full bg-[#1E1E1E] overflow-hidden">
                      <div
                        className={`h-full rounded-full transition-all duration-150 ${
                          isVerifying || isStarting
                            ? 'w-1/3 bg-[#3B82F6] animate-pulse'
                            : 'bg-[#2563EB]'
                        }`}
                        style={isVerifying || isStarting ? undefined : { width: `${itemPercent}%` }}
                      />
                    </div>
                  </div>
                )}

                {(errorMsg || item.corruptReason) && !isActive && (
                  <p role="alert" className="text-xs text-red-400 flex items-center gap-1.5">
                    <AlertCircle className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
                    <span>{errorMsg ?? item.corruptReason}</span>
                  </p>
                )}
              </li>
            );
          })}
        </ul>

        <div className="flex items-center justify-between gap-3 pt-1">
          {!isRequiredReady ? (
            <button
              type="button"
              onClick={onContinueToWorkspace}
              className="h-9 px-3 rounded-md text-[#A6A6A6] hover:text-[#F3F3F3] hover:bg-[#1E1E1E] text-[13px] font-medium cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 transition-colors"
            >
              Skip
            </button>
          ) : (
            <span className="text-xs text-[#78c697]">Required components installed</span>
          )}

          <div className="flex items-center gap-2">
            {isAnyDownloading ? (
              <button
                type="button"
                onClick={onCancelAll}
                className="h-9 px-4 rounded-md bg-[#1E1E1E] hover:bg-white/[0.08] border border-white/[0.06] text-[#F3F3F3] text-[13px] font-medium inline-flex items-center gap-1.5 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 transition-colors"
              >
                <Loader2 className="w-3.5 h-3.5 animate-spin text-[#3B82F6]" aria-hidden="true" />
                <span>Cancel</span>
              </button>
            ) : isRequiredReady ? (
              <button
                type="button"
                onClick={onContinueToWorkspace}
                className="h-9 px-4 rounded-md bg-[#2563EB] hover:bg-[#3B82F6] text-white text-[13px] font-medium inline-flex items-center gap-1.5 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 transition-colors"
              >
                <span>Continue to Workspace</span>
              </button>
            ) : (
              <button
                type="button"
                onClick={onDownloadAll}
                disabled={isAnyDownloading || isStatusUnavailable}
                className="h-9 px-4 rounded-md bg-[#2563EB] hover:bg-[#3B82F6] text-white text-[13px] font-medium inline-flex items-center gap-1.5 cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 transition-colors"
              >
                <Download className="w-3.5 h-3.5" aria-hidden="true" />
                <span>Download</span>
              </button>
            )}
          </div>
        </div>
      </div>
    </section>
  );
};
