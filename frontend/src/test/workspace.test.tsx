import { describe, it, expect, vi, afterEach } from 'vitest';
import { render, screen, fireEvent } from '@testing-library/react';
import { FileQueuePanel } from '../components/workspace/FileQueuePanel';
import { DocumentPreviewPanel } from '../components/workspace/DocumentPreviewPanel';
import { ExtractedTextPanel } from '../components/workspace/ExtractedTextPanel';
import { BottomStatusBar } from '../components/workspace/BottomStatusBar';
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

  it('renders ExtractedTextPanel with only Formatted Preview and Raw Markdown tabs (no JSON tab)', () => {
    const onExport = vi.fn();
    render(
      <ExtractedTextPanel
        document={sampleDoc}
        runningJobDocId={null}
        isEngineOnline={true}
        selectedDpi={100}
        onDpiChange={vi.fn()}
        onStartEngine={vi.fn()}
        onOpenSettings={vi.fn()}
        onExportMarkdown={onExport}
        onRunDocumentExtraction={vi.fn()}
        onCancelExtraction={vi.fn()}
      />
    );

    expect(screen.getByRole('tab', { name: /Formatted Preview/i })).toBeInTheDocument();
    expect(screen.getByRole('tab', { name: /Raw Markdown/i })).toBeInTheDocument();
    expect(screen.queryByRole('tab', { name: /JSON/i })).toBeNull();

    fireEvent.click(screen.getByRole('button', { name: /Export \.md/i }));
    expect(onExport).toHaveBeenCalledWith(sampleDoc);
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
        onExportMarkdown={vi.fn()}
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
        onExportMarkdown={vi.fn()}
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
        onExportMarkdown={vi.fn()}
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
        onExportMarkdown={vi.fn()}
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
});
