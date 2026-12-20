import React, { useState, useMemo, useEffect, useRef } from 'react';
import {
  Check,
  Copy,
  Ban,
  ListPlus,
  ScanText,
  AlertTriangle,
  Play,
  FileText,
  AlertCircle,
  Hourglass,
  Layers,
  Code2,
  Download,
  RefreshCw,
  ChevronDown,
} from 'lucide-react';
import {
  isNonTruncationPartial,
  type DocumentItem,
  type ExportFormat,
  type PromptMode,
} from '../../types';
import { MarkdownRenderer } from '../renderers/MarkdownRenderer';
import { ExtractionOptionsPopover } from './ExtractionOptionsPopover';

export interface ExtractedTextPanelProps {
  document: DocumentItem | null;
  runningJobDocId: string | null;
  isEngineOnline: boolean;
  isTransitioning?: boolean;
  isMissingRequiredArtifacts?: boolean;
  onOpenSetup?: () => void;
  selectedDpi: number;
  promptMode?: PromptMode;
  onPromptModeChange?: (mode: PromptMode) => void;
  toolbarTrailing?: React.ReactNode;
  sidePreview?: React.ReactNode;
  onDpiChange: (dpi: number) => void;
  onStartEngine: () => void;
  onOpenSettings: () => void;
  onExportDocument: (doc: DocumentItem, format: ExportFormat) => void;
  onRunDocumentExtraction: (docId: string, promptMode: PromptMode, dpi: number) => void;
  onCancelExtraction: (docId: string) => void;
}

type PreviewTab = 'formatted' | 'raw';

const EXPORT_OPTIONS: { format: ExportFormat; label: string }[] = [
  { format: 'docx', label: 'Word Document (.docx)' },
  { format: 'md', label: 'Markdown (.md)' },
];

