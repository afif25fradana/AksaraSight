import React from 'react';
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { render, screen, waitFor, act } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import App from '../App';
import { ExtractedTextPanel } from '../components/workspace/ExtractedTextPanel';
import { ExtractionOptionsPopover } from '../components/workspace/ExtractionOptionsPopover';
import { FileQueuePanel } from '../components/workspace/FileQueuePanel';
import { QueueItemRow } from '../components/workspace/QueueItemRow';
import { mergeRehydratedDocuments } from '../hooks/helpers/queueRehydration';
import { DocumentItem } from '../types';

let activeEventSource: MockEventSource | null = null;

class MockEventSource {
  listeners: Record<string, ((e: any) => void)[]> = {};
  onopen: any = null;
  onerror: any = null;
  addEventListener = vi.fn((type: string, cb: any) => {
    this.listeners[type] = this.listeners[type] || [];
    this.listeners[type].push(cb);
  });
  removeEventListener = vi.fn((type: string, cb: any) => {
    if (this.listeners[type]) {
      this.listeners[type] = this.listeners[type].filter((l) => l !== cb);
    }
  });
  close = vi.fn();
  emit(type: string, data: any) {
    (this.listeners[type] || []).forEach((cb) => cb({ data: JSON.stringify(data) }));
  }
  constructor(public url: string) {
    activeEventSource = this;
  }
}

