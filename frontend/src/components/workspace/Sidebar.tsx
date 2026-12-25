import React, { useEffect } from 'react';
import {
  PanelLeftClose,
  PanelLeftOpen,
  Plus,
  Settings,
  Play,
  Square,
  RefreshCw,
} from 'lucide-react';
import {
  isNonTruncationPartial,
  type BackendKind,
  type DocumentItem,
  type ServerStatusInfo,
} from '../../types';
import type { ServerTransitionState } from '../../hooks/useServerStatus';

export type SidebarTab = 'workspace' | 'settings';

export interface SidebarProps {
  activeTab: SidebarTab;
  isCollapsed: boolean;
  documents: DocumentItem[];
  selectedDocId: string | null;
  serverStatus: ServerStatusInfo | null;
  backend: BackendKind;
  isExtracting: boolean;
  isTransitioning?: boolean;
  transitionState?: ServerTransitionState;
  onSelectTab: (tab: SidebarTab) => void;
  onToggleCollapse: () => void;
  onNewDocument: () => void;
  onSelectDoc: (id: string) => void;
  onClearFinished: () => void;
  onRetryDoc: (id: string) => void;
  onRemoveDoc: (id: string) => void;
  onCancelWait: (id: string) => void;
  onToggleServer: () => void;
  onOpenLogsFolder: () => void;
}

const STATUS_CONFIG = {
  READY: {
    label: 'Engine Ready',
    dotClass: 'bg-[#78c697]',
    textClass: 'text-white/70',
  },
  STARTING: {
    label: 'Starting',
    dotClass: 'bg-amber-400',
    textClass: 'text-amber-300',
  },
  ERROR: {
    label: 'Error',
    dotClass: 'bg-red-400',
    textClass: 'text-red-300',
  },
  OFFLINE: {
    label: 'Offline',
    dotClass: 'bg-red-400/80',
    textClass: 'text-white/60',
  },
} as const;

