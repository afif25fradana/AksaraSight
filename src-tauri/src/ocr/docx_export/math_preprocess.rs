use std::borrow::Cow;

use super::xml_writer::{InlinePiece, RunStyle, VertAlign};

fn unwrap_script_text(raw: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = raw.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        match ch {
            '\\' => {
                let rest = &raw[idx..];
                let after = rest
                    .strip_prefix(r"\text")
                    .or_else(|| rest.strip_prefix(r"\mathrm"))?;
                let inner_start = after.trim_start().strip_prefix('{')?;
                let consumed = raw.len() - inner_start.len();
                let mut depth = 1usize;
                let mut close_offset = None;
                for (j, c) in inner_start.char_indices() {
                    match c {
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                close_offset = Some(j);
                                break;
                            }
                        }
                        '\\' | '^' | '_' | '&' => return None,
                        _ => {}
                    }
                }
                let close = close_offset?;
                out.push_str(&inner_start[..close]);
                let next_pos = consumed + close + 1;
                while chars.peek().is_some_and(|&(ci, _)| ci < next_pos) {
                    chars.next();
                }
            }
            '{' | '}' | '^' | '_' | '&' | '$' => return None,
            _ => out.push(ch),
        }
    }
    (!out.is_empty()).then_some(out)
}

pub(super) fn parse_bare_script(latex: &str) -> Option<(VertAlign, String)> {
    let trimmed = latex.trim();
    let rest = trimmed
        .strip_prefix("{}")
        .map(str::trim_start)
        .unwrap_or(trimmed);
    let (align, after_op) = if let Some(r) = rest.strip_prefix('^') {
        (VertAlign::Superscript, r)
    } else {
        (VertAlign::Subscript, rest.strip_prefix('_')?)
    };
    let after_op = after_op.trim_start();
    if let Some(inner_start) = after_op.strip_prefix('{') {
        let mut depth = 1usize;
        let mut close_offset = None;
        for (j, c) in inner_start.char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        close_offset = Some(j);
                        break;
                    }
                }
                _ => {}
            }
        }
        let close = close_offset?;
        // Reject compound expressions like `{}^{14}\mathrm{C}` so they route to OMML.
        if !inner_start[close + 1..].trim().is_empty() {
            return None;
        }
        let text = unwrap_script_text(&inner_start[..close])?;
        Some((align, text))
    } else {
        let mut chars = after_op.chars();
        let ch = chars.next()?;
        if !chars.as_str().is_empty()
            || matches!(ch, '\\' | '{' | '}' | '^' | '_' | '&' | '$')
            || ch.is_whitespace()
        {
            return None;
        }
        Some((align, ch.to_string()))
    }
}

fn math_or_bare_script(inner: &str, text_style: &RunStyle, display: bool) -> InlinePiece {
    if !display && let Some((vert_align, text)) = parse_bare_script(inner) {
        return InlinePiece::Text {
            text,
            style: RunStyle {
                vert_align: Some(vert_align),
                ..text_style.clone()
            },
        };
    }
    InlinePiece::Math {
        latex: inner.to_string(),
        display,
    }
}

fn starts_with_ascii_tag(bytes: &[u8], pos: usize, tag: &[u8]) -> bool {
    let end = pos + tag.len();
    if end > bytes.len() || !bytes[pos..end].eq_ignore_ascii_case(tag) {
        return false;
    }
    bytes
        .get(end)
        .is_none_or(|&b| b.is_ascii_whitespace() || b == b'>' || b == b'/')
}

fn scan_currency_number(bytes: &[u8], start: usize) -> Option<usize> {
    if !bytes.get(start).is_some_and(u8::is_ascii_digit) {
        return None;
    }
    let mut j = start + 1;
    while j < bytes.len() {
        if bytes[j].is_ascii_digit() {
            j += 1;
        } else if matches!(bytes[j], b'.' | b',')
            && bytes.get(j + 1).is_some_and(u8::is_ascii_digit)
        {
            j += 2;
        } else {
            break;
        }
    }
    Some(j)
}