describe('UI-to-API extraction wire contract (POST /api/documents/{id}/extract)', () => {
  const originalFetch = global.fetch;
  const originalEventSource = global.EventSource;

  beforeEach(() => {
    vi.restoreAllMocks();
    activeEventSource = null;
    global.EventSource = MockEventSource as any;
  });

  afterEach(() => {
    global.fetch = originalFetch;
    global.EventSource = originalEventSource;
  });

  const mockDoc: DocumentItem = {
    id: 'doc-test-123',
    name: 'test-document.pdf',
    pages: 2,
    size: '1.2 MB',
    status: 'Not extracted',
    processedPages: 0,
    currentPage: 1,
    docType: 'invoice',
    extractedText: '',
  };

  it('sends POST /api/documents/{id}/extract with prompt_mode "table" and dpi 100 when table preset is selected', async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockImplementation((url: string, init?: RequestInit) => {
      const urlStr = String(url);
      if (urlStr === '/api/documents' && (!init || !init.method || init.method === 'GET')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => [mockDoc],
        } as Response);
      }
      if (urlStr === '/api/server/status') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({ status: 'ready', ownership: 'managed' }),
        } as Response);
      }
      if (urlStr.includes('/extract') && init?.method === 'POST') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({ success: true }),
        } as Response);
      }
      return Promise.resolve({
        ok: true,
        status: 200,
        json: async () => ({}),
      } as Response);
    });

    global.fetch = fetchMock;

    render(<App />);

    // Wait for document to load and Extract Document button to appear
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Extract Document' })).toBeInTheDocument();
    }, { timeout: 4000 });

    // Select 'table' mode from Extraction Options popover
    const optionsButton = screen.getByRole('button', { name: /Extraction Options/i });
    await user.click(optionsButton);

    const tableOption = await screen.findByRole('radio', { name: /Single Table Crop/i });
    await user.click(tableOption);

    // Click Extract Document button
    const extractButton = screen.getByRole('button', { name: 'Extract Document' });
    await user.click(extractButton);

    // Verify wire contract for POST /api/documents/{id}/extract
    await waitFor(() => {
      const extractCalls = fetchMock.mock.calls.filter(([url, init]) =>
        String(url).endsWith(`/api/documents/${mockDoc.id}/extract`) && init?.method === 'POST'
      );
      expect(extractCalls).toHaveLength(1);

      const [callUrl, callInit] = extractCalls[0];
      expect(callUrl).toBe(`/api/documents/${mockDoc.id}/extract`);
      expect(callInit?.method).toBe('POST');
      expect(callInit?.headers).toEqual({ 'Content-Type': 'application/json' });
      expect(callInit?.body).toBe(JSON.stringify({ prompt_mode: 'table', dpi: 100 }));
    });
  }, 15000);

  it('sends POST /api/documents/{id}/extract with default prompt_mode "text" and dpi 100', async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockImplementation((url: string, init?: RequestInit) => {
      const urlStr = String(url);
      if (urlStr === '/api/documents' && (!init || !init.method || init.method === 'GET')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => [mockDoc],
        } as Response);
      }
      if (urlStr === '/api/server/status') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({ status: 'ready', ownership: 'managed' }),
        } as Response);
      }
      if (urlStr.includes('/extract') && init?.method === 'POST') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({ success: true }),
        } as Response);
      }
      return Promise.resolve({
        ok: true,
        status: 200,
        json: async () => ({}),
      } as Response);
    });

    global.fetch = fetchMock;

    render(<App />);

    // Wait for document to load and Extract Document button to appear
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Extract Document' })).toBeInTheDocument();
    }, { timeout: 4000 });

    // Directly click Extract Document without changing options (default is text, 100 DPI)
    const extractButton = screen.getByRole('button', { name: 'Extract Document' });
    await user.click(extractButton);

    // Verify wire contract for POST /api/documents/{id}/extract with default 'text' and dpi 100
    await waitFor(() => {
      const extractCalls = fetchMock.mock.calls.filter(([url, init]) =>
        String(url).endsWith(`/api/documents/${mockDoc.id}/extract`) && init?.method === 'POST'
      );
      expect(extractCalls).toHaveLength(1);

      const [callUrl, callInit] = extractCalls[0];
      expect(callUrl).toBe(`/api/documents/${mockDoc.id}/extract`);
      expect(callInit?.method).toBe('POST');
      expect(callInit?.headers).toEqual({ 'Content-Type': 'application/json' });
      expect(callInit?.body).toBe(JSON.stringify({ prompt_mode: 'text', dpi: 100 }));
    });
  });

  it('sends POST /api/documents/{id}/extract with dpi 150 when High Detail is selected in Extraction Options', async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockImplementation((url: string, init?: RequestInit) => {
      const urlStr = String(url);
      if (urlStr === '/api/documents' && (!init || !init.method || init.method === 'GET')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => [mockDoc],
        } as Response);
      }
      if (urlStr === '/api/server/status') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({ status: 'ready', ownership: 'managed' }),
        } as Response);
      }
      if (urlStr.includes('/extract') && init?.method === 'POST') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({ success: true }),
        } as Response);
      }
      return Promise.resolve({
        ok: true,
        status: 200,
        json: async () => ({}),
      } as Response);
    });

    global.fetch = fetchMock;

    render(<App />);

    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Extract Document' })).toBeInTheDocument();
    });

    // Open Extraction Options popover
    const optionsButton = screen.getByRole('button', { name: /Extraction Options/i });
    await user.click(optionsButton);

    // Verify popover sections exist
    expect(screen.getByText('EXTRACTION TARGET')).toBeInTheDocument();
    expect(screen.getByText('SCAN DETAIL / RESOLUTION')).toBeInTheDocument();

    // Select 150 DPI
    const highDetailOption = await screen.findByRole('radio', { name: /High Detail \(150 DPI\)/i });
    await user.click(highDetailOption);

    // Verify popover button label shows updated 150 DPI badge
    expect(optionsButton).toHaveTextContent('150 DPI');

    // Click Extract Document button
    const extractButton = screen.getByRole('button', { name: 'Extract Document' });
    await user.click(extractButton);

    // Verify wire contract includes dpi: 150
    await waitFor(() => {
      const extractCalls = fetchMock.mock.calls.filter(([url, init]) =>
        String(url).endsWith(`/api/documents/${mockDoc.id}/extract`) && init?.method === 'POST'
      );
      expect(extractCalls).toHaveLength(1);

      const [callUrl, callInit] = extractCalls[0];
      expect(callUrl).toBe(`/api/documents/${mockDoc.id}/extract`);
      expect(callInit?.method).toBe('POST');
      expect(callInit?.headers).toEqual({ 'Content-Type': 'application/json' });
      expect(callInit?.body).toBe(JSON.stringify({ prompt_mode: 'text', dpi: 150 }));

      // Verify changing workspace DPI synchronizes to backend settings
      const settingsPatchCalls = fetchMock.mock.calls.filter(([url, init]) =>
        String(url).endsWith('/api/settings') && init?.method === 'PATCH'
      );
      expect(settingsPatchCalls.length).toBeGreaterThanOrEqual(1);
      const lastPatch = settingsPatchCalls[settingsPatchCalls.length - 1];
      expect(JSON.parse(String(lastPatch[1]?.body))).toEqual({ dpi: 150 });
    });
  });

  it('enqueues document via POST /api/documents/{id}/extract when Add to Queue is clicked while another document is running', async () => {
    const user = userEvent.setup();
    const docRunning: DocumentItem = {
      id: 'doc-running-1',
      name: 'doc-running.pdf',
      pages: 1,
      size: '1.0 MB',
      status: 'Processing',
      processedPages: 0,
      currentPage: 1,
      docType: 'invoice',
      extractedText: '',
    };
    const docPending: DocumentItem = {
      id: 'doc-pending-2',
      name: 'doc-pending.pdf',
      pages: 1,
      size: '1.0 MB',
      status: 'Not extracted',
      processedPages: 0,
      currentPage: 1,
      docType: 'invoice',
      extractedText: '',
    };

    const fetchMock = vi.fn().mockImplementation((url: string, init?: RequestInit) => {
      const urlStr = String(url);
      if (urlStr === '/api/documents' && (!init || !init.method || init.method === 'GET')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => [docRunning, docPending],
        } as Response);
      }
      if (urlStr === '/api/server/status') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({ status: 'ready', ownership: 'managed' }),
        } as Response);
      }
      if (urlStr.includes('/extract') && init?.method === 'POST') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({ success: true }),
        } as Response);
      }
      return Promise.resolve({
        ok: true,
        status: 200,
        json: async () => ({}),
      } as Response);
    });

    global.fetch = fetchMock;

    render(<App />);

    const pendingDocItem = await screen.findByText('doc-pending.pdf');
    await user.click(pendingDocItem);

    const addQueueButton = await screen.findByRole('button', { name: 'Add to Queue' });
    await user.click(addQueueButton);

    await waitFor(() => {
      const extractCalls = fetchMock.mock.calls.filter(([url, init]) =>
        String(url).endsWith('/api/documents/doc-pending-2/extract') && init?.method === 'POST'
      );
      expect(extractCalls).toHaveLength(1);
      const [callUrl, callInit] = extractCalls[0];
      expect(callUrl).toBe('/api/documents/doc-pending-2/extract');
      expect(callInit?.method).toBe('POST');
    });
  });

  it('sends POST /api/documents/{id}/cancel when removing a waiting document from queue', async () => {
    const user = userEvent.setup();
    const docRunning: DocumentItem = {
      id: 'doc-running-1',
      name: 'doc-running.pdf',
      pages: 1,
      size: '1.0 MB',
      status: 'Processing',
      processedPages: 0,
      currentPage: 1,
      docType: 'invoice',
      extractedText: '',
    };
    const docWaiting: DocumentItem = {
      id: 'doc-waiting-2',
      name: 'doc-waiting.pdf',
      pages: 1,
      size: '1.0 MB',
      status: 'Waiting',
      statusNote: 'Queued for processing',
      processedPages: 0,
      currentPage: 1,
      docType: 'invoice',
      extractedText: '',
    };

    const fetchMock = vi.fn().mockImplementation((url: string, init?: RequestInit) => {
      const urlStr = String(url);
      if (urlStr === '/api/documents' && (!init || !init.method || init.method === 'GET')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => [docRunning, docWaiting],
        } as Response);
      }
      if (urlStr === '/api/server/status') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({ status: 'ready', ownership: 'managed' }),
        } as Response);
      }
      if (urlStr.includes('/cancel') && init?.method === 'POST') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({ cancelled: true }),
        } as Response);
      }
      return Promise.resolve({
        ok: true,
        status: 200,
        json: async () => ({}),
      } as Response);
    });

    global.fetch = fetchMock;

    render(<App />);

    const waitingDocItem = await screen.findByText('doc-waiting.pdf');
    await user.click(waitingDocItem);

    const cancelWaitButton = await screen.findByRole('button', { name: /cancel queued extraction/i });
    await user.click(cancelWaitButton);

    await waitFor(() => {
      const cancelCalls = fetchMock.mock.calls.filter(([url, init]) =>
        String(url).endsWith('/api/documents/doc-waiting-2/cancel') && init?.method === 'POST'
      );
      expect(cancelCalls).toHaveLength(1);
    });
  });

  it('sends POST /api/documents/{id}/extract when re-extracting a document while another is running', async () => {
    const user = userEvent.setup();
    const docRunning: DocumentItem = {
      id: 'doc-running-1',
      name: 'doc-running.pdf',
      pages: 1,
      size: '1.0 MB',
      status: 'Processing',
      processedPages: 0,
      currentPage: 1,
      docType: 'invoice',
      extractedText: '',
    };
    const docDone: DocumentItem = {
      id: 'doc-done-2',
      name: 'doc-done.pdf',
      pages: 1,
      size: '1.0 MB',
      status: 'Done',
      processedPages: 1,
      currentPage: 1,
      docType: 'invoice',
      extractedText: 'Extracted sample text',
    };

    const fetchMock = vi.fn().mockImplementation((url: string, init?: RequestInit) => {
      const urlStr = String(url);
      if (urlStr === '/api/documents' && (!init || !init.method || init.method === 'GET')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => [docRunning, docDone],
        } as Response);
      }
      if (urlStr === '/api/server/status') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({ status: 'ready', ownership: 'managed' }),
        } as Response);
      }
      if (urlStr.includes('/extract') && init?.method === 'POST') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({ success: true }),
        } as Response);
      }
      return Promise.resolve({
        ok: true,
        status: 200,
        json: async () => ({}),
      } as Response);
    });

    global.fetch = fetchMock;

    render(<App />);

    const doneDocItem = await screen.findByText('doc-done.pdf');
    await user.click(doneDocItem);

    const reExtractButton = await screen.findByRole('button', { name: 'Re-extract' });
    await user.click(reExtractButton);

    await waitFor(() => {
      const extractCalls = fetchMock.mock.calls.filter(([url, init]) =>
        String(url).endsWith('/api/documents/doc-done-2/extract') && init?.method === 'POST'
      );
      expect(extractCalls).toHaveLength(1);
    });
  });
});

