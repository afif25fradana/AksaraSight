import React from 'react';
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { OutputFolderModal } from '../components/modals/OutputFolderModal';
import { FileQueuePanel } from '../components/workspace/FileQueuePanel';
import App from '../App';
import { DocumentItem, ExportedFile } from '../types';

const mockFiles: ExportedFile[] = [
  {
    id: 'out-1',
    filename: 'test-doc.md',
    type: 'md',
    timestamp: '2026-10-14 12:00',
    size: '1.2 KB',
    localPath: 'C:\\Users\\Fradana\\Documents\\AksaraSight\\output\\test-doc.md',
    content: '# Extracted Title\nBody text content',
  },
  {
    id: 'out-2',
    filename: 'test-table.json',
    type: 'json',
    timestamp: '2026-10-14 12:05',
    size: '3.4 KB',
    localPath: 'C:\\Users\\Fradana\\Documents\\AksaraSight\\output\\test-table.json',
    content: '{"data": "table"}',
  },
];

describe('OutputFolderModal Component and Live Backend Integration', () => {
  const originalFetch = global.fetch;

  beforeEach(() => {
    vi.restoreAllMocks();
  });

  afterEach(() => {
    global.fetch = originalFetch;
  });

  it('renders files and folder path, and verifies Spike Slice Notice is NOT in the document', () => {
    const customPath = 'C:\\Custom\\Output\\Path';
    render(
      <OutputFolderModal
        isOpen={true}
        onClose={vi.fn()}
        files={mockFiles}
        onDeleteFile={vi.fn()}
        folderPath={customPath}
      />
    );

    expect(screen.getByText(customPath)).toBeInTheDocument();
    expect(screen.getAllByText('test-doc.md').length).toBeGreaterThanOrEqual(1);
    expect(screen.getByText('test-table.json')).toBeInTheDocument();

    // Verify Spike Slice Notice banner is completely removed
    expect(screen.queryByText(/Spike Slice Notice/i)).toBeNull();
  });

  it('clicking "Open in File Explorer" triggers POST /api/output/open with empty path', async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockResolvedValue({
      ok: true,
      json: async () => ({ opened: true, target: 'C:\\Custom\\Output\\Path' }),
    });
    global.fetch = fetchMock;

    render(
      <OutputFolderModal
        isOpen={true}
        onClose={vi.fn()}
        files={mockFiles}
        onDeleteFile={vi.fn()}
        folderPath="C:\\Custom\\Output\\Path"
      />
    );

    const openBtn = screen.getByRole('button', { name: /Open in File Explorer/i });
    await user.click(openBtn);

    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalledWith('/api/output/open', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({}),
      });
    });

    expect(await screen.findByText('Opened in File Explorer')).toBeInTheDocument();
  });

  it('clicking "Reveal in Explorer" triggers POST /api/output/open with specific file path', async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockResolvedValue({
      ok: true,
      json: async () => ({ opened: true, target: mockFiles[0].localPath }),
    });
    global.fetch = fetchMock;

    render(
      <OutputFolderModal
        isOpen={true}
        onClose={vi.fn()}
        files={mockFiles}
        onDeleteFile={vi.fn()}
        folderPath="C:\\Custom\\Output\\Path"
      />
    );

    const revealBtn = screen.getByRole('button', { name: /Reveal in Explorer/i });
    await user.click(revealBtn);

    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalledWith('/api/output/open', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ path: mockFiles[0].localPath }),
      });
    });

    expect(await screen.findByText('Revealed in File Explorer')).toBeInTheDocument();
  });

  it('deleting a file triggers DELETE /api/output/{filename} and calls onDeleteFile', async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockResolvedValue({
      ok: true,
      json: async () => ({ deleted: true, filename: 'test-doc.md' }),
    });
    global.fetch = fetchMock;
    const onDeleteFile = vi.fn();

    render(
      <OutputFolderModal
        isOpen={true}
        onClose={vi.fn()}
        files={mockFiles}
        onDeleteFile={onDeleteFile}
        folderPath="C:\\Custom\\Output\\Path"
      />
    );

    // Click delete icon button
    const deleteBtn = screen.getByRole('button', { name: /Delete file/i });
    await user.click(deleteBtn);

    // Confirmation appears
    expect(screen.getByText('Delete this file?')).toBeInTheDocument();
    const confirmBtn = screen.getByRole('button', { name: /^Yes$/i });
    await user.click(confirmBtn);

    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalledWith('/api/output/test-doc.md', {
        method: 'DELETE',
      });
    });

    expect(onDeleteFile).toHaveBeenCalledWith('out-1');
  });

  it('App rehydrates output files from GET /api/output and renders them in OutputFolderModal', async () => {
    class MockEventSource {
      addEventListener = vi.fn();
      removeEventListener = vi.fn();
      close = vi.fn();
    }
    const originalEventSource = global.EventSource;
    global.EventSource = MockEventSource as any;

    const user = userEvent.setup();
    const fetchMock = vi.fn().mockImplementation((url: string) => {
      if (url.includes('/api/output')) {
        return Promise.resolve({
          ok: true,
          json: async () => ({
            path: 'C:\\Users\\Fradana\\Documents\\AksaraSight\\output',
            files: mockFiles,
          }),
        });
      }
      if (url.includes('/health')) {
        return Promise.resolve({ ok: true, json: async () => ({ status: 'running' }) });
      }
      if (url.includes('/api/documents')) {
        return Promise.resolve({ ok: true, json: async () => [] });
      }
      if (url.includes('/api/server/status')) {
        return Promise.resolve({ ok: true, json: async () => ({ status: 'ready', ownership: 'managed' }) });
      }
      if (url.includes('/api/model/status')) {
        return Promise.resolve({ ok: true, json: async () => ({ downloaded: true }) });
      }
      return Promise.resolve({ ok: true, json: async () => ({}) });
    });
    global.fetch = fetchMock;

    try {
      render(<App />);

      // Open OutputFolderModal from TopNavBar button
      const openOutputBtn = await screen.findByRole('button', { name: /Output Folder/i });
      await user.click(openOutputBtn);

      // Verify modal is open and shows live files
      expect(await screen.findByText('test-table.json')).toBeInTheDocument();
      expect(screen.getByText('C:\\Users\\Fradana\\Documents\\AksaraSight\\output')).toBeInTheDocument();
    } finally {
      global.EventSource = originalEventSource;
    }
  });

  it('dispatches onClose when Escape key is pressed on OutputFolderModal', async () => {
    const user = userEvent.setup();
    const onClose = vi.fn();
    render(
      <OutputFolderModal
        isOpen={true}
        onClose={onClose}
        files={mockFiles}
        onDeleteFile={vi.fn()}
      />
    );

    await user.keyboard('{Escape}');
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it('supports selecting files via keyboard Enter and Space keys', async () => {
    const user = userEvent.setup();
    render(
      <OutputFolderModal
        isOpen={true}
        onClose={vi.fn()}
        files={mockFiles}
        onDeleteFile={vi.fn()}
      />
    );

    const secondFile = screen.getByLabelText('Select file test-table.json');
    expect(secondFile).toHaveAttribute('aria-pressed', 'false');

    secondFile.focus();
    await user.keyboard('{Enter}');
    expect(secondFile).toHaveAttribute('aria-pressed', 'true');

    const firstFile = screen.getByLabelText('Select file test-doc.md');
    firstFile.focus();
    await user.keyboard(' ');
    expect(firstFile).toHaveAttribute('aria-pressed', 'true');
    expect(secondFile).toHaveAttribute('aria-pressed', 'false');
  });

  it('renders "Cancel wait" for Waiting items and "Remove" for non-waiting items in FileQueuePanel', () => {
    const onRemoveFromQueue = vi.fn();
    const onRemoveDoc = vi.fn();

    const testDocs: DocumentItem[] = [
      {
        id: 'doc-wait',
        name: 'waiting-doc.pdf',
        pages: 2,
        status: 'Waiting',
        statusNote: 'Queued #1',
        queuePosition: 1,
        currentPage: 1,
        docType: 'custom-image',
        extractedText: '',
      },
      {
        id: 'doc-not-extracted',
        name: 'not-extracted-doc.pdf',
        pages: 1,
        status: 'Not extracted',
        statusNote: 'Ready',
        currentPage: 1,
        docType: 'custom-image',
        extractedText: '',
      },
    ];

    render(
      <FileQueuePanel
        documents={testDocs}
        selectedDocId="doc-wait"
        onSelectDoc={vi.fn()}
        onAddFiles={vi.fn()}
        onClearFinished={vi.fn()}
        onOpenSettings={vi.fn()}
        onRemoveFromQueue={onRemoveFromQueue}
        onRemoveDoc={onRemoveDoc}
      />
    );

    const cancelWaitBtn = screen.getByRole('button', { name: 'Cancel queued extraction for waiting-doc.pdf' });
    expect(cancelWaitBtn).toBeInTheDocument();
    expect(cancelWaitBtn).toHaveTextContent('Cancel wait');
    expect(cancelWaitBtn).toHaveAttribute('title', 'Cancel queued extraction');

    const removeBtn = screen.getByRole('button', { name: 'Remove not-extracted-doc.pdf' });
    expect(removeBtn).toBeInTheDocument();
    expect(removeBtn).toHaveTextContent('Remove');
    expect(removeBtn).toHaveAttribute('title', 'Remove file');
  });

  it('Wave 3: un-nests Reveal button into sibling, renders Info icon without emoji, enforces min hit targets, cleans timers, and traps focus across closed->open->Tab->close', async () => {
    const user = userEvent.setup();
    const docxFile: ExportedFile = {
      id: 'out-docx',
      filename: 'report.docx',
      type: 'docx',
      timestamp: '2026-10-14 12:10',
      size: '5.1 KB',
      localPath: 'C:\\output\\report.docx',
      content: 'DOCX structured text',
    };

    const writeTextMock = vi.fn().mockRejectedValue(new Error('Clipboard denied'));
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText: writeTextMock },
    });

    const Wrapper: React.FC<{ showModal?: boolean }> = () => {
      const [open, setOpen] = React.useState(false);
      return (
        <div>
          <button type="button" onClick={() => setOpen(true)}>
            Open Output Trigger
          </button>
          <OutputFolderModal
            isOpen={open}
            onClose={() => setOpen(false)}
            files={[docxFile, ...mockFiles]}
            onDeleteFile={vi.fn()}
            folderPath="C:\\Custom\\Output\\Path"
          />
        </div>
      );
    };

    render(<Wrapper />);
    const trigger = screen.getByRole('button', { name: 'Open Output Trigger' });
    trigger.focus();
    await user.click(trigger);

    // Sibling buttons inside non-interactive row
    const selectBtn = screen.getByRole('button', { name: 'Select file report.docx' });
    expect(selectBtn).toHaveAttribute('aria-pressed', 'true');
    const rowContainer = selectBtn.parentElement;
    expect(rowContainer).not.toBeNull();
    expect(rowContainer?.tagName.toLowerCase()).toBe('div');
    expect(rowContainer).not.toHaveAttribute('role', 'button');

    const revealButtons = screen.getAllByRole('button', { name: /^Reveal$/i });
    expect(revealButtons.length).toBeGreaterThanOrEqual(1);
    expect(selectBtn).not.toContainElement(revealButtons[0]);
    expect(revealButtons[0].className).toContain('min-h-6');

    // Copy button min-w-6 min-h-6 & clipboard catch
    const copyBtn = screen.getByRole('button', { name: 'Copy folder path' });
    expect(copyBtn.className).toContain('min-w-6');
    expect(copyBtn.className).toContain('min-h-6');
    await user.click(copyBtn);
    expect(writeTextMock).toHaveBeenCalledTimes(1);

    // F-31: Lucide Info icon replaces 'ℹ'
    const docxNotice = screen.getByText(/Microsoft Word OpenXML/i);
    expect(docxNotice.textContent).not.toContain('ℹ');
    expect(docxNotice.className).toContain('flex');
    expect(docxNotice.className).toContain('items-center');
    expect(docxNotice.className).toContain('gap-1.5');
    const infoSvg = docxNotice.querySelector('svg');
    expect(infoSvg).not.toBeNull();
    expect(infoSvg).toHaveAttribute('aria-hidden', 'true');

    // Inline Delete confirm Yes/Cancel min-h-6
    await user.click(screen.getByRole('button', { name: 'Delete file' }));
    const yesBtn = screen.getByRole('button', { name: /^Yes$/i });
    const inlineCancelBtn = screen.getByRole('button', { name: /^Cancel$/i });
    expect(yesBtn.className).toContain('min-h-6');
    expect(inlineCancelBtn.className).toContain('min-h-6');
    await user.click(inlineCancelBtn);

    // Tab wrap from footer Close to header Close
    const closeBtns = screen.getAllByRole('button', { name: 'Close' });
    const headerClose = closeBtns[0];
    const footerClose = closeBtns[closeBtns.length - 1];
    footerClose.focus();
    await user.tab();
    expect(document.activeElement).toBe(headerClose);

    // Close via Escape returns focus immediately to trigger
    await user.keyboard('{Escape}');
    await waitFor(() => {
      expect(document.activeElement).toBe(trigger);
    });
  });

  it('Wave 3: clears pending Copy and Explorer timers on unmount', async () => {
    const user = userEvent.setup();
    const clearTimeoutSpy = vi.spyOn(window, 'clearTimeout');
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText: vi.fn().mockResolvedValue(undefined) },
    });
    global.fetch = vi.fn().mockResolvedValue({
      ok: true,
      json: async () => ({ opened: true, target: 'C:\\Custom\\Output\\Path' }),
    } as any);

    const { unmount } = render(
      <OutputFolderModal
        isOpen={true}
        onClose={vi.fn()}
        files={mockFiles}
        onDeleteFile={vi.fn()}
        folderPath="C:\\Custom\\Output\\Path"
      />
    );

    const copyBtn = screen.getByRole('button', { name: 'Copy folder path' });
    await user.click(copyBtn);
    const openBtn = screen.getByRole('button', { name: /Open in File Explorer/i });
    await user.click(openBtn);
    await screen.findByText('Opened in File Explorer');

    clearTimeoutSpy.mockClear();
    unmount();
    expect(clearTimeoutSpy.mock.calls.length).toBeGreaterThanOrEqual(2);
    clearTimeoutSpy.mockRestore();
  });
});


