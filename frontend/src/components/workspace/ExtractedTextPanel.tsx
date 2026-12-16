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
import type { DocumentItem, ExportFormat, PromptMode } from '../../types';
import { MarkdownRenderer } from '../renderers/MarkdownRenderer';
import { ExtractionOptionsPopover } from './ExtractionOptionsPopover';
import { isNonTruncationPartial } from './QueueItemRow';

export interface ExtractedTextPanelProps {
  document: DocumentItem | null;
  runningJobDocId: string | null;
  isEngineOnline: boolean;
  isTransitioning?: boolean;
  selectedDpi: number;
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
  selectedDpi,
  onDpiChange,
  onStartEngine,
  onOpenSettings,
  onExportDocument,
  onRunDocumentExtraction,
  onCancelExtraction,
}) => {
  const [copied, setCopied] = useState(false);
  const [taskMode, setTaskMode] = useState<PromptMode>('text');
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
    if (document?.promptMode) setTaskMode(document.promptMode);
  }, [document?.id, document?.promptMode]);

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
      className="flex flex-col bg-[#272727] overflow-hidden h-full transition-colors"
    >
      <div className="h-12 px-4 border-b border-white/8 flex items-center justify-between shrink-0 bg-[#272727]">
        <h2 className="text-[14px] font-semibold text-[#F3F3F3] truncate" title={document?.name}>
          {document ? document.name : 'Extracted Text'}
        </h2>
        {document && isCurrentPageViewedProcessed && (
          <span
            className="text-[12px] font-mono tabular-nums text-[#A6A6A6] bg-white/[0.04] px-2 py-0.5 rounded-sm border border-white/8 shrink-0"
            aria-label={`${charCount} characters, ${wordCount} words`}
          >
            {charCount.toLocaleString('en-US')} characters · {wordCount.toLocaleString('en-US')} words
          </span>
        )}
      </div>

      <div className="p-2.5 px-3 bg-white/[0.02] flex items-center justify-between gap-2 shrink-0">
        <ExtractionOptionsPopover
          taskMode={taskMode}
          currentDpi={selectedDpi}
          onSelectMode={setTaskMode}
          onSelectDpi={onDpiChange}
          isOpen={showExtractionOptions}
          onToggleOpen={() => setShowExtractionOptions((v) => !v)}
          onClose={() => setShowExtractionOptions(false)}
        />

        <div className="flex items-center gap-1.5 shrink-0">
          {!isEngineOnline ? (
            <button
              className="h-8 px-3 rounded-md border border-white/10 text-[#929292] cursor-not-allowed font-medium text-[13px] opacity-60"
              disabled
              type="button"
              aria-label="Extraction disabled because engine is offline"
            >
              Extract Document
            </button>
          ) : isEmptyState ? (
            <button
              className="h-8 px-3.5 bg-white/[0.04] text-[#929292] rounded-md text-[13px] font-medium border border-white/10 cursor-not-allowed"
              disabled
              type="button"
              aria-label="Extraction disabled because no document is selected"
            >
              Extract Document
            </button>
          ) : isDocOwnerOfRunningJob ? (
            <button
              onClick={() => onCancelExtraction(document.id)}
              className="h-8 px-3.5 bg-[#e58383]/15 text-[#e58383] border border-[#e58383]/30 font-semibold text-[13px] rounded-md flex items-center gap-1.5 cursor-pointer focus-visible:ring-2 focus-visible:ring-[#e58383] focus-visible:outline-none transition-colors"
              type="button"
              aria-label="Cancel extraction"
            >
              <Ban className="w-4 h-4" aria-hidden="true" />
              <span>Cancel extraction</span>
            </button>
          ) : document.status === 'Waiting' ? (
            <div className="flex items-center gap-1.5">
              <span className="h-8 px-2.5 bg-white/[0.04] text-[#F3F3F3] rounded-md text-xs font-medium flex items-center gap-1.5 border border-white/8">
                <span className="w-1.5 h-1.5 rounded-full bg-[#60CDFF]" />
                <span>Queued #{document.queuePosition || 1}</span>
              </span>
              <button
                type="button"
                onClick={() => onCancelExtraction(document.id)}
                className="h-8 px-2 text-[#A6A6A6] hover:text-red-400 rounded-md text-xs font-medium cursor-pointer focus-visible:ring-2 focus-visible:ring-[#60CDFF] focus-visible:outline-none transition-colors"
                aria-label="Cancel queued extraction"
              >
                Cancel
              </button>
            </div>
          ) : isAnotherJobRunning && document.status === 'Not extracted' ? (
            <button
              onClick={() => onRunDocumentExtraction(document.id, taskMode, selectedDpi)}
              className="h-8 px-3 bg-[#60CDFF] hover:bg-[#4CC2FF] active:bg-[#0091E6] text-[#000000] font-semibold text-[13px] rounded-md flex items-center gap-1.5 cursor-pointer focus-visible:ring-2 focus-visible:ring-[#60CDFF] focus-visible:outline-none transition-colors"
              type="button"
              aria-label="Add to Queue"
            >
              <ListPlus className="w-4 h-4 text-[#000000]" aria-hidden="true" />
              <span>Add to Queue</span>
            </button>
          ) : (
            <div className="flex items-center gap-2">
              <button
                onClick={() => onRunDocumentExtraction(document.id, taskMode, selectedDpi)}
                className={`h-8 px-3 rounded-md text-[13px] font-semibold flex items-center gap-1.5 cursor-pointer focus-visible:ring-2 focus-visible:ring-[#60CDFF] focus-visible:outline-none transition-colors ${
                  hasExtractedContent
                    ? 'text-[#F3F3F3] bg-white/[0.04] hover:bg-white/[0.08] border border-white/8'
                    : 'bg-[#60CDFF] hover:bg-[#4CC2FF] active:bg-[#0091E6] text-[#000000]'
                }`}
                type="button"
                aria-label={hasExtractedContent ? 'Re-extract' : 'Extract Document'}
              >
                <ScanText className="w-4 h-4" aria-hidden="true" />
                <span>{hasExtractedContent ? 'Re-extract' : 'Extract Document'}</span>
              </button>
              {canExportOrCopy && (
                <div className="relative inline-flex items-center" ref={exportMenuContainerRef}>
                  <button
                    ref={exportTriggerRef}
                    type="button"
                    onClick={() => setShowExportMenu((v) => !v)}
                    aria-haspopup="menu"
                    aria-expanded={showExportMenu}
                    className="h-8 px-3 bg-[#60CDFF] hover:bg-[#4CC2FF] active:bg-[#0091E6] text-[#000000] font-semibold text-[13px] rounded-md flex items-center gap-1.5 cursor-pointer focus-visible:ring-2 focus-visible:ring-[#60CDFF] focus-visible:outline-none transition-colors"
                  >
                    <Download className="w-4 h-4" aria-hidden="true" />
                    <span>Export</span>
                    <ChevronDown className="w-3.5 h-3.5" aria-hidden="true" />
                  </button>
                  {showExportMenu && (
                    <div
                      role="menu"
                      aria-label="Export formats"
                      className="absolute right-0 top-9 w-52 bg-[#2b2b2b] rounded-lg border border-white/10 shadow-[0_8px_16px_rgba(0,0,0,0.36)] py-1 z-30 origin-top-right animate-dropdown"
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
                          className="w-full text-left px-3 py-1.5 text-xs font-medium text-[#F3F3F3] hover:bg-white/[0.08] flex items-center gap-2 cursor-pointer focus-visible:ring-2 focus-visible:ring-[#60CDFF] focus-visible:outline-none transition-colors"
                        >
                          {opt.label}
                        </button>
                      ))}
                    </div>
                  )}
                </div>
              )}
            </div>
          )}
        </div>
      </div>

      <div className="px-3 py-1.5 bg-white/[0.02] flex items-center justify-between shrink-0">
        <div
          className="inline-flex p-0.5 bg-white/[0.04] border border-white/8 rounded-md gap-0.5"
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
                tabIndex={isSelected ? 0 : -1}
                aria-controls={isTabPanelMounted ? `preview-tabpanel-${tab}` : undefined}
                onClick={() => setActivePreviewTab(tab)}
                onKeyDown={(e) => handleTabKeyDown(e, tab)}
                className={`px-2.5 py-1 rounded-md text-xs font-medium flex items-center gap-1.5 cursor-pointer transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#60CDFF] ${
                  isSelected ? 'bg-white/[0.08] text-[#F3F3F3]' : 'text-[#A6A6A6] hover:text-[#F3F3F3]'
                }`}
              >
                {tab === 'formatted' ? (
                  <Layers className="w-3.5 h-3.5" aria-hidden="true" />
                ) : (
                  <Code2 className="w-3.5 h-3.5" aria-hidden="true" />
                )}
                <span>{tab === 'formatted' ? 'Formatted Preview' : 'Raw Markdown'}</span>
              </button>
            );
          })}
        </div>
        {document?.status === 'Truncated' && (
          <span className="text-2xs font-medium text-amber-400 bg-amber-500/10 px-2 py-0.5 rounded-sm flex items-center gap-1 shrink-0">
            <AlertTriangle className="w-3.5 h-3.5" aria-hidden="true" />
            {nonTruncationPartial ? 'Partial extraction' : 'Truncated (token limit)'}
          </span>
        )}
      </div>

      {!isEngineOnline && !hasExtractedContent ? (
        <div className="flex-1 p-6 flex flex-col justify-center items-center overflow-y-auto bg-[#202020] min-h-0">
          <div className="w-full max-w-sm rounded-lg bg-[#272727] border border-red-500/30 p-5 flex flex-col items-start gap-4">
            <div className="space-y-1.5">
              <div className="flex items-center gap-2">
                <span className="w-2 h-2 rounded-full bg-red-400 shrink-0" />
                <p className="text-sm font-semibold text-[#F3F3F3]">Local Engine Offline</p>
              </div>
              <p className="text-[13px] text-[#A6A6A6] leading-relaxed">
                The local llama-server backend is not currently running. Start the engine to run document OCR.
              </p>
            </div>
            <div className="flex items-center gap-3 pt-1">
              <button
                onClick={onStartEngine}
                disabled={isTransitioning}
                className="h-8.5 bg-[#60CDFF] hover:bg-[#4CC2FF] active:bg-[#0091E6] text-[#000000] font-semibold px-4 rounded-md flex items-center gap-1.5 text-[13px] cursor-pointer focus-visible:ring-2 focus-visible:ring-[#60CDFF] focus-visible:outline-none transition-colors"
                type="button"
              >
                {isTransitioning ? (
                  <>
                    <RefreshCw className="w-4 h-4 animate-spin" aria-hidden="true" />
                    <span>Starting...</span>
                  </>
                ) : (
                  <>
                    <Play className="w-4 h-4 fill-current" aria-hidden="true" />
                    <span>Start Engine</span>
                  </>
                )}
              </button>
              <button
                onClick={onOpenSettings}
                className="h-8.5 border border-white/10 bg-white/[0.04] hover:bg-white/[0.08] text-[#F3F3F3] font-medium px-3.5 rounded-md text-[13px] cursor-pointer focus-visible:ring-2 focus-visible:ring-[#60CDFF] focus-visible:outline-none transition-colors"
                type="button"
              >
                Open Settings
              </button>
            </div>
          </div>
        </div>
      ) : isEmptyState ? (
        <div className="flex-1 p-4 flex flex-col min-h-0 bg-[#202020]">
          <div className="flex-1 border border-white/8 rounded-lg bg-[#272727] p-4 flex flex-col justify-center items-center text-center">
            <FileText className="w-8 h-8 text-[#A6A6A6] mb-1" aria-hidden="true" />
            <p className="text-sm text-[#F3F3F3] font-medium">No Extracted Content</p>
            <span className="text-xs text-[#A6A6A6]">
              Select a document from the queue and click Extract Document to generate text.
            </span>
          </div>
        </div>
      ) : isTotalFailure ? (
        <div className="flex-1 p-6 flex flex-col justify-center items-center overflow-y-auto bg-[#202020] min-h-0">
          <div className="w-full max-w-sm rounded-lg bg-red-500/10 border border-red-500/25 p-5 flex flex-col items-start gap-3">
            <div className="flex items-center gap-2">
              <AlertCircle className="w-5 h-5 text-red-400" aria-hidden="true" />
              <p className="text-sm font-semibold text-[#F3F3F3]">Extraction Failed</p>
            </div>
            <p className="text-[13px] text-red-400 leading-relaxed">
              {document.statusNote || 'Extraction failed'}
            </p>
            <button
              type="button"
              onClick={() => onRunDocumentExtraction(document.id, taskMode, selectedDpi)}
              className="mt-1 h-8 px-3.5 bg-[#60CDFF] hover:bg-[#4CC2FF] active:bg-[#0091E6] text-[#000000] font-semibold text-[13px] rounded-md flex items-center gap-1.5 cursor-pointer focus-visible:ring-2 focus-visible:ring-[#60CDFF] focus-visible:outline-none transition-colors"
              aria-label="Retry extraction"
            >
              <Play className="w-3.5 h-3.5 fill-current" aria-hidden="true" />
              <span>Retry extraction</span>
            </button>
          </div>
        </div>
      ) : !isCurrentPageViewedProcessed ? (
        <div className="flex-1 p-6 flex flex-col justify-center items-center overflow-y-auto bg-[#202020] text-center min-h-0">
          <Hourglass className="w-8 h-8 text-[#A6A6A6] mx-auto mb-1" aria-hidden="true" />
          <p className="text-sm font-semibold text-[#F3F3F3]">
            Page {currentPage} of {document.pages} not processed yet
          </p>
          <p className="text-xs text-[#A6A6A6]">
            {document.status === 'Processing'
              ? `Processing page ${Math.min(processedPages + 1, document.pages)} of ${document.pages}...`
              : document.status === 'Waiting'
                ? 'Waiting in queue...'
                : 'Click Extract Document to process this file.'}
          </p>
        </div>
      ) : (
        <div className="flex-1 p-3.5 bg-[#202020] flex flex-col overflow-hidden min-h-0">
          {document.status === 'Done' && document.statusNote && (
            <div
              role="status"
              className="mb-2 px-3 py-1.5 rounded-md bg-amber-500/10 border border-amber-500/25 text-amber-300 text-xs flex items-center gap-2 shrink-0"
            >
              <AlertTriangle className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
              <span>{document.statusNote}</span>
            </div>
          )}
          <div className="py-1 px-3 mb-2 rounded-md text-xs font-mono flex justify-between items-center shrink-0 border bg-white/[0.03] border-white/8 text-[#A6A6A6]">
            <span className="font-medium">
              --- Page {currentPage} of {document.pages} ---
            </span>
            <span className="text-[#60CDFF] text-2xs font-sans font-medium" aria-live="polite">
              {nonTruncationPartial ? 'Partial' : document.status}
            </span>
          </div>
          <div className="flex-1 flex flex-col overflow-hidden min-h-0">
            {currentPageData?.status === 'FAILED' || currentPageData?.error ? (
              <div className="flex-1 flex flex-col gap-2 overflow-hidden min-h-0">
                <div
                  role="alert"
                  className="rounded-md bg-red-500/10 border border-red-500/25 p-3 text-xs text-red-300 flex items-start gap-2 shrink-0"
                >
                  <AlertCircle className="w-4 h-4 text-red-400 shrink-0 mt-0.5" aria-hidden="true" />
                  <div>
                    <p className="font-semibold text-[#F3F3F3]">Page extraction failed</p>
                    <p className="text-red-400 mt-0.5">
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
                      className="flex-1 overflow-y-auto p-3.5 rounded-md border border-white/8 bg-[#202020] select-text text-[#F3F3F3]"
                    >
                      <MarkdownRenderer content={currentTextContent} taskMode={taskMode} />
                    </div>
                  ) : (
                    <div
                      id="preview-tabpanel-raw"
                      role="tabpanel"
                      aria-labelledby="preview-tab-raw"
                      className="flex-1 flex flex-col overflow-hidden min-h-0"
                    >
                      <textarea
                        id="ocr-editor"
                        spellCheck={false}
                        readOnly
                        aria-label="OCR extracted text (Raw Markdown)"
                        value={currentTextContent}
                        className="w-full flex-1 resize-none p-3.5 rounded-md border border-white/8 bg-[#202020] text-[#F3F3F3] text-[13px] font-mono outline-none focus:border-[#60CDFF]"
                      />
                    </div>
                  ))}
              </div>
            ) : (
              <>
                {currentPageData?.isTruncated && (
                  <div
                    role="status"
                    className="mb-2 px-3 py-1.5 rounded-md bg-amber-500/10 border border-amber-500/25 text-amber-300 text-xs flex items-center gap-2 shrink-0"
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
                    className="flex-1 overflow-y-auto p-3.5 rounded-md border border-white/8 bg-[#202020] select-text text-[#F3F3F3]"
                  >
                    {currentPageData &&
                    !currentTextContent.trim() &&
                    currentPageData.status === 'SUCCESS' ? (
                      <div className="text-[#A6A6A6] italic p-4 text-center text-[13px]">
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
                    className="flex-1 flex flex-col overflow-hidden min-h-0"
                  >
                    <textarea
                      id="ocr-editor"
                      spellCheck={false}
                      readOnly
                      aria-label="OCR extracted text (Raw Markdown)"
                      value={currentTextContent}
                      className="w-full flex-1 resize-none p-3.5 rounded-md border border-white/8 bg-[#202020] text-[#F3F3F3] text-[13px] font-mono outline-none focus:border-[#60CDFF]"
                    />
                  </div>
                )}
              </>
            )}
          </div>
        </div>
      )}

      <div className="px-3.5 py-2.5 border-t border-white/8 bg-[#272727] flex items-center justify-between shrink-0">
        <button
          disabled={!canCopyCurrentPage}
          onClick={handleCopy}
          className={`h-8 px-3 rounded-md border text-xs font-medium flex items-center gap-1.5 cursor-pointer focus-visible:ring-2 focus-visible:ring-[#60CDFF] focus-visible:outline-none transition-colors ${
            copied
              ? 'bg-emerald-500/15 border-emerald-500/30 text-emerald-400'
              : 'border-white/10 bg-white/[0.04] hover:bg-white/[0.08] text-[#F3F3F3] disabled:opacity-40 disabled:cursor-not-allowed'
          }`}
          type="button"
          aria-label={copied ? 'Copied to clipboard' : 'Copy'}
        >
          {copied ? (
            <>
              <Check className="w-3.5 h-3.5 text-emerald-400" aria-hidden="true" />
              <span className="font-semibold text-emerald-400">Copied to clipboard</span>
            </>
          ) : (
            <>
              <Copy className="w-3.5 h-3.5 text-[#A6A6A6]" aria-hidden="true" />
              <span>Copy</span>
            </>
          )}
        </button>
        <div className="text-xs text-[#A6A6A6] font-medium select-none flex items-center gap-1.5">
          <span className="w-1.5 h-1.5 rounded-full bg-[#60CDFF]" />
          <span>Read-only output buffer</span>
        </div>
      </div>
    </section>
  );
};
