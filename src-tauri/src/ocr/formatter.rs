use regex::Regex;
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::LazyLock;

const WINDOWS_RESERVED_NAMES: &[&str] = &[
    "CON",
    "PRN",
    "AUX",
    "NUL",
    "COM1",
    "COM2",
    "COM3",
    "COM4",
    "COM5",
    "COM6",
    "COM7",
    "COM8",
    "COM9",
    "COM\u{00B9}",
    "COM\u{00B2}",
    "COM\u{00B3}",
    "LPT1",
    "LPT2",
    "LPT3",
    "LPT4",
    "LPT5",
    "LPT6",
    "LPT7",
    "LPT8",
    "LPT9",
    "LPT\u{00B9}",
    "LPT\u{00B2}",
    "LPT\u{00B3}",
];

static OTSL_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<(?:fcel|ecel|lcel|ucel|xcel|nl)>").unwrap());
static OTSL_CELL_OR_SPAN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<(?:lcel|ucel|xcel|fcel|ecel)>").unwrap());
static OTSL_SEGMENT_TOKEN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?P<open_table>(?:<html>\s*<body>\s*)?<table\b[^>]*>)|(?P<close_table></table>(?:\s*</body>\s*</html>)?)|(?P<nl_blank><nl>[ \t]*\r?\n[ \t]*\r?\n)|(?P<trunc_notice>\n\n\[\.\.\.output truncated at token limit\.\.\.\])",
    )
    .unwrap()
});
static BARE_OTSL_OR_EMPTY_CELL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:\s*(?:<(?:fcel|ecel|lcel|ucel|xcel|nl)>|<td></td>|<th></th>)\s*)+$")
        .unwrap()
});
static BARE_TAG_ITEM_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)<(?:fcel|ecel|lcel|ucel|xcel|nl)>|<td></td>|<th></th>").unwrap()
});
static OTSL_SPLIT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(<fcel>|<ecel>|<lcel>|<ucel>|<xcel>|<nl>)").unwrap());
static FIRST_CELL_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<fcel>|<ecel>").unwrap());
static CLOSE_TABLE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)</table>(?:\s*</body>\s*</html>)?").unwrap());
static OPEN_TABLE_WRAPPER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)(?:<html>\s*<body>\s*)?<table\b[^>]*>\s*").unwrap());
static SPAN_TAIL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?P<spans>(?:<(?:lcel|ucel|xcel)>[ \t]*)+)$").unwrap());
static FORBIDDEN_STEM_CHARS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"[<>:"/\\|?*\x00-\x1F]"#).unwrap());

/// Detects and trims degenerate repeating tail loops in OCR model output.
pub fn trim_repetition_loop(text: &str, finish_reason_truncated: bool) -> (String, bool) {
    if text.is_empty() {
        return (String::new(), false);
    }

    let mut candidates = vec![text];
    let stripped = text.trim_end();
    if !stripped.is_empty() && stripped != text {
        candidates.push(stripped);
    }

    for candidate in candidates {
        // Work in char boundaries or bytes (ASCII/UTF-8 repeats match byte-for-byte)
        let bytes = candidate.as_bytes();
        let n = bytes.len();
        let max_period = 200usize.min(n / 8);
        for period in 1..=max_period {
            if !candidate.is_char_boundary(n - period) {
                continue;
            }
            let unit = &bytes[(n - period)..];
            let mut count = 1usize;
            let mut pos = n - period;
            while pos >= period && &bytes[(pos - period)..pos] == unit {
                count += 1;
                pos -= period;
            }
            if count < 8 || !candidate.is_char_boundary(pos + period) {
                continue;
            }

            // Skip non-primitive periods (multiples of a smaller repeating unit)
            if period > 1 {
                let mut doubled = Vec::with_capacity(period * 2);
                doubled.extend_from_slice(unit);
                doubled.extend_from_slice(unit);
                if doubled[1..(2 * period - 1)]
                    .windows(period)
                    .any(|w| w == unit)
                {
                    continue;
                }
            }

            let repeated_bytes = period * count;
            if !finish_reason_truncated {
                if repeated_bytes < 120 {
                    continue;
                }
                if let Ok(unit_str) = std::str::from_utf8(unit)
                    && BARE_OTSL_OR_EMPTY_CELL_RE.is_match(unit_str)
                {
                    let bare_tag_count = count * BARE_TAG_ITEM_RE.find_iter(unit_str).count();
                    if bare_tag_count < 24 {
                        continue;
                    }
                }
            }

            let trimmed = format!(
                "{}\n\n[...output truncated at token limit...]",
                &candidate[..(pos + period)]
            );
            return (trimmed, true);
        }
    }

    (text.to_string(), false)
}

