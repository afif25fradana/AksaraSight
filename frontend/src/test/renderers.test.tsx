import { describe, it, expect, vi } from 'vitest';
import { render, screen, fireEvent } from '@testing-library/react';
import { FormulaRenderer } from '../components/renderers/FormulaRenderer';
import { TableRenderer, parseHtmlTableSnippet } from '../components/renderers/TableRenderer';
import { MarkdownRenderer } from '../components/renderers/MarkdownRenderer';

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
});