describe('ExtractedTextPanel partial failure and total failure handling', () => {
  const defaultProps = {
    runningJobDocId: null,
    isEngineOnline: true,
    onStartEngine: vi.fn(),
    onOpenSettings: vi.fn(),
    onExport: vi.fn(),
    onRunDocumentExtraction: vi.fn(),
    onAddToQueue: vi.fn(),
    onRemoveFromQueue: vi.fn(),
    onCancelExtraction: vi.fn(),
    onReExtractDocument: vi.fn(),
  };

  it('renders incomplete extraction banner, partial text, retry, and export button for partial failure', () => {
    const partialDoc: DocumentItem = {
      id: 'doc-partial-1',
      name: 'multi-page-doc.pdf',
      pages: 2,
      size: '1.2 MB',
      status: 'Failed',
      statusNote: 'Engine out of memory on page 2',
      processedPages: 1,
      currentPage: 1,
      docType: 'invoice',
      extractedText: 'Partial page 1 content',
    };

    render(
      <ExtractedTextPanel
        {...defaultProps}
        document={partialDoc}
      />
    );

    // Renders the banner "Incomplete extraction"
    expect(screen.getByRole('alert')).toBeInTheDocument();
    expect(screen.getByText(/Incomplete extraction:/i)).toBeInTheDocument();
    expect(screen.getByText(/Engine out of memory on page 2/i)).toBeInTheDocument();

    // Displays the extracted text
    expect(screen.getByText('Partial page 1 content')).toBeInTheDocument();

    // Renders "Retry extraction" button (in header) and "Retry" button (in banner)
    expect(screen.getByRole('button', { name: 'Retry extraction' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Retry' })).toBeInTheDocument();

    // Renders the "Export" button
    expect(screen.getByRole('button', { name: /Export/i })).toBeInTheDocument();

    // Copy button is enabled
    expect(screen.getByRole('button', { name: 'Copy' })).not.toBeDisabled();
  });

  it('renders centered Extraction Failed card and Retry extraction button for total failure', () => {
    const totalFailDoc: DocumentItem = {
      id: 'doc-fail-1',
      name: 'corrupt-doc.pdf',
      pages: 1,
      size: '500 KB',
      status: 'Failed',
      statusNote: 'Image was too large to process',
      processedPages: 0,
      currentPage: 1,
      docType: 'invoice',
      extractedText: '',
    };

    render(
      <ExtractedTextPanel
        {...defaultProps}
        document={totalFailDoc}
      />
    );

    // Renders the centered "Extraction Failed" card
    expect(screen.getByText('Extraction Failed')).toBeInTheDocument();
    expect(screen.getByText('Image was too large to process')).toBeInTheDocument();

    // Renders Retry extraction button
    const retryButtons = screen.getAllByRole('button', { name: /Retry extraction/i });
    expect(retryButtons.length).toBeGreaterThanOrEqual(1);

    // Does NOT render incomplete extraction banner or Export button
    expect(screen.queryByRole('alert')).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /Export/i })).not.toBeInTheDocument();

    // Copy button is disabled
    expect(screen.getByRole('button', { name: 'Copy' })).toBeDisabled();
  });
});