fn strip_stray_otsl_tags(text: &str) -> String {
    let with_nl = text.replace("<nl>", "\n");
    OTSL_CELL_OR_SPAN_RE.replace_all(&with_nl, "").into_owned()
}

/// Lookahead-free O(n) replacement for legacy `core/formatter.py` L222:
/// preserves any preceding closed `</table>` block while stripping unclosed leading `<table>` wrappers.
fn strip_unclosed_leading_table_wrapper(raw_prefix: &str) -> String {
    let last_close_end = CLOSE_TABLE_RE
        .find_iter(raw_prefix)
        .last()
        .map(|m| m.end())
        .unwrap_or(0);
    let head = &raw_prefix[..last_close_end];
    let tail = OPEN_TABLE_WRAPPER_RE.replace_all(&raw_prefix[last_close_end..], "");
    format!("{head}{tail}")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CellType {
    Fcel,
    Ecel,
    Lcel,
    Ucel,
    Xcel,
}

#[derive(Clone)]
struct OtslCell {
    cell_type: CellType,
    text: String,
    colspan: usize,
    rowspan: usize,
}

impl OtslCell {
    fn new(cell_type: CellType, text: String) -> Self {
        Self {
            cell_type,
            text,
            colspan: 1,
            rowspan: 1,
        }
    }
}

fn split_otsl_segments(text: &str) -> Vec<String> {
    let tokens: Vec<_> = OTSL_SEGMENT_TOKEN_RE.captures_iter(text).collect();
    if tokens.is_empty() {
        return vec![text.to_string()];
    }

    let mut close_suffix = vec![0usize; tokens.len() + 1];
    for idx in (0..tokens.len()).rev() {
        let is_close = tokens[idx].name("close_table").is_some();
        close_suffix[idx] = close_suffix[idx + 1] + usize::from(is_close);
    }

    let mut segments = Vec::new();
    let mut seg_start = 0usize;
    let mut table_depth = 0usize;

    for (idx, cap) in tokens.iter().enumerate() {
        if let Some(m) = cap.name("open_table") {
            if close_suffix[idx + 1] > table_depth {
                if table_depth == 0 && m.start() > seg_start {
                    let preceding = &text[seg_start..m.start()];
                    if OTSL_TAG_RE.is_match(preceding) {
                        segments.push(preceding.to_string());
                        seg_start = m.start();
                    }
                }
                table_depth += 1;
            }
        } else if let Some(m) = cap.name("close_table") {
            table_depth = table_depth.saturating_sub(1);
            if table_depth == 0 {
                segments.push(text[seg_start..m.end()].to_string());
                seg_start = m.end();
            }
        } else if let Some(m) = cap.name("nl_blank") {
            if table_depth == 0 {
                let nl_end = m.start() + 4;
                segments.push(text[seg_start..nl_end].to_string());
                seg_start = m.end();
            }
        } else if let Some(m) = cap.name("trunc_notice")
            && table_depth == 0
        {
            if m.start() > seg_start {
                segments.push(text[seg_start..m.start()].to_string());
            }
            seg_start = m.start();
        }
    }

    if seg_start < text.len() {
        segments.push(text[seg_start..].to_string());
    }
    segments
}

fn parse_otsl_rows(table_raw: &str) -> Vec<Vec<OtslCell>> {
    let mut rows: Vec<Vec<OtslCell>> = Vec::new();
    let mut current_row: Vec<OtslCell> = Vec::new();
    let mut current_cell: Option<OtslCell> = None;

    let matches: Vec<_> = OTSL_SPLIT_RE.find_iter(table_raw).collect();
    for (idx, m) in matches.iter().enumerate() {
        let tag = m.as_str();
        let content_start = m.end();
        let content_end = matches
            .get(idx + 1)
            .map(|n| n.start())
            .unwrap_or(table_raw.len());
        let content = &table_raw[content_start..content_end];

        match tag {
            "<nl>" => {
                if let Some(cell) = current_cell.take() {
                    current_row.push(cell);
                }
                if !current_row.is_empty() {
                    rows.push(current_row);
                    current_row = Vec::new();
                }
            }
            "<fcel>" => {
                if let Some(cell) = current_cell.take() {
                    current_row.push(cell);
                }
                current_cell = Some(OtslCell::new(CellType::Fcel, content.trim().to_string()));
            }
            "<ecel>" => {
                if let Some(cell) = current_cell.take() {
                    current_row.push(cell);
                }
                current_cell = Some(OtslCell::new(CellType::Ecel, String::new()));
            }
            "<lcel>" => {
                if let Some(cell) = current_cell.take() {
                    current_row.push(cell);
                }
                current_cell = Some(OtslCell::new(CellType::Lcel, String::new()));
            }
            "<ucel>" => {
                if let Some(cell) = current_cell.take() {
                    current_row.push(cell);
                }
                current_cell = Some(OtslCell::new(CellType::Ucel, String::new()));
            }
            "<xcel>" => {
                if let Some(cell) = current_cell.take() {
                    current_row.push(cell);
                }
                current_cell = Some(OtslCell::new(CellType::Xcel, String::new()));
            }
            _ => {}
        }
    }

    if let Some(cell) = current_cell.take() {
        current_row.push(cell);
    }
    if !current_row.is_empty() {
        rows.push(current_row);
    }
    rows
}

fn should_absorb_leading_cell(leading_text: &str, rows: &[Vec<OtslCell>]) -> bool {
    if rows.is_empty() || leading_text.trim().is_empty() || OTSL_TAG_RE.is_match(leading_text) {
        return false;
    }
    if leading_text.ends_with([' ', '\t', ':']) {
        return false;
    }
    if rows.len() == 1 {
        return !leading_text.ends_with(['.', '!', '?', ';']);
    }
    let max_tail = rows[1..].iter().map(Vec::len).max().unwrap_or(0);
    rows[0].len() < max_tail
}

fn write_html_escaped_with_br(out: &mut String, text: &str) {
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push_str("<br />");
            }
            '\n' => out.push_str("<br />"),
            _ => out.push(ch),
        }
    }
}

