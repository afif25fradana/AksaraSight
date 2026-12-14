import React from 'react';
import { FolderOpen, Play, RefreshCw, Square } from 'lucide-react';
import type { ServerStatusInfo } from '../../types';

export interface TopNavBarProps {
  onToggleServer: () => void;
  onOpenDataFolder: () => void;
  serverStatus: ServerStatusInfo | null;
  isExtracting: boolean;
  isTransitioning?: boolean;
}

export const TopNavBar: React.FC<TopNavBarProps> = ({
  onToggleServer,
  onOpenDataFolder,
  serverStatus,
  isExtracting,
  isTransitioning = false,
}) => {
  const status = serverStatus?.status ?? 'OFFLINE';
  const isServerRunning = status === 'READY';
  const isStarting = status === 'STARTING' || (!isServerRunning && isTransitioning);
  const isStopping = isServerRunning && isTransitioning;
  const buttonDisabled = isStarting || isStopping || isExtracting;

  let buttonText = 'Start Engine';
  let buttonAriaLabel = 'Start Engine';
  let buttonTitle = 'Start local llama-server backend';

  if (isServerRunning) {
    if (isExtracting) {
      buttonText = 'Stop Engine';
      buttonAriaLabel = 'Stop Engine (Disabled - Extraction in progress)';
      buttonTitle = 'Extraction in progress';
    } else if (isStopping) {
      buttonText = 'Stopping...';
      buttonAriaLabel = 'Stopping Engine';
      buttonTitle = 'Stopping Engine';
    } else {
      buttonText = 'Stop Engine';
      buttonAriaLabel = 'Stop Engine';
      buttonTitle = 'Stop local llama-server';
    }
  } else {
    if (isStarting) {
      buttonText = 'Starting...';
      buttonAriaLabel = 'Starting Engine';
      buttonTitle = 'Starting Engine';
    } else if (isExtracting) {
      buttonText = 'Start Engine';
      buttonAriaLabel = 'Start Engine';
      buttonTitle = 'Extraction in progress';
    }
  }

  return (
    <header className="h-12 w-full bg-[#202020] border-b border-white/8 flex items-center justify-between px-4 select-none shrink-0 z-20">
      <div className="flex items-center gap-3">
        <h1 className="text-[15px] font-semibold text-[#F3F3F3] tracking-tight">
          AksaraSight
        </h1>
        <span className="text-xs text-[#A6A6A6] hidden sm:inline">
          Local Archival & Document OCR
        </span>
      </div>

      <div className="flex items-center gap-2 sm:gap-2.5">
        <button
          onClick={onOpenDataFolder}
          className="h-8 px-3 rounded-sm border border-white/8 hover:border-white/12 bg-white/[0.04] hover:bg-white/[0.08] text-[#F3F3F3] active:scale-[0.98] transition-all duration-100 ease-out flex items-center gap-1.5 text-[13px] font-medium focus:outline-none focus-visible:ring-2 focus-visible:ring-[#60CDFF] cursor-pointer"
          type="button"
          aria-label="Open Data Folder"
          title="Open AksaraSight data folder in Explorer"
        >
          <FolderOpen className="w-4 h-4 text-[#60CDFF]" aria-hidden="true" />
          <span className="hidden md:inline">Data Folder</span>
        </button>

        {isServerRunning ? (
          <button
            type="button"
            onClick={buttonDisabled ? undefined : onToggleServer}
            disabled={buttonDisabled}
            className={`h-8 px-3 sm:w-[116px] rounded-sm border border-[#e58383]/30 text-[#e58383] flex items-center justify-center gap-1.5 text-[13px] font-semibold active:scale-[0.98] transition-all duration-100 ease-out focus-visible:ring-2 focus-visible:ring-[#e58383] focus-visible:outline-none shrink-0 ${
              buttonDisabled
                ? 'cursor-not-allowed opacity-50'
                : 'hover:border-[#e58383]/60 bg-[#e58383]/10 hover:bg-[#e58383]/20 cursor-pointer'
            }`}
            aria-label={buttonAriaLabel}
            title={buttonTitle}
          >
            {isStopping ? (
              <RefreshCw className="w-3.5 h-3.5 animate-spin shrink-0" aria-hidden="true" />
            ) : (
              <Square className="w-3.5 h-3.5 fill-current shrink-0" aria-hidden="true" />
            )}
            <span className="hidden sm:inline whitespace-nowrap">{buttonText}</span>
          </button>
        ) : (
          <button
            type="button"
            onClick={buttonDisabled ? undefined : onToggleServer}
            disabled={buttonDisabled}
            className={`h-8 px-3 sm:w-[116px] rounded-sm bg-[#60CDFF] text-[#000000] flex items-center justify-center gap-1.5 text-[13px] font-semibold active:scale-[0.98] transition-all duration-100 ease-out focus-visible:ring-2 focus-visible:ring-[#60CDFF] focus-visible:outline-none shrink-0 ${
              buttonDisabled
                ? 'cursor-not-allowed opacity-50'
                : 'hover:bg-[#4CC2FF] active:bg-[#0091E6] cursor-pointer'
            }`}
            aria-label={buttonAriaLabel}
            title={buttonTitle}
          >
            {isStarting ? (
              <RefreshCw className="w-3.5 h-3.5 animate-spin shrink-0" aria-hidden="true" />
            ) : (
              <Play className="w-3.5 h-3.5 fill-current shrink-0" aria-hidden="true" />
            )}
            <span className="hidden sm:inline whitespace-nowrap">{buttonText}</span>
          </button>
        )}
      </div>
    </header>
  );
};