export const ExtractedTextPanel: React.FC<ExtractedTextPanelProps> = ({
  document,
  runningJobDocId,
  isEngineOnline,
  isTransitioning = false,
  isMissingRequiredArtifacts = false,
  onOpenSetup,
  selectedDpi,
  promptMode,
  onPromptModeChange,
  toolbarTrailing,
  sidePreview,
  onDpiChange,
  onStartEngine,
  onOpenSettings,
  onExportDocument,
  onRunDocumentExtraction,
  onCancelExtraction,
}) => {
  const [copied, setCopied] = useState(false);
  const [localTaskMode, setLocalTaskMode] = useState<PromptMode>(document?.promptMode ?? 'text');
  const taskMode = promptMode ?? localTaskMode;
  const handleSelectMode = onPromptModeChange ?? setLocalTaskMode;
  const [showExtractionOptions, setShowExtractionOptions] = useState(false);
  const [showExportMenu, setShowExportMenu] = useState(false);
  const [activePreviewTab, setActivePreviewTab] = useState<PreviewTab>('formatted');
  const copyTimeoutRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const exportMenuContainerRef = useRef<HTMLDivElement>(null);
  const exportTriggerRef = useRef<HTMLButtonElement>(null);
  const exportItemRefs = useRef<(HTMLButtonElement | null)[]>([]);
  const tabRefs = useRef<Record<PreviewTab, HTMLButtonElement | null>>({
    formatted: null,
    raw: null,
  });

  const handleTabKeyDown = (e: React.KeyboardEvent, currentTab: PreviewTab) => {
    const tabs: PreviewTab[] = ['formatted', 'raw'];
    const currentIndex = tabs.indexOf(currentTab);
    let nextIndex = -1;

    if (e.key === 'ArrowRight') {
      e.preventDefault();
      nextIndex = (currentIndex + 1) % tabs.length;
    } else if (e.key === 'ArrowLeft') {
      e.preventDefault();
      nextIndex = (currentIndex - 1 + tabs.length) % tabs.length;
    } else if (e.key === 'Home') {
      e.preventDefault();
      nextIndex = 0;
    } else if (e.key === 'End') {
      e.preventDefault();
      nextIndex = tabs.length - 1;
    }

    if (nextIndex !== -1) {
      const nextTab = tabs[nextIndex];
      setActivePreviewTab(nextTab);
      tabRefs.current[nextTab]?.focus();
    }
  };

  useEffect(() => {
    return () => {
      if (copyTimeoutRef.current) clearTimeout(copyTimeoutRef.current);
    };
  }, []);

  useEffect(() => {
    if (promptMode === undefined && document?.promptMode) {
      setLocalTaskMode(document.promptMode);
    }
  }, [promptMode, document?.id, document?.promptMode]);

  const isEmptyState = !document;
  const isDocOwnerOfRunningJob = Boolean(document && runningJobDocId === document.id);
  const isAnotherJobRunning = Boolean(
    runningJobDocId && document && runningJobDocId !== document.id
  );
  const hasExtractedContent = Boolean(
    document &&
      ((document.extractedText && document.extractedText.trim().length > 0) ||
        Object.values(document.pagesData || {}).some((p) => Boolean(p.text && p.text.trim())))
  );
  const isTotalFailure = Boolean(document && document.status === 'Failed' && !hasExtractedContent);
  const nonTruncationPartial = Boolean(document && isNonTruncationPartial(document));
  const canExportOrCopy = Boolean(
    document &&
      !isDocOwnerOfRunningJob &&
      (document.status === 'Done' || document.status === 'Truncated' || hasExtractedContent) &&
      hasExtractedContent
  );

  useEffect(() => {
    setShowExportMenu(false);
  }, [document?.id, canExportOrCopy]);

  useEffect(() => {
    if (!showExportMenu) return;
    const rafId = requestAnimationFrame(() => {
      exportItemRefs.current[0]?.focus();
    });
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        setShowExportMenu(false);
        exportTriggerRef.current?.focus();
      }
    };
    const handleClickOutside = (e: MouseEvent) => {
      if (
        exportMenuContainerRef.current &&
        !exportMenuContainerRef.current.contains(e.target as Node)
      ) {
        setShowExportMenu(false);
      }
    };
    window.addEventListener('keydown', handleKeyDown);
    window.addEventListener('mousedown', handleClickOutside);
    return () => {
      cancelAnimationFrame(rafId);
      window.removeEventListener('keydown', handleKeyDown);
      window.removeEventListener('mousedown', handleClickOutside);
    };
  }, [showExportMenu]);

  const handleExportMenuKeyDown = (e: React.KeyboardEvent, index: number) => {
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      exportItemRefs.current[(index + 1) % EXPORT_OPTIONS.length]?.focus();
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      exportItemRefs.current[(index - 1 + EXPORT_OPTIONS.length) % EXPORT_OPTIONS.length]?.focus();
    } else if (e.key === 'Home') {
      e.preventDefault();
      exportItemRefs.current[0]?.focus();
    } else if (e.key === 'End') {
      e.preventDefault();
      exportItemRefs.current[EXPORT_OPTIONS.length - 1]?.focus();
    }
  };

  const currentPage = document?.currentPage || 1;
  const processedPages = document?.processedPages || 0;
  const currentPageData = document?.pagesData?.[currentPage];
  const isCurrentPageViewedProcessed = Boolean(
    document &&
      (Boolean(currentPageData) ||
        document.status === 'Done' ||
        document.status === 'Truncated' ||
        currentPage <= processedPages)
  );

  const currentTextContent = useMemo(() => {
    if (!document) return '';
    if (currentPageData) return currentPageData.text;
    if (Object.keys(document.pagesData || {}).length > 0) return '';
    return document.extractedText || '';
  }, [document, currentPageData]);

  const canCopyCurrentPage = Boolean(
    document && !isDocOwnerOfRunningJob && currentTextContent.trim().length > 0
  );
  const isPreviewMounted = Boolean(
    (isEngineOnline || hasExtractedContent) &&
      !isEmptyState &&
      !isTotalFailure &&
      isCurrentPageViewedProcessed
  );
  const isFailedEmptyPage = Boolean(
    (currentPageData?.status === 'FAILED' || currentPageData?.error) &&
      currentTextContent.trim().length === 0
  );
  const isTabPanelMounted = Boolean(isPreviewMounted && !isFailedEmptyPage);

  const { charCount, wordCount } = useMemo(() => {
    if (!currentTextContent) return { charCount: 0, wordCount: 0 };
    return {
      charCount: currentTextContent.length,
      wordCount: currentTextContent.trim() ? currentTextContent.trim().split(/\s+/).length : 0,
    };
  }, [currentTextContent]);

  const handleCopy = async () => {
    if (!document || !canCopyCurrentPage) return;
    try {
      await navigator.clipboard.writeText(currentTextContent);
      setCopied(true);
      if (copyTimeoutRef.current) clearTimeout(copyTimeoutRef.current);
      copyTimeoutRef.current = setTimeout(() => setCopied(false), 2000);
    } catch (err) {
      console.error('Copy failed:', err);
    }
  };

  return (
    <section
      aria-label="Extracted text editor"
      className="flex flex-col bg-[#171717] h-full transition-colors"
    >
      <div className="min-h-12 px-4 py-1.5 border-b border-white/[0.06] bg-[#171717] flex flex-wrap items-center justify-between gap-2 shrink-0 relative z-20">
        <div className="flex items-center gap-1.5 min-w-0 shrink-0">
          {canExportOrCopy && document && (
            <div className="relative inline-flex items-center" ref={exportMenuContainerRef}>
              <button
                ref={exportTriggerRef}
                type="button"
                onClick={() => setShowExportMenu((v) => !v)}
                aria-haspopup="menu"
                aria-expanded={showExportMenu}
                className="h-8 px-2.5 text-[#E5E5E5] hover:bg-white/[0.06] font-medium text-xs rounded-md flex items-center gap-1.5 cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none transition-colors"
              >
                <Download className="w-3.5 h-3.5 text-white/60" aria-hidden="true" />
                <span>Export</span>
                <ChevronDown className="w-3 h-3 text-white/45" aria-hidden="true" />
              </button>
              {showExportMenu && (
                <div
                  role="menu"
                  aria-label="Export formats"
                  className="absolute left-0 top-9 w-52 bg-[#1E1E1E] rounded-xl border border-white/[0.08] shadow-[0_8px_24px_rgba(0,0,0,0.45)] py-1 z-30 origin-top-left animate-dropdown"
                >
                  {EXPORT_OPTIONS.map((opt, idx) => (
                    <button
                      key={opt.format}
                      ref={(el) => {
                        exportItemRefs.current[idx] = el;
                      }}
                      type="button"
                      role="menuitem"
                      onClick={() => {
                        setShowExportMenu(false);
                        onExportDocument(document, opt.format);
                      }}
                      onKeyDown={(e) => handleExportMenuKeyDown(e, idx)}
                      className="w-full text-left px-3 py-1.5 text-xs font-medium text-[#E5E5E5] hover:bg-white/[0.06] flex items-center gap-2 cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none transition-colors"
                    >
                      {opt.label}
                    </button>
                  ))}
                </div>
              )}
            </div>
          )}

          <ExtractionOptionsPopover
            taskMode={taskMode}
            currentDpi={selectedDpi}
            onSelectMode={handleSelectMode}
            onSelectDpi={onDpiChange}
            isOpen={showExtractionOptions}
            onToggleOpen={() => setShowExtractionOptions((v) => !v)}
            onClose={() => setShowExtractionOptions(false)}
          />

          <div className="flex items-center gap-1.5 shrink-0">
            {!isEngineOnline ? (
              <button
                className="h-8 px-2.5 rounded-md text-white/35 cursor-not-allowed font-medium text-xs"
                disabled
                type="button"
                aria-label="Extraction disabled because engine is offline"
              >
                Extract Document
              </button>
            ) : isEmptyState ? (
              <button
                className="h-8 px-2.5 text-white/35 rounded-md text-xs font-medium cursor-not-allowed"
                disabled
                type="button"
                aria-label="Extraction disabled because no document is selected"
              >
                Extract Document
              </button>
            ) : isDocOwnerOfRunningJob ? (
              <button
                onClick={() => onCancelExtraction(document.id)}
                className="h-8 px-2.5 bg-red-500/10 hover:bg-red-500/15 text-red-300 font-medium text-xs rounded-md flex items-center gap-1.5 cursor-pointer focus-visible:ring-2 focus-visible:ring-red-400 focus-visible:outline-none transition-colors"
                type="button"
                aria-label="Cancel extraction"
              >
                <Ban className="w-3.5 h-3.5" aria-hidden="true" />
                <span>Cancel extraction</span>
              </button>
            ) : document.status === 'Waiting' ? (
              <div className="flex items-center gap-1">
                <span className="h-8 px-2.5 bg-[#1E1E1E] text-[#E5E5E5] rounded-md text-xs font-medium flex items-center gap-1.5">
                  <span className="w-1.5 h-1.5 rounded-full bg-[#2563EB]" />
                  <span>Queued #{document.queuePosition || 1}</span>
                </span>
                <button
                  type="button"
                  onClick={() => onCancelExtraction(document.id)}
                  className="h-8 px-2 text-white/55 hover:text-red-400 rounded-md text-xs font-medium cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none transition-colors"
                  aria-label="Cancel queued extraction"
                >
                  Cancel
                </button>
              </div>
            ) : isAnotherJobRunning && document.status === 'Not extracted' ? (
              <button
                onClick={() => onRunDocumentExtraction(document.id, taskMode, selectedDpi)}
                className="h-8 px-3 bg-[#2563EB] hover:bg-[#3B82F6] text-white font-medium text-xs rounded-md flex items-center gap-1.5 cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none transition-colors"
                type="button"
                aria-label="Add to Queue"
              >
                <ListPlus className="w-3.5 h-3.5" aria-hidden="true" />
                <span>Add to Queue</span>
              </button>
            ) : (
              <button
                onClick={() => onRunDocumentExtraction(document.id, taskMode, selectedDpi)}
                className={`h-8 px-2.5 rounded-md text-xs font-medium flex items-center gap-1.5 cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none transition-colors ${
                  hasExtractedContent
                    ? 'text-[#E5E5E5] hover:bg-white/[0.06]'
                    : 'bg-[#2563EB] hover:bg-[#3B82F6] text-white px-3'
                }`}
                type="button"
                aria-label={hasExtractedContent ? 'Re-extract' : 'Extract Document'}
              >
                <ScanText
                  className={`w-3.5 h-3.5 ${hasExtractedContent ? 'text-white/60' : ''}`}
                  aria-hidden="true"
                />
                <span>{hasExtractedContent ? 'Re-extract' : 'Extract Document'}</span>
              </button>
            )}
          </div>

          <button
            disabled={!canCopyCurrentPage}
            onClick={handleCopy}
            className={`h-8 px-2.5 rounded-md text-xs font-medium flex items-center gap-1.5 cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none transition-colors ${
              copied
                ? 'bg-emerald-500/15 text-emerald-400'
                : 'text-[#E5E5E5] hover:bg-white/[0.06] disabled:text-white/30 disabled:hover:bg-transparent disabled:cursor-not-allowed'
            }`}
            type="button"
            aria-label={copied ? 'Copied to clipboard' : 'Copy'}
          >
            {copied ? (
              <>
                <Check className="w-3.5 h-3.5 text-emerald-400" aria-hidden="true" />
                <span>Copied to clipboard</span>
              </>
            ) : (
              <>
                <Copy className="w-3.5 h-3.5 text-white/60" aria-hidden="true" />
                <span>Copy</span>
              </>
            )}
          </button>

          <div
            className="inline-flex p-0.5 bg-[#121212] border border-white/[0.06] rounded-lg gap-0.5 ml-1"
            role="tablist"
            aria-label="Preview display modes"
          >
            {(['formatted', 'raw'] as PreviewTab[]).map((tab) => {
              const isSelected = activePreviewTab === tab;
              return (
                <button
                  key={tab}
                  ref={(el) => {
                    tabRefs.current[tab] = el;
                  }}
                  id={`preview-tab-${tab}`}
                  type="button"
                  role="tab"
                  aria-selected={isSelected}
                  aria-label={tab === 'formatted' ? 'Formatted Preview' : 'Raw Markdown'}
                  tabIndex={isSelected ? 0 : -1}
                  aria-controls={isTabPanelMounted ? `preview-tabpanel-${tab}` : undefined}
                  onClick={() => setActivePreviewTab(tab)}
                  onKeyDown={(e) => handleTabKeyDown(e, tab)}
                  className={`h-7 px-2.5 rounded-md text-xs font-medium flex items-center gap-1.5 cursor-pointer transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 ${
                    isSelected ? 'bg-white/[0.09] text-[#F3F3F3]' : 'text-white/50 hover:text-white/80'
                  }`}
                >
                  {tab === 'formatted' ? (
                    <Layers className="w-3 h-3" aria-hidden="true" />
                  ) : (
                    <Code2 className="w-3 h-3" aria-hidden="true" />
                  )}
                  <span>{tab === 'formatted' ? 'Formatted' : 'Raw'}</span>
                </button>
              );
            })}
          </div>
        </div>

        {toolbarTrailing && (
          <div className="flex items-center gap-1 shrink-0">{toolbarTrailing}</div>
        )}
      </div>

      <div className="flex-1 min-h-0 overflow-y-auto bg-[#171717]">
        <div
          className={
            sidePreview
              ? 'flex justify-center gap-6 px-6 pb-12 pt-6 min-h-full'
              : 'flex flex-col min-h-full'
          }
        >
          <div
            className={
              sidePreview
                ? 'flex-1 min-w-0 max-w-[720px] w-full flex flex-col pt-2'
                : 'max-w-[720px] w-full mx-auto px-8 py-8 flex-1 flex flex-col'
            }
          >
            {!isEngineOnline && !hasExtractedContent ? (
              <div className="flex-1 flex flex-col justify-center items-center py-12">
                <div className="w-full max-w-sm rounded-xl bg-[#121212] border border-white/[0.06] p-5 flex flex-col items-start gap-4">
                  <div className="space-y-1.5">
                    <div className="flex items-center gap-2">
                      <span
                        className={`w-2 h-2 rounded-full shrink-0 ${
                          isMissingRequiredArtifacts && onOpenSetup ? 'bg-amber-400' : 'bg-red-400'
                        }`}
                      />
                      <p className="text-sm font-semibold text-[#F3F3F3]">
                        {isMissingRequiredArtifacts && onOpenSetup
                          ? 'Model Setup Required'
                          : 'Local Engine Offline'}
                      </p>
                    </div>
                    <p className="text-[13px] text-white/60 leading-relaxed">
                      {isMissingRequiredArtifacts && onOpenSetup
                        ? 'Required OCR runtime or model weights are not installed. Complete setup before starting the local engine.'
                        : 'The local llama-server backend is not currently running. Start the engine to run document OCR.'}
                    </p>
                  </div>
                  <div className="flex items-center gap-2 pt-1">
                    {isMissingRequiredArtifacts && onOpenSetup ? (
                      <button
                        onClick={onOpenSetup}
                        className="h-8 bg-[#2563EB] hover:bg-[#3B82F6] text-white font-medium px-3.5 rounded-md flex items-center gap-1.5 text-[13px] cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none transition-colors"
                        type="button"
                      >
                        <Download className="w-3.5 h-3.5" aria-hidden="true" />
                        <span>Open Model Setup</span>
                      </button>
                    ) : (
                      <button
                        onClick={onStartEngine}
                        disabled={isTransitioning}
                        className="h-8 bg-[#2563EB] hover:bg-[#3B82F6] text-white font-medium px-3.5 rounded-md flex items-center gap-1.5 text-[13px] cursor-pointer disabled:opacity-60 disabled:cursor-not-allowed focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none transition-colors"
                        type="button"
                      >
                        {isTransitioning ? (
                          <>
                            <RefreshCw className="w-3.5 h-3.5 animate-spin" aria-hidden="true" />
                            <span>Starting...</span>
                          </>
                        ) : (
                          <>
                            <Play className="w-3.5 h-3.5 fill-current" aria-hidden="true" />
                            <span>Start Engine</span>
                          </>
                        )}
                      </button>
                    )}
                    <button
                      onClick={onOpenSettings}
                      className="h-8 hover:bg-white/[0.06] text-[#E5E5E5] font-medium px-3 rounded-md text-[13px] cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none transition-colors"
                      type="button"
                    >
                      Open Settings
                    </button>
                  </div>
                </div>
              </div>
            ) : isEmptyState ? (
              <div className="flex-1 flex flex-col justify-center items-center text-center py-12">
                <FileText className="w-8 h-8 text-white/30 mb-2" aria-hidden="true" />
                <p className="text-sm text-[#F3F3F3] font-medium">No Extracted Content</p>
                <span className="text-xs text-white/50 mt-1">
                  Select a document from the queue and click Extract Document to generate text.
                </span>
              </div>
            ) : isTotalFailure ? (
              <div className="flex-1 flex flex-col justify-center items-center py-12">
                <div className="w-full max-w-sm rounded-xl bg-red-500/[0.08] border border-red-500/20 p-5 flex flex-col items-start gap-3">
                  <div className="flex items-center gap-2">
                    <AlertCircle className="w-5 h-5 text-red-400" aria-hidden="true" />
                    <p className="text-sm font-semibold text-[#F3F3F3]">Extraction Failed</p>
                  </div>
                  <p className="text-[13px] text-red-300 leading-relaxed">
                    {document.statusNote || 'Extraction failed'}
                  </p>
                  <button
                    type="button"
                    onClick={() => onRunDocumentExtraction(document.id, taskMode, selectedDpi)}
                    className="mt-1 h-8 px-3.5 bg-[#2563EB] hover:bg-[#3B82F6] text-white font-medium text-[13px] rounded-md flex items-center gap-1.5 cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none transition-colors"
                    aria-label="Retry extraction"
                  >
                    <Play className="w-3.5 h-3.5 fill-current" aria-hidden="true" />
                    <span>Retry extraction</span>
                  </button>
                </div>
              </div>
            ) : !isCurrentPageViewedProcessed ? (
              <div className="flex-1 flex flex-col justify-center items-center text-center py-16">
                <Hourglass className="w-7 h-7 text-white/35 mx-auto mb-2" aria-hidden="true" />
                <p className="text-sm font-medium text-[#F3F3F3]">
                  Page {currentPage} of {document.pages} not processed yet
                </p>
                <p className="text-xs text-white/50 mt-1">
                  {document.status === 'Processing'
                    ? `Processing page ${Math.min(processedPages + 1, document.pages)} of ${document.pages}...`
                    : document.status === 'Waiting'
                      ? 'Waiting in queue...'
                      : 'Click Extract Document to process this file.'}
                </p>
              </div>
            ) : (
              <div className="flex-1 flex flex-col min-w-0">
                <header className="mb-6 flex items-baseline justify-between gap-3 flex-wrap">
                  <div className="flex items-center gap-2.5 min-w-0">
                    <h1
                      className="text-[22px] font-semibold tracking-tight text-[#F3F3F3] leading-snug truncate"
                      title={document.name}
                    >
                      {document.name}
                    </h1>
                    {document.status === 'Truncated' && (
                      <span className="text-[11px] font-medium text-amber-300 bg-amber-500/10 px-2 py-0.5 rounded-full flex items-center gap-1 shrink-0">
                        <AlertTriangle className="w-3 h-3" aria-hidden="true" />
                        {nonTruncationPartial ? 'Partial extraction' : 'Truncated (token limit)'}
                      </span>
                    )}
                  </div>
                  <span
                    className="text-[11.5px] font-mono tabular-nums text-white/35 shrink-0"
                    aria-label={`${charCount} characters, ${wordCount} words`}
                  >
                    {wordCount.toLocaleString('en-US')} words
                  </span>
                </header>

                {document.status === 'Done' && document.statusNote && (
                  <div
                    role="status"
                    className="mb-4 px-3 py-2 rounded-lg bg-amber-500/[0.08] border border-amber-500/20 text-amber-300 text-xs flex items-center gap-2 shrink-0"
                  >
                    <AlertTriangle className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
                    <span>{document.statusNote}</span>
                  </div>
                )}

                {currentPageData?.status === 'FAILED' || currentPageData?.error ? (
                  <div className="flex-1 flex flex-col gap-4">
                    <div
                      role="alert"
                      className="rounded-lg bg-red-500/[0.08] border border-red-500/20 p-3.5 text-xs text-red-300 flex items-start gap-2.5 shrink-0"
                    >
                      <AlertCircle className="w-4 h-4 text-red-400 shrink-0 mt-0.5" aria-hidden="true" />
                      <div>
                        <p className="font-semibold text-[#F3F3F3]">Page extraction failed</p>
                        <p className="text-red-300 mt-0.5">
                          {currentPageData.error || 'Unknown page extraction error'}
                        </p>
                      </div>
                    </div>
                    {currentTextContent.trim().length > 0 &&
                      (activePreviewTab === 'formatted' ? (
                        <div
                          id="preview-tabpanel-formatted"
                          role="tabpanel"
                          aria-labelledby="preview-tab-formatted"
                          className="flex-1 select-text text-[#E5E5E5] leading-relaxed"
                        >
                          <MarkdownRenderer content={currentTextContent} taskMode={taskMode} />
                        </div>
                      ) : (
                        <div
                          id="preview-tabpanel-raw"
                          role="tabpanel"
                          aria-labelledby="preview-tab-raw"
                          className="flex-1 flex flex-col min-h-[360px]"
                        >
                          <textarea
                            id="ocr-editor"
                            spellCheck={false}
                            readOnly
                            aria-label="OCR extracted text (Raw Markdown)"
                            value={currentTextContent}
                            className="w-full flex-1 min-h-[360px] resize-none p-4 rounded-xl bg-[#121212] text-[#E5E5E5] text-[13px] leading-relaxed font-mono outline-none focus:ring-1 focus:ring-[#3B82F6]/60"
                          />
                        </div>
                      ))}
                  </div>
                ) : (
                  <>
                    {currentPageData?.isTruncated && (
                      <div
                        role="status"
                        className="mb-4 px-3 py-2 rounded-lg bg-amber-500/[0.08] border border-amber-500/20 text-amber-300 text-xs flex items-center gap-2 shrink-0"
                      >
                        <AlertTriangle className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
                        <span>This page was truncated at the token limit.</span>
                      </div>
                    )}
                    {activePreviewTab === 'formatted' ? (
                      <div
                        id="preview-tabpanel-formatted"
                        role="tabpanel"
                        aria-labelledby="preview-tab-formatted"
                        className="flex-1 select-text text-[#E5E5E5] leading-relaxed"
                      >
                        {currentPageData &&
                        !currentTextContent.trim() &&
                        currentPageData.status === 'SUCCESS' ? (
                          <div className="text-white/45 italic py-12 text-center text-[13px]">
                            Blank page — no text detected
                          </div>
                        ) : (
                          <MarkdownRenderer content={currentTextContent} taskMode={taskMode} />
                        )}
                      </div>
                    ) : (
                      <div
                        id="preview-tabpanel-raw"
                        role="tabpanel"
                        aria-labelledby="preview-tab-raw"
                        className="flex-1 flex flex-col min-h-[360px]"
                      >
                        <textarea
                          id="ocr-editor"
                          spellCheck={false}
                          readOnly
                          aria-label="OCR extracted text (Raw Markdown)"
                          value={currentTextContent}
                          className="w-full flex-1 min-h-[360px] resize-none p-4 rounded-xl bg-[#121212] text-[#E5E5E5] text-[13px] leading-relaxed font-mono outline-none focus:ring-1 focus:ring-[#3B82F6]/60"
                        />
                      </div>
                    )}
                  </>
                )}
              </div>
            )}
          </div>

          {sidePreview}
        </div>
      </div>
    </section>
  );
};
