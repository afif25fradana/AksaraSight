/// <reference types="vite/client" />
import { describe, it, expect, vi, afterEach } from 'vitest';
import { render, screen, fireEvent, waitFor, within, act } from '@testing-library/react';
import { ExportModal } from '../components/workspace/ExportModal';
import exportModalSource from '../components/workspace/ExportModal.tsx?raw';
import { MarkdownRenderer } from '../components/renderers/MarkdownRenderer';
import { ToastProvider, useToastState } from '../context/ToastContext';
import type { DocumentItem } from '../types';

const multiPageDoc: DocumentItem = {
  id: 'doc-multi',
  name: 'quarterly-report.pdf',
  path: 'C:\\docs\\quarterly-report.pdf',
  pages: 2,
  processedPages: 2,
  currentPage: 2,
  size: '2.1 MB',
  status: 'Done',
  statusNote: null,
  extractedText: '',
  pagesData: {
    1: {
      pageNumber: 1,
      text: '# Summary\n\n| Metric | Value |\n| --- | --- |\n| Revenue | $120k |',
      isTruncated: false,
      error: null,
      status: 'SUCCESS',
      latency: 0.4,
      tokens: 32,
    },
    2: {
      pageNumber: 2,
      text: '## Formula\n\n$$E = mc^2$$\n\nClosing notes.',
      isTruncated: false,
      error: null,
      status: 'SUCCESS',
      latency: 0.5,
      tokens: 28,
    },
  },
  promptMode: 'text',
  previewImageUrl: 'http://aksara.localhost/preview/doc-multi/2?dpi=100',
};

const singlePageDoc: DocumentItem = {
  ...multiPageDoc,
  id: 'doc-single',
  name: 'memo.pdf',
  pages: 1,
  processedPages: 1,
  currentPage: 1,
  pagesData: {
    1: multiPageDoc.pagesData[1],
  },
};

function ToastDisplay() {
  const toasts = useToastState();
  return (
    <div data-testid="toast-list">
      {toasts.map((item) => (
        <div key={item.id} role="alert" data-variant={item.type}>
          {item.message}
        </div>
      ))}
    </div>
  );
}

