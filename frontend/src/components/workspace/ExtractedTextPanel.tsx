import React, { useState, useMemo, useEffect, useRef, useCallback } from 'react';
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
  Image as ImageIcon,
} from 'lucide-react';
import {
  isNonTruncationPartial,
  type DocumentItem,
  type ExportFormat,
  type PromptMode,
} from '../../types';
import type { ExportDocumentOptions } from '../../ipc/commands';
import { MarkdownRenderer } from '../renderers/MarkdownRenderer';
import { ExtractionOptionsPopover } from './ExtractionOptionsPopover';
import { ExportModal } from './ExportModal';
import { SegmentedControl } from '../common/SegmentedControl';
import { useOptionalToast } from '../../context/ToastContext';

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
  onExportDocument: (
    doc: DocumentItem,
    format: ExportFormat,
    options?: ExportDocumentOptions
  ) => Promise<boolean> | Promise<void> | void;
  onRunDocumentExtraction: (docId: string, promptMode: PromptMode, dpi: number) => void;
  onCancelExtraction: (docId: string) => void;
}

type PreviewTab = 'formatted' | 'raw';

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
  const [isExportModalOpen, setIsExportModalOpen] = useState(false);
  const [activePreviewTab, setActivePreviewTab] = useState<PreviewTab>('formatted');
  const toast = useOptionalToast()?.toast ?? null;
  const copyTimeoutRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const isMountedRef = useRef(true);

  const handleToggleExtractionOptions = useCallback(() => {
    setShowExtractionOptions((v) => !v);
  }, []);

  const handleCloseExtractionOptions = useCallback(() => {
    setShowExtractionOptions(false);
  }, []);

  const handleCloseExportModal = useCallback(() => {
    setIsExportModalOpen(false);
  }, []);

  useEffect(() => {
    isMountedRef.current = true;
    return () => {
      isMountedRef.current = false;
      if (copyTimeoutRef.current) {
        clearTimeout(copyTimeoutRef.current);
        copyTimeoutRef.current = null;
      }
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
        Object.values(document.pagesData || {}).some(
          (p) => Boolean(p.text && p.text.trim()) || (p.embeddedImageCount ?? 0) > 0
        ))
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
    setIsExportModalOpen(false);
  }, [document?.id, canExportOrCopy]);

  const currentPage = document?.currentPage || 1;
  const processedPages = document?.processedPages || 0;
  const currentPageData = document?.pagesData?.[currentPage];
  const currentPageEmbeddedImageCount = currentPageData?.embeddedImageCount ?? 0;
  const hasCurrentPageEmbeddedImages = currentPageEmbeddedImageCount > 0;
  const figureSummaryText =
    currentPageEmbeddedImageCount === 1
      ? '1 figure extracted for DOCX export'
      : `${currentPageEmbeddedImageCount} figures extracted for DOCX export`;
  const isCurrentPageViewedProcessed = Boolean(
    document &&
      (Boolean(currentPageData) ||
        document.status === 'Done' ||
        document.status === 'Truncated' ||
        currentPage <= processedPages)
  );
  const canTriggerFromEmptyState = Boolean(
    isEngineOnline &&
      !isEmptyState &&
      !isTotalFailure &&
      !isCurrentPageViewedProcessed &&
      !isDocOwnerOfRunningJob &&
      document?.status !== 'Processing' &&
      document?.status !== 'Waiting'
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
    if (!navigator.clipboard?.writeText) {
      toast?.error('Clipboard is unavailable in this environment');
      return;
    }
    try {
      await navigator.clipboard.writeText(currentTextContent);
      if (!isMountedRef.current) return;
      setCopied(true);
      if (copyTimeoutRef.current) clearTimeout(copyTimeoutRef.current);
      copyTimeoutRef.current = setTimeout(() => {
        if (isMountedRef.current) {
          setCopied(false);
        }
        copyTimeoutRef.current = null;
      }, 2000);
    } catch (err) {
      toast?.error(err instanceof Error ? err.message : 'Failed to copy text to clipboard');
    }
  };

  const renderPreviewTabPanel = (showBlankPlaceholder: boolean) =>
    activePreviewTab === 'formatted' ? (
      <div
        id="preview-tabpanel-formatted"
        role="tabpanel"
        aria-labelledby="preview-tab-formatted"
        className="flex-1 min-w-0 [overflow-wrap:anywhere] select-text text-[#E5E5E5] leading-relaxed"
      >
        {showBlankPlaceholder &&
        currentPageData &&
        !currentTextContent.trim() &&
        hasCurrentPageEmbeddedImages ? (
          <div
            role="status"
            className="rounded-xl bg-[#121212] border border-white/[0.06] p-6 my-4 flex flex-col items-center justify-center text-center gap-2"
          >
            <div className="w-9 h-9 rounded-lg bg-[#2563EB]/10 border border-[#2563EB]/25 flex items-center justify-center">
              <ImageIcon className="w-4 h-4 text-[#3B82F6]" aria-hidden="true" />
            </div>
            <p className="text-[13px] font-medium text-[#F3F3F3]">{figureSummaryText}</p>
            <p className="text-xs text-white/55">
              No text detected on this page. Export as Word (DOCX) to include extracted figures.
            </p>
          </div>
        ) : showBlankPlaceholder &&
          currentPageData &&
          !currentTextContent.trim() &&
          currentPageData.status === 'SUCCESS' ? (
          <div className="text-white/55 italic py-12 text-center text-[13px]">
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
    );

  return (
    <section
      aria-label="Extracted text editor"
      className="flex flex-col bg-[#171717] h-full transition-colors"
    >
      <div className="@container min-h-12 px-2.5 @[640px]:px-4 py-1.5 border-b border-white/[0.06] bg-[#171717] flex flex-wrap items-center justify-between gap-1.5 shrink-0 relative z-20">
        <div className="flex flex-wrap items-center gap-1 @[640px]:gap-1.5 min-w-0">
          {canExportOrCopy && document && (
            <button
              type="button"
              onClick={() => setIsExportModalOpen(true)}
              aria-haspopup="dialog"
              aria-label="Export"
              title="Export"
              className="h-8 px-2 @[640px]:px-2.5 text-[#E5E5E5] hover:bg-white/[0.06] font-medium text-xs rounded-md flex items-center gap-1.5 whitespace-nowrap cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none transition-colors"
            >
              <Download className="w-3.5 h-3.5 text-white/60 shrink-0" aria-hidden="true" />
              <span className="hidden @[560px]:inline">Export</span>
            </button>
          )}

          <ExtractionOptionsPopover
            taskMode={taskMode}
            currentDpi={selectedDpi}
            onSelectMode={handleSelectMode}
            onSelectDpi={onDpiChange}
            isOpen={showExtractionOptions}
            onToggleOpen={handleToggleExtractionOptions}
            onClose={handleCloseExtractionOptions}
          />

          {!canTriggerFromEmptyState && (
            <div className="flex items-center gap-1.5 shrink-0">
              {!isEngineOnline ? (
                <button
                  className="h-8 px-2.5 rounded-md text-white/35 cursor-not-allowed font-medium text-xs whitespace-nowrap"
                  disabled
                  type="button"
                  aria-label="Extraction disabled because engine is offline"
                >
                  Extract Document
                </button>
              ) : isEmptyState ? (
                <button
                  className="h-8 px-2.5 text-white/35 rounded-md text-xs font-medium cursor-not-allowed whitespace-nowrap"
                  disabled
                  type="button"
                  aria-label="Extraction disabled because no document is selected"
                >
                  Extract Document
                </button>
              ) : isDocOwnerOfRunningJob ? (
                <button
                  onClick={() => onCancelExtraction(document.id)}
                  className="h-8 px-2 @[640px]:px-2.5 bg-red-500/10 hover:bg-red-500/15 text-red-300 font-medium text-xs rounded-md flex items-center gap-1.5 whitespace-nowrap cursor-pointer focus-visible:ring-2 focus-visible:ring-red-400 focus-visible:outline-none transition-colors"
                  type="button"
                  aria-label="Cancel extraction"
                >
                  <Ban className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
                  <span>
                    Cancel<span className="hidden @[640px]:inline"> extraction</span>
                  </span>
                </button>
              ) : document.status === 'Waiting' ? (
                <div className="flex items-center gap-1">
                  <span className="h-8 px-2.5 bg-[#1E1E1E] text-[#E5E5E5] rounded-md text-xs font-medium flex items-center gap-1.5 whitespace-nowrap">
                    <span className="w-1.5 h-1.5 rounded-full bg-[#2563EB]" />
                    <span>Queued #{document.queuePosition || 1}</span>
                  </span>
                  <button
                    type="button"
                    onClick={() => onCancelExtraction(document.id)}
                    className="h-8 px-2 text-white/55 hover:text-red-400 rounded-md text-xs font-medium whitespace-nowrap cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none transition-colors"
                    aria-label="Cancel queued extraction"
                  >
                    Cancel
                  </button>
                </div>
              ) : isAnotherJobRunning && document.status === 'Not extracted' ? (
                <button
                  onClick={() => onRunDocumentExtraction(document.id, taskMode, selectedDpi)}
                  className="h-8 px-3 bg-[#2563EB] hover:bg-[#1D4ED8] text-white font-medium text-xs rounded-md shadow-cta flex items-center gap-1.5 whitespace-nowrap cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none transition-colors"
                  type="button"
                  aria-label="Add to Queue"
                >
                  <ListPlus className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
                  <span>Add to Queue</span>
                </button>
              ) : (
                <button
                  onClick={() => onRunDocumentExtraction(document.id, taskMode, selectedDpi)}
                  className={`h-8 px-2 @[640px]:px-2.5 rounded-md text-xs font-medium flex items-center gap-1.5 whitespace-nowrap cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none transition-colors ${
                    hasExtractedContent
                      ? 'text-[#E5E5E5] hover:bg-white/[0.06]'
                      : 'bg-[#2563EB] hover:bg-[#1D4ED8] text-white px-3 shadow-cta'
                  }`}
                  type="button"
                  aria-label={hasExtractedContent ? 'Re-extract' : 'Extract Document'}
                >
                  <ScanText
                    className={`w-3.5 h-3.5 shrink-0 ${hasExtractedContent ? 'text-white/60' : ''}`}
                    aria-hidden="true"
                  />
                  <span>{hasExtractedContent ? 'Re-extract' : 'Extract Document'}</span>
                </button>
              )}
            </div>
          )}

          <button
            disabled={!canCopyCurrentPage}
            onClick={handleCopy}
            className={`h-8 px-2 @[640px]:px-2.5 rounded-md text-xs font-medium flex items-center gap-1.5 whitespace-nowrap cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none transition-colors ${
              copied
                ? 'bg-emerald-500/15 text-emerald-400'
                : 'text-[#E5E5E5] hover:bg-white/[0.06] disabled:text-white/30 disabled:hover:bg-transparent disabled:cursor-not-allowed'
            }`}
            type="button"
            title={copied ? 'Copied to clipboard' : 'Copy'}
            aria-label={copied ? 'Copied to clipboard' : 'Copy'}
          >
            {copied ? (
              <>
                <Check className="w-3.5 h-3.5 text-emerald-400 shrink-0" aria-hidden="true" />
                <span>
                  Copied<span className="hidden @[720px]:inline"> to clipboard</span>
                </span>
              </>
            ) : (
              <>
                <Copy className="w-3.5 h-3.5 text-white/60 shrink-0" aria-hidden="true" />
                <span className="hidden @[560px]:inline">Copy</span>
              </>
            )}
          </button>

          <SegmentedControl<PreviewTab>
            options={[
              {
                value: 'formatted',
                id: 'preview-tab-formatted',
                ariaLabel: 'Formatted Preview',
                ariaControls: isTabPanelMounted ? 'preview-tabpanel-formatted' : undefined,
                label: (
                  <>
                    <Layers className="hidden @[560px]:block w-3 h-3 shrink-0" aria-hidden="true" />
                    <span>Formatted</span>
                  </>
                ),
              },
              {
                value: 'raw',
                id: 'preview-tab-raw',
                ariaLabel: 'Raw Markdown',
                ariaControls: isTabPanelMounted ? 'preview-tabpanel-raw' : undefined,
                label: (
                  <>
                    <Code2 className="hidden @[560px]:block w-3 h-3 shrink-0" aria-hidden="true" />
                    <span>Raw</span>
                  </>
                ),
              },
            ]}
            value={activePreviewTab}
            onChange={setActivePreviewTab}
            ariaLabel="Preview display modes"
            role="tablist"
            size="sm"
            trackVariant="base"
            className="ml-0.5 @[640px]:ml-1"
            buttonClassName="px-2 @[640px]:px-2.5"
          />
        </div>

        {toolbarTrailing && (
          <div className="flex items-center gap-1 shrink-0">{toolbarTrailing}</div>
        )}
      </div>

      <div className="flex-1 min-h-0 overflow-y-auto overscroll-contain [scrollbar-gutter:stable] bg-[#171717]">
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
                <div className="w-full max-w-sm rounded-xl bg-[#121212] border border-white/[0.06] shadow-card p-5 flex flex-col items-start gap-4">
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
                        className="h-8 bg-[#2563EB] hover:bg-[#1D4ED8] text-white font-medium px-3.5 rounded-md shadow-cta flex items-center gap-1.5 text-[13px] cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none transition-colors"
                        type="button"
                      >
                        <Download className="w-3.5 h-3.5" aria-hidden="true" />
                        <span>Open Model Setup</span>
                      </button>
                    ) : (
                      <button
                        onClick={onStartEngine}
                        disabled={isTransitioning}
                        className="h-8 bg-[#2563EB] hover:bg-[#1D4ED8] text-white font-medium px-3.5 rounded-md shadow-cta flex items-center gap-1.5 text-[13px] cursor-pointer disabled:opacity-60 disabled:cursor-not-allowed focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none transition-colors"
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
                <div className="w-full max-w-sm rounded-xl bg-red-500/[0.08] border border-red-500/20 shadow-card p-5 flex flex-col items-start gap-3">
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
                    className="mt-1 h-8 px-3.5 bg-[#2563EB] hover:bg-[#1D4ED8] text-white font-medium text-[13px] rounded-md shadow-cta flex items-center gap-1.5 cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none transition-colors"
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
                      : isAnotherJobRunning && document.status === 'Not extracted'
                        ? 'Another document is currently processing. Add this file to the queue.'
                        : hasExtractedContent
                          ? 'This page was not extracted yet. Re-extract to process the full document.'
                          : 'Run OCR to extract text from this document.'}
                </p>
                {canTriggerFromEmptyState && (
                  <button
                    onClick={() => onRunDocumentExtraction(document.id, taskMode, selectedDpi)}
                    className="mt-4 h-8 px-3.5 bg-[#2563EB] hover:bg-[#1D4ED8] text-white font-medium text-[13px] rounded-md shadow-cta flex items-center gap-1.5 cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none transition-colors"
                    type="button"
                    aria-label={
                      isAnotherJobRunning && document.status === 'Not extracted'
                        ? 'Add to Queue'
                        : hasExtractedContent
                          ? 'Re-extract'
                          : 'Extract Document'
                    }
                  >
                    {isAnotherJobRunning && document.status === 'Not extracted' ? (
                      <>
                        <ListPlus className="w-3.5 h-3.5" aria-hidden="true" />
                        <span>Add to Queue</span>
                      </>
                    ) : (
                      <>
                        <ScanText className="w-3.5 h-3.5" aria-hidden="true" />
                        <span>{hasExtractedContent ? 'Re-extract' : 'Extract Document'}</span>
                      </>
                    )}
                  </button>
                )}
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
                    className="text-[11.5px] font-mono tabular-nums text-white/55 shrink-0"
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
                    {currentTextContent.trim().length > 0 && renderPreviewTabPanel(false)}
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
                    {hasCurrentPageEmbeddedImages &&
                      (currentTextContent.trim().length > 0 || activePreviewTab === 'raw') && (
                        <div
                          role="status"
                          className="mb-4 px-3 py-2 rounded-lg bg-[#2563EB]/10 border border-[#2563EB]/25 text-[#93C5FD] text-xs flex items-center gap-2 shrink-0"
                        >
                          <ImageIcon className="w-3.5 h-3.5 text-[#3B82F6] shrink-0" aria-hidden="true" />
                          <span>{figureSummaryText}</span>
                        </div>
                      )}
                    {renderPreviewTabPanel(true)}
                  </>
                )}
              </div>
            )}
          </div>

          {sidePreview}
        </div>
      </div>

      {document && (
        <ExportModal
          isOpen={isExportModalOpen && canExportOrCopy}
          doc={document}
          onClose={handleCloseExportModal}
          onExport={onExportDocument}
        />
      )}
    </section>
  );
};