fn convert_otsl_segment(seg: &str) -> String {
    if !OTSL_TAG_RE.is_match(seg) {
        return seg.trim_matches(['\r', '\n']).to_string();
    }

    let Some(first_match) = FIRST_CELL_RE.find(seg) else {
        return strip_stray_otsl_tags(seg).trim().to_string();
    };

    let raw_prefix = strip_unclosed_leading_table_wrapper(&seg[..first_match.start()]);
    let last_nl = raw_prefix.rfind('\n');
    let last_tag_nl = raw_prefix.rfind("<nl>");
    let (prefix_head, trailing_line) = match (last_nl, last_tag_nl) {
        (None, None) => ("", raw_prefix.as_str()),
        (Some(n), Some(t)) if t > n => (&raw_prefix[..t + 4], &raw_prefix[t + 4..]),
        (None, Some(t)) => (&raw_prefix[..t + 4], &raw_prefix[t + 4..]),
        (Some(n), _) => (&raw_prefix[..n + 1], &raw_prefix[n + 1..]),
    };

    let (leading_text, trailing_spans) = if let Some(m) = SPAN_TAIL_RE.find(trailing_line) {
        (&trailing_line[..m.start()], m.as_str())
    } else {
        (trailing_line, "")
    };

    let table_part = &seg[first_match.start()..];
    let (table_raw, suffix) = if let Some(m) = CLOSE_TABLE_RE.find(table_part) {
        (
            &table_part[..m.start()],
            strip_stray_otsl_tags(&table_part[m.end()..]),
        )
    } else {
        (table_part, String::new())
    };

    let (prefix, mut rows) = if leading_text.trim().is_empty() {
        (
            strip_stray_otsl_tags(prefix_head),
            parse_otsl_rows(&format!("{trailing_spans}{table_raw}")),
        )
    } else {
        let mut rows_with_spans = parse_otsl_rows(&format!("{trailing_spans}{table_raw}"));
        if should_absorb_leading_cell(leading_text, &rows_with_spans) {
            rows_with_spans[0].insert(
                0,
                OtslCell::new(CellType::Fcel, leading_text.trim().to_string()),
            );
            (strip_stray_otsl_tags(prefix_head), rows_with_spans)
        } else {
            let r = if trailing_spans.is_empty() {
                rows_with_spans
            } else {
                parse_otsl_rows(table_raw)
            };
            (strip_stray_otsl_tags(&raw_prefix), r)
        }
    };

    if rows.is_empty() {
        return seg.to_string();
    }

    let num_rows = rows.len();
    let min_orig_cols = rows.iter().map(Vec::len).min().unwrap_or(0);
    let num_cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    for row in &mut rows {
        while row.len() < num_cols {
            row.push(OtslCell::new(CellType::Ecel, String::new()));
        }
    }

    let mut consumed: HashSet<(usize, usize)> = HashSet::new();
    let mut placements: Vec<(usize, usize, OtslCell)> = Vec::new();
    let mut grid_non_empty = vec![false; num_rows * num_cols];

    for r in 0..num_rows {
        for c in 0..num_cols {
            if consumed.contains(&(r, c)) {
                continue;
            }
            let mut cell = rows[r][c].clone();
            if matches!(cell.cell_type, CellType::Fcel | CellType::Ecel) {
                let mut colspan = 1usize;
                while c + colspan < num_cols
                    && !consumed.contains(&(r, c + colspan))
                    && rows[r][c + colspan].cell_type == CellType::Lcel
                {
                    colspan += 1;
                }

                let mut rowspan = 1usize;
                while r + rowspan < num_rows {
                    let mut row_valid = true;
                    for dc in 0..colspan {
                        if consumed.contains(&(r + rowspan, c + dc)) {
                            row_valid = false;
                            break;
                        }
                        let target_type = rows[r + rowspan][c + dc].cell_type;
                        if dc == 0 {
                            if target_type != CellType::Ucel {
                                row_valid = false;
                                break;
                            }
                        } else if matches!(target_type, CellType::Fcel | CellType::Ecel) {
                            row_valid = false;
                            break;
                        }
                    }
                    if !row_valid {
                        break;
                    }
                    rowspan += 1;
                }

                cell.colspan = colspan;
                cell.rowspan = rowspan;
                let non_empty = !cell.text.is_empty();
                for dr in 0..rowspan {
                    for dc in 0..colspan {
                        consumed.insert((r + dr, c + dc));
                        grid_non_empty[(r + dr) * num_cols + (c + dc)] = non_empty;
                    }
                }
                placements.push((r, c, cell));
            } else {
                consumed.insert((r, c));
                placements.push((r, c, OtslCell::new(CellType::Ecel, String::new())));
            }
        }
    }

    let mut effective_cols = num_cols;
    while effective_cols > min_orig_cols.max(1)
        && (0..num_rows).all(|r| !grid_non_empty[r * num_cols + (effective_cols - 1)])
    {
        effective_cols -= 1;
    }

    let mut row_placements: Vec<Vec<(usize, OtslCell)>> = vec![Vec::new(); num_rows];
    for (r, c, cell) in placements {
        if c < effective_cols {
            row_placements[r].push((c, cell));
        }
    }

    let mut table_lines = vec!["<table>".to_string()];
    for row_items in &row_placements {
        if !row_items.is_empty() {
            table_lines.push("  <tr>".to_string());
            for (c, cell) in row_items {
                use std::fmt::Write as _;
                let emitted_colspan = cell.colspan.min(effective_cols - c);
                let mut cell_line = String::with_capacity(16 + cell.text.len());
                cell_line.push_str("    <td");
                if emitted_colspan > 1 {
                    let _ = write!(cell_line, " colspan=\"{emitted_colspan}\"");
                }
                if cell.rowspan > 1 {
                    let _ = write!(cell_line, " rowspan=\"{}\"", cell.rowspan);
                }
                cell_line.push('>');
                write_html_escaped_with_br(&mut cell_line, &cell.text);
                cell_line.push_str("</td>");
                table_lines.push(cell_line);
            }
            table_lines.push("  </tr>".to_string());
        } else {
            table_lines.push("  <tr></tr>".to_string());
        }
    }
    table_lines.push("</table>".to_string());
    let table_html = table_lines.join("\n");

    let mut result = String::new();
    if !prefix.trim().is_empty() {
        result.push_str(prefix.trim_matches(['\r', '\n']).trim_end());
        result.push_str("\n\n");
    }
    result.push_str(&table_html);
    if !suffix.trim().is_empty() {
        result.push_str("\n\n");
        result.push_str(suffix.trim_start());
    }
    result
}

