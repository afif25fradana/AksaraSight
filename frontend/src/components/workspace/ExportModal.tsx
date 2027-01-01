import React, { useState, useMemo, useEffect, useRef, useCallback } from 'react';
import { createPortal } from 'react-dom';
import { Check, Copy, Download, FileText, Image as ImageIcon, Loader2, X } from 'lucide-react';
import type { DocumentItem, ExportFormat, PageExtraction } from '../../types';
import type { ExportDocumentOptions } from '../../ipc/commands';
import { useFocusTrap } from '../../hooks/useFocusTrap';
import { useOptionalToast } from '../../context/ToastContext';
import { MarkdownRenderer } from '../renderers/MarkdownRenderer';
import { SegmentedControl } from '../common/SegmentedControl';

export interface ExportModalProps {
  isOpen: boolean;
  doc: DocumentItem | null;
  onClose: () => void;
  onExport: (
    doc: DocumentItem,
    format: ExportFormat,
    options?: ExportDocumentOptions
  ) => Promise<boolean> | Promise<void> | void;
}

type ExportScope = 'all' | 'current';

interface FormatCardConfig {
  format: ExportFormat;
  badge: string;
  label: string;
  summary: string;
}

const FORMAT_CARDS: FormatCardConfig[] = [
  {
    format: 'docx',
    badge: 'DOCX',
    label: 'Word',
    summary: 'Formatted Word document with headings, tables, and equations.',
  },
  {
    format: 'md',
    badge: 'MD',
    label: 'Markdown',
    summary: 'Plain Markdown text with headings and formatting.',
  },
];

