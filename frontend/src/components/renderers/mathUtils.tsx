import React from 'react';
import katex, { type KatexOptions } from 'katex';
import 'katex/dist/katex.min.css';

export const MAX_KATEX_INPUT_LENGTH = 8192;

export const KATEX_BASE_OPTIONS: Readonly<KatexOptions> = {
  throwOnError: false,
  strict: 'ignore',
  trust: false,
  maxSize: 10,
  maxExpand: 1000,
  output: 'htmlAndMathml',
};

export type MathSegment =
  | { type: 'text'; value: string }
  | { type: 'math'; latex: string; displayMode: boolean };

export function renderKatexToString(latex: string, displayMode: boolean): string | null {
  if (latex.length > MAX_KATEX_INPUT_LENGTH) {
    return null;
  }
  try {
    return katex.renderToString(latex, { ...KATEX_BASE_OPTIONS, displayMode });
  } catch {
    return null;
  }
}

function countPrecedingBackslashes(input: string, idx: number): number {
  let count = 0;
  for (let pos = idx - 1; pos >= 0 && input[pos] === '\\'; pos -= 1) {
    count += 1;
  }
  return count;
}

function findUnescaped(input: string, delim: string, fromIdx: number): number {
  let pos = fromIdx;
  while (pos < input.length) {
    const found = input.indexOf(delim, pos);
    if (found === -1) return -1;
    if (countPrecedingBackslashes(input, found) % 2 === 0) return found;
    pos = found + delim.length;
  }
  return -1;
}

function pushText(segments: MathSegment[], value: string): void {
  if (!value) return;
  const prev = segments[segments.length - 1];
  if (prev && prev.type === 'text') {
    prev.value += value;
  } else {
    segments.push({ type: 'text', value });
  }
}

export function tokenizeMathSpans(input: string): MathSegment[] {
  if (!input.includes('$') && !input.includes('\\(') && !input.includes('\\[')) {
    return [{ type: 'text', value: input }];
  }

  const segments: MathSegment[] = [];
  let textStart = 0;
  let i = 0;
  let backslashRun = 0;
  let noCloseDoubleDollar = false;
  let noCloseBracket = false;
  let noCloseParen = false;
  let noCloseDollarUntil = -1;

  while (i < input.length) {
    const ch = input[i];
    if (ch !== '$' && ch !== '\\') {
      backslashRun = 0;
      i += 1;
      continue;
    }

    if (backslashRun % 2 !== 0) {
      backslashRun = ch === '\\' ? backslashRun + 1 : 0;
      i += 1;
      continue;
    }

    if (ch === '$' && input[i + 1] === '$') {
      if (!noCloseDoubleDollar) {
        const closeIdx = findUnescaped(input, '$$', i + 2);
        if (closeIdx !== -1) {
          const inner = input.slice(i + 2, closeIdx).trim();
          if (inner.length > 0) {
            pushText(segments, input.slice(textStart, i));
            segments.push({ type: 'math', latex: inner, displayMode: true });
            i = closeIdx + 2;
            textStart = i;
            backslashRun = 0;
            continue;
          }
          i = closeIdx + 2;
          backslashRun = 0;
          continue;
        }
        noCloseDoubleDollar = true;
      }
      i += 2;
      backslashRun = 0;
      continue;
    }

    if (ch === '\\' && (input[i + 1] === '[' || input[i + 1] === '(')) {
      const isDisplay = input[i + 1] === '[';
      const hasNoClose = isDisplay ? noCloseBracket : noCloseParen;
      if (!hasNoClose) {
        const closeDelim = isDisplay ? '\\]' : '\\)';
        const closeIdx = findUnescaped(input, closeDelim, i + 2);
        if (closeIdx !== -1) {
          const inner = input.slice(i + 2, closeIdx).trim();
          if (inner.length > 0) {
            pushText(segments, input.slice(textStart, i));
            segments.push({ type: 'math', latex: inner, displayMode: isDisplay });
            i = closeIdx + 2;
            textStart = i;
            backslashRun = 0;
            continue;
          }
          i = closeIdx + 2;
          backslashRun = 0;
          continue;
        }
        if (isDisplay) {
          noCloseBracket = true;
        } else {
          noCloseParen = true;
        }
      }
      i += 2;
      backslashRun = 0;
      continue;
    }

    if (
      ch === '$' &&
      i >= noCloseDollarUntil &&
      i + 1 < input.length &&
      !/\s/.test(input[i + 1]) &&
      input[i + 1] !== '$'
    ) {
      let closeIdx = -1;
      let innerBs = 0;
      let j = i + 1;
      for (; j < input.length && input[j] !== '\n'; j += 1) {
        const cj = input[j];
        if (cj === '\\') {
          innerBs += 1;
          continue;
        }
        if (cj === '$' && innerBs % 2 === 0) {
          if (input[j + 1] === '$') {
            j += 1;
            innerBs = 0;
            continue;
          }
          if (!/\s/.test(input[j - 1]) && (j + 1 >= input.length || !/[0-9]/.test(input[j + 1]))) {
            closeIdx = j;
            break;
          }
        }
        innerBs = 0;
      }
      if (closeIdx !== -1) {
        const inner = input.slice(i + 1, closeIdx).trim();
        if (inner.length > 0) {
          pushText(segments, input.slice(textStart, i));
          segments.push({ type: 'math', latex: inner, displayMode: false });
          i = closeIdx + 1;
          textStart = i;
          backslashRun = 0;
          continue;
        }
        i = closeIdx + 1;
        backslashRun = 0;
        continue;
      }
      noCloseDollarUntil = j;
    }

    backslashRun = ch === '\\' ? backslashRun + 1 : 0;
    i += 1;
  }

  pushText(segments, input.slice(textStart));
  return segments.length > 0 ? segments : [{ type: 'text', value: input }];
}

export function stripOuterMathDelimiters(raw: string): string {
  const trimmed = raw.trim();
  const segments = tokenizeMathSpans(trimmed);
  return segments.length === 1 && segments[0].type === 'math' ? segments[0].latex : trimmed;
}

export function renderMathSegments(
  segments: MathSegment[],
  fallbackText?: string
): React.ReactNode {
  if (!segments.some((seg) => seg.type === 'math')) {
    return fallbackText ?? segments.map((seg) => (seg.type === 'text' ? seg.value : '')).join('');
  }
  return segments.map((seg, idx) => {
    if (seg.type === 'text') {
      return <React.Fragment key={idx}>{seg.value}</React.Fragment>;
    }
    // Keep inline math in inline mode so display delimiters inside prose/headings/tables do not break layout.
    const html = renderKatexToString(seg.latex, false);
    if (html === null) {
      return <React.Fragment key={idx}>{seg.latex}</React.Fragment>;
    }
    return <span key={idx} dangerouslySetInnerHTML={{ __html: html }} />;
  });
}

export function renderInlineMath(text: string): React.ReactNode {
  if (!text.includes('$') && !text.includes('\\(') && !text.includes('\\[')) {
    return text;
  }
  return renderMathSegments(tokenizeMathSpans(text), text);
}