pub fn convert_otsl_to_html(otsl_text: &str) -> String {
    if otsl_text.is_empty() || !OTSL_TAG_RE.is_match(otsl_text) {
        return otsl_text.to_string();
    }
    let segments = split_otsl_segments(otsl_text);
    let rendered: Vec<String> = segments
        .into_iter()
        .map(|s| convert_otsl_segment(&s))
        .filter(|c| !c.trim().is_empty())
        .collect();
    rendered.join("\n\n")
}

pub fn has_otsl_tags(text: &str) -> bool {
    OTSL_TAG_RE.is_match(text)
}

pub fn sanitize_filename_stem(stem: &str) -> String {
    let replaced = FORBIDDEN_STEM_CHARS_RE.replace_all(stem.trim(), "_");
    let cleaned = replaced.trim_end_matches(['.', ' ']);
    let base = if cleaned.is_empty() {
        "ocr_result"
    } else {
        cleaned
    };
    let first_segment = base
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    if WINDOWS_RESERVED_NAMES.contains(&first_segment.as_str()) {
        format!("_{base}")
    } else {
        base.to_string()
    }
}

pub fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<(), std::io::Error> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let mut tmp_os = path.as_os_str().to_os_string();
    tmp_os.push(format!(".{}.tmp", uuid::Uuid::new_v4()));
    let tmp = std::path::PathBuf::from(tmp_os);
    if let Err(err) = fs::write(&tmp, bytes) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