export const ExportModal: React.FC<ExportModalProps> = ({
  isOpen,
  doc,
  onClose,
  onExport,
}) => {
  const [format, setFormat] = useState<ExportFormat>('docx');
  const [scope, setScope] = useState<ExportScope>('all');
  const [includePageBreaks, setIncludePageBreaks] = useState<boolean>(true);
  const [copied, setCopied] = useState<boolean>(false);
  const [isSaving, setIsSaving] = useState<boolean>(false);

  const toast = useOptionalToast()?.toast ?? null;
  const copyTimeoutRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const savingRef = useRef<boolean>(false);
  const backdropMouseDownRef = useRef<boolean>(false);
  const isMountedRef = useRef<boolean>(true);
  const wasOpenRef = useRef<boolean>(false);
  const lastDocIdRef = useRef<string | null>(null);
  const formatRadioRefs = useRef<Record<ExportFormat, HTMLButtonElement | null>>({
    docx: null,
    md: null,
  });

  useEffect(() => {
    isMountedRef.current = true;
    return () => {
      isMountedRef.current = false;
      if (copyTimeoutRef.current) {
        clearTimeout(copyTimeoutRef.current);
      }
    };
  }, []);

  useEffect(() => {
    const docId = doc?.id ?? null;
    const openedNow = isOpen && !wasOpenRef.current;
    const docChanged = isOpen && docId !== lastDocIdRef.current;

    if (openedNow || docChanged) {
      setFormat('docx');
      setScope('all');
      setIncludePageBreaks(true);
      setCopied(false);
      if (copyTimeoutRef.current) {
        clearTimeout(copyTimeoutRef.current);
        copyTimeoutRef.current = null;
      }
    }

    wasOpenRef.current = isOpen;
    lastDocIdRef.current = docId;
  }, [isOpen, doc?.id]);

  const handleRequestClose = useCallback(() => {
    if (isSaving) return;
    onClose();
  }, [isSaving, onClose]);

  const dialogRef = useFocusTrap<HTMLDivElement>(isOpen && Boolean(doc), handleRequestClose);

  const currentPage = doc?.currentPage || 1;
  const isMultiPage = Boolean(doc && doc.pages > 1);
  const isPageBreaksDisabled = !isMultiPage || scope === 'current';

  const scopedDocxPages = useMemo<PageExtraction[]>(() => {
    if (!isOpen || !doc) return [];
    const pagesMap = doc.pagesData || {};
    const rawEntries = Object.values(pagesMap);

    let candidates: PageExtraction[];
    if (rawEntries.length > 0) {
      candidates = rawEntries
        .filter(
          (p) =>
            (p.status === 'SUCCESS' || p.status === 'PARTIAL') &&
            (p.text.trim().length > 0 || (p.embeddedImageCount ?? 0) > 0)
        )
        .sort((a, b) => a.pageNumber - b.pageNumber);
    } else if (doc.extractedText && doc.extractedText.trim().length > 0) {
      candidates = [
        {
          pageNumber: 1,
          text: doc.extractedText,
          isTruncated: false,
          status: 'SUCCESS',
          latency: 0,
          tokens: 0,
        },
      ];
    } else {
      candidates = [];
    }

    if (scope === 'current') {
      return candidates.filter((p) => p.pageNumber === currentPage);
    }
    return candidates;
  }, [isOpen, doc, scope, currentPage]);

  const scopedTextPages = useMemo<PageExtraction[]>(
    () => scopedDocxPages.filter((p) => p.text.trim().length > 0),
    [scopedDocxPages]
  );

  const scopedPages = format === 'docx' ? scopedDocxPages : scopedTextPages;

  const scopedMarkdown = useMemo(() => {
    if (scopedTextPages.length === 0) return '';
    const separator = includePageBreaks ? '\n\n---\n\n' : '\n\n';
    return scopedTextPages.map((p) => p.text).join(separator);
  }, [scopedTextPages, includePageBreaks]);

  const continuousDocxMarkdown = useMemo(() => {
    if (scopedTextPages.length === 0) return '';
    return scopedTextPages.map((p) => p.text).join('\n\n');
  }, [scopedTextPages]);

  const scopedEmbeddedImageCount = useMemo(
    () => scopedDocxPages.reduce((sum, p) => sum + (p.embeddedImageCount ?? 0), 0),
    [scopedDocxPages]
  );

  const wordCount = useMemo(() => {
    const trimmed = continuousDocxMarkdown.trim();
    if (!trimmed) return 0;
    return trimmed.split(/\s+/).length;
  }, [continuousDocxMarkdown]);

  const hasScopedText = scopedTextPages.length > 0;
  const hasScopedContent = scopedPages.length > 0;
  const formatFigureLabel = (count: number) =>
    count === 1
      ? '1 figure extracted for DOCX export'
      : `${count} figures extracted for DOCX export`;
  const activeFormatConfig =
    FORMAT_CARDS.find((card) => card.format === format) ?? FORMAT_CARDS[0];

  const handleFormatKeyDown = (e: React.KeyboardEvent, index: number) => {
    if (e.key === 'ArrowRight' || e.key === 'ArrowDown') {
      e.preventDefault();
      const next = FORMAT_CARDS[(index + 1) % FORMAT_CARDS.length].format;
      setFormat(next);
      formatRadioRefs.current[next]?.focus();
    } else if (e.key === 'ArrowLeft' || e.key === 'ArrowUp') {
      e.preventDefault();
      const prev = FORMAT_CARDS[(index - 1 + FORMAT_CARDS.length) % FORMAT_CARDS.length].format;
      setFormat(prev);
      formatRadioRefs.current[prev]?.focus();
    }
  };

  const handleCopy = async () => {
    if (!hasScopedText) return;
    if (!navigator.clipboard?.writeText) {
      toast?.error('Clipboard is unavailable in this environment');
      return;
    }
    try {
      await navigator.clipboard.writeText(scopedMarkdown);
      if (!isMountedRef.current) return;
      setCopied(true);
      if (copyTimeoutRef.current) clearTimeout(copyTimeoutRef.current);
      copyTimeoutRef.current = setTimeout(() => {
        if (isMountedRef.current) {
          setCopied(false);
        }
      }, 2000);
    } catch (err) {
      toast?.error(err instanceof Error ? err.message : 'Failed to copy text to clipboard');
    }
  };

  const handleSave = async () => {
    if (!doc || !hasScopedContent || savingRef.current || isSaving) return;
    savingRef.current = true;
    setIsSaving(true);
    try {
      const options: ExportDocumentOptions = {};
      if (scope === 'current') {
        options.pageNumber = currentPage;
      }
      if (!includePageBreaks) {
        options.includePageBreaks = false;
      }
      const hasOptions = Object.keys(options).length > 0;
      const result = await onExport(doc, format, hasOptions ? options : undefined);
      if (isMountedRef.current && result !== false) {
        onClose();
      }
    } finally {
      savingRef.current = false;
      if (isMountedRef.current) {
        setIsSaving(false);
      }
    }
  };

  if (!isOpen || !doc) return null;

  const modalContent = (
    <div
      className="fixed inset-0 z-50 bg-black/75 flex items-center justify-center p-4 animate-modal-backdrop"
      onMouseDown={(e) => {
        backdropMouseDownRef.current = e.target === e.currentTarget;
      }}
      onClick={(e) => {
        const startedOnBackdrop = backdropMouseDownRef.current;
        backdropMouseDownRef.current = false;
        if (startedOnBackdrop && e.target === e.currentTarget) {
          handleRequestClose();
        }
      }}
    >
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-labelledby="export-modal-title"
        tabIndex={-1}
        className="w-full max-w-[900px] max-h-[85vh] bg-[#1E1E1E] border border-white/[0.08] rounded-2xl shadow-modal flex flex-col overflow-hidden animate-modal-window focus:outline-none text-[#F3F3F3]"
      >
        <div className="px-6 pt-5 pb-4 border-b border-white/[0.06] flex items-start justify-between gap-4 shrink-0">
          <div className="min-w-0">
            <h2
              id="export-modal-title"
              className="text-[18px] font-semibold tracking-tight text-[#F3F3F3] leading-snug"
            >
              Export
            </h2>
            <p className="text-[13px] text-white/55 mt-0.5 truncate" title={doc.name}>
              Choose a format and scope for {doc.name}
            </p>
          </div>
          <button
            type="button"
            onClick={handleRequestClose}
            disabled={isSaving}
            aria-label="Close export dialog"
            className="w-8 h-8 rounded-lg text-white/55 hover:text-[#F3F3F3] hover:bg-white/[0.06] flex items-center justify-center shrink-0 cursor-pointer disabled:opacity-40 disabled:cursor-not-allowed focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 transition-colors"
          >
            <X className="w-4 h-4" aria-hidden="true" />
          </button>
        </div>

        <div className="flex-1 min-h-0 grid grid-cols-1 md:grid-cols-[minmax(0,360px)_minmax(0,1fr)] overflow-hidden">
          <div className="p-6 overflow-y-auto overscroll-contain flex flex-col gap-5 bg-[#1E1E1E]">
            <div>
              <p className="text-[11px] font-semibold tracking-wider uppercase text-white/55 mb-2.5">
                FORMAT
              </p>
              <div
                role="radiogroup"
                aria-label="Export format"
                className="grid grid-cols-2 gap-2.5"
              >
                {FORMAT_CARDS.map((card, idx) => {
                  const isSelected = format === card.format;
                  return (
                    <button
                      key={card.format}
                      ref={(el) => {
                        formatRadioRefs.current[card.format] = el;
                      }}
                      type="button"
                      role="radio"
                      aria-checked={isSelected}
                      tabIndex={isSelected ? 0 : -1}
                      onClick={() => setFormat(card.format)}
                      onKeyDown={(e) => handleFormatKeyDown(e, idx)}
                      className={`h-12 px-3.5 rounded-xl border text-left flex items-center gap-2.5 cursor-pointer transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 ${
                        isSelected
                          ? 'border-[#2563EB] bg-[#2563EB]/10 text-[#F3F3F3]'
                          : 'border-white/[0.06] bg-[#121212] text-[#E5E5E5] hover:bg-white/[0.04]'
                      }`}
                    >
                      <span
                        className={`px-1.5 py-0.5 rounded text-[10px] font-semibold tracking-wide font-mono ${
                          isSelected
                            ? 'bg-[#2563EB]/25 text-[#93C5FD]'
                            : 'bg-white/[0.06] text-white/60'
                        }`}
                      >
                        {card.badge}
                      </span>
                      <span className="text-[13px] font-medium truncate">{card.label}</span>
                    </button>
                  );
                })}
              </div>
              <p className="text-[12px] text-white/55 mt-2.5 leading-snug">
                {activeFormatConfig.summary}
              </p>
            </div>

            <div>
              <p className="text-[11px] font-semibold tracking-wider uppercase text-white/55 mb-2.5">
                EXPORT OPTIONS
              </p>
              <div className="bg-[#121212] border border-white/[0.06] rounded-xl shadow-recessed divide-y divide-white/[0.06]">
                <div className="px-4 py-3 flex items-center justify-between gap-3">
                  <span className="text-[13px] font-medium text-[#E5E5E5]">Scope</span>
                  <SegmentedControl<ExportScope>
                    options={[
                      { value: 'all', label: 'All pages' },
                      { value: 'current', label: `Page ${currentPage}` },
                    ]}
                    value={scope}
                    onChange={setScope}
                    ariaLabel="Export scope"
                    role="group"
                    size="sm"
                    trackVariant="elevated"
                    disabled={!isMultiPage}
                  />
                </div>

                <div className="px-4 py-3 flex items-center justify-between gap-3">
                  <div className="min-w-0">
                    <span className="text-[13px] font-medium text-[#E5E5E5] block">
                      Page breaks
                    </span>
                    <span className="text-[11.5px] text-white/55 block">
                      {format === 'docx'
                        ? 'Start each page on a new sheet'
                        : 'Separate pages with --- dividers'}
                    </span>
                  </div>
                  <button
                    type="button"
                    role="switch"
                    aria-checked={includePageBreaks}
                    aria-label="Page breaks"
                    disabled={isPageBreaksDisabled}
                    onClick={() => setIncludePageBreaks((prev) => !prev)}
                    className={`relative inline-flex h-6 w-11 shrink-0 items-center rounded-full transition-colors cursor-pointer disabled:opacity-45 disabled:cursor-not-allowed focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 ${
                      includePageBreaks ? 'bg-[#2563EB]' : 'bg-white/[0.14]'
                    }`}
                  >
                    <span
                      aria-hidden="true"
                      className={`inline-block h-4 w-4 rounded-full bg-white shadow-xs transition-transform ${
                        includePageBreaks ? 'translate-x-6' : 'translate-x-1'
                      }`}
                    />
                  </button>
                </div>
              </div>
            </div>
          </div>

          <div className="bg-[#121212] border-t md:border-t-0 md:border-l border-white/[0.06] p-6 flex flex-col min-h-0 overflow-hidden">
            <div className="flex items-center justify-between gap-3 mb-3 shrink-0">
              <span className="text-[11px] font-semibold tracking-wider uppercase text-white/55">
                PREVIEW
              </span>
              <span className="text-[11.5px] font-mono tabular-nums text-white/55">
                {scopedPages.length} {scopedPages.length === 1 ? 'page' : 'pages'} ·{' '}
                {wordCount.toLocaleString('en-US')} words
              </span>
            </div>

            <div className="flex-1 min-h-[260px] overflow-y-auto overscroll-contain [scrollbar-gutter:stable] pr-1">
              {!hasScopedContent ? (
                <div className="h-full min-h-[240px] rounded-xl border border-white/[0.06] bg-[#171717] flex flex-col items-center justify-center text-center p-6">
                  <FileText className="w-7 h-7 text-white/30 mb-2" aria-hidden="true" />
                  <p className="text-[13px] font-medium text-[#F3F3F3]">
                    {scope === 'current'
                      ? `Page ${currentPage} has no extracted text`
                      : 'No extracted text available'}
                  </p>
                  <p className="text-xs text-white/50 mt-1 max-w-xs">
                    {format === 'md' && scopedEmbeddedImageCount > 0
                      ? 'Markdown export requires text. Switch to Word (DOCX) to export extracted figures.'
                      : scope === 'current'
                        ? 'Switch scope to All pages or select a processed page with text.'
                        : 'Extract this document before exporting.'}
                  </p>
                </div>
              ) : format === 'docx' ? (
                includePageBreaks && scopedPages.length > 1 ? (
                  <div className="flex flex-col gap-4">
                    {scopedPages.map((page, idx) => {
                      const pageFigures = page.embeddedImageCount ?? 0;
                      return (
                        <div
                          key={page.pageNumber}
                          style={{ colorScheme: 'light' }}
                          className={`bg-white text-neutral-900 rounded-xl p-6 shadow-[0_6px_24px_rgba(0,0,0,0.4)]${
                            idx >= 2
                              ? ' [content-visibility:auto] [contain-intrinsic-size:auto_none_auto_640px]'
                              : ''
                          }`}
                        >
                          {pageFigures > 0 && (
                            <div className="mb-3 px-2.5 py-1.5 rounded-md bg-blue-50 border border-blue-200 text-blue-800 text-xs flex items-center gap-1.5">
                              <ImageIcon className="w-3.5 h-3.5 text-blue-600 shrink-0" aria-hidden="true" />
                              <span>{formatFigureLabel(pageFigures)}</span>
                            </div>
                          )}
                          {page.text.trim().length > 0 && (
                            <MarkdownRenderer
                              content={page.text}
                              taskMode={doc.promptMode}
                              variant="paper"
                            />
                          )}
                        </div>
                      );
                    })}
                  </div>
                ) : (
                  <div
                    style={{ colorScheme: 'light' }}
                    className="bg-white text-neutral-900 rounded-xl p-6 shadow-[0_6px_24px_rgba(0,0,0,0.4)]"
                  >
                    {scopedEmbeddedImageCount > 0 && (
                      <div className="mb-3 px-2.5 py-1.5 rounded-md bg-blue-50 border border-blue-200 text-blue-800 text-xs flex items-center gap-1.5">
                        <ImageIcon className="w-3.5 h-3.5 text-blue-600 shrink-0" aria-hidden="true" />
                        <span>{formatFigureLabel(scopedEmbeddedImageCount)}</span>
                      </div>
                    )}
                    {continuousDocxMarkdown.trim().length > 0 && (
                      <MarkdownRenderer
                        content={continuousDocxMarkdown}
                        taskMode={doc.promptMode}
                        variant="paper"
                      />
                    )}
                  </div>
                )
              ) : (
                <pre className="bg-[#171717] border border-white/[0.06] rounded-xl p-5 font-mono text-[12.5px] leading-relaxed text-[#E5E5E5] whitespace-pre-wrap break-words select-text">
                  {scopedMarkdown}
                </pre>
              )}
            </div>
          </div>
        </div>

        <div className="px-6 py-4 border-t border-white/[0.06] bg-[#1E1E1E] flex items-center justify-end gap-2.5 shrink-0">
          <button
            type="button"
            disabled={!hasScopedText}
            onClick={handleCopy}
            className="h-9 px-4 rounded-lg bg-[#1E1E1E] border border-white/[0.08] text-[#E5E5E5] hover:bg-white/[0.06] text-xs font-medium inline-flex items-center gap-1.5 cursor-pointer disabled:opacity-40 disabled:cursor-not-allowed focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 transition-colors"
          >
            {copied ? (
              <>
                <Check className="w-3.5 h-3.5 text-emerald-400" aria-hidden="true" />
                <span className="text-emerald-400">Copied</span>
              </>
            ) : (
              <>
                <Copy className="w-3.5 h-3.5 text-white/65" aria-hidden="true" />
                <span>Copy</span>
              </>
            )}
          </button>

          <button
            type="button"
            disabled={!hasScopedContent || isSaving}
            onClick={handleSave}
            className="h-9 px-4 rounded-lg bg-[#2563EB] hover:bg-[#1D4ED8] text-white text-xs font-medium shadow-cta inline-flex items-center gap-1.5 cursor-pointer disabled:opacity-45 disabled:cursor-not-allowed focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 transition-colors"
          >
            {isSaving ? (
              <>
                <Loader2 className="w-3.5 h-3.5 animate-spin" aria-hidden="true" />
                <span>Saving...</span>
              </>
            ) : (
              <>
                <Download className="w-3.5 h-3.5" aria-hidden="true" />
                <span>Save</span>
              </>
            )}
          </button>
        </div>
      </div>
    </div>
  );

  return createPortal(modalContent, globalThis.document.body);
};