export const Sidebar: React.FC<SidebarProps> = ({
  activeTab,
  isCollapsed,
  documents,
  selectedDocId,
  serverStatus,
  backend,
  isExtracting,
  isTransitioning = false,
  transitionState,
  onSelectTab,
  onToggleCollapse,
  onNewDocument,
  onSelectDoc,
  onClearFinished,
  onRetryDoc,
  onRemoveDoc,
  onCancelWait,
  onToggleServer,
  onOpenLogsFolder,
}) => {
  useEffect(() => {
    const handleGlobalKeyDown = (e: KeyboardEvent) => {
      if (document.querySelector('[aria-modal="true"]')) {
        return;
      }

      const target = e.target as HTMLElement | null;
      if (
        target &&
        (target.tagName === 'INPUT' ||
          target.tagName === 'TEXTAREA' ||
          target.tagName === 'SELECT' ||
          target.isContentEditable ||
          target.getAttribute?.('contenteditable') === 'true' ||
          target.getAttribute?.('contenteditable') === '')
      ) {
        return;
      }

      const isModifier = e.ctrlKey || e.metaKey;
      if (!isModifier) return;

      if (e.shiftKey && e.key.toLowerCase() === 'l') {
        e.preventDefault();
        onOpenLogsFolder();
      } else if (e.key === '1') {
        e.preventDefault();
        onSelectTab('workspace');
      } else if (e.key === ',') {
        e.preventDefault();
        onSelectTab('settings');
      } else if (e.key.toLowerCase() === 'b') {
        e.preventDefault();
        onToggleCollapse();
      }
    };

    window.addEventListener('keydown', handleGlobalKeyDown);
    return () => window.removeEventListener('keydown', handleGlobalKeyDown);
  }, [onSelectTab, onToggleCollapse, onOpenLogsFolder]);

  const status = serverStatus?.status ?? 'OFFLINE';
  const cfg = STATUS_CONFIG[status] ?? STATUS_CONFIG.OFFLINE;
  const isServerRunning = status === 'READY';
  const isStoppable = isServerRunning || status === 'STARTING';
  const isStarting =
    transitionState !== undefined
      ? transitionState === 'starting'
      : !isStoppable && isTransitioning;
  const isStopping =
    transitionState !== undefined
      ? transitionState === 'stopping'
      : isStoppable && isTransitioning;
  const engineButtonDisabled = isStarting || isStopping || isExtracting;

  let engineButtonText = 'Start';
  let engineButtonAriaLabel = 'Start Engine';
  let engineButtonTitle = 'Start local llama-server backend';

  if (isStarting) {
    engineButtonText = 'Starting...';
    engineButtonAriaLabel = 'Starting Engine';
    engineButtonTitle = 'Starting Engine';
  } else if (isStopping) {
    engineButtonText = 'Stopping...';
    engineButtonAriaLabel = 'Stopping Engine';
    engineButtonTitle = 'Stopping Engine';
  } else if (isStoppable) {
    if (isExtracting) {
      engineButtonText = 'Stop';
      engineButtonAriaLabel = 'Stop Engine (Disabled - Extraction in progress)';
      engineButtonTitle = 'Extraction in progress';
    } else {
      engineButtonText = 'Stop';
      engineButtonAriaLabel = 'Stop Engine';
      engineButtonTitle = 'Stop local llama-server';
    }
  } else if (isExtracting) {
    engineButtonTitle = 'Extraction in progress';
  }

  const statusDetailParts = [cfg.label, backend.toUpperCase()];
  if (serverStatus?.pid != null) {
    statusDetailParts.push(`PID ${serverStatus.pid}`);
  }
  if (status === 'ERROR' && serverStatus?.message) {
    statusDetailParts.push(serverStatus.message);
  }
  const statusDetailText = statusDetailParts.join(' · ');

  const finishedCount = documents.filter(
    (d) => d.status === 'Done' || d.status === 'Truncated' || d.status === 'Failed'
  ).length;

  return (
    <nav
      aria-label="Application Navigation"
      className={`bg-[#121212] border-r border-white/[0.06] flex flex-col h-full shrink-0 select-none z-30 transition-[width] duration-200 ease-fluent ${
        isCollapsed ? 'w-[52px]' : 'w-[240px]'
      }`}
    >
      <div
        className={`flex shrink-0 ${
          isCollapsed ? 'flex-col items-center py-2.5 px-1.5 gap-1.5' : 'flex-col px-2.5 pt-2.5 pb-1 gap-1.5'
        }`}
      >
        <div className={`flex items-center gap-2 ${isCollapsed ? 'justify-center' : 'h-8'}`}>
          <button
            type="button"
            onClick={onToggleCollapse}
            aria-expanded={!isCollapsed}
            aria-label={isCollapsed ? 'Expand sidebar' : 'Collapse sidebar'}
            title={isCollapsed ? 'Expand sidebar (Ctrl+B)' : 'Collapse sidebar (Ctrl+B)'}
            className="w-8 h-8 rounded-lg flex items-center justify-center text-white/50 hover:text-[#F3F3F3] hover:bg-white/[0.06] cursor-pointer transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 shrink-0"
          >
            {isCollapsed ? (
              <PanelLeftOpen className="w-4 h-4" aria-hidden="true" />
            ) : (
              <PanelLeftClose className="w-4 h-4" aria-hidden="true" />
            )}
          </button>

          {!isCollapsed && (
            <div className="flex items-center gap-2 min-w-0">
              <svg className="w-4.5 h-4.5 shrink-0" viewBox="0 0 512 512" fill="none" aria-hidden="true">
                <g transform="translate(256 256) scale(1.12) translate(-256 -256)">
                  <circle cx="320.38" cy="258.68" r="48.83" fill="#2563EB" />
                  <path
                    d="M 272.03 265.49 Q 320.38 246.96 368.73 265.49 A 48.83 48.83 0 0 1 272.03 265.49 Z"
                    fill="#3B82F6"
                  />
                  <circle cx="320.40" cy="259.03" r="23.86" fill="#121212" />
                  <circle cx="336.13" cy="243.87" r="11.30" fill="#F3F3F3" />
                  <path
                    d="M 350.20 198.35 C 325.88 194.05 302.30 194.88 278.97 203.67 C 263.93 209.33 250.62 217.85 236.60 225.50 C 220.08 234.51 201.64 242.58 183.06 245.99 C 189.80 229.82 199.00 213.71 207.95 198.50 C 219.18 179.41 231.61 159.93 249.33 146.21 C 246.05 153.59 241.42 161.30 237.73 168.86 C 230.77 183.16 219.49 212.05 218.60 227.52 C 228.53 226.03 239.51 218.49 247.78 212.63 C 250.57 203.04 252.96 193.23 256.32 183.76 C 260.20 172.87 265.31 162.49 270.35 152.10 C 272.89 146.86 275.70 141.73 278.72 136.74 C 281.60 131.99 285.09 128.12 286.26 122.77 C 271.68 112.46 247.54 128.22 235.98 137.79 C 200.08 167.52 180.01 211.57 156.22 250.49 C 148.99 252.07 141.60 252.80 134.33 254.19 C 107.96 259.23 77.09 267.96 60.80 291.15 C 46.67 311.26 45.75 343.75 73.04 353.12 C 77.18 354.54 81.70 355.14 86.07 355.08 C 107.38 354.76 124.17 339.37 137.08 324.05 C 152.74 305.48 162.79 283.40 174.99 262.75 C 192.62 259.08 209.61 255.26 226.20 248.05 C 249.63 237.88 271.53 224.10 296.50 217.78 C 317.48 212.46 340.43 215.30 360.28 223.43 C 375.53 229.68 389.68 239.11 402.18 249.76 C 412.78 258.78 422.76 269.81 427.62 283.08 C 438.24 312.11 422.93 344.67 398.15 360.95 C 346.76 394.71 262.04 376.87 246.84 311.63 C 259.62 317.40 272.18 323.42 285.95 326.66 C 319.84 334.63 353.88 326.77 381.86 306.42 C 390.19 300.35 397.71 293.34 404.32 285.41 C 406.85 282.37 410.36 278.54 411.55 274.70 C 411.82 273.83 411.39 273.07 411.50 272.37 C 410.80 272.49 410.07 271.88 409.17 272.19 C 405.27 273.56 399.69 280.16 396.13 282.90 C 387.40 289.60 378.16 295.38 368.20 300.09 C 323.51 321.19 276.08 311.37 241.26 276.87 C 240.77 267.28 242.92 256.86 241.72 247.70 C 232.59 249.45 222.64 254.54 214.26 258.72 C 210.98 298.05 221.85 338.18 252.90 364.35 C 291.77 397.12 351.95 400.48 397.68 381.41 C 419.51 372.31 439.86 357.17 451.02 335.84 C 465.91 307.41 463.79 277.14 444.97 251.11 C 438.11 241.61 429.20 233.94 420.03 226.76 C 400.48 211.44 367.11 192.40 370.96 163.12 C 371.78 156.88 373.74 150.81 377.83 145.90 C 387.89 133.82 410.69 128.56 423.29 139.78 C 433.11 148.54 432.46 167.05 420.03 173.20 C 412.97 176.70 411.41 173.84 405.14 173.58 C 404.42 173.55 403.78 174.12 403.27 174.14 C 405.12 190.10 424.41 192.49 436.33 185.55 C 460.52 171.46 453.41 136.04 430.43 124.92 C 399.23 109.83 355.51 125.09 345.89 159.71 C 342.06 173.49 345.98 185.42 350.20 198.35 Z M 147.53 266.79 C 136.04 286.80 119.97 312.76 101.59 326.78 C 93.79 332.73 80.55 339.50 71.82 331.28 C 62.18 322.20 69.69 305.42 76.77 297.36 C 92.28 279.70 124.36 267.59 147.53 266.79 Z"
                    fill="#F3F3F3"
                    fillRule="evenodd"
                  />
                </g>
              </svg>
              <span className="text-[14px] font-semibold text-[#F3F3F3] tracking-tight truncate">
                AksaraSight
              </span>
            </div>
          )}
        </div>

        <button
          type="button"
          onClick={onNewDocument}
          title="New document"
          aria-label="New document"
          className={`h-8 rounded-xl hover:bg-white/[0.06] text-white/80 hover:text-[#F3F3F3] text-[13px] font-medium flex items-center gap-2 cursor-pointer transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 ${
            isCollapsed ? 'w-9 justify-center' : 'w-full px-2.5 justify-start'
          }`}
        >
          <Plus className="w-4 h-4 text-white/60 shrink-0" aria-hidden="true" />
          {!isCollapsed && <span>New document</span>}
        </button>
      </div>

      {!isCollapsed && (
        <div className="flex-1 min-h-0 flex flex-col overflow-hidden">
          <div className="px-4 pt-3 pb-1.5 flex items-center justify-between gap-2 shrink-0">
            <span className="text-[11px] font-medium uppercase tracking-wider text-white/55">
              Recents
            </span>
            {finishedCount > 0 && (
              <button
                type="button"
                onClick={onClearFinished}
                className="min-h-7 text-[11px] font-medium text-white/55 hover:text-[#F3F3F3] px-1.5 py-0.5 rounded-md hover:bg-white/[0.06] cursor-pointer transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60"
                title={`Clear ${finishedCount} finished ${finishedCount === 1 ? 'item' : 'items'}`}
              >
                Clear
              </button>
            )}
          </div>

          {documents.length === 0 ? (
            <div className="px-4 py-3 text-[12px] text-white/55">
              No recent documents yet.
            </div>
          ) : (
            <ul
              className="flex-1 overflow-y-auto overscroll-contain px-2 pb-2 space-y-0.5"
              aria-label="Recent documents"
            >
              {documents.map((doc) => {
                const isSelected = activeTab === 'workspace' && doc.id === selectedDocId;
                const progressPercent =
                  doc.pages > 0 && doc.processedPages
                    ? Math.round((doc.processedPages / doc.pages) * 100)
                    : 0;

                let statusLabel: string = doc.status;
                let statusTextClass = 'text-white/55';

                if (doc.status === 'Done') {
                  statusLabel = 'Done';
                  statusTextClass = 'text-[#78c697]/90';
                } else if (doc.status === 'Processing') {
                  statusLabel = `Processing ${doc.processedPages || 0} of ${doc.pages}`;
                  statusTextClass = 'text-[#E5E5E5]';
                } else if (doc.status === 'Waiting') {
                  statusLabel = 'Waiting';
                  statusTextClass = 'text-white/55';
                } else if (doc.status === 'Failed') {
                  statusLabel = 'Failed';
                  statusTextClass = 'text-red-400';
                } else if (doc.status === 'Truncated') {
                  const isPartialOnly = isNonTruncationPartial(doc);
                  statusLabel = `${isPartialOnly ? 'Partial' : 'Truncated'} · ${doc.pages} ${doc.pages === 1 ? 'page' : 'pages'}`;
                  statusTextClass = 'text-amber-400';
                }

                return (
                  <li
                    key={doc.id}
                    className={`group relative rounded-xl transition-colors ${
                      isSelected
                        ? 'bg-white/[0.07] text-[#F3F3F3]'
                        : 'text-white/70 hover:bg-white/[0.04] focus-within:bg-white/[0.04] hover:text-[#F3F3F3]'
                    }`}
                  >
                    <div className="flex items-center gap-2 px-2.5 py-2">
                      <button
                        type="button"
                        aria-current={isSelected ? 'true' : undefined}
                        onClick={() => onSelectDoc(doc.id)}
                        className="flex-1 min-w-0 text-left cursor-pointer rounded-md focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60"
                      >
                        <span
                          className={`block text-[13px] truncate ${
                            isSelected ? 'font-medium text-[#F3F3F3]' : 'font-normal text-white/80 group-hover:text-[#F3F3F3]'
                          }`}
                          title={doc.name}
                        >
                          {doc.name}
                        </span>
                        <span className={`block text-[11px] tabular-nums truncate mt-0.5 ${statusTextClass}`}>
                          {statusLabel}
                        </span>
                      </button>

                      {(doc.status === 'Waiting' || doc.status === 'Failed') && (
                        <div className="flex items-center gap-2 shrink-0">
                          {doc.status === 'Waiting' && (
                            <button
                              type="button"
                              onClick={() => onCancelWait(doc.id)}
                              aria-label={`Cancel wait for ${doc.name}`}
                              className="min-h-7 text-[11px] font-medium text-white/55 hover:text-red-400 px-1.5 py-0.5 rounded-md hover:bg-red-500/10 cursor-pointer transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-red-400"
                            >
                              Cancel wait
                            </button>
                          )}

                          {doc.status === 'Failed' && (
                            <>
                              <button
                                type="button"
                                onClick={() => onRetryDoc(doc.id)}
                                aria-label={`Retry ${doc.name}`}
                                className="min-h-7 text-[11px] font-medium text-red-300 hover:text-[#F3F3F3] px-1.5 py-0.5 rounded-md hover:bg-red-500/15 cursor-pointer transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-red-400"
                              >
                                Retry
                              </button>
                              <button
                                type="button"
                                onClick={() => onRemoveDoc(doc.id)}
                                aria-label={`Remove ${doc.name}`}
                                className="min-h-7 text-[11px] font-medium px-1.5 py-0.5 rounded-md cursor-pointer transition-colors text-red-300/80 hover:text-red-300 hover:bg-red-500/15 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-red-400"
                              >
                                Remove
                              </button>
                            </>
                          )}
                        </div>
                      )}

                      {doc.status !== 'Processing' &&
                        doc.status !== 'Waiting' &&
                        doc.status !== 'Failed' && (
                          <div
                            className={`pointer-events-none absolute inset-y-0 right-0 flex items-center pl-6 pr-2 rounded-r-xl opacity-0 group-hover:opacity-100 group-focus-within:opacity-100 transition-opacity ${
                              isSelected
                                ? 'bg-gradient-to-l from-[#222222] via-[#222222]/95 to-transparent'
                                : 'bg-gradient-to-l from-[#1B1B1B] via-[#1B1B1B]/95 to-transparent'
                            }`}
                          >
                            <button
                              type="button"
                              onClick={() => onRemoveDoc(doc.id)}
                              aria-label={`Remove ${doc.name}`}
                              className="pointer-events-auto min-h-7 text-[11px] font-medium px-1.5 py-0.5 rounded-md cursor-pointer text-white/60 hover:text-red-400 hover:bg-red-500/10 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-red-400 transition-colors"
                            >
                              Remove
                            </button>
                          </div>
                        )}
                    </div>

                    {doc.status === 'Processing' && (
                      <div className="px-2.5 pb-2">
                        <div className="h-1 bg-white/10 rounded-full overflow-hidden relative">
                          <div
                            className="h-full bg-[#2563EB] transition-all duration-300 relative overflow-hidden"
                            style={{ width: `${progressPercent}%` }}
                          >
                            <div className="absolute inset-0 bg-gradient-to-r from-transparent via-white/40 to-transparent animate-shimmer" />
                          </div>
                        </div>
                      </div>
                    )}
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      )}

      <div
        className={`mt-auto border-t border-white/[0.06] shrink-0 flex flex-col gap-1 ${
          isCollapsed ? 'p-1.5 items-center' : 'p-2'
        }`}
      >
        <div
          className={`flex items-center ${
            isCollapsed ? 'flex-col gap-1.5 py-1' : 'justify-between gap-1.5 px-2 h-8'
          }`}
        >
          <div
            role="status"
            aria-live="polite"
            aria-label={statusDetailText}
            title={statusDetailText}
            className="flex items-center gap-2 min-w-0"
          >
            {status === 'STARTING' ? (
              <span className="relative flex h-2 w-2 shrink-0" aria-hidden="true">
                <span className="animate-ping absolute inline-flex h-full w-full rounded-full bg-amber-400 opacity-75" />
                <span className={`relative inline-flex rounded-full h-2 w-2 ${cfg.dotClass}`} />
              </span>
            ) : (
              <span
                className={`inline-block w-2 h-2 rounded-full shrink-0 ${cfg.dotClass}`}
                aria-hidden="true"
              />
            )}
            {!isCollapsed && (
              <span className={`text-[11.5px] font-medium truncate ${cfg.textClass}`}>
                {cfg.label} · {backend.toUpperCase()}
              </span>
            )}
          </div>

          <button
            type="button"
            onClick={engineButtonDisabled ? undefined : onToggleServer}
            disabled={engineButtonDisabled}
            aria-label={engineButtonAriaLabel}
            title={engineButtonTitle}
            className={`rounded-md flex items-center justify-center gap-1 text-[11px] font-medium transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 shrink-0 ${
              isCollapsed ? 'w-9 h-8' : 'h-7 px-2'
            } ${
              engineButtonDisabled
                ? 'text-white/30 cursor-not-allowed'
                : isStoppable
                  ? 'text-white/60 hover:text-red-300 hover:bg-white/[0.06] cursor-pointer'
                  : 'text-[#E5E5E5] hover:text-white hover:underline hover:bg-white/[0.06] cursor-pointer'
            }`}
          >
            {isStarting || isStopping ? (
              <RefreshCw className="w-3 h-3 animate-spin shrink-0" aria-hidden="true" />
            ) : isStoppable ? (
              <Square className="w-2.5 h-2.5 fill-current shrink-0" aria-hidden="true" />
            ) : (
              <Play className="w-2.5 h-2.5 fill-current shrink-0" aria-hidden="true" />
            )}
            {!isCollapsed && <span className="whitespace-nowrap">{engineButtonText}</span>}
          </button>
        </div>

        <button
          type="button"
          onClick={() => onSelectTab('settings')}
          aria-current={activeTab === 'settings' ? 'page' : undefined}
          aria-label="Settings"
          title="Settings (Ctrl+,)"
          className={`h-8 rounded-xl flex items-center gap-2 text-[12.5px] font-medium cursor-pointer transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 ${
            isCollapsed ? 'w-9 justify-center' : 'w-full px-2.5'
          } ${
            activeTab === 'settings'
              ? 'bg-white/[0.07] text-[#F3F3F3]'
              : 'text-white/65 hover:text-[#F3F3F3] hover:bg-white/[0.04]'
          }`}
        >
          <Settings className="w-4 h-4 shrink-0 text-white/55" aria-hidden="true" />
          {!isCollapsed && <span>Settings</span>}
        </button>
      </div>
    </nav>
  );
};
