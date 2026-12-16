import { describe, it, expect, vi, afterEach } from 'vitest';
import { render, screen, fireEvent, within } from '@testing-library/react';
import { FileQueuePanel } from '../components/workspace/FileQueuePanel';
import { DocumentPreviewPanel } from '../components/workspace/DocumentPreviewPanel';
import { ExtractedTextPanel } from '../components/workspace/ExtractedTextPanel';
import { BottomStatusBar } from '../components/workspace/BottomStatusBar';
import { TopNavBar } from '../components/workspace/TopNavBar';
import { ExtractionOptionsPopover } from '../components/workspace/ExtractionOptionsPopover';
import { QueueItemRow } from '../components/workspace/QueueItemRow';
import type { DocumentItem } from '../types';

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
  it('renders FileQueuePanel without browser file input and triggers native picker', () => {
    const onOpen = vi.fn();
    const { container } = render(
      <FileQueuePanel
        documents={[]}
        selectedDocId={null}
        onSelectDoc={vi.fn()}
        onOpenFilesDialog={onOpen}
        onClearFinished={vi.fn()}
        onOpenSettings={vi.fn()}
      />
    );
    expect(container.querySelector('input[type="file"]')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Add documents' }));
    expect(onOpen).toHaveBeenCalledTimes(1);
  });

  it('renders DocumentPreviewPanel with aksara.localhost preview URL and pagination', () => {
    const onPageChange = vi.fn();
    render(<DocumentPreviewPanel document={sampleDoc} onPageChange={onPageChange} />);
    const img = screen.getByAltText('archive.pdf page 1') as HTMLImageElement;
    expect(img.src).toBe('http://aksara.localhost/preview/doc-123/1?dpi=100');
    fireEvent.click(screen.getByRole('button', { name: 'Next' }));
    expect(onPageChange).toHaveBeenCalledWith(2);
  });

  it('renders ExtractedTextPanel with only Formatted Preview and Raw Markdown tabs and Export menu for .docx and .md', () => {
    const onExport = vi.fn();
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

    const exportTrigger = screen.getByRole('button', { name: /^Export$/i });
    expect(exportTrigger).toHaveAttribute('aria-haspopup', 'menu');
    expect(exportTrigger).toHaveAttribute('aria-expanded', 'false');
    expect(screen.queryByRole('menu')).toBeNull();

    fireEvent.click(exportTrigger);
    expect(exportTrigger).toHaveAttribute('aria-expanded', 'true');
    const menu = screen.getByRole('menu');
    const items = within(menu).getAllByRole('menuitem');
    expect(items).toHaveLength(2);
    expect(items[0]).toHaveTextContent('Word Document (.docx)');
    expect(items[1]).toHaveTextContent('Markdown (.md)');

    items[0].focus();
    fireEvent.keyDown(items[0], { key: 'ArrowDown' });
    expect(items[1]).toHaveFocus();
    fireEvent.keyDown(items[1], { key: 'ArrowDown' });
    expect(items[0]).toHaveFocus();
    fireEvent.keyDown(items[0], { key: 'ArrowUp' });
    expect(items[1]).toHaveFocus();
    fireEvent.keyDown(items[1], { key: 'Home' });
    expect(items[0]).toHaveFocus();
    fireEvent.keyDown(items[0], { key: 'End' });
    expect(items[1]).toHaveFocus();

    fireEvent.keyDown(window, { key: 'Escape' });
    expect(screen.queryByRole('menu')).toBeNull();
    expect(exportTrigger).toHaveAttribute('aria-expanded', 'false');
    expect(exportTrigger).toHaveFocus();

    fireEvent.click(exportTrigger);
    expect(screen.getByRole('menu')).toBeInTheDocument();
    fireEvent.mouseDown(document.body);
    expect(screen.queryByRole('menu')).toBeNull();

    fireEvent.click(exportTrigger);
    fireEvent.click(screen.getByRole('menuitem', { name: 'Word Document (.docx)' }));
    expect(onExport).toHaveBeenCalledWith(sampleDoc, 'docx');
    expect(screen.queryByRole('menu')).toBeNull();

    fireEvent.click(exportTrigger);
    fireEvent.click(screen.getByRole('menuitem', { name: 'Markdown (.md)' }));
    expect(onExport).toHaveBeenCalledWith(sampleDoc, 'md');
    expect(screen.queryByRole('menu')).toBeNull();

    fireEvent.click(exportTrigger);
    expect(screen.getByRole('menu')).toBeInTheDocument();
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
    expect(screen.queryByRole('menu')).toBeNull();

    fireEvent.click(screen.getByRole('button', { name: /^Export$/i }));
    expect(screen.getByRole('menu')).toBeInTheDocument();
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
    expect(screen.queryByRole('menu')).toBeNull();
  });

  it('renders BottomStatusBar with engine status and zero VRAM telemetry gauge', () => {
    render(
      <BottomStatusBar
        serverStatus={{
          status: 'READY',
          message: 'Ready',
          endpoint: 'http://127.0.0.1:8080/v1',
          pid: 4242,
          recent_logs: [],
        }}
        backend="cuda"
      />
    );
    expect(screen.getByText('Engine Ready')).toBeInTheDocument();
    expect(screen.getByText('PID 4242')).toBeInTheDocument();
    expect(screen.queryByLabelText(/VRAM/i)).toBeNull();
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

  it('displays accurate Not extracted and Processing page copy and handles cached preview images', () => {
    const notExtractedDoc: DocumentItem = {
      ...sampleDoc,
      status: 'Not extracted',
      processedPages: 0,
      currentPage: 1,
      extractedText: '',
      pagesData: {},
    };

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
        onRunDocumentExtraction={vi.fn()}
        onCancelExtraction={vi.fn()}
      />
    );

    expect(screen.getByText('Click Extract Document to process this file.')).toBeInTheDocument();
    expect(screen.queryByText('Waiting in queue...')).toBeNull();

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
        onRunDocumentExtraction={vi.fn()}
        onCancelExtraction={vi.fn()}
      />
    );

    expect(screen.getByText('Processing page 1 of 2...')).toBeInTheDocument();

    vi.spyOn(HTMLImageElement.prototype, 'complete', 'get').mockReturnValue(true);
    vi.spyOn(HTMLImageElement.prototype, 'naturalWidth', 'get').mockReturnValue(800);

    render(<DocumentPreviewPanel document={sampleDoc} onPageChange={vi.fn()} />);
    const img = screen.getByAltText('archive.pdf page 1');
    expect(img.className).toContain('opacity-100');
    expect(img.className).not.toContain('opacity-0');
  });

  it('renders TopNavBar STARTING, READY transitioning, and extracting disabled states accurately', () => {
    const onToggleServer = vi.fn();
    const { rerender } = render(
      <TopNavBar
        onToggleServer={onToggleServer}
        onOpenDataFolder={vi.fn()}
        serverStatus={{
          status: 'STARTING',
          message: 'Starting...',
          endpoint: 'http://127.0.0.1:8080/v1',
          pid: null,
          recent_logs: [],
        }}
        isExtracting={false}
        isTransitioning={true}
      />
    );

    const startingBtn = screen.getByRole('button', { name: 'Starting Engine' });
    expect(startingBtn).toHaveTextContent('Starting...');
    expect(screen.queryByText('Stopping...')).toBeNull();
    expect(startingBtn).toBeDisabled();
    fireEvent.click(startingBtn);
    expect(onToggleServer).not.toHaveBeenCalled();

    rerender(
      <TopNavBar
        onToggleServer={onToggleServer}
        onOpenDataFolder={vi.fn()}
        serverStatus={{
          status: 'READY',
          message: 'Ready',
          endpoint: 'http://127.0.0.1:8080/v1',
          pid: 1001,
          recent_logs: [],
        }}
        isExtracting={false}
        isTransitioning={true}
      />
    );

    const stoppingBtn = screen.getByRole('button', { name: 'Stopping Engine' });
    expect(stoppingBtn).toHaveTextContent('Stopping...');
    expect(stoppingBtn).toBeDisabled();

    rerender(
      <TopNavBar
        onToggleServer={onToggleServer}
        onOpenDataFolder={vi.fn()}
        serverStatus={{
          status: 'READY',
          message: 'Ready',
          endpoint: 'http://127.0.0.1:8080/v1',
          pid: 1001,
          recent_logs: [],
        }}
        isExtracting={true}
        isTransitioning={false}
      />
    );

    const lockedStopBtn = screen.getByRole('button', {
      name: 'Stop Engine (Disabled - Extraction in progress)',
    });
    expect(lockedStopBtn).toBeDisabled();
    expect(lockedStopBtn).toHaveTextContent('Stop Engine');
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

  it('distinguishes Truncated vs Partial badges, renders Processing shimmer, and shows Remove on Failed card in QueueItemRow', () => {
    const onSelectDoc = vi.fn();
    const onRetryDoc = vi.fn();
    const onRemoveDoc = vi.fn();

    const truncatedDoc: DocumentItem = {
      ...sampleDoc,
      id: 'doc-trunc',
      status: 'Truncated',
      statusNote: 'Output reached max token limit',
      pagesData: {
        1: { ...sampleDoc.pagesData[1], isTruncated: true },
      },
    };

    const partialDoc: DocumentItem = {
      ...sampleDoc,
      id: 'doc-partial',
      status: 'Truncated',
      statusNote: 'Some pages were truncated or partially extracted',
      pagesData: {
        1: { ...sampleDoc.pagesData[1], isTruncated: false, status: 'PARTIAL', error: 'Timeout' },
      },
    };

    const processingDoc: DocumentItem = {
      ...sampleDoc,
      id: 'doc-proc',
      status: 'Processing',
      processedPages: 1,
      pages: 2,
    };

    const failedDoc: DocumentItem = {
      ...sampleDoc,
      id: 'doc-fail',
      status: 'Failed',
      statusNote: 'Engine exited unexpectedly',
    };

    const { container } = render(
      <div role="list">
        <QueueItemRow
          doc={truncatedDoc}
          isSelected={false}
          onSelectDoc={onSelectDoc}
          onOpenSettings={vi.fn()}
        />
        <QueueItemRow
          doc={partialDoc}
          isSelected={false}
          onSelectDoc={onSelectDoc}
          onOpenSettings={vi.fn()}
        />
        <QueueItemRow
          doc={processingDoc}
          isSelected={true}
          onSelectDoc={onSelectDoc}
          onOpenSettings={vi.fn()}
        />
        <QueueItemRow
          doc={failedDoc}
          isSelected={false}
          onSelectDoc={onSelectDoc}
          onOpenSettings={vi.fn()}
          onRetryDoc={onRetryDoc}
          onRemoveDoc={onRemoveDoc}
        />
      </div>
    );

    expect(screen.getByText('Truncated · 2 pages')).toBeInTheDocument();
    expect(screen.getByText('Partial · 2 pages')).toBeInTheDocument();
    expect(screen.getByText('Processing 1 of 2')).toBeInTheDocument();
    expect(container.querySelector('.animate-shimmer')).not.toBeNull();

    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    expect(onRetryDoc).toHaveBeenCalledWith('doc-fail');

    fireEvent.click(screen.getByRole('button', { name: 'Remove' }));
    expect(onRemoveDoc).toHaveBeenCalledWith('doc-fail');
    expect(onSelectDoc).not.toHaveBeenCalled();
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
});
