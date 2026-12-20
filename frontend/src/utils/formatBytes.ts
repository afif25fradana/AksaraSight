export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B';
  const units = ['B', 'KB', 'MB', 'GB'];
  const idx = Math.min(units.length - 1, Math.floor(Math.log(bytes) / Math.log(1024)));
  const value = bytes / Math.pow(1024, idx);
  return idx === 0 ? `${Math.round(value)} B` : `${value.toFixed(2)} ${units[idx]}`;
}

export function formatSpeed(bytesPerSec: number): string {
  if (!Number.isFinite(bytesPerSec) || bytesPerSec < 0) return '';
  if (bytesPerSec === 0) return '0 B/s';
  if (bytesPerSec < 1024) return `${Math.round(bytesPerSec)} B/s`;
  if (bytesPerSec < 1024 * 1024) return `${Math.round(bytesPerSec / 1024)} KB/s`;
  if (bytesPerSec < 1024 ** 3) return `${(bytesPerSec / (1024 * 1024)).toFixed(1)} MB/s`;
  return `${(bytesPerSec / 1024 ** 3).toFixed(2)} GB/s`;
}

export function isNetworkDownloadStage(stage: string): boolean {
  return /^Downloading\b/i.test(stage.trim());
}

export function formatTransferProgress(
  bytesDownloaded: number,
  totalBytes: number,
  speedBps?: number | null,
  options?: { percent?: number }
): string | null {
  const safeDownloaded = Number.isFinite(bytesDownloaded) && bytesDownloaded > 0 ? bytesDownloaded : 0;
  const safeTotal = Number.isFinite(totalBytes) && totalBytes > 0 ? totalBytes : 0;

  const hasPercent = options?.percent != null && Number.isFinite(options.percent);
  const clampedPercent = hasPercent ? Math.round(Math.min(100, Math.max(0, options.percent!))) : 0;
  const pctSuffix = hasPercent && (safeTotal > 0 || clampedPercent > 0) ? ` (${clampedPercent}%)` : '';

  const bytePart =
    safeTotal > 0
      ? `${formatBytes(safeDownloaded)} / ${formatBytes(safeTotal)}${pctSuffix}`
      : safeDownloaded > 0
        ? `${formatBytes(safeDownloaded)}${pctSuffix}`
        : '';

  const speedText =
    speedBps != null && Number.isFinite(speedBps) && speedBps >= 0 ? formatSpeed(speedBps) : '';

  const parts = [bytePart, speedText].filter(Boolean);
  return parts.length > 0 ? parts.join(' · ') : null;
}
