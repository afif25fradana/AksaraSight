import React, { useMemo } from 'react';
import { TableRenderer, isValidMarkdownPipeTable } from './TableRenderer';
import { FormulaRenderer } from './FormulaRenderer';
import { renderInlineMath, renderMathSegments, tokenizeMathSpans } from './mathUtils';

interface MarkdownRendererProps {
  content: string;
  taskMode?: string;
  className?: string;
  variant?: 'dark' | 'paper';
}

const LATEX_ENV_OR_CMD_RE =
  /^\\(?:begin\{|frac\b|sum\b|int\b|prod\b|sqrt\b|lim\b|alpha\b|beta\b|gamma\b|theta\b|lambda\b|sigma\b|omega\b|Delta\b|Sigma\b|Omega\b|mathbb\b|mathcal\b|mathrm\b|mathbf\b|left\b|right\b|text\b)/;

const TABLE_TAG_RE = /<\/?table(?:\s|>|$)/gi;

export const MarkdownRenderer: React.FC<MarkdownRendererProps> = React.memo(({
  content,
  taskMode = 'text',
  className = '',
  variant = 'dark',
}) => {
  const isPaper = variant === 'paper';

  const renderedElements = useMemo(() => {
    if (!content.trim()) {
      return (
        <div
          className={`${
            isPaper ? 'text-neutral-500' : 'text-[#A6A6A6]'
          } italic p-4 text-center text-[13px]`}
        >
          No content extracted for {taskMode} mode
        </div>
      );
    }

    const lines = content.split('\n');
    let lastClosingDoubleDollarLine = -1;
    let lastClosingBracketLine = -1;
    let lastClosingHtmlTableLine = -1;

    for (let i = 0; i < lines.length; i += 1) {
      const trimmed = lines[i].trim();
      if (trimmed.endsWith('$$')) {
        lastClosingDoubleDollarLine = i;
      }
      if (trimmed.endsWith('\\]')) {
        lastClosingBracketLine = i;
      }
      if (trimmed.toLowerCase().includes('</table>')) {
        lastClosingHtmlTableLine = i;
      }
    }

    const elements: React.ReactNode[] = [];
    let tableBuffer: string[] = [];
    let inTable = false;
    let htmlTableBuffer: string[] = [];
    let htmlTableDepth = 0;
    let mathBuffer: string[] = [];
    let mathBlockEndDelim: '$$' | '\\]' | null = null;

    const renderInlineLine = (rawLine: string, keyPrefix: string) => {
      const trimmed = rawLine.trim();
      if (!trimmed) {
        elements.push(<div key={`${keyPrefix}-empty`} className="h-2.5" />);
        return;
      }

      if (trimmed.startsWith('### ')) {
        elements.push(
          <h4
            key={`${keyPrefix}-h3`}
            className={`text-[14px] font-bold ${
              isPaper ? 'text-neutral-950' : 'text-[#F3F3F3]'
            } mt-3 mb-1`}
          >
            {renderInlineMath(trimmed.slice(4))}
          </h4>
        );
        return;
      }

      if (trimmed.startsWith('## ')) {
        elements.push(
          <h3
            key={`${keyPrefix}-h2`}
            className={`text-[15px] font-bold ${
              isPaper
                ? 'text-neutral-950 border-neutral-200'
                : 'text-[#F3F3F3] border-white/[0.04]'
            } mt-3.5 mb-1.5 border-b pb-1`}
          >
            {renderInlineMath(trimmed.slice(3))}
          </h3>
        );
        return;
      }

      if (trimmed.startsWith('# ')) {
        elements.push(
          <h2
            key={`${keyPrefix}-h1`}
            className={`text-[16px] font-bold ${
              isPaper ? 'text-neutral-950' : 'text-[#F3F3F3]'
            } mt-4 mb-2`}
          >
            {renderInlineMath(trimmed.slice(2))}
          </h2>
        );
        return;
      }

      if (trimmed.startsWith('---')) {
        elements.push(
          <hr
            key={`${keyPrefix}-hr`}
            className={`my-3 border-t ${isPaper ? 'border-neutral-200' : 'border-white/[0.04]'}`}
          />
        );
        return;
      }

      const segments = tokenizeMathSpans(trimmed);
      if (
        (segments.length === 1 && segments[0].type === 'math') ||
        LATEX_ENV_OR_CMD_RE.test(trimmed)
      ) {
        elements.push(<FormulaRenderer key={`${keyPrefix}-formula`} latex={trimmed} variant={variant} />);
        return;
      }

      elements.push(
        <p
          key={`${keyPrefix}-p`}
          className={`text-[13px] leading-relaxed ${
            isPaper ? 'text-neutral-800' : 'text-[#F3F3F3]'
          } mb-1`}
        >
          {renderMathSegments(segments, trimmed)}
        </p>
      );
    };

    const flushTable = (key: string) => {
      if (tableBuffer.length === 0) {
        inTable = false;
        return;
      }
      if (isValidMarkdownPipeTable(tableBuffer)) {
        elements.push(<TableRenderer key={key} markdownRows={[...tableBuffer]} variant={variant} />);
      } else {
        tableBuffer.forEach((rowLine, rowIdx) => {
          renderInlineLine(rowLine, `${key}-raw-${rowIdx}`);
        });
      }
      tableBuffer = [];
      inTable = false;
    };

    const flushHtmlTable = (key: string) => {
      if (htmlTableBuffer.length === 0) {
        htmlTableDepth = 0;
        return;
      }
      const snippet = htmlTableBuffer.join('\n');
      elements.push(<TableRenderer key={key} tableHtml={snippet} variant={variant} />);
      htmlTableBuffer = [];
      htmlTableDepth = 0;
    };

    const flushMathBlock = (key: string) => {
      if (mathBuffer.length === 0) {
        mathBlockEndDelim = null;
        return;
      }
      elements.push(
        <FormulaRenderer key={key} latex={mathBuffer.join('\n')} variant={variant} />
      );
      mathBuffer = [];
      mathBlockEndDelim = null;
    };

    const processLineWithHtmlTables = (lineText: string, lineIndex: number) => {
      let cursor = 0;
      let partIdx = 0;
      TABLE_TAG_RE.lastIndex = 0;

      while (cursor < lineText.length) {
        if (htmlTableDepth > 0) {
          TABLE_TAG_RE.lastIndex = cursor;
          let match: RegExpExecArray | null;
          let closedAt = -1;
          while ((match = TABLE_TAG_RE.exec(lineText)) !== null) {
            if (match[0].startsWith('</')) {
              htmlTableDepth -= 1;
              if (htmlTableDepth === 0) {
                closedAt = match.index + match[0].length;
                break;
              }
            } else {
              htmlTableDepth += 1;
            }
          }

          if (closedAt !== -1) {
            htmlTableBuffer.push(lineText.slice(cursor, closedAt));
            flushHtmlTable(`html-table-${lineIndex}-${partIdx++}`);
            cursor = closedAt;
            continue;
          }

          htmlTableBuffer.push(lineText.slice(cursor));
          return;
        }

        TABLE_TAG_RE.lastIndex = cursor;
        let openMatch: RegExpExecArray | null = null;
        while ((openMatch = TABLE_TAG_RE.exec(lineText)) !== null) {
          if (!openMatch[0].startsWith('</')) {
            break;
          }
        }

        if (!openMatch) {
          const trailing = lineText.slice(cursor);
          if (trailing.trim()) {
            renderInlineLine(trailing, `line-${lineIndex}-tail-${partIdx++}`);
          }
          return;
        }

        const openStart = openMatch.index;
        let depth = 1;
        let closeEnd = -1;
        let scanMatch: RegExpExecArray | null;
        while ((scanMatch = TABLE_TAG_RE.exec(lineText)) !== null) {
          if (scanMatch[0].startsWith('</')) {
            depth -= 1;
            if (depth === 0) {
              closeEnd = scanMatch.index + scanMatch[0].length;
              break;
            }
          } else {
            depth += 1;
          }
        }

        if (closeEnd !== -1) {
          const before = lineText.slice(cursor, openStart);
          if (before.trim()) {
            renderInlineLine(before, `line-${lineIndex}-pre-${partIdx++}`);
          }
          elements.push(
            <TableRenderer
              key={`html-table-${lineIndex}-${partIdx++}`}
              tableHtml={lineText.slice(openStart, closeEnd)}
              variant={variant}
            />
          );
          cursor = closeEnd;
          continue;
        }

        // Unclosed <table on this line: only buffer across lines if a closing </table> exists later.
        if (lineIndex < lastClosingHtmlTableLine) {
          const before = lineText.slice(cursor, openStart);
          if (before.trim()) {
            renderInlineLine(before, `line-${lineIndex}-pre-${partIdx++}`);
          }
          htmlTableBuffer.push(lineText.slice(openStart));
          htmlTableDepth = depth;
          return;
        }

        renderInlineLine(lineText.slice(cursor), `line-${lineIndex}-unclosed-${partIdx++}`);
        return;
      }
    };

    for (let index = 0; index < lines.length; index += 1) {
      const line = lines[index];
      const trimmed = line.trim();

      if (mathBlockEndDelim !== null) {
        mathBuffer.push(line);
        if (trimmed.endsWith(mathBlockEndDelim)) {
          flushMathBlock(`formula-${index}`);
        }
        continue;
      }

      if (htmlTableDepth > 0 || trimmed.toLowerCase().includes('<table')) {
        if (inTable) {
          flushTable(`table-${index}`);
        }
        processLineWithHtmlTables(line, index);
        continue;
      }

      if (trimmed.startsWith('|') && trimmed.endsWith('|')) {
        inTable = true;
        tableBuffer.push(trimmed);
        continue;
      }

      if (inTable) {
        flushTable(`table-${index}`);
      }

      if (!trimmed) {
        elements.push(<div key={`empty-${index}`} className="h-2.5" />);
        continue;
      }

      if (
        trimmed.startsWith('$$') &&
        (trimmed.length === 2 || !trimmed.endsWith('$$')) &&
        index < lastClosingDoubleDollarLine
      ) {
        const segments = tokenizeMathSpans(trimmed);
        if (segments.every((seg) => seg.type === 'text')) {
          mathBlockEndDelim = '$$';
          mathBuffer.push(line);
          continue;
        }
      }

      if (
        trimmed.startsWith('\\[') &&
        !trimmed.endsWith('\\]') &&
        index < lastClosingBracketLine
      ) {
        const segments = tokenizeMathSpans(trimmed);
        if (segments.every((seg) => seg.type === 'text')) {
          mathBlockEndDelim = '\\]';
          mathBuffer.push(line);
          continue;
        }
      }

      renderInlineLine(line, `line-${index}`);
    }

    if (inTable) {
      flushTable('table-end');
    }
    if (htmlTableBuffer.length > 0) {
      htmlTableBuffer.forEach((rowLine, idx) => {
        renderInlineLine(rowLine, `html-table-unclosed-${idx}`);
      });
    }
    if (mathBuffer.length > 0) {
      mathBuffer.forEach((mathLine, idx) => {
        renderInlineLine(mathLine, `math-unclosed-${idx}`);
      });
    }

    return elements;
  }, [content, taskMode, variant, isPaper]);

  return <div className={`select-text ${className}`}>{renderedElements}</div>;
});
