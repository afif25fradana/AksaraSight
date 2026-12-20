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
});