describe('ExtractedTextPanel Unified Extraction Options Popover', () => {
  const defaultProps = {
    runningJobDocId: null,
    isEngineOnline: true,
    selectedDpi: 100,
    onDpiChange: vi.fn(),
    onStartEngine: vi.fn(),
    onOpenSettings: vi.fn(),
    onExport: vi.fn(),
    onRunDocumentExtraction: vi.fn(),
    onAddToQueue: vi.fn(),
    onRemoveFromQueue: vi.fn(),
    onCancelExtraction: vi.fn(),
    onReExtractDocument: vi.fn(),
  };

  const sampleDoc: DocumentItem = {
    id: 'doc-options-1',
    name: 'sample.pdf',
    pages: 1,
    size: '100 KB',
    status: 'Not extracted',
    processedPages: 0,
    currentPage: 1,
    docType: 'invoice',
    extractedText: '',
  };

  it('renders Extraction Options button with mode and DPI badge, opens popover with both sections, and closes on Esc', async () => {
    const user = userEvent.setup();
    const onDpiChange = vi.fn();
    const onRunDocumentExtraction = vi.fn();

    render(
      <ExtractedTextPanel
        {...defaultProps}
        document={sampleDoc}
        selectedDpi={100}
        onDpiChange={onDpiChange}
        onRunDocumentExtraction={onRunDocumentExtraction}
      />
    );

    const toggleBtn = screen.getByRole('button', { name: /Extraction Options/i });
    expect(toggleBtn).toBeInTheDocument();
    expect(toggleBtn).toHaveTextContent('Full Document');
    expect(toggleBtn).toHaveTextContent('100 DPI');

    // Popover closed initially
    expect(screen.queryByRole('dialog', { name: /Extraction Options/i })).not.toBeInTheDocument();

    // Click to open
    await user.click(toggleBtn);
    expect(screen.getByRole('dialog', { name: /Extraction Options/i })).toBeInTheDocument();
    expect(screen.getByText('EXTRACTION TARGET')).toBeInTheDocument();
    expect(screen.getByText('SCAN DETAIL / RESOLUTION')).toBeInTheDocument();

    // Check target mode items
    expect(screen.getByText('Full Document (Text & Tables)')).toBeInTheDocument();
    expect(screen.getByText('Single Table Crop (Table Only)')).toBeInTheDocument();
    expect(screen.getByText('Math & Formulas')).toBeInTheDocument();

    // Check resolution items
    expect(screen.getByText('Standard (100 DPI)')).toBeInTheDocument();
    expect(screen.getByText('High Detail (150 DPI)')).toBeInTheDocument();
    expect(screen.getByText('Ultra Sharp (200 DPI)')).toBeInTheDocument();
    expect(screen.getByText('Recommended')).toBeInTheDocument();

    // Select 150 DPI
    const dpi150Option = screen.getByRole('radio', { name: /High Detail \(150 DPI\)/i });
    await user.click(dpi150Option);
    expect(onDpiChange).toHaveBeenCalledWith(150);

    // Select Single Table Crop
    const tableOption = screen.getByRole('radio', { name: /Single Table Crop/i });
    await user.click(tableOption);
    expect(toggleBtn).toHaveTextContent('Single Table Crop');

    // Press Escape to close popover
    await user.keyboard('{Escape}');
    expect(screen.queryByRole('dialog', { name: /Extraction Options/i })).not.toBeInTheDocument();

    // Click Extract Document and verify both taskMode and currentDpi are passed
    const extractBtn = screen.getByRole('button', { name: 'Extract Document' });
    await user.click(extractBtn);
    expect(onRunDocumentExtraction).toHaveBeenCalledWith('doc-options-1', 'table', 100);
  });
});

describe('ExtractedTextPanel engine start and queue wiring', () => {
  const defaultProps = {
    runningJobDocId: null,
    isEngineOnline: true,
    selectedDpi: 100,
    onDpiChange: vi.fn(),
    onStartEngine: vi.fn(),
    onOpenSettings: vi.fn(),
    onExport: vi.fn(),
    onRunDocumentExtraction: vi.fn(),
    onAddToQueue: vi.fn(),
    onRemoveFromQueue: vi.fn(),
    onCancelExtraction: vi.fn(),
    onReExtractDocument: vi.fn(),
  };

  const sampleDoc: DocumentItem = {
    id: 'doc-queue-test',
    name: 'test-queue.pdf',
    pages: 1,
    size: '200 KB',
    status: 'Not extracted',
    processedPages: 0,
    currentPage: 1,
    docType: 'invoice',
    extractedText: '',
  };

  it('verifies clicking "Start Engine" calls onStartEngine', async () => {
    const user = userEvent.setup();
    const onStartEngine = vi.fn();

    render(
      <ExtractedTextPanel
        {...defaultProps}
        document={sampleDoc}
        isEngineOnline={false}
        isTransitioning={false}
        onStartEngine={onStartEngine}
      />
    );

    const startBtn = screen.getByRole('button', { name: /Start Engine/i });
    expect(startBtn).toBeInTheDocument();
    await user.click(startBtn);
    expect(onStartEngine).toHaveBeenCalledTimes(1);
  });

  it('disables Start Engine button and displays Starting... with spinner when isTransitioning is true', () => {
    render(
      <ExtractedTextPanel
        {...defaultProps}
        document={sampleDoc}
        isEngineOnline={false}
        isTransitioning={true}
      />
    );

    const startBtn = screen.getByRole('button', { name: /Starting\.\.\./i });
    expect(startBtn).toBeInTheDocument();
    expect(startBtn).toBeDisabled();
  });

  it('verifies "Add to Queue" calls onRunDocumentExtraction', async () => {
    const user = userEvent.setup();
    const onRunDocumentExtraction = vi.fn();

    render(
      <ExtractedTextPanel
        {...defaultProps}
        document={sampleDoc}
        runningJobDocId="other-running-doc"
        isEngineOnline={true}
        onAddToQueue={onRunDocumentExtraction}
      />
    );

    const addToQueueBtn = screen.getByRole('button', { name: 'Add to Queue' });
    expect(addToQueueBtn).toBeInTheDocument();
    await user.click(addToQueueBtn);
    expect(onRunDocumentExtraction).toHaveBeenCalledWith('doc-queue-test');
  });
});

