import React from 'react';
import katex, { type KatexOptions } from 'katex';
import 'katex/dist/katex.min.css';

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
    pos = found + 1;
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

  while (i < input.length) {
    const ch = input[i];
    if ((ch !== '$' && ch !== '\\') || countPrecedingBackslashes(input, i) % 2 !== 0) {
      i += 1;
      continue;
    }

    if (ch === '$' && input[i + 1] === '$') {
      const closeIdx = findUnescaped(input, '$$', i + 2);
      if (closeIdx !== -1) {
        const inner = input.slice(i + 2, closeIdx).trim();
        if (inner.length > 0) {
          pushText(segments, input.slice(textStart, i));
          segments.push({ type: 'math', latex: inner, displayMode: true });
          i = closeIdx + 2;
          textStart = i;
          continue;
        }
        i = closeIdx + 2;
        continue;
      }
      i += 2;
      continue;
    }

    if (ch === '\\' && (input[i + 1] === '[' || input[i + 1] === '(')) {
      const isDisplay = input[i + 1] === '[';
      const closeDelim = isDisplay ? '\\]' : '\\)';
      const closeIdx = findUnescaped(input, closeDelim, i + 2);
      if (closeIdx !== -1) {
        const inner = input.slice(i + 2, closeIdx).trim();
        if (inner.length > 0) {
          pushText(segments, input.slice(textStart, i));
          segments.push({ type: 'math', latex: inner, displayMode: isDisplay });
          i = closeIdx + 2;
          textStart = i;
          continue;
        }
        i = closeIdx + 2;
        continue;
      }
      i += 2;
      continue;
    }

    if (ch === '$' && i + 1 < input.length && !/\s/.test(input[i + 1]) && input[i + 1] !== '$') {
      let closeIdx = -1;
      for (let j = i + 1; j < input.length && input[j] !== '\n'; j += 1) {
        if (
          input[j] === '$' &&
          input[j + 1] === '$' &&
          countPrecedingBackslashes(input, j) % 2 === 0
        ) {
          j += 1;
          continue;
        }
        if (
          input[j] === '$' &&
          countPrecedingBackslashes(input, j) % 2 === 0 &&
          !/\s/.test(input[j - 1]) &&
          (j + 1 >= input.length || !/[0-9]/.test(input[j + 1]))
        ) {
          closeIdx = j;
          break;
        }
      }
      if (closeIdx !== -1) {
        const inner = input.slice(i + 1, closeIdx).trim();
        if (inner.length > 0) {
          pushText(segments, input.slice(textStart, i));
          segments.push({ type: 'math', latex: inner, displayMode: false });
          i = closeIdx + 1;
          textStart = i;
          continue;
        }
        i = closeIdx + 1;
        continue;
      }
    }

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

export function renderInlineMath(text: string): React.ReactNode {
  if (!text.includes('$') && !text.includes('\\(') && !text.includes('\\[')) {
    return text;
  }
  const segments = tokenizeMathSpans(text);
  if (!segments.some((seg) => seg.type === 'math')) {
    return text;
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