pub fn write_markdown_atomic(path: &Path, content: &str) -> Result<(), std::io::Error> {
    write_bytes_atomic(path, content.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn sanitize_filename_stem_handles_windows_reserved_and_forbidden() {
        assert_eq!(
            sanitize_filename_stem("report:january*2026?"),
            "report_january_2026_"
        );
        assert_eq!(
            sanitize_filename_stem("path/to\\bad|name<test>"),
            "path_to_bad_name_test_"
        );
        assert_eq!(sanitize_filename_stem("trailing_dots...."), "trailing_dots");
        assert_eq!(
            sanitize_filename_stem("trailing_spaces   "),
            "trailing_spaces"
        );
        assert_eq!(sanitize_filename_stem("   "), "ocr_result");
        assert_eq!(sanitize_filename_stem("CON"), "_CON");
        assert_eq!(sanitize_filename_stem("con"), "_con");
        assert_eq!(sanitize_filename_stem("LPT9"), "_LPT9");
    }

    #[test]
    fn sanitize_filename_stem_handles_dotted_reserved_and_control_chars() {
        assert_eq!(sanitize_filename_stem("CON.2026"), "_CON.2026");
        assert_eq!(sanitize_filename_stem("nul.tar.gz"), "_nul.tar.gz");
        assert_eq!(sanitize_filename_stem("aux .v1"), "_aux .v1");
        assert_eq!(sanitize_filename_stem("COM\u{00B9}"), "_COM\u{00B9}");
        assert_eq!(
            sanitize_filename_stem("com\u{00B2}.txt"),
            "_com\u{00B2}.txt"
        );
        assert_eq!(sanitize_filename_stem("LPT\u{00B3}"), "_LPT\u{00B3}");
        assert_eq!(sanitize_filename_stem("CON2"), "CON2");
        assert_eq!(sanitize_filename_stem("console"), "console");
        assert_eq!(sanitize_filename_stem("report.v2"), "report.v2");
        assert_eq!(sanitize_filename_stem("bad\x07name"), "bad_name");
        assert_eq!(sanitize_filename_stem("..."), "ocr_result");
    }

    #[test]
    fn convert_otsl_basic_spans_and_cross_cell() {
        let otsl = "<fcel>Col 1<fcel>Col 2<nl><fcel>Val 1<fcel>Val 2";
        let html = convert_otsl_to_html(otsl);
        assert!(html.contains("<td>Col 1</td>"));
        assert!(html.contains("<td>Val 2</td>"));

        let spans = "<fcel>Top<lcel><nl><fcel>Tall<fcel>Right<nl><ucel><ecel>";
        let spans_html = convert_otsl_to_html(spans);
        assert!(spans_html.contains("<td colspan=\"2\">Top</td>"));
        assert!(spans_html.contains("<td rowspan=\"2\">Tall</td>"));

        let cross = "<fcel>Big Block<lcel><nl><ucel><xcel>";
        let cross_html = convert_otsl_to_html(cross);
        assert!(cross_html.contains("colspan=\"2\""));
        assert!(cross_html.contains("rowspan=\"2\""));
    }

    #[test]
    fn convert_otsl_preserves_preceding_table_and_unwraps_leading_wrapper_l222() {
        let otsl =
            "<table><tr><td>Prev</td></tr></table>\n\n<table>TITLE<lcel><nl><fcel>Next<nl></table>";
        let html_out = convert_otsl_to_html(otsl);
        for tag in ["<lcel>", "<nl>", "<fcel>", "<ecel>", "<ucel>", "<xcel>"] {
            assert!(!html_out.contains(tag));
        }
        assert!(html_out.starts_with("<table><tr><td>Prev</td></tr></table>\n\nTITLE\n\n<table>"));
        assert!(html_out.contains("<td>Next</td>"));
    }

    #[test]
    fn convert_otsl_recovers_missing_leading_fcel_and_guards_prose() {
        let peserta = "No<fcel>Peserta<fcel>Jumlah<lcel><fcel>Total<fcel>Keterangan<nl><ucel><ucel><fcel>Lk<fcel>Pr<ucel><ucel><nl><fcel>1<fcel>Siswa<fcel>12<fcel>15<fcel>27<fcel>Aktif<nl>";
        let html_out = convert_otsl_to_html(peserta);
        assert!(html_out.starts_with("<table>"));
        assert!(html_out.contains("<td rowspan=\"2\">No</td>"));
        assert!(html_out.contains("<td colspan=\"2\">Jumlah</td>"));

        let prose = "Intro text <fcel>Col 1<fcel>Col 2<nl><fcel>Val 1<fcel>Val 2<nl>";
        let prose_out = convert_otsl_to_html(prose);
        assert!(prose_out.starts_with("Intro text\n\n<table>"));
    }

    #[test]
    fn trim_repetition_loop_enforces_120_char_floor_and_24_tag_guardrail() {
        let (t1, d1) = trim_repetition_loop(&format!("<fcel>H<nl>{}", "<ecel>".repeat(10)), true);
        assert!(d1);
        assert_eq!(
            t1,
            "<fcel>H<nl><ecel>\n\n[...output truncated at token limit...]"
        );

        for count in [8, 15, 20] {
            let wide = format!("<fcel>H<nl>{}", "<ecel>".repeat(count));
            let (out, flag) = trim_repetition_loop(&wide, false);
            assert!(!flag);
            assert_eq!(out, wide);
        }

        let runaway = format!("<fcel>H<nl>{}", "<ecel>".repeat(24));
        let (out_run, flag_run) = trim_repetition_loop(&runaway, false);
        assert!(flag_run);
        assert_eq!(
            out_run,
            "<fcel>H<nl><ecel>\n\n[...output truncated at token limit...]"
        );
    }

    #[test]
    fn write_markdown_atomic_creates_clean_utf8_file() {
        let dir = tempdir().unwrap();
        let target = dir.path().join("out.md");
        write_markdown_atomic(&target, "# Hello\n\nWorld").unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "# Hello\n\nWorld");
        assert!(!target.with_extension("md.tmp").exists());
    }

    #[test]
    fn write_bytes_atomic_handles_multi_dot_stems_and_overwrites_existing() {
        let dir = tempdir().unwrap();
        let target = dir.path().join("report.v2.docx");
        write_bytes_atomic(&target, b"PK\x03\x04initial").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"PK\x03\x04initial");
        assert!(!dir.path().join("report.v2.docx.tmp").exists());

        write_bytes_atomic(&target, b"PK\x03\x04updated").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"PK\x03\x04updated");
        assert!(!dir.path().join("report.v2.docx.tmp").exists());
    }

    #[test]
    fn convert_otsl_validates_2d_span_collision_and_orphan_tags() {
        let collision = "<fcel>Wide<lcel><fcel>Right<nl><ucel><fcel>Collision<fcel>R1C2<nl>";
        let html_col = convert_otsl_to_html(collision);
        assert!(html_col.contains(r#"<td colspan="2">Wide</td>"#));
        assert!(!html_col.contains("rowspan="));
        assert!(
            html_col.contains(
                "  <tr>\n    <td></td>\n    <td>Collision</td>\n    <td>R1C2</td>\n  </tr>"
            )
        );

        let orphan = "<lcel><fcel>Col1<xcel><fcel>Col3<nl>";
        let html_orphan = convert_otsl_to_html(orphan);
        assert!(html_orphan.contains(
            "  <tr>\n    <td></td>\n    <td>Col1</td>\n    <td></td>\n    <td>Col3</td>\n  </tr>"
        ));
    }

    #[test]
    fn convert_otsl_escapes_html_and_converts_internal_newlines_to_br() {
        let otsl = "<fcel><tag>Line 1\n\nLine 2 & more<fcel>Next<nl>";
        let html_out = convert_otsl_to_html(otsl);
        assert!(html_out.contains("<td>&lt;tag&gt;Line 1<br /><br />Line 2 &amp; more</td>"));
        assert!(!html_out.contains("\n\n"));
    }

    #[test]
    fn convert_otsl_preserves_consistent_trailing_empty_columns() {
        let otsl = "<fcel>Row1A<fcel>Row1B<ecel><nl><fcel>Row2A<fcel>Row2B<ecel><nl>";
        let html = convert_otsl_to_html(otsl);
        assert_eq!(html.matches("<td>").count(), 6);
        assert!(
            html.contains("  <tr>\n    <td>Row1A</td>\n    <td>Row1B</td>\n    <td></td>\n  </tr>")
        );
        assert!(
            html.contains("  <tr>\n    <td>Row2A</td>\n    <td>Row2B</td>\n    <td></td>\n  </tr>")
        );
    }

    #[test]
    fn convert_otsl_trims_trailing_empty_columns_preserving_colspan_tails() {
        let trim = "<fcel>A<fcel>B<ecel><ecel><nl><fcel>1<fcel>2<ecel><nl>";
        let html_trim = convert_otsl_to_html(trim);
        assert_eq!(html_trim.matches("<td>").count(), 6);
        assert!(
            html_trim.contains("  <tr>\n    <td>A</td>\n    <td>B</td>\n    <td></td>\n  </tr>")
        );
        assert!(
            html_trim.contains("  <tr>\n    <td>1</td>\n    <td>2</td>\n    <td></td>\n  </tr>")
        );

        let span_tail = "<fcel>SpanTitle<lcel><lcel><ecel><nl><fcel>1<fcel>2<nl>";
        let html_span = convert_otsl_to_html(span_tail);
        assert!(html_span.contains(r#"<td colspan="3">SpanTitle</td>"#));
        assert!(
            html_span.contains("  <tr>\n    <td>1</td>\n    <td>2</td>\n    <td></td>\n  </tr>")
        );
    }

    #[test]
    fn convert_otsl_handles_multiple_tables_and_unwrapped_prose() {
        let explicit = "Intro heading\n\n<table><fcel>A1<fcel>B1<nl><fcel>A2<fcel>B2<nl></table>\n\nMiddle prose\n\n<table><fcel>C1<fcel>D1<nl></table>\n\nTrailing prose";
        let html_exp = convert_otsl_to_html(explicit);
        assert_eq!(html_exp.matches("<table>").count(), 2);
        assert_eq!(html_exp.matches("</table>").count(), 2);
        assert!(html_exp.contains("Middle prose"));

        let unwrapped = "<fcel>A1<fcel>B1<nl><fcel>A2<fcel>B2<nl>\n\nInterlude paragraph.\n\n<fcel>C1<fcel>D1<nl>\n\nTrailing conclusion.";
        let html_unw = convert_otsl_to_html(unwrapped);
        assert_eq!(html_unw.matches("<table>").count(), 2);
        assert!(html_unw.contains("\n\nInterlude paragraph.\n\n"));
        assert!(html_unw.ends_with("</table>\n\nTrailing conclusion."));
    }

    #[test]
    fn convert_otsl_unwraps_html_body_table_prefix_and_stray_tags_without_cells() {
        let wrapped =
            "<html><body><table>TITLE TEXT<lcel><lcel><nl><fcel>A<fcel>B<nl></table></body></html>";
        let html_out = convert_otsl_to_html(wrapped);
        assert!(html_out.starts_with("TITLE TEXT\n\n<table>"));
        assert!(!html_out.contains("</body>"));
        assert_eq!(
            convert_otsl_to_html("TITLE ONLY<lcel><lcel><nl>"),
            "TITLE ONLY"
        );
    }

    #[test]
    fn write_html_escaped_with_br_handles_entities_and_all_newline_variants() {
        let cases = [
            ("", ""),
            (
                "<a href=\"x\" title='y'>&</a>",
                "&lt;a href=&quot;x&quot; title=&#x27;y&#x27;&gt;&amp;&lt;/a&gt;",
            ),
            (
                "a\r\nb\rc\nd\r\r\ne\r\n\rf\n\rg\r",
                "a<br />b<br />c<br />d<br /><br />e<br /><br />f<br /><br />g<br />",
            ),
            ("Rp 10.000 & pajak <5%", "Rp 10.000 &amp; pajak &lt;5%"),
        ];
        for (input, expected) in cases {
            let mut out = String::new();
            write_html_escaped_with_br(&mut out, input);
            assert_eq!(out, expected, "input: {input:?}");
        }
    }

    #[test]
    fn convert_otsl_escapes_quotes_crlf_and_trims_rowspan_empty_tails() {
        let otsl = "<fcel>\"A\" & 'B'\r\nLine2\rLine3<lcel><ecel><ecel><nl><ucel><ucel><ecel><nl>";
        let html = convert_otsl_to_html(otsl);
        assert!(html.contains(
            r#"<td colspan="2" rowspan="2">&quot;A&quot; &amp; &#x27;B&#x27;<br />Line2<br />Line3</td>"#
        ));
        assert_eq!(
            html.matches("<td></td>").count(),
            2,
            "trailing empty column beyond min_orig_cols=3 must be trimmed:\n{html}"
        );
    }
}
