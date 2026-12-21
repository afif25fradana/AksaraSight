import React, { useState, useMemo, useRef, useEffect } from 'react';
import { Code, Eye, Check, Copy } from 'lucide-react';
import { renderKatexToString, stripOuterMathDelimiters } from './mathUtils';
import { useOptionalToast } from '../../context/ToastContext';

interface FormulaRendererProps {
  latex: string;
  displayMode?: boolean;
  className?: string;
  variant?: 'dark' | 'paper';
}

export const FormulaRenderer: React.FC<FormulaRendererProps> = ({
  latex,
  displayMode = true,
  className = '',
  variant = 'dark',
}) => {
  const [showRaw, setShowRaw] = useState(false);
  const [copied, setCopied] = useState(false);
  const copyTimeoutRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const isMountedRef = useRef(true);
  const toastCtx = useOptionalToast();

  useEffect(() => {
    isMountedRef.current = true;
    return () => {
      isMountedRef.current = false;
      if (copyTimeoutRef.current) {
        clearTimeout(copyTimeoutRef.current);
        copyTimeoutRef.current = null;
      }
    };
  }, []);

  const cleanLatex = useMemo(() => stripOuterMathDelimiters(latex), [latex]);

  const renderedHtml = useMemo(
    () => renderKatexToString(cleanLatex, displayMode),
    [cleanLatex, displayMode]
  );

  const handleCopy = async () => {
    try {
      await navigator.clipboard.writeText(cleanLatex);
      if (!isMountedRef.current) return;
      setCopied(true);
      if (copyTimeoutRef.current) clearTimeout(copyTimeoutRef.current);
      copyTimeoutRef.current = setTimeout(() => {
        copyTimeoutRef.current = null;
        if (isMountedRef.current) {
          setCopied(false);
        }
      }, 2000);
    } catch (err) {
      console.warn('Failed to copy LaTeX:', err);
      if (isMountedRef.current) {
        toastCtx?.toast.error('Failed to copy LaTeX to clipboard');
      }
    }
  };

  if (variant === 'paper') {
    return (
      <div className={`my-2 text-neutral-900 ${className}`}>
        {!renderedHtml ? (
          <pre className="p-2 rounded bg-neutral-100 text-neutral-800 font-mono text-xs border border-neutral-200 overflow-x-auto whitespace-pre-wrap select-text">
            {cleanLatex}
          </pre>
        ) : (
          <div
            className="overflow-x-auto py-1 select-text"
            dangerouslySetInnerHTML={{ __html: renderedHtml }}
          />
        )}
      </div>
    );
  }

  return (
    <div
      className={`my-2 p-3 rounded-lg bg-[#171717] border border-white/[0.06] font-sans text-[13px] text-[#F3F3F3] relative group ${className}`}
    >
      <div className="flex items-center justify-between gap-2 mb-2 pb-1.5 border-b border-white/[0.06] text-2xs uppercase tracking-wider font-semibold text-[#93C5FD] select-none">
        <span>Mathematical Formula</span>

        <div className="flex items-center gap-1 normal-case tracking-normal">
          <button
            type="button"
            onClick={handleCopy}
            className="h-6 px-2 rounded-md hover:bg-white/5 text-[#A6A6A6] hover:text-[#F3F3F3] flex items-center gap-1 text-[11px] transition-colors cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none"
            title="Copy LaTeX source"
          >
            {copied ? (
              <>
                <Check className="w-3 h-3 text-[#78c697]" aria-hidden="true" />
                <span className="text-[#78c697] font-medium">Copied</span>
              </>
            ) : (
              <>
                <Copy className="w-3 h-3" aria-hidden="true" />
                <span>Copy</span>
              </>
            )}
          </button>

          <button
            type="button"
            onClick={() => setShowRaw(!showRaw)}
            className="h-6 px-2 rounded-md hover:bg-white/5 text-[#A6A6A6] hover:text-[#F3F3F3] flex items-center gap-1 text-[11px] transition-colors cursor-pointer focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 focus-visible:outline-none"
            title={showRaw ? 'Render Math' : 'View LaTeX Source'}
          >
            {showRaw ? (
              <>
                <Eye className="w-3 h-3" aria-hidden="true" />
                <span>View Rendered</span>
              </>
            ) : (
              <>
                <Code className="w-3 h-3" aria-hidden="true" />
                <span>LaTeX Source</span>
              </>
            )}
          </button>
        </div>
      </div>

      {showRaw || !renderedHtml ? (
        <pre className="p-2 rounded-md bg-[#121212] text-[#93C5FD] font-mono text-xs overflow-x-auto whitespace-pre-wrap select-text border border-white/[0.06]">
          {cleanLatex}
        </pre>
      ) : (
        <div
          className="overflow-x-auto py-1 select-text"
          dangerouslySetInnerHTML={{ __html: renderedHtml }}
        />
      )}
    </div>
  );
};
