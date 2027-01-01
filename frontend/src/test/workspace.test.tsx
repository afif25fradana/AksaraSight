import React, { useRef, useState } from 'react';
import { describe, it, expect, vi, afterEach } from 'vitest';
import { render, screen, fireEvent, within, waitFor, act } from '@testing-library/react';
import { Sidebar } from '../components/workspace/Sidebar';
import { IntakeView } from '../components/workspace/IntakeView';
import { DocumentPreviewPanel } from '../components/workspace/DocumentPreviewPanel';
import { ExtractedTextPanel } from '../components/workspace/ExtractedTextPanel';
import { ExtractionOptionsPopover } from '../components/workspace/ExtractionOptionsPopover';
import { ToastContainer } from '../components/common/ToastContainer';
import { ErrorBoundary } from '../components/ErrorBoundary';
import { ToastProvider, useOptionalToast, useToastContext } from '../context/ToastContext';
import { useFocusTrap } from '../hooks/useFocusTrap';
import { resolveNextSelectedDocId } from '../hooks/useExtractionQueue';
import App from '../App';
import type { DocumentItem } from '../types';

const tauriInvokeMock = vi.fn();

vi.mock('@tauri-apps/api/core', () => ({
  invoke: (cmd: string, args?: unknown) => tauriInvokeMock(cmd, args),
}));

vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(async () => () => {}),
}));

vi.mock('@tauri-apps/api/webviewWindow', () => ({
  getCurrentWebviewWindow: () => ({
    onDragDropEvent: async () => () => {},
  }),
}));

vi.mock('@tauri-apps/plugin-dialog', () => ({
  open: vi.fn(),
  save: vi.fn(),
}));

const sampleDoc: DocumentItem = {
  id: 'doc-123',
  name: 'archive.pdf',
  path: 'C:\\docs\\archive.pdf',
  pages: 2,
  processedPages: 1,
  currentPage: 1,
  size: '1.4 MB',
  status: 'Done',
  statusNote: null,
  extractedText: '# Page 1\n\nHello world',
  pagesData: {
    1: {
      pageNumber: 1,
      text: '# Page 1\n\nHello world',
      isTruncated: false,
      error: null,
      status: 'SUCCESS',
      latency: 0.4,
      tokens: 24,
    },
  },
  promptMode: 'text',
  previewImageUrl: 'http://aksara.localhost/preview/doc-123/1?dpi=100',
};