fn match_currency_range(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.first() != Some(&b'$') {
        return None;
    }
    let mut pos = scan_currency_number(bytes, 1)?;
    let mut segments = 1usize;
    while let Some(c @ ('-' | '/' | ',' | '\u{2013}' | '\u{2014}')) = s[pos..].chars().next() {
        let after_sep = pos + c.len_utf8();
        if bytes.get(after_sep) != Some(&b'$') {
            break;
        }
        let Some(next_end) = scan_currency_number(bytes, after_sep + 1) else {
            break;
        };
        pos = next_end;
        segments += 1;
    }
    (segments >= 2).then_some(pos)
}

fn find_closing_backslash_delim(bytes: &[u8], start: usize, close_byte: u8) -> Option<usize> {
    let mut j = start;
    while j + 1 < bytes.len() {
        if bytes[j] == b'\\' {
            if bytes[j + 1] == b'\\' {
                j += 2;
                continue;
            }
            if bytes[j + 1] == close_byte {
                return Some(j);
            }
            j += 2;
            continue;
        }
        j += 1;
    }
    None
}

fn skip_fenced_code_block(bytes: &[u8], line_start: usize) -> Option<usize> {
    let mut i = line_start;
    let mut spaces = 0usize;
    while i < bytes.len() && bytes[i] == b' ' && spaces < 3 {
        i += 1;
        spaces += 1;
    }
    let fence_byte = *bytes.get(i)?;
    if fence_byte != b'`' && fence_byte != b'~' {
        return None;
    }
    let fence_start = i;
    while i < bytes.len() && bytes[i] == fence_byte {
        i += 1;
    }
    let fence_len = i - fence_start;
    if fence_len < 3 {
        return None;
    }
    while i < bytes.len() && bytes[i] != b'\n' {
        if fence_byte == b'`' && bytes[i] == b'`' {
            return None;
        }
        i += 1;
    }
    if i < bytes.len() {
        i += 1;
    }

    while i < bytes.len() {
        let mut ls = i;
        let mut lead = 0usize;
        while ls < bytes.len() && bytes[ls] == b' ' && lead < 3 {
            ls += 1;
            lead += 1;
        }
        let mut fc = ls;
        while fc < bytes.len() && bytes[fc] == fence_byte {
            fc += 1;
        }
        let is_closing = if fc - ls >= fence_len {
            let mut tail = fc;
            while tail < bytes.len() && matches!(bytes[tail], b' ' | b'\t' | b'\r') {
                tail += 1;
            }
            tail == bytes.len() || bytes[tail] == b'\n'
        } else {
            false
        };
        while i < bytes.len() && bytes[i] != b'\n' {
            i += 1;
        }
        if i < bytes.len() {
            i += 1;
        }
        if is_closing {
            return Some(i);
        }
    }
    Some(bytes.len())
}

fn skip_inline_code_span(bytes: &[u8], start: usize) -> usize {
    let mut tick_len = 0usize;
    while start + tick_len < bytes.len() && bytes[start + tick_len] == b'`' {
        tick_len += 1;
    }
    let mut j = start + tick_len;
    while j < bytes.len() {
        if bytes[j] == b'`' {
            let run_start = j;
            while j < bytes.len() && bytes[j] == b'`' {
                j += 1;
            }
            if j - run_start == tick_len {
                return j;
            }
        } else {
            j += 1;
        }
    }
    start + tick_len
}

fn skip_html_table_block(bytes: &[u8], start: usize) -> usize {
    let mut depth = 1usize;
    let mut j = start + 6;
    while j < bytes.len() && depth > 0 {
        if bytes[j] == b'<' {
            if starts_with_ascii_tag(bytes, j, b"<table") {
                depth += 1;
                j += 6;
                continue;
            }
            if starts_with_ascii_tag(bytes, j, b"</table") {
                depth -= 1;
                j += 7;
                if depth == 0 {
                    while j < bytes.len() && bytes[j] != b'>' {
                        j += 1;
                    }
                    if j < bytes.len() {
                        j += 1;
                    }
                    return j;
                }
                continue;
            }
        }
        j += 1;
    }
    j
}