describe('ExportModal', () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('enforces strict .docx and .md format restraint, defaults to Word, and updates format summary', () => {
    render(
      <ExportModal isOpen={true} doc={multiPageDoc} onClose={vi.fn()} onExport={vi.fn()} />
    );

    const dialog = screen.getByRole('dialog');
    const radioGroup = within(dialog).getByRole('radiogroup', { name: 'Export format' });
    const radios = within(radioGroup).getAllByRole('radio');

    expect(radios).toHaveLength(2);
    expect(radios[0]).toHaveTextContent(/DOCX.*Word/);
    expect(radios[0]).toHaveAttribute('aria-checked', 'true');
    expect(radios[1]).toHaveTextContent(/MD.*Markdown/);
    expect(radios[1]).toHaveAttribute('aria-checked', 'false');

    const disallowedFormats = ['.txt', '.json', '.pdf', '.html', '.srt', 'Plain Text', 'JSON'];
    for (const token of disallowedFormats) {
      expect(within(radioGroup).queryByText(token, { exact: false })).toBeNull();
    }

    expect(
      within(dialog).getByText('Formatted Word document with headings, tables, and equations.')
    ).toBeInTheDocument();

    fireEvent.click(radios[1]);
    expect(radios[1]).toHaveAttribute('aria-checked', 'true');
    expect(radios[0]).toHaveAttribute('aria-checked', 'false');
    expect(
      within(dialog).getByText('Plain Markdown text with headings and formatting.')
    ).toBeInTheDocument();

    radios[1].focus();
    fireEvent.keyDown(radios[1], { key: 'ArrowLeft' });
    expect(radios[0]).toHaveAttribute('aria-checked', 'true');
    expect(radios[0]).toHaveFocus();
  });

  it('updates live preview for docx paper sheets, md source, page breaks, and scope', () => {
    render(
      <ExportModal isOpen={true} doc={multiPageDoc} onClose={vi.fn()} onExport={vi.fn()} />
    );

    const dialog = screen.getByRole('dialog');

    // Default: .docx + All pages + Page breaks ON -> 2 stacked white paper sheets without dark toolbars
    expect(dialog.querySelectorAll('div.bg-white.text-neutral-900')).toHaveLength(2);
    expect(within(dialog).getByText('Summary')).toBeInTheDocument();
    expect(within(dialog).getByText('$120k')).toBeInTheDocument();
    expect(within(dialog).getByText('Closing notes.')).toBeInTheDocument();
    expect(within(dialog).queryByText('Structured Table')).toBeNull();
    expect(within(dialog).queryByText('Copy CSV')).toBeNull();
    expect(within(dialog).queryByText('Copy TSV')).toBeNull();
    expect(within(dialog).queryByText('Mathematical Formula')).toBeNull();
    expect(within(dialog).queryByText('LaTeX Source')).toBeNull();

    // Toggle Page breaks OFF -> single continuous white sheet
    const pageBreaksSwitch = within(dialog).getByRole('switch', { name: 'Page breaks' });
    expect(pageBreaksSwitch).toHaveAttribute('aria-checked', 'true');
    fireEvent.click(pageBreaksSwitch);
    expect(pageBreaksSwitch).toHaveAttribute('aria-checked', 'false');
    expect(dialog.querySelectorAll('div.bg-white.text-neutral-900')).toHaveLength(1);
    expect(within(dialog).getByText('Summary')).toBeInTheDocument();
    expect(within(dialog).getByText('Closing notes.')).toBeInTheDocument();

    // Switch to Markdown -> <pre> without --- divider when Page breaks is OFF
    fireEvent.click(within(dialog).getByRole('radio', { name: /Markdown/i }));
    const preOff = dialog.querySelector('pre');
    expect(preOff).not.toBeNull();
    expect(preOff?.textContent).toContain('# Summary');
    expect(preOff?.textContent).toContain('## Formula');
    expect(preOff?.textContent).not.toContain('\n\n---\n\n');

    // Toggle Page breaks ON -> <pre> includes --- divider between pages
    fireEvent.click(pageBreaksSwitch);
    expect(pageBreaksSwitch).toHaveAttribute('aria-checked', 'true');
    const preOn = dialog.querySelector('pre');
    expect(preOn?.textContent).toContain('\n\n---\n\n');

    // Switch Scope to Page 2 -> updates preview to page 2 only and disables Page breaks
    fireEvent.click(within(dialog).getByRole('button', { name: 'Page 2' }));
    expect(pageBreaksSwitch).toBeDisabled();
    const preCurrent = dialog.querySelector('pre');
    expect(preCurrent?.textContent).not.toContain('# Summary');
    expect(preCurrent?.textContent).toContain('## Formula');
    expect(within(dialog).getByText(/1 page/)).toBeInTheDocument();

    // Switch Scope back to All pages -> restores full preview and re-enables Page breaks
    fireEvent.click(within(dialog).getByRole('button', { name: 'All pages' }));
    expect(pageBreaksSwitch).toBeEnabled();
    expect(dialog.querySelector('pre')?.textContent).toContain('# Summary');
    expect(within(dialog).getByText(/2 pages/)).toBeInTheDocument();
  });

  it('locks scope and disables page breaks for single-page documents', () => {
    render(
      <ExportModal isOpen={true} doc={singlePageDoc} onClose={vi.fn()} onExport={vi.fn()} />
    );

    const dialog = screen.getByRole('dialog');
    const allPagesBtn = within(dialog).getByRole('button', { name: 'All pages' });
    const page1Btn = within(dialog).getByRole('button', { name: 'Page 1' });
    const pageBreaksSwitch = within(dialog).getByRole('switch', { name: 'Page breaks' });

    expect(allPagesBtn).toHaveAttribute('aria-pressed', 'true');
    expect(allPagesBtn).toBeDisabled();
    expect(page1Btn).toBeDisabled();
    expect(pageBreaksSwitch).toBeDisabled();
  });

  it('shows empty state and disables Copy and Save when current page is blank, failed, or unprocessed', () => {
    const cases: Array<{ label: string; doc: DocumentItem }> = [
      {
        label: 'blank',
        doc: {
          ...multiPageDoc,
          currentPage: 2,
          pagesData: {
            1: multiPageDoc.pagesData[1],
            2: {
              pageNumber: 2,
              text: '   ',
              isTruncated: false,
              error: null,
              status: 'SUCCESS',
              latency: 0.2,
              tokens: 0,
            },
          },
        },
      },
      {
        label: 'failed',
        doc: {
          ...multiPageDoc,
          currentPage: 2,
          pagesData: {
            1: multiPageDoc.pagesData[1],
            2: {
              pageNumber: 2,
              text: 'Partial failed text',
              isTruncated: false,
              error: 'VLM timeout',
              status: 'FAILED',
              latency: 60,
              tokens: 0,
            },
          },
        },
      },
      {
        label: 'unprocessed',
        doc: {
          ...multiPageDoc,
          currentPage: 2,
          processedPages: 1,
          pagesData: {
            1: multiPageDoc.pagesData[1],
          },
        },
      },
    ];

    for (const testCase of cases) {
      const { unmount } = render(
        <ExportModal isOpen={true} doc={testCase.doc} onClose={vi.fn()} onExport={vi.fn()} />
      );

      const dialog = screen.getByRole('dialog');
      fireEvent.click(within(dialog).getByRole('button', { name: 'Page 2' }));

      expect(
        within(dialog).getByText('Page 2 has no extracted text'),
        `Expected empty state for ${testCase.label} page`
      ).toBeInTheDocument();
      expect(within(dialog).getByRole('button', { name: 'Copy' })).toBeDisabled();
      expect(within(dialog).getByRole('button', { name: 'Save' })).toBeDisabled();
      unmount();
    }
  });

  it('copies scoped Markdown, shows Copied feedback, and surfaces toast.error on clipboard failure', async () => {
    const writeTextMock = vi.fn().mockResolvedValueOnce(undefined);
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText: writeTextMock },
    });

    render(
      <ToastProvider>
        <ExportModal isOpen={true} doc={multiPageDoc} onClose={vi.fn()} onExport={vi.fn()} />
        <ToastDisplay />
      </ToastProvider>
    );

    const dialog = screen.getByRole('dialog');
    fireEvent.click(within(dialog).getByRole('button', { name: 'Page 2' }));
    fireEvent.click(within(dialog).getByRole('button', { name: 'Copy' }));

    await waitFor(() => {
      expect(writeTextMock).toHaveBeenCalledWith(multiPageDoc.pagesData[2].text);
      expect(within(dialog).getByText('Copied')).toBeInTheDocument();
    });

    writeTextMock.mockRejectedValueOnce(new Error('Clipboard permission denied'));
    fireEvent.click(within(dialog).getByRole('button', { name: 'All pages' }));
    fireEvent.click(within(dialog).getByRole('button', { name: /Copied|Copy/ }));

    await waitFor(() => {
      expect(screen.getByText('Clipboard permission denied')).toBeInTheDocument();
    });
  });

  it('forwards export options to onExport and closes only when export is not cancelled', async () => {
    const onClose = vi.fn();
    const onExport = vi.fn();

    const { rerender } = render(
      <ExportModal isOpen={true} doc={multiPageDoc} onClose={onClose} onExport={onExport} />
    );

    const dialog = screen.getByRole('dialog');

    // Default options omitted when Save resolves true
    onExport.mockResolvedValueOnce(true);
    fireEvent.click(within(dialog).getByRole('button', { name: 'Save' }));
    await waitFor(() => {
      expect(onExport).toHaveBeenCalledWith(multiPageDoc, 'docx', undefined);
      expect(onClose).toHaveBeenCalledTimes(1);
    });

    // Save resolves void -> still closes
    onExport.mockResolvedValueOnce(undefined);
    fireEvent.click(within(dialog).getByRole('radio', { name: /Markdown/i }));
    fireEvent.click(within(dialog).getByRole('switch', { name: 'Page breaks' }));
    fireEvent.click(within(dialog).getByRole('button', { name: 'Page 2' }));
    fireEvent.click(within(dialog).getByRole('button', { name: 'Save' }));

    await waitFor(() => {
      expect(onExport).toHaveBeenLastCalledWith(multiPageDoc, 'md', {
        pageNumber: 2,
        includePageBreaks: false,
      });
      expect(onClose).toHaveBeenCalledTimes(2);
    });

    // Save resolves false (Save As cancelled) -> stays open (onClose not called)
    onExport.mockResolvedValueOnce(false);
    rerender(
      <ExportModal isOpen={true} doc={multiPageDoc} onClose={onClose} onExport={onExport} />
    );
    fireEvent.click(within(dialog).getByRole('button', { name: 'Save' }));

    await waitFor(() => {
      expect(onExport).toHaveBeenCalledTimes(3);
    });
    expect(onClose).toHaveBeenCalledTimes(2);
    expect(screen.getByRole('dialog')).toBeInTheDocument();
  });

  it('handles Escape, backdrop click, drag-release guard, and blocks dismissal while saving', async () => {
    const onClose = vi.fn();
    let resolveSave!: (value: boolean) => void;
    const onExport = vi.fn(
      () =>
        new Promise<boolean>((resolve) => {
          resolveSave = resolve;
        })
    );

    render(
      <ExportModal isOpen={true} doc={multiPageDoc} onClose={onClose} onExport={onExport} />
    );

    const dialog = screen.getByRole('dialog');
    expect(dialog).toHaveAttribute('aria-modal', 'true');
    const backdrop = dialog.parentElement!;

    // Drag starting inside dialog and releasing on backdrop must NOT close
    fireEvent.mouseDown(dialog);
    fireEvent.click(backdrop);
    expect(onClose).not.toHaveBeenCalled();

    // Mousedown + click on backdrop closes modal
    fireEvent.mouseDown(backdrop);
    fireEvent.click(backdrop);
    expect(onClose).toHaveBeenCalledTimes(1);

    // Escape closes modal
    fireEvent.keyDown(window, { key: 'Escape' });
    expect(onClose).toHaveBeenCalledTimes(2);

    // While isSaving is true, Escape and backdrop clicks are blocked
    fireEvent.click(within(dialog).getByRole('button', { name: 'Save' }));
    expect(within(dialog).getByText('Saving...')).toBeInTheDocument();

    fireEvent.keyDown(window, { key: 'Escape' });
    fireEvent.mouseDown(backdrop);
    fireEvent.click(backdrop);
    expect(onClose).toHaveBeenCalledTimes(2);

    resolveSave(true);
    await waitFor(() => {
      expect(onClose).toHaveBeenCalledTimes(3);
    });
  });

  it('renders paper variant on light surfaces without dark toolbars while preserving default dark variant', () => {
    const content = '# Heading\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n\n$$x + y = z$$';

    const { container: paperContainer } = render(
      <MarkdownRenderer content={content} variant="paper" />
    );
    expect(paperContainer.querySelector('h2')?.className).toContain('text-neutral-950');
    expect(within(paperContainer).queryByText('Structured Table')).toBeNull();
    expect(within(paperContainer).queryByText('Mathematical Formula')).toBeNull();

    const { container: darkContainer } = render(<MarkdownRenderer content={content} />);
    expect(darkContainer.querySelector('h2')?.className).toContain('text-[#F3F3F3]');
    expect(within(darkContainer).getByText('Structured Table')).toBeInTheDocument();
    expect(within(darkContainer).getByText('Mathematical Formula')).toBeInTheDocument();
  });

  it('keeps word count stable across page break toggles and omits Notice banners from docx paper previews', () => {
    const truncatedDoc: DocumentItem = {
      ...multiPageDoc,
      id: 'doc-truncated',
      currentPage: 1,
      status: 'Truncated',
      statusNote: 'Page 2 was truncated at token limit.',
      pagesData: {
        1: multiPageDoc.pagesData[1],
        2: {
          ...multiPageDoc.pagesData[2],
          status: 'PARTIAL',
          isTruncated: true,
        },
      },
    };

    render(
      <ExportModal isOpen={true} doc={truncatedDoc} onClose={vi.fn()} onExport={vi.fn()} />
    );

    const dialog = screen.getByRole('dialog');
    const wordCountOn = within(dialog).getByText(/2 pages · .+ words/).textContent;

    expect(within(dialog).queryByText(/\[Notice:/)).toBeNull();

    fireEvent.click(within(dialog).getByRole('switch', { name: 'Page breaks' }));
    const wordCountOff = within(dialog).getByText(/2 pages · .+ words/).textContent;
    expect(wordCountOff).toBe(wordCountOn);
    expect(within(dialog).queryByText(/\[Notice:/)).toBeNull();

    fireEvent.click(within(dialog).getByRole('button', { name: 'Page 1' }));
    expect(within(dialog).queryByText(/\[Notice:/)).toBeNull();
  });

  it('contains zero legacy WinUI 3 hex tokens and zero emojis in ExportModal.tsx', () => {
    const legacyTokens = ['#202020', '#272727', '#2D2D2D', '#0091E6', '#60CDFF', '#4CC2FF'];
    for (const token of legacyTokens) {
      expect(exportModalSource.toLowerCase()).not.toContain(token.toLowerCase());
    }
    expect(/\p{Extended_Pictographic}/u.test(exportModalSource)).toBe(false);
  });

  it('prevents duplicate export IPC calls on rapid double-click of Save', async () => {
    let resolveSave!: (value: boolean) => void;
    const onExport = vi.fn(
      () =>
        new Promise<boolean>((resolve) => {
          resolveSave = resolve;
        })
    );

    render(
      <ExportModal isOpen={true} doc={multiPageDoc} onClose={vi.fn()} onExport={onExport} />
    );

    const saveButton = within(screen.getByRole('dialog')).getByRole('button', { name: 'Save' });
    act(() => {
      saveButton.dispatchEvent(new MouseEvent('click', { bubbles: true }));
      saveButton.dispatchEvent(new MouseEvent('click', { bubbles: true }));
    });

    expect(onExport).toHaveBeenCalledTimes(1);

    resolveSave(true);
    await waitFor(() => {
      expect(saveButton).not.toBeDisabled();
    });
  });

  it('renders the Page breaks switch at 24px target height (h-6 w-11)', () => {
    render(
      <ExportModal isOpen={true} doc={multiPageDoc} onClose={vi.fn()} onExport={vi.fn()} />
    );

    const toggle = within(screen.getByRole('dialog')).getByRole('switch', { name: 'Page breaks' });
    expect(toggle.className).toContain('h-6');
    expect(toggle.className).toContain('w-11');
  });

  it('short-circuits scoped page and word count computation while closed', () => {
    const pagesDataSpy = vi.fn(() => multiPageDoc.pagesData);
    const lazyDoc = { ...multiPageDoc };
    Object.defineProperty(lazyDoc, 'pagesData', {
      get: pagesDataSpy,
      configurable: true,
    });

    const { rerender } = render(
      <ExportModal isOpen={false} doc={lazyDoc} onClose={vi.fn()} onExport={vi.fn()} />
    );

    expect(screen.queryByRole('dialog')).toBeNull();
    expect(pagesDataSpy).not.toHaveBeenCalled();

    rerender(
      <ExportModal isOpen={true} doc={lazyDoc} onClose={vi.fn()} onExport={vi.fn()} />
    );

    expect(screen.getByRole('dialog')).toBeInTheDocument();
    expect(pagesDataSpy).toHaveBeenCalled();
  });

  it('enables DOCX export for image-only pages in All pages and Current page scopes while keeping Markdown disabled', async () => {
    const onExport = vi.fn().mockResolvedValue(true);
    const onClose = vi.fn();

    const imageOnlyDoc: DocumentItem = {
      ...multiPageDoc,
      id: 'doc-img-only',
      name: 'diagrams.pdf',
      pages: 2,
      processedPages: 2,
      currentPage: 2,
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
          embeddedImageCount: 2,
        },
        2: {
          pageNumber: 2,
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
      <ExportModal isOpen={true} doc={imageOnlyDoc} onClose={onClose} onExport={onExport} />
    );

    const dialog = screen.getByRole('dialog');

    // All pages + DOCX -> Save enabled, Copy disabled (no text)
    expect(within(dialog).getByText('2 figures extracted for DOCX export')).toBeInTheDocument();
    expect(within(dialog).getByText('1 figure extracted for DOCX export')).toBeInTheDocument();
    expect(within(dialog).getByRole('button', { name: 'Save' })).toBeEnabled();
    expect(within(dialog).getByRole('button', { name: 'Copy' })).toBeDisabled();

    fireEvent.click(within(dialog).getByRole('button', { name: 'Save' }));
    await waitFor(() => {
      expect(onExport).toHaveBeenCalledWith(imageOnlyDoc, 'docx', undefined);
    });

    // All pages + Markdown -> Save disabled, Copy disabled
    fireEvent.click(within(dialog).getByRole('radio', { name: /Markdown/i }));
    expect(within(dialog).getByRole('button', { name: 'Save' })).toBeDisabled();
    expect(within(dialog).getByRole('button', { name: 'Copy' })).toBeDisabled();
    expect(
      within(dialog).getByText(/Switch to Word \(DOCX\) to export extracted figures/i)
    ).toBeInTheDocument();

    // Mixed doc: Page 1 text, Page 2 image-only -> Current page (Page 2)
    const mixedMultiPageDoc: DocumentItem = {
      ...multiPageDoc,
      id: 'doc-mixed-multi',
      currentPage: 2,
      pagesData: {
        1: multiPageDoc.pagesData[1],
        2: {
          pageNumber: 2,
          text: '',
          isTruncated: false,
          error: null,
          status: 'SUCCESS',
          latency: 0.2,
          tokens: 0,
          embeddedImageCount: 1,
        },
      },
    };

    rerender(
      <ExportModal isOpen={true} doc={mixedMultiPageDoc} onClose={onClose} onExport={onExport} />
    );

    const mixedDialog = screen.getByRole('dialog');
    fireEvent.click(within(mixedDialog).getByRole('button', { name: 'Page 2' }));

    // Current page (Page 2) + DOCX -> Save enabled, Copy disabled
    expect(within(mixedDialog).getByRole('button', { name: 'Save' })).toBeEnabled();
    expect(within(mixedDialog).getByRole('button', { name: 'Copy' })).toBeDisabled();
    fireEvent.click(within(mixedDialog).getByRole('button', { name: 'Save' }));
    await waitFor(() => {
      expect(onExport).toHaveBeenLastCalledWith(mixedMultiPageDoc, 'docx', { pageNumber: 2 });
    });

    // Current page (Page 2) + Markdown -> Save disabled, Copy disabled
    fireEvent.click(within(mixedDialog).getByRole('radio', { name: /Markdown/i }));
    expect(within(mixedDialog).getByRole('button', { name: 'Save' })).toBeDisabled();
    expect(within(mixedDialog).getByRole('button', { name: 'Copy' })).toBeDisabled();
  });
});