describe('Workspace Components', () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('renders IntakeView without file input, triggers native picker, toggles mode/DPI pills, and shows offline engine note', () => {
    const onOpen = vi.fn();
    const onMode = vi.fn();
    const onDpi = vi.fn();
    const onStartEngine = vi.fn();

    const { container, rerender } = render(
      <IntakeView
        selectedPromptMode="text"
        selectedDpi={100}
        isEngineOnline={false}
        onPromptModeChange={onMode}
        onDpiChange={onDpi}
        onOpenFilesDialog={onOpen}
        onStartEngine={onStartEngine}
      />
    );

    expect(container.querySelector('input[type="file"]')).toBeNull();
    expect(screen.getByRole('heading', { level: 1, name: 'Document Intake' })).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /Drop PDF or image files here/i }));
    expect(onOpen).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole('button', { name: 'Table' }));
    expect(onMode).toHaveBeenCalledWith('table');

    fireEvent.click(screen.getByRole('button', { name: '150 DPI' }));
    expect(onDpi).toHaveBeenCalledWith(150);

    expect(screen.getByText('Local OCR engine is offline.')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Start Engine' }));
    expect(onStartEngine).toHaveBeenCalledTimes(1);

    rerender(
      <IntakeView
        selectedPromptMode="formula"
        selectedDpi={200}
        isDragOver={true}
        isEngineOnline={true}
        onPromptModeChange={onMode}
        onDpiChange={onDpi}
        onOpenFilesDialog={onOpen}
        onStartEngine={onStartEngine}
      />
    );

    expect(screen.queryByText('Local OCR engine is offline.')).toBeNull();
    expect(screen.getByRole('button', { name: 'Formula' })).toHaveAttribute('aria-pressed', 'true');
    expect(screen.getByRole('button', { name: '200 DPI' })).toHaveAttribute('aria-pressed', 'true');
  });

  it('renders DocumentPreviewPanel with aksara.localhost URL, variants, cache-busting Retry, and console.warn on error', () => {
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {});
    const onPageChange = vi.fn();
    const { rerender, container } = render(
      <DocumentPreviewPanel document={sampleDoc} onPageChange={onPageChange} />
    );
    const img = screen.getByAltText('archive.pdf page 1') as HTMLImageElement;
    expect(img.src).toBe('http://aksara.localhost/preview/doc-123/1?dpi=100');
    expect(img).toHaveAttribute('decoding', 'async');
    fireEvent.click(screen.getByRole('button', { name: 'Next' }));
    expect(onPageChange).toHaveBeenCalledWith(2);

    // Simulate image error and Retry cache-busting URL
    fireEvent.error(img);
    expect(warnSpy).toHaveBeenCalled();
    expect(screen.getByText('Preview raster could not be loaded.')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    const retriedImg = screen.getByAltText('archive.pdf page 1') as HTMLImageElement;
    expect(retriedImg.src).toBe('http://aksara.localhost/preview/doc-123/1?dpi=100&retry=1');

    // Compact variant hides zoom controls and exposes headerActions
    rerender(
      <DocumentPreviewPanel
        variant="compact"
        document={sampleDoc}
        onPageChange={onPageChange}
        headerActions={<button type="button">Expand</button>}
      />
    );
    expect(screen.getByRole('button', { name: 'Expand' })).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Zoom in' })).toBeNull();
    expect(screen.getByAltText('archive.pdf page 1')).toHaveAttribute('decoding', 'async');

    // Expanded variant removes max-w-[560px] cap
    rerender(
      <DocumentPreviewPanel
        variant="expanded"
        document={sampleDoc}
        onPageChange={onPageChange}
      />
    );
    expect(container.querySelector('.max-w-\\[560px\\]')).toBeNull();
  });

  it('uses layout-width zoom sizing without transform scale and enforces Zoom Out/In disabled bounds', () => {
    const { container } = render(
      <DocumentPreviewPanel document={sampleDoc} onPageChange={vi.fn()} />
    );

    const zoomOutBtn = screen.getByRole('button', { name: 'Zoom out' });
    const zoomInBtn = screen.getByRole('button', { name: 'Zoom in' });

    expect(zoomOutBtn).toBeEnabled();
    expect(zoomInBtn).toBeEnabled();

    fireEvent.click(zoomInBtn);
    const zoomWrapper = container.querySelector('[style*="width: 125%"]') as HTMLElement | null;
    expect(zoomWrapper).not.toBeNull();
    expect(zoomWrapper?.style.transform).toBe('');
    expect(zoomWrapper?.className).toContain('mx-auto');

    // Step up to 200% bound
    fireEvent.click(zoomInBtn);
    fireEvent.click(zoomInBtn);
    fireEvent.click(zoomInBtn);
    expect(screen.getByLabelText('Current zoom level 200%')).toBeInTheDocument();
    expect(zoomInBtn).toBeDisabled();

    // Reset to Fit then step down to 50% bound
    fireEvent.click(screen.getByRole('button', { name: 'Fit' }));
    expect(zoomInBtn).toBeEnabled();
    fireEvent.click(zoomOutBtn);
    fireEvent.click(zoomOutBtn);
    expect(screen.getByLabelText('Current zoom level 50%')).toBeInTheDocument();
    expect(zoomOutBtn).toBeDisabled();
  });

  it('opens ExportModal via dialog trigger, auto-closes on document or job change, and keeps toolbar quick Copy intact', async () => {
    const onExport = vi.fn().mockResolvedValue(true);
    const writeTextMock = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText: writeTextMock },
    });

    const { rerender } = render(
      <ExtractedTextPanel
        document={sampleDoc}
        runningJobDocId={null}
        isEngineOnline={true}
        selectedDpi={100}
        onDpiChange={vi.fn()}
        onStartEngine={vi.fn()}
        onOpenSettings={vi.fn()}
        onExportDocument={onExport}
        onRunDocumentExtraction={vi.fn()}
        onCancelExtraction={vi.fn()}
      />
    );

    expect(screen.getByRole('tab', { name: /Formatted Preview/i })).toBeInTheDocument();
    expect(screen.getByRole('tab', { name: /Raw Markdown/i })).toBeInTheDocument();
    expect(screen.queryByRole('tab', { name: /JSON/i })).toBeNull();
    expect(screen.queryByRole('button', { name: /Export \.md/i })).toBeNull();

    // Toolbar quick Copy button remains intact
    const toolbarCopyBtn = screen.getByRole('button', { name: 'Copy' });
    fireEvent.click(toolbarCopyBtn);
    await waitFor(() => {
      expect(writeTextMock).toHaveBeenCalledWith(sampleDoc.pagesData[1].text);
      expect(screen.getByRole('button', { name: 'Copied to clipboard' })).toBeInTheDocument();
    });

    const exportTrigger = screen.getByRole('button', { name: /^Export$/i });
    expect(exportTrigger).toHaveAttribute('aria-haspopup', 'dialog');
    expect(screen.queryByRole('dialog')).toBeNull();

    // Open and close ExportModal via Escape
    exportTrigger.focus();
    fireEvent.click(exportTrigger);
    expect(screen.getByRole('dialog')).toBeInTheDocument();
    fireEvent.keyDown(window, { key: 'Escape' });
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(exportTrigger).toHaveFocus();

    // Open and close via Close button
    fireEvent.click(exportTrigger);
    const dialog = screen.getByRole('dialog');
    fireEvent.click(within(dialog).getByRole('button', { name: 'Close export dialog' }));
    expect(screen.queryByRole('dialog')).toBeNull();

    // Auto-close on document.id change
    fireEvent.click(exportTrigger);
    expect(screen.getByRole('dialog')).toBeInTheDocument();
    const otherDoc: DocumentItem = { ...sampleDoc, id: 'doc-456', name: 'other.pdf' };
    rerender(
      <ExtractedTextPanel
        document={otherDoc}
        runningJobDocId={null}
        isEngineOnline={true}
        selectedDpi={100}
        onDpiChange={vi.fn()}
        onStartEngine={vi.fn()}
        onOpenSettings={vi.fn()}
        onExportDocument={onExport}
        onRunDocumentExtraction={vi.fn()}
        onCancelExtraction={vi.fn()}
      />
    );
    expect(screen.queryByRole('dialog')).toBeNull();

    // Auto-close when runningJobDocId switches to active document
    fireEvent.click(screen.getByRole('button', { name: /^Export$/i }));
    expect(screen.getByRole('dialog')).toBeInTheDocument();
    rerender(
      <ExtractedTextPanel
        document={otherDoc}
        runningJobDocId="doc-456"
        isEngineOnline={true}
        selectedDpi={100}
        onDpiChange={vi.fn()}
        onStartEngine={vi.fn()}
        onOpenSettings={vi.fn()}
        onExportDocument={onExport}
        onRunDocumentExtraction={vi.fn()}
        onCancelExtraction={vi.fn()}
      />
    );
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('shows blank/failed page states without falling back to full document text', () => {
    const failedPageDoc: DocumentItem = {
      ...sampleDoc,
      currentPage: 2,
      processedPages: 2,
      pagesData: {
        1: sampleDoc.pagesData[1],
        2: {
          pageNumber: 2,
          text: '',
          isTruncated: false,
          error: 'VLM timeout',
          status: 'FAILED',
          latency: 60,
          tokens: 0,
        },
      },
    };

    const { rerender } = render(
      <ExtractedTextPanel
        document={failedPageDoc}
        runningJobDocId={null}
        isEngineOnline={true}
        selectedDpi={100}
        onDpiChange={vi.fn()}
        onStartEngine={vi.fn()}
        onOpenSettings={vi.fn()}
        onExportDocument={vi.fn()}
        onRunDocumentExtraction={vi.fn()}
        onCancelExtraction={vi.fn()}
      />
    );

    expect(screen.getByRole('alert')).toHaveTextContent('VLM timeout');
    expect(screen.queryByText(/Hello world/)).toBeNull();
    expect(screen.getByRole('button', { name: 'Copy' })).toBeDisabled();

    const blankPageDoc: DocumentItem = {
      ...failedPageDoc,
      pagesData: {
        1: sampleDoc.pagesData[1],
        2: {
          pageNumber: 2,
          text: '',
          isTruncated: false,
          error: null,
          status: 'SUCCESS',
          latency: 0.2,
          tokens: 0,
        },
      },
    };

    rerender(
      <ExtractedTextPanel
        document={blankPageDoc}
        runningJobDocId={null}
        isEngineOnline={true}
        selectedDpi={100}
        onDpiChange={vi.fn()}
        onStartEngine={vi.fn()}
        onOpenSettings={vi.fn()}
        onExportDocument={vi.fn()}
        onRunDocumentExtraction={vi.fn()}
        onCancelExtraction={vi.fn()}
      />
    );

    expect(screen.getByText('Blank page — no text detected')).toBeInTheDocument();
    expect(screen.queryByText(/Hello world/)).toBeNull();
    expect(screen.getByRole('button', { name: 'Copy' })).toBeDisabled();
  });

  it('handles image-only, mixed text+image, and true blank pages with proper export and copy gating', () => {
    const imageOnlyDoc: DocumentItem = {
      ...sampleDoc,
      pages: 1,
      processedPages: 1,
      currentPage: 1,
      extractedText: '',
      pagesData: {
        1: {
          pageNumber: 1,
          text: '',
          isTruncated: false,
          error: null,
          status: 'SUCCESS',
          latency: 0.3,
          tokens: 0,
          embeddedImageCount: 1,
        },
      },
    };

    const { rerender } = render(
      <ExtractedTextPanel
        document={imageOnlyDoc}
        runningJobDocId={null}
        isEngineOnline={true}
        selectedDpi={100}
        onDpiChange={vi.fn()}
        onStartEngine={vi.fn()}
        onOpenSettings={vi.fn()}
        onExportDocument={vi.fn()}
        onRunDocumentExtraction={vi.fn()}
        onCancelExtraction={vi.fn()}
      />
    );

    expect(screen.queryByText('Blank page — no text detected')).toBeNull();
    expect(screen.getByText('1 figure extracted for DOCX export')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: /^Export$/i })).toBeEnabled();
    expect(screen.getByRole('button', { name: 'Copy' })).toBeDisabled();

    const mixedDoc: DocumentItem = {
      ...imageOnlyDoc,
      extractedText: '# Diagram Notes\n\nObserved trend.',
      pagesData: {
        1: {
          ...imageOnlyDoc.pagesData[1],
          text: '# Diagram Notes\n\nObserved trend.',
          tokens: 18,
          embeddedImageCount: 2,
        },
      },
    };

    rerender(
      <ExtractedTextPanel
        document={mixedDoc}
        runningJobDocId={null}
        isEngineOnline={true}
        selectedDpi={100}
        onDpiChange={vi.fn()}
        onStartEngine={vi.fn()}
        onOpenSettings={vi.fn()}
        onExportDocument={vi.fn()}
        onRunDocumentExtraction={vi.fn()}
        onCancelExtraction={vi.fn()}
      />
    );

    expect(screen.getByText('2 figures extracted for DOCX export')).toBeInTheDocument();
    expect(screen.getByText('Observed trend.')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: /^Export$/i })).toBeEnabled();
    expect(screen.getByRole('button', { name: 'Copy' })).toBeEnabled();

    const trueBlankDoc: DocumentItem = {
      ...imageOnlyDoc,
      extractedText: '',
      pagesData: {
        1: {
          ...imageOnlyDoc.pagesData[1],
          text: '',
          embeddedImageCount: 0,
        },
      },
    };

    rerender(
      <ExtractedTextPanel
        document={trueBlankDoc}
        runningJobDocId={null}
        isEngineOnline={true}
        selectedDpi={100}
        onDpiChange={vi.fn()}
        onStartEngine={vi.fn()}
        onOpenSettings={vi.fn()}
        onExportDocument={vi.fn()}
        onRunDocumentExtraction={vi.fn()}
        onCancelExtraction={vi.fn()}
      />
    );

    expect(screen.getByText('Blank page — no text detected')).toBeInTheDocument();
    expect(screen.queryByText(/extracted for DOCX export/)).toBeNull();
    expect(screen.queryByRole('button', { name: /^Export$/i })).toBeNull();
    expect(screen.getByRole('button', { name: 'Copy' })).toBeDisabled();
  });

  it('displays accurate Not extracted and Processing page copy and handles cached preview images', () => {
    const notExtractedDoc: DocumentItem = {
      ...sampleDoc,
      status: 'Not extracted',
      processedPages: 0,
      currentPage: 1,
      extractedText: '',
      pagesData: {},
    };

    const onRunDocumentExtraction = vi.fn();

    const { rerender } = render(
      <ExtractedTextPanel
        document={notExtractedDoc}
        runningJobDocId={null}
        isEngineOnline={true}
        selectedDpi={100}
        onDpiChange={vi.fn()}
        onStartEngine={vi.fn()}
        onOpenSettings={vi.fn()}
        onExportDocument={vi.fn()}
        onRunDocumentExtraction={onRunDocumentExtraction}
        onCancelExtraction={vi.fn()}
      />
    );

    expect(screen.getByText('Run OCR to extract text from this document.')).toBeInTheDocument();
    expect(screen.queryByText('Waiting in queue...')).toBeNull();
    const emptyStateContainer = screen.getByText('Page 1 of 2 not processed yet').parentElement!;
    expect(within(emptyStateContainer).getByRole('button', { name: 'Extract Document' })).toBeInTheDocument();
    const extractButtons = screen.getAllByRole('button', { name: 'Extract Document' });
    expect(extractButtons).toHaveLength(1);
    fireEvent.click(extractButtons[0]);
    expect(onRunDocumentExtraction).toHaveBeenCalledWith('doc-123', 'text', 100);

    const partialUnprocessedPageDoc: DocumentItem = {
      ...sampleDoc,
      status: 'Not extracted',
      processedPages: 1,
      currentPage: 2,
      extractedText: 'Page 1 content',
      pagesData: {
        1: {
          pageNumber: 1,
          text: 'Page 1 content',
          status: 'SUCCESS',
          isTruncated: false,
          latency: 0.4,
          tokens: 12,
        },
      },
    };

    rerender(
      <ExtractedTextPanel
        document={partialUnprocessedPageDoc}
        runningJobDocId={null}
        isEngineOnline={true}
        selectedDpi={100}
        onDpiChange={vi.fn()}
        onStartEngine={vi.fn()}
        onOpenSettings={vi.fn()}
        onExportDocument={vi.fn()}
        onRunDocumentExtraction={onRunDocumentExtraction}
        onCancelExtraction={vi.fn()}
      />
    );

    expect(
      screen.getByText('This page was not extracted yet. Re-extract to process the full document.')
    ).toBeInTheDocument();
    const reextractButtons = screen.getAllByRole('button', { name: 'Re-extract' });
    expect(reextractButtons).toHaveLength(1);
    expect(screen.queryByRole('button', { name: 'Extract Document' })).toBeNull();
    fireEvent.click(reextractButtons[0]);
    expect(onRunDocumentExtraction).toHaveBeenCalledTimes(2);

    const processingDoc: DocumentItem = {
      ...notExtractedDoc,
      status: 'Processing',
      processedPages: 0,
    };

    rerender(
      <ExtractedTextPanel
        document={processingDoc}
        runningJobDocId="doc-123"
        isEngineOnline={true}
        selectedDpi={100}
        onDpiChange={vi.fn()}
        onStartEngine={vi.fn()}
        onOpenSettings={vi.fn()}
        onExportDocument={vi.fn()}
        onRunDocumentExtraction={onRunDocumentExtraction}
        onCancelExtraction={vi.fn()}
      />
    );

    expect(screen.getByText('Processing page 1 of 2...')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Extract Document' })).toBeNull();

    vi.spyOn(HTMLImageElement.prototype, 'complete', 'get').mockReturnValue(true);
    vi.spyOn(HTMLImageElement.prototype, 'naturalWidth', 'get').mockReturnValue(800);

    render(<DocumentPreviewPanel document={sampleDoc} onPageChange={vi.fn()} />);
    const img = screen.getByAltText('archive.pdf page 1');
    expect(img.className).toContain('opacity-100');
    expect(img.className).not.toContain('opacity-0');
  });

  it('renders Sidebar Recents statuses, actions, keyboard shortcuts, and Engine status/controls accurately', () => {
    const onSelectTab = vi.fn();
    const onToggleCollapse = vi.fn();
    const onNewDocument = vi.fn();
    const onSelectDoc = vi.fn();
    const onClearFinished = vi.fn();
    const onRetryDoc = vi.fn();
    const onRemoveDoc = vi.fn();
    const onCancelWait = vi.fn();
    const onToggleServer = vi.fn();
    const onOpenLogsFolder = vi.fn();

    const truncatedDoc: DocumentItem = {
      ...sampleDoc,
      id: 'doc-trunc',
      name: 'truncated.pdf',
      status: 'Truncated',
      statusNote: 'Output reached max token limit',
      pagesData: {
        1: { ...sampleDoc.pagesData[1], isTruncated: true },
      },
    };
    const partialDoc: DocumentItem = {
      ...sampleDoc,
      id: 'doc-partial',
      name: 'partial.pdf',
      status: 'Truncated',
      statusNote: 'Some pages were truncated or partially extracted',
      pagesData: {
        1: { ...sampleDoc.pagesData[1], isTruncated: false, status: 'PARTIAL', error: 'Timeout' },
      },
    };
    const processingDoc: DocumentItem = {
      ...sampleDoc,
      id: 'doc-proc',
      name: 'running.pdf',
      status: 'Processing',
      processedPages: 1,
      pages: 2,
    };
    const waitingDoc: DocumentItem = {
      ...sampleDoc,
      id: 'doc-wait',
      name: 'queued.pdf',
      status: 'Waiting',
      queuePosition: 1,
    };
    const failedDoc: DocumentItem = {
      ...sampleDoc,
      id: 'doc-fail',
      name: 'failed.pdf',
      status: 'Failed',
      statusNote: 'Engine exited unexpectedly',
    };

    const docs = [truncatedDoc, partialDoc, processingDoc, waitingDoc, failedDoc];

    const { container, rerender } = render(
      <Sidebar
        activeTab="workspace"
        isCollapsed={false}
        documents={docs}
        selectedDocId="doc-proc"
        serverStatus={{
          status: 'READY',
          message: 'Ready',
          endpoint: 'http://127.0.0.1:8080/v1',
          pid: 4242,
          recent_logs: [],
        }}
        backend="cuda"
        isExtracting={true}
        isTransitioning={false}
        onSelectTab={onSelectTab}
        onToggleCollapse={onToggleCollapse}
        onNewDocument={onNewDocument}
        onSelectDoc={onSelectDoc}
        onClearFinished={onClearFinished}
        onRetryDoc={onRetryDoc}
        onRemoveDoc={onRemoveDoc}
        onCancelWait={onCancelWait}
        onToggleServer={onToggleServer}
        onOpenLogsFolder={onOpenLogsFolder}
      />
    );

    expect(screen.getByText('Truncated · 2 pages')).toBeInTheDocument();
    expect(screen.getByText('Partial · 2 pages')).toBeInTheDocument();
    expect(screen.getByText('Processing 1 of 2')).toBeInTheDocument();
    expect(screen.getByText('Waiting')).toBeInTheDocument();
    expect(screen.getByText('Failed')).toBeInTheDocument();
    expect(container.querySelector('.animate-shimmer')).not.toBeNull();
    expect(screen.queryByLabelText(/VRAM/i)).toBeNull();

    const statusRegion = screen.getByRole('status');
    expect(statusRegion).toHaveAttribute('aria-label', expect.stringContaining('PID 4242'));
    expect(statusRegion).toHaveAttribute('aria-label', expect.stringContaining('CUDA'));

    const lockedStopBtn = screen.getByRole('button', {
      name: 'Stop Engine (Disabled - Extraction in progress)',
    });
    expect(lockedStopBtn).toBeDisabled();

    fireEvent.click(screen.getByRole('button', { name: 'Clear' }));
    expect(onClearFinished).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole('button', { name: 'Cancel wait for queued.pdf' }));
    expect(onCancelWait).toHaveBeenCalledWith('doc-wait');

    fireEvent.click(screen.getByRole('button', { name: 'Retry failed.pdf' }));
    expect(onRetryDoc).toHaveBeenCalledWith('doc-fail');

    fireEvent.click(screen.getByRole('button', { name: 'Remove failed.pdf' }));
    expect(onRemoveDoc).toHaveBeenCalledWith('doc-fail');
    expect(onSelectDoc).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole('button', { name: 'New document' }));
    expect(onNewDocument).toHaveBeenCalledTimes(1);

    // Keyboard shortcuts
    fireEvent.keyDown(window, { key: '1', ctrlKey: true });
    expect(onSelectTab).toHaveBeenCalledWith('workspace');
    fireEvent.keyDown(window, { key: ',', ctrlKey: true });
    expect(onSelectTab).toHaveBeenCalledWith('settings');
    fireEvent.keyDown(window, { key: 'b', ctrlKey: true });
    expect(onToggleCollapse).toHaveBeenCalledTimes(1);
    fireEvent.keyDown(window, { key: 'L', ctrlKey: true, shiftKey: true });
    expect(onOpenLogsFolder).toHaveBeenCalledTimes(1);

    // Shortcuts ignored inside inputs
    const input = document.createElement('input');
    document.body.appendChild(input);
    input.focus();
    fireEvent.keyDown(input, { key: 'b', ctrlKey: true });
    expect(onToggleCollapse).toHaveBeenCalledTimes(1);
    document.body.removeChild(input);

    // STARTING state: Stop button is enabled when not transitioning, disabled when stopping
    rerender(
      <Sidebar
        activeTab="workspace"
        isCollapsed={true}
        documents={docs}
        selectedDocId={null}
        serverStatus={{
          status: 'STARTING',
          message: 'Starting...',
          endpoint: 'http://127.0.0.1:8080/v1',
          pid: null,
          recent_logs: [],
        }}
        backend="cuda"
        isExtracting={false}
        isTransitioning={false}
        onSelectTab={onSelectTab}
        onToggleCollapse={onToggleCollapse}
        onNewDocument={onNewDocument}
        onSelectDoc={onSelectDoc}
        onClearFinished={onClearFinished}
        onRetryDoc={onRetryDoc}
        onRemoveDoc={onRemoveDoc}
        onCancelWait={onCancelWait}
        onToggleServer={onToggleServer}
        onOpenLogsFolder={onOpenLogsFolder}
      />
    );
    expect(screen.queryByText('Recents')).toBeNull();
    expect(screen.getByRole('button', { name: 'New document' })).toBeInTheDocument();
    const stopStartingBtn = screen.getByRole('button', { name: 'Stop Engine' });
    expect(stopStartingBtn).toBeEnabled();
    fireEvent.click(stopStartingBtn);
    expect(onToggleServer).toHaveBeenCalledTimes(1);

    rerender(
      <Sidebar
        activeTab="workspace"
        isCollapsed={true}
        documents={docs}
        selectedDocId={null}
        serverStatus={{
          status: 'STARTING',
          message: 'Starting...',
          endpoint: 'http://127.0.0.1:8080/v1',
          pid: null,
          recent_logs: [],
        }}
        backend="cuda"
        isExtracting={false}
        isTransitioning={true}
        onSelectTab={onSelectTab}
        onToggleCollapse={onToggleCollapse}
        onNewDocument={onNewDocument}
        onSelectDoc={onSelectDoc}
        onClearFinished={onClearFinished}
        onRetryDoc={onRetryDoc}
        onRemoveDoc={onRemoveDoc}
        onCancelWait={onCancelWait}
        onToggleServer={onToggleServer}
        onOpenLogsFolder={onOpenLogsFolder}
      />
    );
    expect(screen.getByRole('button', { name: 'Stopping Engine' })).toBeDisabled();

    // READY stopping state + ERROR message tooltip
    rerender(
      <Sidebar
        activeTab="workspace"
        isCollapsed={false}
        documents={[]}
        selectedDocId={null}
        serverStatus={{
          status: 'READY',
          message: 'Ready',
          endpoint: 'http://127.0.0.1:8080/v1',
          pid: 1001,
          recent_logs: [],
        }}
        backend="vulkan"
        isExtracting={false}
        isTransitioning={true}
        onSelectTab={onSelectTab}
        onToggleCollapse={onToggleCollapse}
        onNewDocument={onNewDocument}
        onSelectDoc={onSelectDoc}
        onClearFinished={onClearFinished}
        onRetryDoc={onRetryDoc}
        onRemoveDoc={onRemoveDoc}
        onCancelWait={onCancelWait}
        onToggleServer={onToggleServer}
        onOpenLogsFolder={onOpenLogsFolder}
      />
    );
    expect(screen.getByRole('button', { name: 'Stopping Engine' })).toBeDisabled();
    expect(screen.queryByRole('button', { name: 'Clear' })).toBeNull();

    rerender(
      <Sidebar
        activeTab="workspace"
        isCollapsed={false}
        documents={[]}
        selectedDocId={null}
        serverStatus={{
          status: 'ERROR',
          message: 'CUDA OOM crash',
          endpoint: 'http://127.0.0.1:8080/v1',
          pid: null,
          recent_logs: [],
        }}
        backend="cuda"
        isExtracting={false}
        isTransitioning={false}
        onSelectTab={onSelectTab}
        onToggleCollapse={onToggleCollapse}
        onNewDocument={onNewDocument}
        onSelectDoc={onSelectDoc}
        onClearFinished={onClearFinished}
        onRetryDoc={onRetryDoc}
        onRemoveDoc={onRemoveDoc}
        onCancelWait={onCancelWait}
        onToggleServer={onToggleServer}
        onOpenLogsFolder={onOpenLogsFolder}
      />
    );
    expect(screen.getByRole('status')).toHaveAttribute(
      'title',
      expect.stringContaining('CUDA OOM crash')
    );
    expect(screen.getByRole('button', { name: 'Start Engine' })).toBeEnabled();
  });

  it('respects explicit transitionState prop in Sidebar even when serverStatus is intermediate or stale', () => {
    const noop = vi.fn();
    const { rerender } = render(
      <Sidebar
        activeTab="workspace"
        isCollapsed={false}
        documents={[]}
        selectedDocId={null}
        serverStatus={{
          status: 'STARTING',
          message: 'Starting...',
          endpoint: 'http://127.0.0.1:8080/v1',
          pid: null,
          recent_logs: [],
        }}
        backend="cuda"
        isExtracting={false}
        isTransitioning={true}
        transitionState="starting"
        onSelectTab={noop}
        onToggleCollapse={noop}
        onNewDocument={noop}
        onSelectDoc={noop}
        onClearFinished={noop}
        onRetryDoc={noop}
        onRemoveDoc={noop}
        onCancelWait={noop}
        onToggleServer={noop}
        onOpenLogsFolder={noop}
      />
    );

    const startingBtn = screen.getByRole('button', { name: 'Starting Engine' });
    expect(startingBtn).toBeDisabled();
    expect(startingBtn).toHaveTextContent('Starting...');
    expect(startingBtn).not.toHaveTextContent('Stopping...');

    rerender(
      <Sidebar
        activeTab="workspace"
        isCollapsed={false}
        documents={[]}
        selectedDocId={null}
        serverStatus={{
          status: 'OFFLINE',
          message: 'Offline',
          endpoint: 'http://127.0.0.1:8080/v1',
          pid: null,
          recent_logs: [],
        }}
        backend="cuda"
        isExtracting={false}
        isTransitioning={true}
        transitionState="stopping"
        onSelectTab={noop}
        onToggleCollapse={noop}
        onNewDocument={noop}
        onSelectDoc={noop}
        onClearFinished={noop}
        onRetryDoc={noop}
        onRemoveDoc={noop}
        onCancelWait={noop}
        onToggleServer={noop}
        onOpenLogsFolder={noop}
      />
    );

    const stoppingBtn = screen.getByRole('button', { name: 'Stopping Engine' });
    expect(stoppingBtn).toBeDisabled();
    expect(stoppingBtn).toHaveTextContent('Stopping...');
    expect(stoppingBtn).not.toHaveTextContent('Starting...');
  });

  it('supports keyboard navigation, Escape focus return, Recommended badge, and Syncs with Settings in ExtractionOptionsPopover', () => {
    const onClose = vi.fn();
    render(
      <ExtractionOptionsPopover
        taskMode="text"
        currentDpi={150}
        onSelectMode={vi.fn()}
        onSelectDpi={vi.fn()}
        isOpen={true}
        onToggleOpen={vi.fn()}
        onClose={onClose}
      />
    );

    expect(screen.getByText('Syncs with Settings')).toBeInTheDocument();

    const modeGroup = screen.getByRole('radiogroup', { name: 'Extraction Target Modes' });
    const modeRadios = within(modeGroup).getAllByRole('radio');
    expect(modeRadios).toHaveLength(3);

    modeRadios[0].focus();
    fireEvent.keyDown(modeRadios[0], { key: 'ArrowDown' });
    expect(modeRadios[1]).toHaveFocus();
    fireEvent.keyDown(modeRadios[1], { key: 'ArrowUp' });
    expect(modeRadios[0]).toHaveFocus();
    fireEvent.keyDown(modeRadios[0], { key: 'End' });
    expect(modeRadios[2]).toHaveFocus();
    fireEvent.keyDown(modeRadios[2], { key: 'Home' });
    expect(modeRadios[0]).toHaveFocus();

    const resGroup = screen.getByRole('radiogroup', { name: 'Scan Detail Resolution' });
    const resRadios = within(resGroup).getAllByRole('radio');
    expect(resRadios[1]).toHaveTextContent('High Detail (150 DPI)');
    expect(within(resRadios[1]).getByText('Recommended')).toBeInTheDocument();

    resRadios[0].focus();
    fireEvent.keyDown(resRadios[0], { key: 'ArrowDown' });
    expect(resRadios[1]).toHaveFocus();
    fireEvent.keyDown(resRadios[1], { key: 'End' });
    expect(resRadios[2]).toHaveFocus();
    fireEvent.keyDown(resRadios[2], { key: 'Home' });
    expect(resRadios[0]).toHaveFocus();
    fireEvent.keyDown(resRadios[0], { key: 'ArrowUp' });
    expect(resRadios[2]).toHaveFocus();

    fireEvent.keyDown(window, { key: 'Escape' });
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(screen.getByRole('button', { name: 'Extraction Options' })).toHaveFocus();
  });

  it('supports Arrow/Home/End tablist navigation across 2 tabs and Add to Queue in ExtractedTextPanel', () => {
    const onRunDocumentExtraction = vi.fn();
    const notExtractedDoc: DocumentItem = {
      ...sampleDoc,
      id: 'doc-queued-target',
      status: 'Not extracted',
      processedPages: 0,
      extractedText: '',
      pagesData: {},
    };

    const { rerender } = render(
      <ExtractedTextPanel
        document={sampleDoc}
        runningJobDocId={null}
        isEngineOnline={true}
        selectedDpi={150}
        onDpiChange={vi.fn()}
        onStartEngine={vi.fn()}
        onOpenSettings={vi.fn()}
        onExportDocument={vi.fn()}
        onRunDocumentExtraction={onRunDocumentExtraction}
        onCancelExtraction={vi.fn()}
      />
    );

    const tablist = screen.getByRole('tablist', { name: 'Preview display modes' });
    const tabs = within(tablist).getAllByRole('tab');
    expect(tabs).toHaveLength(2);

    const [formattedTab, rawTab] = tabs;
    expect(formattedTab).toHaveAttribute('aria-selected', 'true');
    expect(rawTab).toHaveAttribute('aria-selected', 'false');

    formattedTab.focus();
    fireEvent.keyDown(formattedTab, { key: 'ArrowRight' });
    expect(rawTab).toHaveAttribute('aria-selected', 'true');
    expect(rawTab).toHaveFocus();
    expect(screen.getByRole('textbox', { name: /Raw Markdown/i })).toBeInTheDocument();

    fireEvent.keyDown(rawTab, { key: 'ArrowLeft' });
    expect(formattedTab).toHaveAttribute('aria-selected', 'true');
    expect(formattedTab).toHaveFocus();

    fireEvent.keyDown(formattedTab, { key: 'End' });
    expect(rawTab).toHaveAttribute('aria-selected', 'true');
    expect(rawTab).toHaveFocus();

    fireEvent.keyDown(rawTab, { key: 'Home' });
    expect(formattedTab).toHaveAttribute('aria-selected', 'true');
    expect(formattedTab).toHaveFocus();

    rerender(
      <ExtractedTextPanel
        document={notExtractedDoc}
        runningJobDocId="doc-other"
        isEngineOnline={true}
        selectedDpi={150}
        onDpiChange={vi.fn()}
        onStartEngine={vi.fn()}
        onOpenSettings={vi.fn()}
        onExportDocument={vi.fn()}
        onRunDocumentExtraction={onRunDocumentExtraction}
        onCancelExtraction={vi.fn()}
      />
    );

    fireEvent.click(screen.getByRole('button', { name: 'Add to Queue' }));
    expect(onRunDocumentExtraction).toHaveBeenCalledWith('doc-queued-target', 'text', 150);
  });

  it('renders height-locked disabled toolbar in DocumentPreviewPanel empty state', () => {
    render(<DocumentPreviewPanel document={null} onPageChange={vi.fn()} />);

    const emptySection = screen.getByLabelText('Document preview empty');
    const toolbar = emptySection.querySelector('.h-11');
    expect(toolbar).not.toBeNull();
    expect(within(emptySection).getByText('0 of 0')).toBeInTheDocument();
    expect(within(emptySection).getByText('Previous')).toBeInTheDocument();
    expect(within(emptySection).getByText('Next')).toBeInTheDocument();
    expect(within(emptySection).getByText('Fit')).toBeInTheDocument();
    expect(within(emptySection).queryAllByRole('button')).toHaveLength(0);
  });

  it('guards useFocusTrap Escape handler against defaultPrevented events and restores focus on close', () => {
    function TrapHarness() {
      const [open, setOpen] = useState(false);
      const triggerRef = useRef<HTMLButtonElement>(null);
      const trapRef = useFocusTrap<HTMLDivElement>(open, () => setOpen(false));
      return (
        <div>
          <button ref={triggerRef} type="button" onClick={() => setOpen(true)}>
            Open Dialog
          </button>
          {open && (
            <div ref={trapRef} role="dialog" aria-modal="true" tabIndex={-1}>
              <button type="button" onClick={() => setOpen(false)}>
                Close Dialog
              </button>
            </div>
          )}
        </div>
      );
    }

    render(<TrapHarness />);
    const trigger = screen.getByRole('button', { name: 'Open Dialog' });
    trigger.focus();
    fireEvent.click(trigger);
    expect(screen.getByRole('dialog')).toBeInTheDocument();

    const preventedEvent = new KeyboardEvent('keydown', { key: 'Escape', cancelable: true });
    preventedEvent.preventDefault();
    window.dispatchEvent(preventedEvent);
    expect(screen.getByRole('dialog')).toBeInTheDocument();

    fireEvent.keyDown(window, { key: 'Escape' });
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(trigger).toHaveFocus();
  });

  it('preserves explicit Intake View (null) in resolveNextSelectedDocId across background queue updates', () => {
    const docs = [sampleDoc, { ...sampleDoc, id: 'doc-456', name: 'second.pdf' }];
    // Explicit Intake View stays null on background updates
    expect(resolveNextSelectedDocId(null, docs, false)).toBeNull();
    // Initial hydration auto-selects first doc when available
    expect(resolveNextSelectedDocId(null, docs, true)).toBe('doc-123');
    // Keeps current selection if still present
    expect(resolveNextSelectedDocId('doc-456', docs, false)).toBe('doc-456');
    // Falls back to first doc if selected doc was removed
    expect(resolveNextSelectedDocId('doc-removed', docs, false)).toBe('doc-123');
    // Falls back to null when queue becomes empty
    expect(resolveNextSelectedDocId('doc-123', [], false)).toBeNull();
  });

  it('ignores Sidebar global shortcuts when an aria-modal dialog is open and renders non-nested Recents buttons', () => {
    const onSelectTab = vi.fn();
    const onToggleCollapse = vi.fn();
    const onSelectDoc = vi.fn();
    const onRemoveDoc = vi.fn();

    render(
      <>
        <Sidebar
          activeTab="workspace"
          isCollapsed={false}
          documents={[sampleDoc]}
          selectedDocId={sampleDoc.id}
          serverStatus={{
            status: 'READY',
            message: 'Ready',
            endpoint: 'http://127.0.0.1:8080/v1',
            pid: 1001,
            recent_logs: [],
          }}
          backend="cuda"
          isExtracting={false}
          onSelectTab={onSelectTab}
          onToggleCollapse={onToggleCollapse}
          onNewDocument={vi.fn()}
          onSelectDoc={onSelectDoc}
          onClearFinished={vi.fn()}
          onRetryDoc={vi.fn()}
          onRemoveDoc={onRemoveDoc}
          onCancelWait={vi.fn()}
          onToggleServer={vi.fn()}
          onOpenLogsFolder={vi.fn()}
        />
        <div role="dialog" aria-modal="true" aria-label="Mock Modal">
          Modal content
        </div>
      </>
    );

    fireEvent.keyDown(window, { key: ',', ctrlKey: true });
    fireEvent.keyDown(window, { key: 'b', ctrlKey: true });
    expect(onSelectTab).not.toHaveBeenCalled();
    expect(onToggleCollapse).not.toHaveBeenCalled();

    const list = screen.getByRole('list', { name: 'Recent documents' });
    expect(list.tagName).toBe('UL');
    const items = within(list).getAllByRole('listitem');
    expect(items).toHaveLength(1);
    expect(items[0].tagName).toBe('LI');
    expect(items[0]).not.toHaveAttribute('tabindex');

    const buttons = within(items[0]).getAllByRole('button');
    expect(buttons.length).toBeGreaterThanOrEqual(2);
    for (const btn of buttons) {
      expect(btn.parentElement?.closest('button')).toBeNull();
    }

    fireEvent.click(buttons[0]);
    expect(onSelectDoc).toHaveBeenCalledWith(sampleDoc.id);
    fireEvent.click(within(items[0]).getByRole('button', { name: `Remove ${sampleDoc.name}` }));
    expect(onRemoveDoc).toHaveBeenCalledWith(sampleDoc.id);
  });

  it('skips hidden, aria-hidden, and inert nodes in useFocusTrap and ignores detached triggers on cleanup', () => {
    function ComplexTrapHarness() {
      const [open, setOpen] = useState(false);
      const [showTrigger, setShowTrigger] = useState(true);
      const trapRef = useFocusTrap<HTMLDivElement>(open, () => setOpen(false));
      return (
        <div>
          {showTrigger && (
            <button type="button" onClick={() => setOpen(true)}>
              Launch Trap
            </button>
          )}
          <button type="button" onClick={() => setShowTrigger(false)}>
            Detach Trigger
          </button>
          {open && (
            <div ref={trapRef} role="dialog" aria-modal="true" tabIndex={-1}>
              <button type="button">First Visible</button>
              <button type="button" style={{ display: 'none' }}>
                Display None
              </button>
              <div aria-hidden="true">
                <button type="button">Aria Hidden Child</button>
              </div>
              <div inert={true}>
                <button type="button">Inert Child</button>
              </div>
              <button type="button" onClick={() => setOpen(false)}>
                Last Visible
              </button>
            </div>
          )}
        </div>
      );
    }

    render(<ComplexTrapHarness />);
    const trigger = screen.getByRole('button', { name: 'Launch Trap' });
    const triggerFocusSpy = vi.spyOn(trigger, 'focus');
    trigger.focus();
    triggerFocusSpy.mockClear();

    fireEvent.click(trigger);

    const firstVisible = screen.getByRole('button', { name: 'First Visible' });
    const lastVisible = screen.getByRole('button', { name: 'Last Visible' });

    lastVisible.focus();
    fireEvent.keyDown(window, { key: 'Tab' });
    expect(firstVisible).toHaveFocus();

    fireEvent.keyDown(window, { key: 'Tab', shiftKey: true });
    expect(lastVisible).toHaveFocus();

    // Detach original trigger before closing modal
    fireEvent.click(screen.getByRole('button', { name: 'Detach Trigger' }));
    expect(trigger.isConnected).toBe(false);

    fireEvent.click(lastVisible);
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(triggerFocusSpy).not.toHaveBeenCalled();
  });

  it('keeps ToastContainer aria-live region mounted when empty and isolates action-only toast consumers from re-renders', () => {
    const actionConsumerRenders = vi.fn();
    const optionalConsumerRenders = vi.fn();
    let triggerToast!: (msg: string) => void;

    const ActionConsumer = React.memo(function ActionConsumer() {
      actionConsumerRenders();
      const { toast } = useToastContext();
      triggerToast = (msg: string) => toast.info(msg);
      return <div data-testid="action-consumer">ready</div>;
    });

    const OptionalConsumer = React.memo(function OptionalConsumer() {
      optionalConsumerRenders();
      useOptionalToast();
      return <div data-testid="optional-consumer">ready</div>;
    });

    render(
      <ToastProvider>
        <ActionConsumer />
        <OptionalConsumer />
        <ToastContainer />
      </ToastProvider>
    );

    const liveRegion = screen.getByRole('region', { name: 'Notifications' });
    expect(liveRegion).toBeInTheDocument();
    expect(liveRegion).toHaveAttribute('aria-live', 'polite');

    expect(actionConsumerRenders).toHaveBeenCalledTimes(1);
    expect(optionalConsumerRenders).toHaveBeenCalledTimes(1);

    act(() => {
      triggerToast('Background update');
    });

    expect(screen.getByText('Background update')).toBeInTheDocument();
    expect(actionConsumerRenders).toHaveBeenCalledTimes(1);
    expect(optionalConsumerRenders).toHaveBeenCalledTimes(1);
  });

  it('does not trap Tab in non-modal ExtractionOptionsPopover and keeps resolution radiogroup tabbable for non-preset DPI', () => {
    render(
      <ExtractionOptionsPopover
        taskMode="text"
        currentDpi={300}
        onSelectMode={vi.fn()}
        onSelectDpi={vi.fn()}
        isOpen={true}
        onToggleOpen={vi.fn()}
        onClose={vi.fn()}
      />
    );

    const modeGroup = screen.getByRole('radiogroup', { name: 'Extraction Target Modes' });
    const modeRadios = within(modeGroup).getAllByRole('radio');
    const resGroup = screen.getByRole('radiogroup', { name: 'Scan Detail Resolution' });
    const resRadios = within(resGroup).getAllByRole('radio');

    // Non-preset DPI still leaves first resolution option focusable via Tab
    expect(resRadios[0]).toHaveAttribute('tabindex', '0');

    const shiftTabEvent = new KeyboardEvent('keydown', {
      key: 'Tab',
      shiftKey: true,
      bubbles: true,
      cancelable: true,
    });
    modeRadios[0].dispatchEvent(shiftTabEvent);
    expect(shiftTabEvent.defaultPrevented).toBe(false);

    const tabEvent = new KeyboardEvent('keydown', {
      key: 'Tab',
      bubbles: true,
      cancelable: true,
    });
    resRadios[0].dispatchEvent(tabEvent);
    expect(tabEvent.defaultPrevented).toBe(false);
  });

  it('surfaces error toast on ExtractedTextPanel clipboard failure and clears pending copy timeout on unmount', async () => {
    const writeTextMock = vi.fn().mockRejectedValueOnce(new Error('Clipboard blocked'));
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText: writeTextMock },
    });

    const { unmount } = render(
      <ToastProvider>
        <ExtractedTextPanel
          document={sampleDoc}
          runningJobDocId={null}
          isEngineOnline={true}
          selectedDpi={100}
          onDpiChange={vi.fn()}
          onStartEngine={vi.fn()}
          onOpenSettings={vi.fn()}
          onExportDocument={vi.fn()}
          onRunDocumentExtraction={vi.fn()}
          onCancelExtraction={vi.fn()}
        />
        <ToastContainer />
      </ToastProvider>
    );

    fireEvent.click(screen.getByRole('button', { name: 'Copy' }));
    await waitFor(() => {
      expect(screen.getByText('Clipboard blocked')).toBeInTheDocument();
    });

    unmount();

    vi.useFakeTimers();
    const resolveWriteMock = vi.fn().mockResolvedValueOnce(undefined);
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText: resolveWriteMock },
    });

    const { unmount: unmountSecond } = render(
      <ToastProvider>
        <ExtractedTextPanel
          document={sampleDoc}
          runningJobDocId={null}
          isEngineOnline={true}
          selectedDpi={100}
          onDpiChange={vi.fn()}
          onStartEngine={vi.fn()}
          onOpenSettings={vi.fn()}
          onExportDocument={vi.fn()}
          onRunDocumentExtraction={vi.fn()}
          onCancelExtraction={vi.fn()}
        />
      </ToastProvider>
    );

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Copy' }));
      await Promise.resolve();
    });

    expect(vi.getTimerCount()).toBe(1);
    unmountSecond();
    expect(vi.getTimerCount()).toBe(0);
    vi.useRealTimers();
  });

  it('skips MemoizedExtractedTextPanel re-render when unrelated toast notifications update', () => {
    const panelRenderSpy = vi.fn();
    const MemoPanel = React.memo(function InstrumentedExtractedTextPanel(
      props: React.ComponentProps<typeof ExtractedTextPanel>
    ) {
      panelRenderSpy();
      return <ExtractedTextPanel {...props} />;
    });

    const stableHandlers = {
      onDpiChange: vi.fn(),
      onStartEngine: vi.fn(),
      onOpenSettings: vi.fn(),
      onExportDocument: vi.fn(),
      onRunDocumentExtraction: vi.fn(),
      onCancelExtraction: vi.fn(),
    };

    let notify!: () => void;
    function ToastTrigger() {
      const { toast } = useToastContext();
      notify = () => toast.info('Unrelated notification');
      return null;
    }

    render(
      <ToastProvider>
        <ToastTrigger />
        <MemoPanel
          document={sampleDoc}
          runningJobDocId={null}
          isEngineOnline={true}
          selectedDpi={100}
          {...stableHandlers}
        />
        <ToastContainer />
      </ToastProvider>
    );

    expect(panelRenderSpy).toHaveBeenCalledTimes(1);

    act(() => {
      notify();
    });

    expect(screen.getByText('Unrelated notification')).toBeInTheDocument();
    expect(panelRenderSpy).toHaveBeenCalledTimes(1);
  });

  it('renders ErrorBoundary fallback UI on child throw and recovers on Retry Component', () => {
    const errorSpy = vi.spyOn(console, 'error').mockImplementation(() => {});
    let shouldThrow = true;

    function FaultyChild() {
      if (shouldThrow) {
        throw new Error('Synthetic render crash');
      }
      return <div>Recovered workspace</div>;
    }

    render(
      <ErrorBoundary>
        <FaultyChild />
      </ErrorBoundary>
    );

    expect(screen.getByRole('heading', { name: 'Something went wrong' })).toBeInTheDocument();
    expect(screen.getByText('Synthetic render crash')).toBeInTheDocument();
    expect(errorSpy).toHaveBeenCalled();

    shouldThrow = false;
    fireEvent.click(screen.getByRole('button', { name: 'Retry Component' }));
    expect(screen.getByText('Recovered workspace')).toBeInTheDocument();
  });

  it('guards App Lightbox against drag-release onto backdrop and marks background landmarks inert', async () => {
    tauriInvokeMock.mockImplementation((cmd: string) => {
      switch (cmd) {
        case 'get_settings':
          return Promise.resolve({
            backend: 'cuda',
            dpi: 100,
            prompt_mode: 'text',
            two_stage_layout: true,
            port: 8080,
            max_tokens: 4096,
            max_image_dimension: 2048,
            timeout_secs: 60,
            max_retries: 2,
          });
        case 'detect_hardware_default':
          return Promise.resolve({
            gpu_name: 'RTX 4070',
            vram_mb: 12288,
            driver_version: '560.94',
            cuda_supported: true,
            recommended_backend: 'cuda',
          });
        case 'get_download_status':
          return Promise.resolve({
            runtime_installed: { cuda: true, vulkan: false, cpu: false },
            active_backend: 'cuda',
            vlm_installed: true,
            vlm_corrupt: null,
            layout_installed: true,
            layout_corrupt: null,
            active_downloads: {},
          });
        case 'get_server_status':
          return Promise.resolve({
            status: 'READY',
            message: 'Ready',
            endpoint: 'http://127.0.0.1:8080/v1',
            pid: 1234,
            recent_logs: [],
          });
        case 'list_documents':
          return Promise.resolve([
            {
              ...sampleDoc,
              id: 'doc-lb-1',
              name: 'lightbox.pdf',
              path: 'C:\\docs\\lightbox.pdf',
            },
          ]);
        default:
          return Promise.reject(new Error(`Unexpected IPC command: ${cmd}`));
      }
    });

    render(<App />);

    const openLightboxBtn = await screen.findByRole('button', { name: 'Open preview lightbox' });
    fireEvent.click(openLightboxBtn);

    const dialog = screen.getByRole('dialog', { name: /Document preview: lightbox\.pdf/i });
    const mainLandmark = document.getElementById('main-content');
    expect(mainLandmark?.closest('[inert]') ?? (mainLandmark?.hasAttribute('inert') ? mainLandmark : null)).not.toBeNull();

    const backdrop = dialog.parentElement as HTMLElement;
    fireEvent.mouseDown(dialog);
    fireEvent.click(backdrop);
    expect(screen.getByRole('dialog', { name: /Document preview: lightbox\.pdf/i })).toBeInTheDocument();

    fireEvent.mouseDown(backdrop);
    fireEvent.click(backdrop);
    expect(screen.queryByRole('dialog', { name: /Document preview: lightbox\.pdf/i })).toBeNull();
  });

  it('renders SegmentedControl with jsdom fallback, ResizeObserver guard, and sliding indicator on measured layouts', () => {
    const originalResizeObserver = globalThis.ResizeObserver;
    Object.defineProperty(globalThis, 'ResizeObserver', {
      configurable: true,
      writable: true,
      value: undefined,
    });

    try {
      // 1. Default jsdom (offsetWidth === 0) & ResizeObserver === undefined
      const { container, unmount } = render(
        <ExtractedTextPanel
          document={sampleDoc}
          runningJobDocId={null}
          isEngineOnline={true}
          selectedDpi={150}
          onDpiChange={vi.fn()}
          onStartEngine={vi.fn()}
          onOpenSettings={vi.fn()}
          onExportDocument={vi.fn()}
          onRunDocumentExtraction={vi.fn()}
          onCancelExtraction={vi.fn()}
        />
      );

      const formattedTab = screen.getByRole('tab', { name: 'Formatted Preview' });
      expect(container.querySelector('[data-segmented-indicator]')).toBeNull();
      expect(formattedTab.className).toContain('bg-white/[0.10]');
      unmount();

      // 2. Measured layout: mock offsetWidth/offsetLeft/offsetHeight/offsetTop on role="tab" buttons
      const widthSpy = vi.spyOn(HTMLElement.prototype, 'offsetWidth', 'get').mockImplementation(function (
        this: HTMLElement
      ) {
        if (this.getAttribute('role') === 'tab') {
          return this.id === 'preview-tab-formatted' ? 88 : 56;
        }
        return 0;
      });
      const leftSpy = vi.spyOn(HTMLElement.prototype, 'offsetLeft', 'get').mockImplementation(function (
        this: HTMLElement
      ) {
        if (this.getAttribute('role') === 'tab') {
          return this.id === 'preview-tab-formatted' ? 2 : 92;
        }
        return 0;
      });
      const heightSpy = vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockImplementation(function (
        this: HTMLElement
      ) {
        return this.getAttribute('role') === 'tab' ? 28 : 0;
      });
      const topSpy = vi.spyOn(HTMLElement.prototype, 'offsetTop', 'get').mockImplementation(function (
        this: HTMLElement
      ) {
        return this.getAttribute('role') === 'tab' ? 2 : 0;
      });

      try {
        const measured = render(
          <ExtractedTextPanel
            document={sampleDoc}
            runningJobDocId={null}
            isEngineOnline={true}
            selectedDpi={150}
            onDpiChange={vi.fn()}
            onStartEngine={vi.fn()}
            onOpenSettings={vi.fn()}
            onExportDocument={vi.fn()}
            onRunDocumentExtraction={vi.fn()}
            onCancelExtraction={vi.fn()}
          />
        );

        const indicator = measured.container.querySelector(
          '[data-segmented-indicator]'
        ) as HTMLElement | null;
        expect(indicator).not.toBeNull();
        expect(indicator).toHaveAttribute('aria-hidden', 'true');
        expect(indicator?.className).toContain('transition-none');
        expect(indicator?.style.width).toBe('88px');
        expect(indicator?.style.transform).toMatch(/^translate3d\(2px,\s*2px,\s*0(px)?\)$/);

        const rawTab = screen.getByRole('tab', { name: 'Raw Markdown' });
        fireEvent.click(rawTab);

        expect(indicator?.className).toContain('motion-reduce:transition-none');
        expect(indicator?.style.width).toBe('56px');
        expect(indicator?.style.transform).toMatch(/^translate3d\(92px,\s*2px,\s*0(px)?\)$/);
      } finally {
        widthSpy.mockRestore();
        leftSpy.mockRestore();
        heightSpy.mockRestore();
        topSpy.mockRestore();
      }
    } finally {
      Object.defineProperty(globalThis, 'ResizeObserver', {
        configurable: true,
        writable: true,
        value: originalResizeObserver,
      });
    }
  });

  it('preserves SegmentedControl sliding transition when spec-compliant ResizeObserver fires synchronously on observe', () => {
    const originalResizeObserver = globalThis.ResizeObserver;
    class SyncInitialResizeObserver {
      private callback: ResizeObserverCallback;
      constructor(callback: ResizeObserverCallback) {
        this.callback = callback;
      }
      observe(target: Element) {
        this.callback([{ target } as ResizeObserverEntry], this as unknown as ResizeObserver);
      }
      unobserve() {}
      disconnect() {}
    }

    Object.defineProperty(globalThis, 'ResizeObserver', {
      configurable: true,
      writable: true,
      value: SyncInitialResizeObserver,
    });

    const widthSpy = vi.spyOn(HTMLElement.prototype, 'offsetWidth', 'get').mockImplementation(function (
      this: HTMLElement
    ) {
      if (this.getAttribute('role') === 'tab') {
        return this.id === 'preview-tab-formatted' ? 88 : 56;
      }
      return 0;
    });
    const leftSpy = vi.spyOn(HTMLElement.prototype, 'offsetLeft', 'get').mockImplementation(function (
      this: HTMLElement
    ) {
      if (this.getAttribute('role') === 'tab') {
        return this.id === 'preview-tab-formatted' ? 2 : 92;
      }
      return 0;
    });
    const heightSpy = vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockImplementation(function (
      this: HTMLElement
    ) {
      return this.getAttribute('role') === 'tab' ? 28 : 0;
    });
    const topSpy = vi.spyOn(HTMLElement.prototype, 'offsetTop', 'get').mockImplementation(function (
      this: HTMLElement
    ) {
      return this.getAttribute('role') === 'tab' ? 2 : 0;
    });

    try {
      const { container } = render(
        <ExtractedTextPanel
          document={sampleDoc}
          runningJobDocId={null}
          isEngineOnline={true}
          selectedDpi={150}
          onDpiChange={vi.fn()}
          onStartEngine={vi.fn()}
          onOpenSettings={vi.fn()}
          onExportDocument={vi.fn()}
          onRunDocumentExtraction={vi.fn()}
          onCancelExtraction={vi.fn()}
        />
      );

      const indicator = container.querySelector('[data-segmented-indicator]') as HTMLElement | null;
      expect(indicator).not.toBeNull();
      expect(indicator?.classList.contains('transition-none')).toBe(true);

      const rawTab = screen.getByRole('tab', { name: 'Raw Markdown' });
      fireEvent.click(rawTab);

      expect(indicator?.classList.contains('transition-[transform,width,height]')).toBe(true);
      expect(indicator?.classList.contains('duration-[190ms]')).toBe(true);
      expect(indicator?.classList.contains('ease-tactile')).toBe(true);
      expect(indicator?.classList.contains('motion-reduce:transition-none')).toBe(true);
      expect(indicator?.classList.contains('transition-none')).toBe(false);
      expect(indicator?.style.width).toBe('56px');
      expect(indicator?.style.transform).toMatch(/^translate3d\(92px,\s*2px,\s*0(px)?\)$/);
    } finally {
      widthSpy.mockRestore();
      leftSpy.mockRestore();
      heightSpy.mockRestore();
      topSpy.mockRestore();
      Object.defineProperty(globalThis, 'ResizeObserver', {
        configurable: true,
        writable: true,
        value: originalResizeObserver,
      });
    }
  });

  it('renders unified bottom floating dock in DocumentPreviewPanel variant="expanded" with pb-20 clearance and intact controls', () => {
    const onPageChange = vi.fn();
    const { container } = render(
      <DocumentPreviewPanel
        variant="expanded"
        document={sampleDoc}
        onPageChange={onPageChange}
      />
    );

    const dock = screen.getByRole('toolbar', { name: 'Document preview controls' });
    expect(dock).toBeInTheDocument();
    expect(container.querySelector('.h-11')).toBeNull();
    expect(container.querySelector('.pb-20')).not.toBeNull();
    expect(within(dock).getByText('1 / 2')).toBeInTheDocument();

    const prevBtn = within(dock).getByRole('button', { name: 'Previous' });
    const nextBtn = within(dock).getByRole('button', { name: 'Next' });
    const zoomOutBtn = within(dock).getByRole('button', { name: 'Zoom out' });
    const zoomInBtn = within(dock).getByRole('button', { name: 'Zoom in' });
    const fitBtn = within(dock).getByRole('button', { name: 'Fit' });

    expect(prevBtn).toBeDisabled();
    fireEvent.click(nextBtn);
    expect(onPageChange).toHaveBeenCalledWith(2);

    expect(within(dock).getByLabelText('Current zoom level 100%')).toBeInTheDocument();
    fireEvent.click(zoomInBtn);
    expect(within(dock).getByLabelText('Current zoom level 125%')).toBeInTheDocument();
    const zoomWrapper = container.querySelector('[style*="width: 125%"]') as HTMLElement | null;
    expect(zoomWrapper).not.toBeNull();
    expect(zoomWrapper?.className).toContain('mx-auto');

    fireEvent.click(fitBtn);
    expect(within(dock).getByLabelText('Current zoom level 100%')).toBeInTheDocument();
    fireEvent.click(zoomOutBtn);
    expect(within(dock).getByLabelText('Current zoom level 75%')).toBeInTheDocument();
  });

  it('places @container on ExtractedTextPanel toolbar wrapper (not root section) and keeps Cancel extraction non-wrapping', () => {
    render(
      <ExtractedTextPanel
        document={{ ...sampleDoc, status: 'Processing' }}
        runningJobDocId={sampleDoc.id}
        isEngineOnline={true}
        selectedDpi={150}
        onDpiChange={vi.fn()}
        onStartEngine={vi.fn()}
        onOpenSettings={vi.fn()}
        onExportDocument={vi.fn()}
        onRunDocumentExtraction={vi.fn()}
        onCancelExtraction={vi.fn()}
      />
    );

    const section = screen.getByLabelText('Extracted text editor');
    expect(section.className).not.toContain('@container');

    const toolbar = section.firstElementChild as HTMLElement | null;
    expect(toolbar).not.toBeNull();
    expect(toolbar?.className).toContain('@container');
    expect(toolbar?.className).not.toContain('overflow-hidden');
    expect(toolbar?.className).not.toContain('overflow-x-auto');

    const cancelBtn = screen.getByRole('button', { name: 'Cancel extraction' });
    expect(cancelBtn.className).toContain('whitespace-nowrap');
  });
});
