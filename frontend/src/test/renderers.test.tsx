import { describe, it, expect, vi, afterEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { FormulaRenderer } from '../components/renderers/FormulaRenderer';
import { TableRenderer, parseHtmlTableSnippet, parseMarkdownPipeTable } from '../components/renderers/TableRenderer';
import { MarkdownRenderer } from '../components/renderers/MarkdownRenderer';
import { renderKatexToString, tokenizeMathSpans } from '../components/renderers/mathUtils';
import { ToastProvider } from '../context/ToastContext';
import { ToastContainer } from '../components/common/ToastContainer';

describe('OCR Output Renderers', () => {
  it('renders KaTeX formula and toggles raw LaTeX source', () => {
    render(<FormulaRenderer latex="$$E = mc^2$$" />);
    expect(screen.getByText('Mathematical Formula')).toBeInTheDocument();
    const toggleBtn = screen.getByTitle('View LaTeX Source');
    fireEvent.click(toggleBtn);
    expect(screen.getByText('E = mc^2')).toBeInTheDocument();
  });

  it('renders HTML table with colspan/rowspan and markdown pipe table', () => {
    render(
      <TableRenderer
        tableHtml="<table><tr><th colspan='2'>Header</th></tr><tr><td>A</td><td>B</td></tr></table>"
      />
    );
    expect(screen.getByText('Structured Table')).toBeInTheDocument();
    expect(screen.getByText('Header')).toHaveAttribute('colspan', '2');
    expect(screen.getByText('A')).toBeInTheDocument();
  });

  it('renders headings, formulas, and tables in MarkdownRenderer', () => {
    const md = `# Document Title\n\nIntro paragraph\n\n| Col1 | Col2 |\n| --- | --- |\n| V1 | V2 |`;
    render(<MarkdownRenderer content={md} />);
    expect(screen.getByText('Document Title')).toBeInTheDocument();
    expect(screen.getByText('Intro paragraph')).toBeInTheDocument();
    expect(screen.getByText('V1')).toBeInTheDocument();
  });

  it('neutralizes XSS payloads, preserves OTSL <br /> newlines, and clamps huge spans', () => {
    const writeTextMock = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText: writeTextMock },
    });

    const { container } = render(
      <TableRenderer
        tableHtml="<table><tr><td colspan='999999' rowspan='500'>Line 1<br />Line 2<script>alert(1)</script><style>.x{color:red}</style></td></tr></table>"
      />
    );

    expect(container.querySelector('script')).toBeNull();
    expect(container.querySelector('style')).toBeNull();
    const cell = container.querySelector('td');
    expect(cell).not.toBeNull();
    expect(cell).toHaveAttribute('colspan', '64');
    expect(cell).toHaveAttribute('rowspan', '64');
    expect(cell?.textContent).toBe('Line 1\nLine 2');
    expect(cell?.className).toContain('whitespace-pre-line');

    const nested = parseHtmlTableSnippet(
      '<table><tr><td>Outer<table><tr><td>Inner</td></tr></table></td></tr></table>'
    );
    expect(nested.headerRows).toHaveLength(0);
    expect(nested.bodyRows).toHaveLength(1);
    expect(nested.bodyRows[0].cells).toHaveLength(1);

    fireEvent.click(screen.getByTitle('Copy table as TSV (Excel/Sheets)'));
    expect(writeTextMock).toHaveBeenCalledWith('Line 1 Line 2');
  });

  it('keeps Windows paths as prose, buffers multi-line $$ formulas, and caps KaTeX maxSize', () => {
    render(<MarkdownRenderer content={'\\Users\\docs\\scan.pdf\n\n$$\n\\frac{a}{b}\n$$'} />);
    expect(screen.getByText('\\Users\\docs\\scan.pdf').tagName).toBe('P');
    expect(screen.getAllByText('Mathematical Formula')).toHaveLength(1);

    const { container } = render(<FormulaRenderer latex={'\\rule{500em}{500em}'} />);
    const ruleEl = container.querySelector('.katex-html .katex-rule');
    expect(ruleEl).not.toBeNull();
    expect(ruleEl?.getAttribute('style')).toContain('10em');
    expect(ruleEl?.getAttribute('style')).not.toContain('500em');
  });

  it('applies min-w-[3rem] to trailing empty table cells in dark and paper variants', () => {
    const html =
      '<table><thead><tr><th>Col A</th><th>Col B</th><th></th></tr></thead><tbody><tr><td>1</td><td>2</td><td></td></tr></tbody></table>';

    for (const variant of ['dark', 'paper'] as const) {
      const { container, unmount } = render(<TableRenderer tableHtml={html} variant={variant} />);
      const headerCells = container.querySelectorAll('thead th');
      const bodyCells = container.querySelectorAll('tbody td');
      expect(headerCells).toHaveLength(3);
      expect(bodyCells).toHaveLength(3);
      expect(headerCells[2].className).toContain('min-w-[3rem]');
      expect(bodyCells[2].className).toContain('min-w-[3rem]');
      unmount();
    }
  });

  it('strips \\(...\\) delimiters in FormulaRenderer and renders without KaTeX errors', () => {
    const { container } = render(
      <FormulaRenderer latex={'\\( l_{rate} = d_{\\text{model}}^{-0.5} \\)'} />
    );
    expect(container.querySelectorAll('.katex')).toHaveLength(1);
    expect(container.querySelectorAll('.katex-error')).toHaveLength(0);
    fireEvent.click(screen.getByTitle('View LaTeX Source'));
    expect(screen.getByText('l_{rate} = d_{\\text{model}}^{-0.5}')).toBeInTheDocument();
  });

  it('renders prose paragraphs containing inline \\(...\\) math instead of a formula card', () => {
    const footnote =
      '\\(^{4}\\)To illustrate why the dot products get large, assume that the components of q and k are independent random variables with mean 0 and variance 1. Then their dot product, \\(q \\cdot k = \\sum_{i=1}^{d_k} q_i k_i \\), has mean 0 and variance \\(d_k\\).';
    const { container } = render(<MarkdownRenderer content={footnote} />);
    expect(screen.queryByText('Mathematical Formula')).toBeNull();
    expect(container.querySelectorAll('p')).toHaveLength(1);
    expect(container.querySelectorAll('.katex')).toHaveLength(3);
    expect(container.querySelectorAll('.katex-error')).toHaveLength(0);
  });

  it('distinguishes standalone \\(...\\) formulas from multi-span prose paragraphs', () => {
    const standalone = render(<MarkdownRenderer content={'\\(E = mc^2\\)'} />);
    expect(screen.getByText('Mathematical Formula')).toBeInTheDocument();
    expect(standalone.container.querySelectorAll('.katex')).toHaveLength(1);
    expect(standalone.container.querySelectorAll('.katex-error')).toHaveLength(0);
    standalone.unmount();

    for (const line of ['\\(a\\) and \\(b\\)', '$x$ equals $y$']) {
      const { container, unmount } = render(<MarkdownRenderer content={line} />);
      expect(screen.queryByText('Mathematical Formula')).toBeNull();
      expect(container.querySelectorAll('p')).toHaveLength(1);
      expect(container.querySelectorAll('.katex')).toHaveLength(2);
      expect(container.querySelectorAll('.katex-error')).toHaveLength(0);
      unmount();
    }
  });

  it('buffers multi-line \\[ ... \\] blocks into a single FormulaRenderer', () => {
    const { container } = render(<MarkdownRenderer content={'\\[\n\\frac{a}{b}\n\\]'} />);
    expect(screen.getAllByText('Mathematical Formula')).toHaveLength(1);
    expect(container.querySelectorAll('.katex')).toHaveLength(1);
    expect(container.querySelectorAll('.katex-error')).toHaveLength(0);
  });

  it('falls back to plain paragraphs for empty, unclosed, and escaped math delimiters', () => {
    const cases = ['\\(\\)', '\\( x + 1', '\\\\(not math\\\\)', '\\$5 and \\$10'];
    for (const text of cases) {
      const { container, unmount } = render(<MarkdownRenderer content={text} />);
      expect(screen.queryByText('Mathematical Formula')).toBeNull();
      expect(container.querySelectorAll('p')).toHaveLength(1);
      expect(container.querySelectorAll('.katex')).toHaveLength(0);
      expect(container.querySelectorAll('.katex-error')).toHaveLength(0);
      unmount();
    }
  });

  it('renders inline math in headings without .katex-display and preserves currency text', () => {
    const md = '## Loss \\(\\mathcal{L}\\) and \\[x^2\\]\n\nTotal is $10 and $20 (or $10-$20).';
    const { container } = render(<MarkdownRenderer content={md} />);
    const heading = container.querySelector('h3');
    expect(heading).not.toBeNull();
    expect(heading?.querySelectorAll('.katex')).toHaveLength(2);
    expect(heading?.querySelectorAll('.katex-display')).toHaveLength(0);

    const paragraph = container.querySelector('p');
    expect(paragraph?.textContent).toBe('Total is $10 and $20 (or $10-$20).');
    expect(paragraph?.querySelectorAll('.katex')).toHaveLength(0);
  });

  it('blocks XSS payloads in prose and KaTeX \\href links', () => {
    const payload = '<img src=x onerror=alert(1)> \\(\\href{javascript:alert(1)}{click}\\)';
    const { container } = render(<MarkdownRenderer content={payload} />);
    expect(container.querySelectorAll('img')).toHaveLength(0);
    expect(container.querySelectorAll('a')).toHaveLength(0);
  });

  it('renders inline math in TableRenderer without display mode, blocks XSS, and preserves plain CSV/TSV copy', () => {
    const writeTextMock = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText: writeTextMock },
    });

    const html =
      '<table><tbody><tr><td>Line 1 \\(d_k\\) $$y$$<br />Line 2 <img src=x onerror=alert(1)></td></tr></tbody></table>';
    const { container } = render(<TableRenderer tableHtml={html} />);
    const cell = container.querySelector('td');
    expect(cell).not.toBeNull();
    expect(cell?.className).toContain('whitespace-pre-line');
    expect(cell?.querySelectorAll('.katex')).toHaveLength(2);
    expect(cell?.querySelectorAll('.katex-display')).toHaveLength(0);
    expect(container.querySelectorAll('img')).toHaveLength(0);

    fireEvent.click(screen.getByTitle('Copy table as TSV (Excel/Sheets)'));
    expect(writeTextMock).toHaveBeenCalledWith('Line 1 \\(d_k\\) $$y$$ Line 2');

    fireEvent.click(screen.getByTitle('Copy table as CSV'));
    expect(writeTextMock).toHaveBeenCalledWith('"Line 1 \\(d_k\\) $$y$$\nLine 2"');
  });

  it('does not swallow following lines after empty single-line \\[\\] or $$  $$ delimiters', () => {
    for (const emptyDelim of ['\\[\\]', '$$  $$']) {
      const { container, unmount } = render(
        <MarkdownRenderer content={`${emptyDelim}\nFollowing paragraph.`} />
      );
      expect(screen.queryByText('Mathematical Formula')).toBeNull();
      expect(screen.getByText('Following paragraph.').tagName).toBe('P');
      expect(container.querySelectorAll('.katex')).toHaveLength(0);
      unmount();
    }
  });

  it('does not let an unclosed currency $ steal the second $ from an inline $$...$$ span', () => {
    const { container } = render(<MarkdownRenderer content={'Cost $5 and $$x^2$$.'} />);
    expect(screen.queryByText('Mathematical Formula')).toBeNull();
    const paragraph = container.querySelector('p');
    expect(paragraph).not.toBeNull();
    expect(paragraph?.textContent).toContain('Cost $5 and ');
    expect(paragraph?.querySelectorAll('.katex')).toHaveLength(1);
    expect(paragraph?.querySelectorAll('.katex-display')).toHaveLength(0);
    expect(paragraph?.querySelectorAll('.katex-error')).toHaveLength(0);
  });

  afterEach(() => {
    vi.restoreAllMocks();
    vi.useRealTimers();
  });

  it('preserves subsequent lines when <table>, $$, or \\[ blocks are unclosed', () => {
    const cases = [
      '<table><tr><td>Broken\nPage 2 heading\nPage 2 body',
      '$$\n\\frac{a}{b}\nPage 2 body',
      '\\[\n\\sum_{i=1}^n i\nPage 2 body',
    ];

    for (const content of cases) {
      const { unmount } = render(<MarkdownRenderer content={content} />);
      expect(screen.getByText('Page 2 body').tagName).toBe('P');
      unmount();
    }
  });

  it('preserves surrounding prose around inline HTML tables and renders multiple tables on one line', () => {
    const line =
      'Intro prose <table><tr><td>A</td></tr></table> middle prose <table><tr><td>B</td></tr></table> outro prose';
    const { container } = render(<MarkdownRenderer content={line} />);
    expect(screen.getByText('Intro prose')).toBeInTheDocument();
    expect(screen.getByText('middle prose')).toBeInTheDocument();
    expect(screen.getByText('outro prose')).toBeInTheDocument();
    expect(container.querySelectorAll('table')).toHaveLength(2);
    expect(screen.getByText('A')).toBeInTheDocument();
    expect(screen.getByText('B')).toBeInTheDocument();
  });

  it('keeps single-line pipe expressions and separatorless pipe rows as text instead of dropping them', () => {
    const { container } = render(
      <MarkdownRenderer content={'|x + y|\n\n| A | B |\n| C | D |'} />
    );
    expect(container.querySelectorAll('table')).toHaveLength(0);
    expect(screen.getByText('|x + y|').tagName).toBe('P');
    expect(screen.getByText('| A | B |').tagName).toBe('P');
    expect(screen.getByText('| C | D |').tagName).toBe('P');

    expect(parseMarkdownPipeTable(['|x + y|']).headerRows).toHaveLength(0);
    expect(parseMarkdownPipeTable(['| A | B |', '| C | D |']).headerRows).toHaveLength(0);
  });

  it('tokenizes repeated unclosed currency delimiters in linear time', () => {
    const payload = '$1 '.repeat(15000);
    const start = performance.now();
    const segments = tokenizeMathSpans(payload);
    const elapsedMs = performance.now() - start;

    expect(segments).toHaveLength(1);
    expect(segments[0]).toEqual({ type: 'text', value: payload });
    expect(elapsedMs).toBeLessThan(100);
  });

  it('falls back to escaped plain text without KaTeX expansion when math input exceeds 8,192 characters', () => {
    const oversized = '<img src=x onerror=alert(1)>' + 'a+'.repeat(4200);
    expect(oversized.length).toBeGreaterThan(8192);

    expect(renderKatexToString(oversized, true)).toBeNull();

    const { container } = render(<FormulaRenderer latex={oversized} />);
    expect(container.querySelector('.katex')).toBeNull();
    expect(container.querySelector('img')).toBeNull();
    expect(container.querySelector('pre')?.textContent).toBe(oversized);
  });

  it('contains KaTeX macro bombs and strips SVG/script XSS payloads in FormulaRenderer and TableRenderer', () => {
    const macroBomb = '\\def\\a{\\a\\a}\\a';
    const { container: formulaContainer } = render(<FormulaRenderer latex={macroBomb} />);
    expect(formulaContainer.querySelector('script')).toBeNull();
    expect(formulaContainer.innerHTML.length).toBeLessThan(50000);

    const xssFormula = '<svg onload="alert(1)"><script>alert(1)</script></svg>';
    const { container: xssFormulaContainer } = render(
      <FormulaRenderer latex={xssFormula} variant="paper" />
    );
    expect(xssFormulaContainer.querySelector('script')).toBeNull();
    expect(xssFormulaContainer.querySelector('svg')).toBeNull();

    const xssTable =
      '<table><tr><td>Safe<svg onload="alert(1)"><script>alert(1)</script></svg></td></tr></table>';
    const { container: tableContainer } = render(
      <TableRenderer tableHtml={xssTable} variant="paper" />
    );
    expect(tableContainer.querySelector('script')).toBeNull();
    expect(tableContainer.querySelector('svg')).toBeNull();
    expect(tableContainer.querySelector('td')?.textContent).toBe('Safe');
  });

  it('surfaces an error toast on clipboard rejection when ToastProvider is present and degrades gracefully without it', async () => {
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {});
    const writeTextMock = vi.fn().mockRejectedValue(new Error('Permission denied'));
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText: writeTextMock },
    });

    const withProvider = render(
      <ToastProvider>
        <FormulaRenderer latex="$$x^2$$" />
        <TableRenderer tableHtml="<table><tr><td>Cell</td></tr></table>" />
        <ToastContainer />
      </ToastProvider>
    );

    fireEvent.click(screen.getByTitle('Copy LaTeX source'));
    await waitFor(() => {
      expect(screen.getAllByRole('alert').length).toBeGreaterThanOrEqual(1);
    });

    fireEvent.click(screen.getByTitle('Copy table as CSV'));
    await waitFor(() => {
      expect(screen.getAllByRole('alert').length).toBeGreaterThanOrEqual(2);
    });
    withProvider.unmount();

    const withoutProvider = render(
      <>
        <FormulaRenderer latex="$$x^2$$" />
        <TableRenderer tableHtml="<table><tr><td>Cell</td></tr></table>" />
      </>
    );
    fireEvent.click(screen.getByTitle('Copy LaTeX source'));
    fireEvent.click(screen.getByTitle('Copy table as CSV'));
    await waitFor(() => {
      expect(warnSpy).toHaveBeenCalledTimes(4);
    });
    withoutProvider.unmount();
  });

  it('clears pending copy reset timeouts cleanly and skips post-unmount timers when unmounted mid-copy', async () => {
    vi.useFakeTimers();
    const setTimeoutSpy = vi.spyOn(globalThis, 'setTimeout');
    const clearTimeoutSpy = vi.spyOn(globalThis, 'clearTimeout');
    let resolveFormulaCopy!: () => void;
    let resolveTableCopy!: () => void;
    let resolveUnmountedFormulaCopy!: () => void;
    const writeTextMock = vi
      .fn()
      .mockImplementationOnce(() => new Promise<void>((resolve) => { resolveFormulaCopy = resolve; }))
      .mockImplementationOnce(() => new Promise<void>((resolve) => { resolveTableCopy = resolve; }))
      .mockImplementationOnce(
        () => new Promise<void>((resolve) => { resolveUnmountedFormulaCopy = resolve; })
      );

    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText: writeTextMock },
    });

    const formulaView = render(<FormulaRenderer latex="$$x^2$$" />);
    fireEvent.click(screen.getByTitle('Copy LaTeX source'));
    resolveFormulaCopy();
    await Promise.resolve();
    await Promise.resolve();
    formulaView.unmount();

    const tableView = render(<TableRenderer tableHtml="<table><tr><td>Cell</td></tr></table>" />);
    fireEvent.click(screen.getByTitle('Copy table as CSV'));
    resolveTableCopy();
    await Promise.resolve();
    await Promise.resolve();
    tableView.unmount();

    expect(clearTimeoutSpy).toHaveBeenCalledTimes(2);

    const callsBeforeUnmount = setTimeoutSpy.mock.calls.length;
    const unmountedView = render(<FormulaRenderer latex="$$y^2$$" />);
    fireEvent.click(screen.getByTitle('Copy LaTeX source'));
    unmountedView.unmount();
    resolveUnmountedFormulaCopy();
    await Promise.resolve();
    await Promise.resolve();
    expect(setTimeoutSpy.mock.calls.length).toBe(callsBeforeUnmount);

    vi.runAllTimers();
  });
});
