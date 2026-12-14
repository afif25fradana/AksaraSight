import React from 'react';
import type { BackendKind, ServerStatusInfo } from '../../types';

export interface BottomStatusBarProps {
  serverStatus: ServerStatusInfo | null;
  backend: BackendKind;
}

export const BottomStatusBar: React.FC<BottomStatusBarProps> = ({
  serverStatus,
  backend,
}) => {
  const status = serverStatus?.status ?? 'OFFLINE';

  const statusConfigs = {
    READY: {
      label: 'Engine Ready',
      dotClass: 'bg-[#78c697]',
      textClass: 'text-[#78c697]',
    },
    STARTING: {
      label: 'Starting Engine...',
      dotClass: 'bg-amber-400',
      textClass: 'text-amber-400',
    },
    ERROR: {
      label: 'Engine Error',
      dotClass: 'bg-red-400',
      textClass: 'text-red-400',
    },
    OFFLINE: {
      label: 'Engine Offline',
      dotClass: 'bg-red-400',
      textClass: 'text-[#e58383]',
    },
  } as const;

  const cfg = statusConfigs[status] ?? statusConfigs.OFFLINE;

  return (
    <footer
      aria-label="Application Status Bar"
      className="h-[26px] w-full bg-[#202020] border-t border-white/8 flex items-center justify-between px-3 select-none shrink-0 z-20 text-[11px] text-[#A6A6A6]"
    >
      <div className="flex items-center gap-3">
        <div className="flex items-center gap-1.5" role="status" aria-live="polite">
          {status === 'STARTING' ? (
            <span className="relative flex h-2 w-2" aria-hidden="true">
              <span className="animate-ping absolute inline-flex h-full w-full rounded-full bg-amber-400 opacity-75" />
              <span className={`relative inline-flex rounded-full h-2 w-2 ${cfg.dotClass}`} />
            </span>
          ) : (
            <span className={`inline-block w-2 h-2 rounded-full ${cfg.dotClass}`} aria-hidden="true" />
          )}
          <span className={`font-semibold tracking-tight ${cfg.textClass}`}>{cfg.label}</span>
          {serverStatus?.pid != null && (
            <span className="text-[10px] font-mono px-1 rounded bg-white/10 text-[#F3F3F3]">
              PID {serverStatus.pid}
            </span>
          )}
          <span className="text-[#929292] font-mono hidden sm:inline">
            · {backend.toUpperCase()} · PaddleOCR-VL-1.6
          </span>
        </div>
      </div>

      {serverStatus?.message && status === 'ERROR' && (
        <span className="text-red-400 truncate max-w-md font-mono" title={serverStatus.message}>
          {serverStatus.message}
        </span>
      )}
    </footer>
  );
};