// Rewrites OCR `\(...\)` / `\[...\]` into trimmed `$...$` / `$$...$$` before `pulldown-cmark`
// strips backslashes, and escapes currency ranges (`$5.50-$10.00`, `$5–$10`) that `pulldown-cmark`
// 0.13.6 otherwise misparses as inline math.
pub(super) fn preprocess_latex_delimiters(md: &str) -> Cow<'_, str> {
    if !md.contains("\\(") && !md.contains("\\[") && !md.contains('$') {
        return Cow::Borrowed(md);
    }

    let bytes = md.as_bytes();
    let mut out: Option<String> = None;
    let mut last_copied = 0usize;
    let mut i = 0usize;
    let mut at_line_start = true;
    let mut no_close_paren = false;
    let mut no_close_bracket = false;

    while i < bytes.len() {
        if at_line_start && let Some(next_i) = skip_fenced_code_block(bytes, i) {
            i = next_i;
            at_line_start = true;
            continue;
        }

        match bytes[i] {
            b'\n' => {
                at_line_start = true;
                i += 1;
            }
            b'<' if starts_with_ascii_tag(bytes, i, b"<table") => {
                i = skip_html_table_block(bytes, i);
                at_line_start = i > 0 && bytes[i - 1] == b'\n';
            }
            b'`' => {
                i = skip_inline_code_span(bytes, i);
                at_line_start = false;
            }
            b'\\' => {
                at_line_start = false;
                if i + 1 >= bytes.len() {
                    i += 1;
                    continue;
                }
                match bytes[i + 1] {
                    b'\\' | b'$' => {
                        i += 2;
                    }
                    b'(' if !no_close_paren => {
                        if let Some(close_idx) = find_closing_backslash_delim(bytes, i + 2, b')') {
                            let inner = md[i + 2..close_idx].trim();
                            if !inner.is_empty() {
                                let buf =
                                    out.get_or_insert_with(|| String::with_capacity(md.len()));
                                buf.push_str(&md[last_copied..i]);
                                buf.push('$');
                                buf.push_str(inner);
                                buf.push('$');
                                last_copied = close_idx + 2;
                            }
                            i = close_idx + 2;
                        } else {
                            no_close_paren = true;
                            i += 2;
                        }
                    }
                    b'[' if !no_close_bracket => {
                        if let Some(close_idx) = find_closing_backslash_delim(bytes, i + 2, b']') {
                            let inner = md[i + 2..close_idx].trim();
                            if !inner.is_empty() {
                                let buf =
                                    out.get_or_insert_with(|| String::with_capacity(md.len()));
                                buf.push_str(&md[last_copied..i]);
                                buf.push_str("$$");
                                buf.push_str(inner);
                                buf.push_str("$$");
                                last_copied = close_idx + 2;
                            }
                            i = close_idx + 2;
                        } else {
                            no_close_bracket = true;
                            i += 2;
                        }
                    }
                    _ => {
                        i += 1;
                    }
                }
            }
            b'$' => {
                at_line_start = false;
                if bytes.get(i + 1) == Some(&b'$') {
                    while i < bytes.len() && bytes[i] == b'$' {
                        i += 1;
                    }
                    continue;
                }
                if (i == 0 || bytes[i - 1] != b'$')
                    && let Some(range_len) = match_currency_range(&md[i..])
                {
                    let buf = out.get_or_insert_with(|| String::with_capacity(md.len() + 8));
                    buf.push_str(&md[last_copied..i]);
                    for ch in md[i..i + range_len].chars() {
                        if ch == '$' {
                            buf.push('\\');
                        }
                        buf.push(ch);
                    }
                    last_copied = i + range_len;
                    i += range_len;
                    continue;
                }
                i += 1;
            }
            _ => {
                at_line_start = false;
                i += 1;
            }
        }
    }

    match out {
        None => Cow::Borrowed(md),
        Some(mut buf) => {
            buf.push_str(&md[last_copied..]);
            Cow::Owned(buf)
        }
    }
}

fn find_closing_double_dollar(bytes: &[u8], start: usize) -> Option<usize> {
    let mut j = start;
    while j + 1 < bytes.len() {
        if bytes[j] == b'\\' {
            j += 2;
            continue;
        }
        if bytes[j] == b'$' && bytes[j + 1] == b'$' {
            return Some(j);
        }
        j += 1;
    }
    None
}

fn find_closing_single_dollar(bytes: &[u8], start: usize) -> Option<usize> {
    let mut j = start;
    while j < bytes.len() {
        if bytes[j] == b'\\' {
            j += 2;
            continue;
        }
        if bytes[j] == b'$' {
            let is_double = bytes.get(j + 1) == Some(&b'$');
            if is_double {
                j += 2;
                continue;
            }
            let prev_ws = j > 0 && bytes[j - 1].is_ascii_whitespace();
            let next_digit = bytes.get(j + 1).is_some_and(u8::is_ascii_digit);
            if !prev_ws && !next_digit {
                return Some(j);
            }
        }
        j += 1;
    }
    None
}