describe('SSE extraction completion defense and server-authoritative cancellation', () => {
  const originalFetch = global.fetch;
  const originalEventSource = global.EventSource;

  beforeEach(() => {
    vi.restoreAllMocks();
    activeEventSource = null;
    global.EventSource = MockEventSource as any;
  });

  afterEach(() => {
    global.fetch = originalFetch;
    global.EventSource = originalEventSource;
  });

  const processingDoc: DocumentItem = {
    id: 'doc-proc-wp2',
    name: 'processing-document.pdf',
    pages: 3,
    size: '1.5 MB',
    status: 'Processing',
    processedPages: 1,
    currentPage: 1,
    docType: 'legal-agreement',
    extractedText: 'Processing text in progress...',
  };

  it('cancellation failure (500 error): preserves runningJobDocId, keeps status Processing, and alerts user', async () => {
    const user = userEvent.setup();

    const fetchMock = vi.fn().mockImplementation((url: string, init?: RequestInit) => {
      const urlStr = String(url);
      if (urlStr === '/api/documents' && (!init || !init.method || init.method === 'GET')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => [processingDoc],
        } as Response);
      }
      if (urlStr === '/api/server/status') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({ status: 'ready', ownership: 'managed' }),
        } as Response);
      }
      if (urlStr.includes('/cancel') && init?.method === 'POST') {
        return Promise.resolve({
          ok: false,
          status: 500,
          json: async () => ({ detail: 'Internal worker crash during cancellation' }),
        } as Response);
      }
      return Promise.resolve({
        ok: true,
        status: 200,
        json: async () => ({}),
      } as Response);
    });

    global.fetch = fetchMock;

    render(<App />);

    const cancelBtn = await screen.findByRole('button', { name: 'Cancel extraction' });
    expect(cancelBtn).toBeInTheDocument();

    await user.click(cancelBtn);

    const toastAlert = await screen.findByRole('alert');
    expect(toastAlert).toHaveTextContent(/Internal worker crash/i);

    // Verification: document remains in 'Processing' and Cancel extraction button is still present (runningJobDocId not cleared)
    expect(screen.getByRole('button', { name: 'Cancel extraction' })).toBeInTheDocument();
  });

  it('cancellation failure (network rejection): preserves runningJobDocId, keeps status Processing, and alerts network error', async () => {
    const user = userEvent.setup();

    const fetchMock = vi.fn().mockImplementation((url: string, init?: RequestInit) => {
      const urlStr = String(url);
      if (urlStr === '/api/documents' && (!init || !init.method || init.method === 'GET')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => [processingDoc],
        } as Response);
      }
      if (urlStr === '/api/server/status') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({ status: 'ready', ownership: 'managed' }),
        } as Response);
      }
      if (urlStr.includes('/cancel') && init?.method === 'POST') {
        return Promise.reject(new TypeError('Failed to fetch'));
      }
      return Promise.resolve({
        ok: true,
        status: 200,
        json: async () => ({}),
      } as Response);
    });

    global.fetch = fetchMock;

    render(<App />);

    const cancelBtn = await screen.findByRole('button', { name: 'Cancel extraction' });
    await user.click(cancelBtn);

    const toastAlert = await screen.findByRole('alert');
    expect(toastAlert).toHaveTextContent(/Network error: Could not reach server to cancel extraction/i);

    // Verification: runningJobDocId is preserved, Cancel button remains
    expect(screen.getByRole('button', { name: 'Cancel extraction' })).toBeInTheDocument();
  });

  it('cancellation success (200 OK): clears runningJobDocId and sets status to Waiting with "Job cancelled"', async () => {
    const user = userEvent.setup();

    const fetchMock = vi.fn().mockImplementation((url: string, init?: RequestInit) => {
      const urlStr = String(url);
      if (urlStr === '/api/documents' && (!init || !init.method || init.method === 'GET')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => [processingDoc],
        } as Response);
      }
      if (urlStr === '/api/server/status') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({ status: 'ready', ownership: 'managed' }),
        } as Response);
      }
      if (urlStr.includes('/cancel') && init?.method === 'POST') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({ message: 'Extraction cancelled', job_id: processingDoc.id }),
        } as Response);
      }
      return Promise.resolve({
        ok: true,
        status: 200,
        json: async () => ({}),
      } as Response);
    });

    global.fetch = fetchMock;

    render(<App />);

    const cancelBtn = await screen.findByRole('button', { name: 'Cancel extraction' });
    await user.click(cancelBtn);

    await waitFor(() => {
      // Cancel extraction button disappears as runningJobDocId is cleared
      expect(screen.queryByRole('button', { name: 'Cancel extraction' })).not.toBeInTheDocument();
      // Document status becomes Waiting with note "Job cancelled"
      expect(screen.getByText('Job cancelled')).toBeInTheDocument();
    });
  });

  it('H1-01 defense-in-depth: completed SSE event with status "partial" transitions document to Truncated with warning note', async () => {
    const fetchMock = vi.fn().mockImplementation((url: string, init?: RequestInit) => {
      const urlStr = String(url);
      if (urlStr === '/api/documents' && (!init || !init.method || init.method === 'GET')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => [processingDoc],
        } as Response);
      }
      if (urlStr === '/api/server/status') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({ status: 'ready', ownership: 'managed' }),
        } as Response);
      }
      return Promise.resolve({
        ok: true,
        status: 200,
        json: async () => ({}),
      } as Response);
    });

    global.fetch = fetchMock;

    render(<App />);

    // Wait until document is loaded and Cancel extraction button is present
    await screen.findByRole('button', { name: 'Cancel extraction' });

    // Simulate SSE completed event with partial status and truncated flag
    expect(activeEventSource).not.toBeNull();
    act(() => {
      activeEventSource!.emit('completed', {
        job_id: processingDoc.id,
        pages: 3,
        total_pages: 3,
        status: 'partial',
        truncated: true,
        truncated_pages: [2, 3],
        status_note: 'Output truncated (hit token limit on page 2)',
      });
    });

    await waitFor(() => {
      // Running job is cleared
      expect(screen.queryByRole('button', { name: 'Cancel extraction' })).not.toBeInTheDocument();
      // Status note is updated
      expect(screen.getByText(/Output truncated \(hit token limit on page 2\)/i)).toBeInTheDocument();
    });
  });
});

