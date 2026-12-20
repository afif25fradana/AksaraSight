import React, { useMemo } from 'react';
import { TableRenderer } from './TableRenderer';
import { FormulaRenderer } from './FormulaRenderer';
import { renderInlineMath, tokenizeMathSpans } from './mathUtils';

interface MarkdownRendererProps {
  content: string;
  taskMode?: string;
  className?: string;
  variant?: 'dark' | 'paper';
}

const LATEX_ENV_OR_CMD_RE =
  /^\\(?:begin\{|frac\b|sum\b|int\b|prod\b|sqrt\b|lim\b|alpha\b|beta\b|gamma\b|theta\b|lambda\b|sigma\b|omega\b|Delta\b|Sigma\b|Omega\b|mathbb\b|mathcal\b|mathrm\b|mathbf\b|left\b|right\b|text\b)/;

export const MarkdownRenderer: React.FC<MarkdownRendererProps> = ({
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
    const elements: React.ReactNode[] = [];
    let tableBuffer: string[] = [];
    let inTable = false;
    let htmlTableBuffer: string[] = [];
    let inHtmlTable = false;
    let mathBuffer: string[] = [];
    let mathBlockEndDelim: '$$' | '\\]' | null = null;

    const flushTable = (key: string) => {
      if (tableBuffer.length === 0) return;
      elements.push(<TableRenderer key={key} markdownRows={[...tableBuffer]} variant={variant} />);
      tableBuffer = [];
      inTable = false;
    };

    const flushHtmlTable = (key: string) => {
      if (htmlTableBuffer.length === 0) {
        inHtmlTable = false;
        return;
      }
      const snippet = htmlTableBuffer.join('\n');
      elements.push(<TableRenderer key={key} tableHtml={snippet} variant={variant} />);
      htmlTableBuffer = [];
      inHtmlTable = false;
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

    lines.forEach((line, index) => {
      const trimmed = line.trim();

      if (mathBlockEndDelim !== null) {
        mathBuffer.push(line);
        if (trimmed.endsWith(mathBlockEndDelim)) {
          flushMathBlock(`formula-${index}`);
        }
        return;
      }

      if (trimmed.toLowerCase().includes('<table') || inHtmlTable) {
        if (inTable) {
          flushTable(`table-${index}`);
        }
        inHtmlTable = true;
        htmlTableBuffer.push(line);
        if (trimmed.toLowerCase().includes('</table>')) {
          flushHtmlTable(`html-table-${index}`);
        }
        return;
      }

      if (trimmed.startsWith('|') && trimmed.endsWith('|')) {
        inTable = true;
        tableBuffer.push(trimmed);
        return;
      }

      if (inTable) {
        flushTable(`table-${index}`);
      }

      if (!trimmed) {
        elements.push(<div key={`empty-${index}`} className="h-2.5" />);
        return;
      }

      const segments = tokenizeMathSpans(trimmed);

      if (
        trimmed.startsWith('$$') &&
        (trimmed.length === 2 || !trimmed.endsWith('$$')) &&
        segments.every((seg) => seg.type === 'text')
      ) {
        mathBlockEndDelim = '$$';
        mathBuffer.push(line);
        return;
      }

      if (
        trimmed.startsWith('\\[') &&
        !trimmed.endsWith('\\]') &&
        segments.every((seg) => seg.type === 'text')
      ) {
        mathBlockEndDelim = '\\]';
        mathBuffer.push(line);
        return;
      }

      if (
        (segments.length === 1 && segments[0].type === 'math') ||
        LATEX_ENV_OR_CMD_RE.test(trimmed)
      ) {
        elements.push(
          <FormulaRenderer key={`formula-${index}`} latex={trimmed} variant={variant} />
        );
        return;
      }

      if (trimmed.startsWith('### ')) {
        elements.push(
          <h4
            key={`h3-${index}`}
            className={`text-[14px] font-bold ${
              isPaper ? 'text-neutral-950' : 'text-[#F3F3F3]'
            } mt-3 mb-1`}
          >
            {renderInlineMath(trimmed.replace('### ', ''))}
          </h4>
        );
      } else if (trimmed.startsWith('## ')) {
        elements.push(
          <h3
            key={`h2-${index}`}
            className={`text-[15px] font-bold ${
              isPaper
                ? 'text-neutral-950 border-neutral-200'
                : 'text-[#F3F3F3] border-white/[0.04]'
            } mt-3.5 mb-1.5 border-b pb-1`}
          >
            {renderInlineMath(trimmed.replace('## ', ''))}
          </h3>
        );
      } else if (trimmed.startsWith('# ')) {
        elements.push(
          <h2
            key={`h1-${index}`}
            className={`text-[16px] font-bold ${
              isPaper ? 'text-neutral-950' : 'text-[#F3F3F3]'
            } mt-4 mb-2`}
          >
            {renderInlineMath(trimmed.replace('# ', ''))}
          </h2>
        );
      } else if (trimmed.startsWith('---')) {
        elements.push(
          <hr
            key={`hr-${index}`}
            className={`my-3 border-t ${isPaper ? 'border-neutral-200' : 'border-white/[0.04]'}`}
          />
        );
      } else {
        elements.push(
          <p
            key={`p-${index}`}
            className={`text-[13px] leading-relaxed ${
              isPaper ? 'text-neutral-800' : 'text-[#F3F3F3]'
            } mb-1`}
          >
            {renderInlineMath(trimmed)}
          </p>
        );
      }
    });

    if (inTable) {
      flushTable('table-end');
    }
    if (inHtmlTable || htmlTableBuffer.length > 0) {
      flushHtmlTable('html-table-end');
    }
    if (mathBlockEndDelim !== null || mathBuffer.length > 0) {
      flushMathBlock('formula-end');
    }

    return elements;
  }, [content, taskMode, variant, isPaper]);

  return <div className={`select-text ${className}`}>{renderedElements}</div>;
};