pub(super) fn tokenize_math_spans(
    input: &str,
    text_style: &RunStyle,
    allow_display: bool,
) -> Vec<InlinePiece> {
    if !input.contains("\\(") && !input.contains("\\[") && !input.contains('$') {
        return vec![InlinePiece::Text {
            text: input.to_string(),
            style: text_style.clone(),
        }];
    }

    let bytes = input.as_bytes();
    let mut pieces = Vec::new();
    let mut text_start = 0usize;
    let mut i = 0usize;
    let mut no_close_paren = false;
    let mut no_close_bracket = false;
    let mut no_close_double_dollar = false;
    let mut no_close_single_dollar = false;

    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                if i + 1 >= bytes.len() {
                    i += 1;
                    continue;
                }
                match bytes[i + 1] {
                    b'\\' | b'$' => {
                        i += 2;
                    }
                    b'(' if !no_close_paren => {
                        if let Some(close_idx) = find_closing_backslash_delim(bytes, i + 2, b')') {
                            let inner = input[i + 2..close_idx].trim();
                            if !inner.is_empty() {
                                if text_start < i {
                                    pieces.push(InlinePiece::Text {
                                        text: input[text_start..i].to_string(),
                                        style: text_style.clone(),
                                    });
                                }
                                pieces.push(math_or_bare_script(inner, text_style, false));
                                text_start = close_idx + 2;
                            }
                            i = close_idx + 2;
                        } else {
                            no_close_paren = true;
                            i += 2;
                        }
                    }
                    b'[' if !no_close_bracket => {
                        if let Some(close_idx) = find_closing_backslash_delim(bytes, i + 2, b']') {
                            let inner = input[i + 2..close_idx].trim();
                            if !inner.is_empty() {
                                if text_start < i {
                                    pieces.push(InlinePiece::Text {
                                        text: input[text_start..i].to_string(),
                                        style: text_style.clone(),
                                    });
                                }
                                pieces.push(math_or_bare_script(inner, text_style, allow_display));
                                text_start = close_idx + 2;
                            }
                            i = close_idx + 2;
                        } else {
                            no_close_bracket = true;
                            i += 2;
                        }
                    }
                    _ => {
                        i += 1;
                    }
                }
            }
            b'$' => {
                if bytes.get(i + 1) == Some(&b'$') {
                    if !no_close_double_dollar {
                        if let Some(close_idx) = find_closing_double_dollar(bytes, i + 2) {
                            let inner = input[i + 2..close_idx].trim();
                            if !inner.is_empty() {
                                if text_start < i {
                                    pieces.push(InlinePiece::Text {
                                        text: input[text_start..i].to_string(),
                                        style: text_style.clone(),
                                    });
                                }
                                pieces.push(math_or_bare_script(inner, text_style, allow_display));
                                text_start = close_idx + 2;
                            }
                            i = close_idx + 2;
                            continue;
                        }
                        no_close_double_dollar = true;
                    }
                    i += 2;
                    continue;
                }

                if let Some(range_len) = match_currency_range(&input[i..]) {
                    i += range_len;
                    continue;
                }

                if !no_close_single_dollar
                    && bytes.get(i + 1).is_some_and(|b| !b.is_ascii_whitespace())
                {
                    if let Some(close_idx) = find_closing_single_dollar(bytes, i + 1) {
                        let inner = input[i + 1..close_idx].trim();
                        if !inner.is_empty() {
                            if text_start < i {
                                pieces.push(InlinePiece::Text {
                                    text: input[text_start..i].to_string(),
                                    style: text_style.clone(),
                                });
                            }
                            pieces.push(math_or_bare_script(inner, text_style, false));
                            text_start = close_idx + 1;
                        }
                        i = close_idx + 1;
                        continue;
                    }
                    no_close_single_dollar = true;
                }
                i += 1;
            }
            _ => {
                i += 1;
            }
        }
    }

    if text_start < input.len() {
        pieces.push(InlinePiece::Text {
            text: input[text_start..].to_string(),
            style: text_style.clone(),
        });
    }
    pieces
}