describe('F-05 queue rehydration, SSE reconnect sync, and runId edge cases', () => {
  const originalFetch = global.fetch;
  const originalEventSource = global.EventSource;

  beforeEach(() => {
    vi.restoreAllMocks();
    activeEventSource = null;
    global.EventSource = MockEventSource as any;
  });

  afterEach(() => {
    global.fetch = originalFetch;
    global.EventSource = originalEventSource;
  });

  const makeDoc = (overrides: Partial<DocumentItem> = {}): DocumentItem => ({
    id: 'doc-1',
    name: 'sample.pdf',
    pages: 2,
    size: '1.0 MB',
    status: 'Not extracted',
    processedPages: 0,
    currentPage: 1,
    docType: 'custom-image',
    extractedText: '',
    pagesData: {},
    ...overrides,
  });

  it('clears stale local documents when server returns empty array', () => {
    const prev = [makeDoc({ id: 'doc-stale', status: 'Done', extractedText: 'old' })];
    expect(mergeRehydratedDocuments(prev, [])).toEqual([]);
  });

  it('preserves existing currentPage and previewImageUrl when currentPage > 1 on same run, and resets on new runId', () => {
    const prev = [
      makeDoc({
        id: 'doc-1',
        runId: 'run-1',
        status: 'Processing',
        currentPage: 2,
        previewImageUrl: '/api/documents/doc-1/pages/2/preview',
      }),
    ];
    const sameRunServer = [
      makeDoc({
        id: 'doc-1',
        runId: 'run-1',
        status: 'Processing',
        currentPage: 1,
        previewImageUrl: '/api/documents/doc-1/pages/1/preview',
      }),
    ];
    const mergedSame = mergeRehydratedDocuments(prev, sameRunServer);
    expect(mergedSame[0].currentPage).toBe(2);
    expect(mergedSame[0].previewImageUrl).toBe('/api/documents/doc-1/pages/2/preview');

    const newRunServer = [
      makeDoc({
        id: 'doc-1',
        runId: 'run-2',
        status: 'Processing',
        currentPage: 1,
        previewImageUrl: '/api/documents/doc-1/pages/1/preview',
      }),
    ];
    const mergedNew = mergeRehydratedDocuments(prev, newRunServer);
    expect(mergedNew[0].currentPage).toBe(1);
    expect(mergedNew[0].previewImageUrl).toBe('/api/documents/doc-1/pages/1/preview');
  });

  it('uses authoritative server status except optimistic local start and same-runId stale Processing snapshots', () => {
    // Authoritative Failed replaces local Processing
    const failedMerge = mergeRehydratedDocuments(
      [makeDoc({ runId: 'run-1', status: 'Processing' })],
      [makeDoc({ runId: 'run-1', status: 'Failed', statusNote: 'OOM' })]
    );
    expect(failedMerge[0].status).toBe('Failed');
    expect(failedMerge[0].statusNote).toBe('OOM');

    // (a) Optimistic local start preserved when server still shows Not extracted
    const optimisticMerge = mergeRehydratedDocuments(
      [makeDoc({ status: 'Processing', processedPages: 0 })],
      [makeDoc({ runId: 'run-1', status: 'Not extracted' })]
    );
    expect(optimisticMerge[0].status).toBe('Processing');

    // (b) Stale GET Processing snapshot cannot regress same-runId terminal state
    for (const terminalStatus of ['Done', 'Truncated', 'Failed'] as const) {
      const staleMerge = mergeRehydratedDocuments(
        [makeDoc({ runId: 'run-1', status: terminalStatus, statusNote: 'note-1', processedPages: 2 })],
        [makeDoc({ runId: 'run-1', status: 'Processing', processedPages: 1 })]
      );
      expect(staleMerge[0].status).toBe(terminalStatus);
      expect(staleMerge[0].statusNote).toBe('note-1');
    }
  });

  it('clears stale prior-run pages when existing.runId is undefined during re-extraction while preserving valid initial-run in-flight pages', () => {
    // Re-extraction queued on server (Waiting) while existing had undefined runId and old pagesData
    const queuedReExtract = mergeRehydratedDocuments(
      [
        makeDoc({
          runId: undefined,
          status: 'Waiting',
          processedPages: 2,
          extractedText: 'old p1\n\n---\n\nold p2',
          pagesData: {
            1: { pageNumber: 1, text: 'old p1' },
            2: { pageNumber: 2, text: 'old p2' },
          },
        }),
      ],
      [
        makeDoc({
          runId: 'run-2',
          status: 'Waiting',
          processedPages: 0,
          extractedText: '',
          pagesData: {},
        }),
      ]
    );
    expect(queuedReExtract[0].pagesData).toEqual({});
    expect(queuedReExtract[0].processedPages).toBe(0);
    expect(queuedReExtract[0].extractedText).toBe('');
    expect(queuedReExtract[0].runId).toBe('run-2');

    // Re-extraction started optimistically (processedPages: 0, old pagesData still present, runId: undefined)
    const optimisticReExtract = mergeRehydratedDocuments(
      [
        makeDoc({
          runId: undefined,
          status: 'Processing',
          processedPages: 0,
          extractedText: 'old p1\n\n---\n\nold p2',
          pagesData: {
            1: { pageNumber: 1, text: 'old p1' },
            2: { pageNumber: 2, text: 'old p2' },
          },
        }),
      ],
      [
        makeDoc({
          runId: 'run-2',
          status: 'Processing',
          processedPages: 1,
          extractedText: 'new p1',
          pagesData: { 1: { pageNumber: 1, text: 'new p1' } },
        }),
      ]
    );
    expect(optimisticReExtract[0].processedPages).toBe(1);
    expect(optimisticReExtract[0].pagesData).toEqual({ 1: { pageNumber: 1, text: 'new p1' } });
    expect(optimisticReExtract[0].extractedText).toBe('new p1');

    // Normal initial-run in-flight pages (missed SSE started so runId: undefined, processedPages > 0) are preserved
    const inFlightInitial = mergeRehydratedDocuments(
      [
        makeDoc({
          runId: undefined,
          status: 'Processing',
          processedPages: 2,
          extractedText: 'p1\n\n---\n\np2',
          pagesData: {
            1: { pageNumber: 1, text: 'p1' },
            2: { pageNumber: 2, text: 'p2' },
          },
        }),
      ],
      [
        makeDoc({
          runId: 'run-1',
          status: 'Processing',
          processedPages: 1,
          extractedText: 'p1',
          pagesData: { 1: { pageNumber: 1, text: 'p1' } },
        }),
      ]
    );
    expect(inFlightInitial[0].processedPages).toBe(2);
    expect(inFlightInitial[0].pagesData?.[2]?.text).toBe('p2');
    expect(inFlightInitial[0].runId).toBe('run-1');
  });

  it('rehydrates only on real SSE reconnects (true -> false -> true) and clears stuck runningJobDocId', async () => {
    let serverSnapshot: DocumentItem[] = [
      makeDoc({ id: 'doc-live-1', status: 'Processing', processedPages: 1, runId: 'run-1' }),
    ];
    let getDocsCount = 0;

    global.fetch = vi.fn().mockImplementation((url: string, init?: RequestInit) => {
      const urlStr = String(url);
      if (urlStr === '/api/documents' && (!init || !init.method || init.method === 'GET')) {
        getDocsCount += 1;
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => serverSnapshot,
        } as Response);
      }
      if (urlStr === '/api/server/status') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({ status: 'ready', ownership: 'managed' }),
        } as Response);
      }
      return Promise.resolve({ ok: true, status: 200, json: async () => ({}) } as Response);
    });

    render(<App />);

    await screen.findByRole('button', { name: 'Cancel extraction' });
    expect(getDocsCount).toBe(1);
    expect(activeEventSource).not.toBeNull();

    // Initial SSE open does NOT trigger a duplicate GET /api/documents
    act(() => {
      activeEventSource!.emit('open', {});
    });
    expect(getDocsCount).toBe(1);

    // Server finishes job while SSE is disconnected
    serverSnapshot = [
      makeDoc({
        id: 'doc-live-1',
        status: 'Done',
        processedPages: 2,
        runId: 'run-1',
        extractedText: 'Finished while disconnected',
        pagesData: {
          1: { pageNumber: 1, text: 'Page 1' },
          2: { pageNumber: 2, text: 'Finished while disconnected' },
        },
      }),
    ];

    act(() => {
      activeEventSource!.emit('error', {});
    });
    expect(getDocsCount).toBe(1);

    // Reconnect triggers rehydrateDocuments and clears stuck runningJobDocId
    act(() => {
      activeEventSource!.emit('open', {});
    });

    await waitFor(() => {
      expect(getDocsCount).toBe(2);
      expect(screen.queryByRole('button', { name: 'Cancel extraction' })).not.toBeInTheDocument();
      expect(screen.getByRole('button', { name: 'Re-extract' })).toBeInTheDocument();
    });
  });

  it('ignores out-of-order stale GET /api/documents responses via monotonic sequence guard', async () => {
    let callIndex = 0;
    let resolveFirst!: (res: Response) => void;
    let resolveSecond!: (res: Response) => void;

    global.fetch = vi.fn().mockImplementation((url: string, init?: RequestInit) => {
      const urlStr = String(url);
      if (urlStr === '/api/documents' && (!init || !init.method || init.method === 'GET')) {
        callIndex += 1;
        if (callIndex === 1) {
          return new Promise<Response>((resolve) => {
            resolveFirst = resolve;
          });
        }
        return new Promise<Response>((resolve) => {
          resolveSecond = resolve;
        });
      }
      if (urlStr === '/api/server/status') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({ status: 'ready', ownership: 'managed' }),
        } as Response);
      }
      return Promise.resolve({ ok: true, status: 200, json: async () => ({}) } as Response);
    });

    render(<App />);
    await waitFor(() => expect(callIndex).toBe(1));

    // Trigger disconnect -> reconnect so a second GET /api/documents is in-flight concurrently
    act(() => {
      activeEventSource!.emit('open', {});
    });
    act(() => {
      activeEventSource!.emit('error', {});
    });
    act(() => {
      activeEventSource!.emit('open', {});
    });
    await waitFor(() => expect(callIndex).toBe(2));

    // Second (newer) response resolves first with newer-doc.pdf
    await act(async () => {
      resolveSecond({
        ok: true,
        status: 200,
        json: async () => [makeDoc({ id: 'doc-new', name: 'newer-doc.pdf', status: 'Done', extractedText: 'new' })],
      } as Response);
    });
    const newerMatches = await screen.findAllByText('newer-doc.pdf');
    expect(newerMatches.length).toBeGreaterThanOrEqual(1);

    // First (stale) response resolves later with stale-doc.pdf and MUST be ignored
    await act(async () => {
      resolveFirst({
        ok: true,
        status: 200,
        json: async () => [makeDoc({ id: 'doc-old', name: 'stale-doc.pdf', status: 'Done', extractedText: 'old' })],
      } as Response);
    });

    expect(screen.getAllByText('newer-doc.pdf').length).toBeGreaterThanOrEqual(1);
    expect(screen.queryByText('stale-doc.pdf')).not.toBeInTheDocument();
  });

  it('Wave 3: ExtractionOptionsPopover outside-click closes without stealing focus and cancels rAF on unmount', async () => {
    const user = userEvent.setup();
    const cancelRafSpy = vi.spyOn(window, 'cancelAnimationFrame');

    const PopoverHost: React.FC = () => {
      const [open, setOpen] = React.useState(false);
      return (
        <div>
          <ExtractionOptionsPopover
            taskMode="text"
            currentDpi={100}
            onSelectMode={vi.fn()}
            onSelectDpi={vi.fn()}
            isOpen={open}
            onToggleOpen={() => setOpen((o) => !o)}
            onClose={() => setOpen(false)}
          />
          <button type="button">Outside Target</button>
        </div>
      );
    };

    const { unmount } = render(<PopoverHost />);
    const triggerBtn = screen.getByRole('button', { name: /Extraction Options/i });
    const outsideBtn = screen.getByRole('button', { name: 'Outside Target' });

    await user.click(triggerBtn);
    expect(screen.getByRole('dialog', { name: /Extraction Options/i })).toBeInTheDocument();

    // Outside mousedown closes popover without pulling focus back onto triggerBtn
    outsideBtn.focus();
    await user.click(outsideBtn);
    expect(screen.queryByRole('dialog', { name: /Extraction Options/i })).not.toBeInTheDocument();
    expect(document.activeElement).not.toBe(triggerBtn);

    // Unmounting while open cancels pending requestAnimationFrame
    await user.click(triggerBtn);
    cancelRafSpy.mockClear();
    unmount();
    expect(cancelRafSpy).toHaveBeenCalled();
    cancelRafSpy.mockRestore();
  });

  it('Wave 3: FileQueuePanel separates non-empty file input as hidden sibling and sets type="button" on Clear Finished', () => {
    const doc: DocumentItem = {
      id: 'doc-1',
      name: 'doc1.pdf',
      pages: 1,
      size: '100 KB',
      status: 'Done',
      processedPages: 1,
      currentPage: 1,
      docType: 'invoice',
      extractedText: 'ok',
    };

    const { rerender, container } = render(
      <FileQueuePanel
        documents={[doc]}
        selectedDocId="doc-1"
        onSelectDoc={vi.fn()}
        onAddFiles={vi.fn()}
        onClearFinished={vi.fn()}
        onOpenSettings={vi.fn()}
      />
    );

    const clearBtn = screen.getByRole('button', { name: /Clear Finished/i });
    expect(clearBtn).toHaveAttribute('type', 'button');

    const dropButton = screen.getByRole('button', { name: 'Upload documents' });
    const fileInput = container.querySelector('input[type="file"]') as HTMLInputElement;
    expect(fileInput).not.toBeNull();
    expect(dropButton).not.toContainElement(fileInput);
    expect(fileInput.className).toContain('hidden');
    expect(fileInput).toHaveAttribute('tabindex', '-1');
    expect(fileInput).toHaveAttribute('aria-hidden', 'true');

    // Empty state input remains focusable
    rerender(
      <FileQueuePanel
        documents={[]}
        selectedDocId={null}
        onSelectDoc={vi.fn()}
        onAddFiles={vi.fn()}
        onClearFinished={vi.fn()}
        onOpenSettings={vi.fn()}
      />
    );
    const emptyInput = container.querySelector('input[type="file"]') as HTMLInputElement;
    expect(emptyInput).not.toBeNull();
    expect(emptyInput).not.toHaveAttribute('tabindex', '-1');
    expect(emptyInput).not.toHaveAttribute('aria-hidden', 'true');
  });

  it('Wave 3: QueueItemRow ignores Space/Enter from child buttons, prevents default on row Space/Enter, and aligns processing count fallback to 0', async () => {
    const user = userEvent.setup();
    const onSelectDoc = vi.fn();
    const onRemoveDoc = vi.fn();

    const notExtractedDoc: DocumentItem = {
      id: 'doc-row-1',
      name: 'row1.pdf',
      pages: 2,
      size: '100 KB',
      status: 'Not extracted',
      processedPages: 0,
      currentPage: 1,
      docType: 'invoice',
      extractedText: '',
    };

    const { rerender } = render(
      <div role="list">
        <QueueItemRow
          doc={notExtractedDoc}
          isSelected={false}
          onSelectDoc={onSelectDoc}
          onOpenSettings={vi.fn()}
          onRemoveDoc={onRemoveDoc}
        />
      </div>
    );

    const removeBtn = screen.getByRole('button', { name: 'Remove row1.pdf' });
    removeBtn.focus();
    await user.keyboard(' ');
    expect(onRemoveDoc).toHaveBeenCalledWith('doc-row-1');
    expect(onSelectDoc).not.toHaveBeenCalled();

    const row = screen.getByRole('listitem');
    row.focus();
    const spaceEvent = new KeyboardEvent('keydown', { key: ' ', bubbles: true, cancelable: true });
    row.dispatchEvent(spaceEvent);
    expect(spaceEvent.defaultPrevented).toBe(true);
    expect(onSelectDoc).toHaveBeenCalledWith('doc-row-1');

    // Aligned processing fallback: || 0 in both badge and progress text
    const processingDoc: DocumentItem = {
      ...notExtractedDoc,
      id: 'doc-proc-0',
      status: 'Processing',
      processedPages: 0,
      pages: 3,
    };
    rerender(
      <div role="list">
        <QueueItemRow
          doc={processingDoc}
          isSelected={false}
          onSelectDoc={onSelectDoc}
          onOpenSettings={vi.fn()}
        />
      </div>
    );
    expect(screen.getAllByText('Processing 0 of 3 pages')).toHaveLength(2);
  });

  it('Wave 2: surfaces page_progress status/error, non-truncation PARTIAL status_note, QueueItemRow Partial badge, and JSON Tree PARTIAL fields', async () => {
    const user = userEvent.setup();
    const docRunning: DocumentItem = {
      id: 'doc-partial-err-1',
      name: 'layout-partial.pdf',
      pages: 2,
      size: '1.2 MB',
      status: 'Processing',
      processedPages: 0,
      currentPage: 1,
      docType: 'invoice',
      extractedText: '',
    };

    global.fetch = vi.fn().mockImplementation((url: string, init?: RequestInit) => {
      const urlStr = String(url);
      if (urlStr === '/api/documents' && (!init || !init.method || init.method === 'GET')) {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => [docRunning],
        } as Response);
      }
      if (urlStr === '/api/server/status') {
        return Promise.resolve({
          ok: true,
          status: 200,
          json: async () => ({ status: 'ready', ownership: 'managed' }),
        } as Response);
      }
      return Promise.resolve({ ok: true, status: 200, json: async () => ({}) } as Response);
    });

    render(<App />);

    await screen.findByRole('button', { name: 'Cancel extraction' });
    expect(activeEventSource).not.toBeNull();

    // Page 1 succeeds, Page 2 fails with page_progress status PARTIAL + error (not truncated)
    act(() => {
      activeEventSource!.emit('page_progress', {
        job_id: docRunning.id,
        page_number: 1,
        total_pages: 2,
        text: 'Page 1 extracted cleanly',
        latency: 0.4,
        tokens: 20,
        truncated: false,
        status: 'SUCCESS',
        error: null,
      });
      activeEventSource!.emit('page_progress', {
        job_id: docRunning.id,
        page_number: 2,
        total_pages: 2,
        text: '',
        latency: 0.2,
        tokens: 0,
        truncated: false,
        status: 'PARTIAL',
        error: 'Layout detector timed out on page 2',
      });
      activeEventSource!.emit('completed', {
        job_id: docRunning.id,
        pages: 2,
        total_pages: 2,
        status: 'partial',
        truncated: false,
        truncated_pages: [],
        status_note: null,
      });
    });

    // QueueItemRow must show Partial badge (not Truncated) and fallback statusNote (not Output truncated)
    await waitFor(() => {
      expect(screen.getByText('Partial · 2 pages')).toBeInTheDocument();
      expect(screen.queryByText('Truncated · 2 pages')).not.toBeInTheDocument();
      expect(screen.queryByText('Ceiling reached (4096 tokens)')).not.toBeInTheDocument();
      expect(screen.queryByText(/Output truncated \(hit token limit\)/i)).not.toBeInTheDocument();
    });
    expect(screen.getAllByText(/Partial extraction completed with errors/i).length).toBeGreaterThanOrEqual(1);

    // Navigate to page 2 and verify activePageData.error is surfaced
    const nextPageBtn = screen.getByRole('button', { name: 'Next' });
    await user.click(nextPageBtn);
    expect(await screen.findByText(/Layout detector timed out on page 2/i)).toBeInTheDocument();

    // Switch to JSON Tree tab and verify page status PARTIAL, page error, and root error
    const jsonTab = screen.getByRole('tab', { name: /JSON Tree/i });
    await user.click(jsonTab);
    const jsonPanel = screen.getByRole('tabpanel', { name: /JSON Tree/i });
    expect(jsonPanel.textContent).toContain('"status": "PARTIAL"');
    expect(jsonPanel.textContent).toContain('"error": "Layout detector timed out on page 2"');
    expect(jsonPanel.textContent).toContain('"error": "Partial extraction completed with errors"');
  });
});

