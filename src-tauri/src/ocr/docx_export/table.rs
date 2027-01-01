use std::collections::{HashMap, HashSet};

use html5gum::{Token, Tokenizer};
use pulldown_cmark::Alignment;
use quick_xml::Writer;
use quick_xml::events::{BytesEnd, BytesStart, Event as XmlEvent};

use super::math_preprocess::tokenize_math_spans;
use super::xml_writer::{InlinePiece, ParaSpec, RunStyle, VertAlign, write_para};
use super::{CONTENT_WIDTH_TWIPS, MAX_WORD_TABLE_COLUMNS};

const MAX_ATTR_COLSPAN: usize = 1000;
const MIN_COL_WIDTH_TWIPS: u32 = 180;
const MIN_COL_WEIGHT: u32 = 2;
const MAX_COL_WEIGHT: u32 = 48;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CellAlign {
    Left,
    Center,
    Right,
    Justify,
}

impl CellAlign {
    fn as_ooxml(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Center => "center",
            Self::Right => "right",
            Self::Justify => "both",
        }
    }
}

impl From<Alignment> for CellAlign {
    fn from(value: Alignment) -> Self {
        match value {
            Alignment::None | Alignment::Left => Self::Left,
            Alignment::Center => Self::Center,
            Alignment::Right => Self::Right,
        }
    }
}

pub(super) fn format_truncation_notice(
    truncated_rows: usize,
    truncated_cols: usize,
) -> Option<String> {
    if truncated_rows == 0 && truncated_cols == 0 {
        return None;
    }
    let msg = if truncated_rows > 0 && truncated_cols > 0 {
        format!(
            "[Table truncated: {truncated_rows} rows and {truncated_cols} columns omitted to fit document limits]"
        )
    } else if truncated_rows > 0 {
        format!("[Table truncated: {truncated_rows} rows omitted to fit document limits]")
    } else {
        format!("[Table truncated: {truncated_cols} columns omitted to fit document limits]")
    };
    Some(msg)
}

fn write_table_truncation_note(
    w: &mut Writer<Vec<u8>>,
    truncated_rows: usize,
    truncated_cols: usize,
) -> Result<(), std::io::Error> {
    let spec = ParaSpec {
        spacing: Some((0, 120)),
        ..Default::default()
    };
    if let Some(msg) = format_truncation_notice(truncated_rows, truncated_cols) {
        let piece = InlinePiece::Text {
            text: msg,
            style: RunStyle {
                italic: true,
                font_size: Some(17),
                ..Default::default()
            },
        };
        write_para(w, &spec, &[piece])
    } else {
        write_para(w, &spec, &[])
    }
}

fn dampen_line_weight(text: &str) -> u32 {
    let max_line = text.lines().map(|l| l.chars().count()).max().unwrap_or(0) as u32;
    max_line.clamp(MIN_COL_WEIGHT, MAX_COL_WEIGHT)
}

fn measure_pieces_weight(pieces: &[InlinePiece]) -> u32 {
    let mut cur_line = 0usize;
    let mut max_line = 0usize;
    fn walk(pieces: &[InlinePiece], cur: &mut usize, max: &mut usize) {
        for piece in pieces {
            match piece {
                InlinePiece::Text { text, .. } => {
                    for (idx, seg) in text.split('\n').enumerate() {
                        if idx > 0 {
                            *max = (*max).max(*cur);
                            *cur = 0;
                        }
                        *cur += seg.chars().count();
                    }
                }
                InlinePiece::Math { latex, .. } => *cur += latex.chars().count(),
                InlinePiece::Hyperlink { pieces: inner, .. } => walk(inner, cur, max),
                InlinePiece::LineBreak | InlinePiece::PageBreak => {
                    *max = (*max).max(*cur);
                    *cur = 0;
                }
            }
        }
    }
    walk(pieces, &mut cur_line, &mut max_line);
    max_line = max_line.max(cur_line);
    (max_line as u32).clamp(MIN_COL_WEIGHT, MAX_COL_WEIGHT)
}

pub(super) fn compute_col_widths_twips(col_weights: &[u32]) -> Vec<u32> {
    if col_weights.is_empty() {
        return Vec::new();
    }
    let cols = col_weights.len();
    // Clamp minimum width so 63-column tables stay within CONTENT_WIDTH_TWIPS (9026 / 63 = 143).
    let eff_min = MIN_COL_WIDTH_TWIPS.min(CONTENT_WIDTH_TWIPS / cols as u32);
    let remaining = CONTENT_WIDTH_TWIPS.saturating_sub(eff_min * cols as u32) as u64;
    let weights: Vec<u64> = col_weights.iter().map(|&w| (w as u64).max(1)).collect();
    let total_w: u64 = weights.iter().sum();

    let mut widths = Vec::with_capacity(cols);
    let mut remainders = Vec::with_capacity(cols);
    let mut assigned = 0u32;
    for (i, &wt) in weights.iter().enumerate() {
        let num = wt * remaining;
        let share = (num / total_w) as u32;
        let rem = num % total_w;
        let w = eff_min + share;
        widths.push(w);
        remainders.push((rem, i));
        assigned += w;
    }

    let leftover = (CONTENT_WIDTH_TWIPS - assigned) as usize;
    remainders.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    for &(_, idx) in remainders.iter().take(leftover) {
        widths[idx] += 1;
    }
    widths
}

fn write_tbl_pr_and_grid(
    w: &mut Writer<Vec<u8>>,
    col_widths: &[u32],
) -> Result<(), std::io::Error> {
    w.write_event(XmlEvent::Start(BytesStart::new("w:tblPr")))?;

    let mut tbl_style = BytesStart::new("w:tblStyle");
    tbl_style.push_attribute(("w:val", "TableGrid"));
    w.write_event(XmlEvent::Empty(tbl_style))?;

    let total_w = CONTENT_WIDTH_TWIPS.to_string();
    let mut tbl_w = BytesStart::new("w:tblW");
    tbl_w.push_attribute(("w:w", total_w.as_str()));
    tbl_w.push_attribute(("w:type", "dxa"));
    w.write_event(XmlEvent::Empty(tbl_w))?;

    w.write_event(XmlEvent::Start(BytesStart::new("w:tblBorders")))?;
    for side in [
        "w:top",
        "w:left",
        "w:bottom",
        "w:right",
        "w:insideH",
        "w:insideV",
    ] {
        let mut b = BytesStart::new(side);
        b.push_attribute(("w:val", "single"));
        b.push_attribute(("w:sz", "4"));
        b.push_attribute(("w:space", "0"));
        b.push_attribute(("w:color", "auto"));
        w.write_event(XmlEvent::Empty(b))?;
    }
    w.write_event(XmlEvent::End(BytesEnd::new("w:tblBorders")))?;

    let mut layout = BytesStart::new("w:tblLayout");
    layout.push_attribute(("w:type", "fixed"));
    w.write_event(XmlEvent::Empty(layout))?;

    w.write_event(XmlEvent::Start(BytesStart::new("w:tblCellMar")))?;
    for (side, val) in [
        ("w:top", "40"),
        ("w:left", "80"),
        ("w:bottom", "40"),
        ("w:right", "80"),
    ] {
        let mut mar = BytesStart::new(side);
        mar.push_attribute(("w:w", val));
        mar.push_attribute(("w:type", "dxa"));
        w.write_event(XmlEvent::Empty(mar))?;
    }
    w.write_event(XmlEvent::End(BytesEnd::new("w:tblCellMar")))?;
    w.write_event(XmlEvent::End(BytesEnd::new("w:tblPr")))?;

    w.write_event(XmlEvent::Start(BytesStart::new("w:tblGrid")))?;
    for width in col_widths {
        let w_str = width.to_string();
        let mut gc = BytesStart::new("w:gridCol");
        gc.push_attribute(("w:w", w_str.as_str()));
        w.write_event(XmlEvent::Empty(gc))?;
    }
    w.write_event(XmlEvent::End(BytesEnd::new("w:tblGrid")))?;
    Ok(())
}

#[derive(Debug, Clone)]
enum VMergeKind {
    Restart,
    Continue,
}

fn write_table_cell(
    w: &mut Writer<Vec<u8>>,
    span_width_twips: u32,
    grid_span: usize,
    v_merge: Option<VMergeKind>,
    para_spec: &ParaSpec,
    pieces: &[InlinePiece],
) -> Result<(), std::io::Error> {
    w.write_event(XmlEvent::Start(BytesStart::new("w:tc")))?;
    w.write_event(XmlEvent::Start(BytesStart::new("w:tcPr")))?;

    let w_str = span_width_twips.to_string();
    let mut tc_w = BytesStart::new("w:tcW");
    tc_w.push_attribute(("w:w", w_str.as_str()));
    tc_w.push_attribute(("w:type", "dxa"));
    w.write_event(XmlEvent::Empty(tc_w))?;

    if grid_span > 1 {
        let gs_str = grid_span.to_string();
        let mut gs = BytesStart::new("w:gridSpan");
        gs.push_attribute(("w:val", gs_str.as_str()));
        w.write_event(XmlEvent::Empty(gs))?;
    }
    match v_merge {
        Some(VMergeKind::Restart) => {
            let mut vm = BytesStart::new("w:vMerge");
            vm.push_attribute(("w:val", "restart"));
            w.write_event(XmlEvent::Empty(vm))?;
        }
        Some(VMergeKind::Continue) => {
            w.write_event(XmlEvent::Empty(BytesStart::new("w:vMerge")))?;
        }
        None => {}
    }

    w.write_event(XmlEvent::End(BytesEnd::new("w:tcPr")))?;
    write_para(w, para_spec, pieces)?;
    w.write_event(XmlEvent::End(BytesEnd::new("w:tc")))?;
    Ok(())
}

#[derive(Debug, Clone)]
pub(super) struct GfmCellData {
    pub(super) is_header: bool,
    pub(super) align: CellAlign,
    pub(super) pieces: Vec<InlinePiece>,
}

pub(super) fn render_gfm_table(
    w: &mut Writer<Vec<u8>>,
    mut rows_data: Vec<Vec<GfmCellData>>,
    max_rows: usize,
) -> Result<(), std::io::Error> {
    if rows_data.is_empty() {
        return Ok(());
    }
    let truncated_rows = rows_data.len().saturating_sub(max_rows);
    if rows_data.len() > max_rows {
        rows_data.truncate(max_rows);
    }
    let max_cols = rows_data.iter().map(Vec::len).max().unwrap_or(0);
    if max_cols == 0 {
        return Ok(());
    }
    let truncated_cols = max_cols.saturating_sub(MAX_WORD_TABLE_COLUMNS);
    let cols_to_render = max_cols.min(MAX_WORD_TABLE_COLUMNS);

    for row in &mut rows_data {
        if row.len() > cols_to_render {
            row.truncate(cols_to_render);
        }
        while row.len() < cols_to_render {
            row.push(GfmCellData {
                is_header: false,
                align: CellAlign::Left,
                pieces: Vec::new(),
            });
        }
    }

    let mut col_weights = vec![MIN_COL_WEIGHT; cols_to_render];
    for row in &rows_data {
        for (c_idx, cell) in row.iter().enumerate() {
            col_weights[c_idx] = col_weights[c_idx].max(measure_pieces_weight(&cell.pieces));
        }
    }
    let col_widths = compute_col_widths_twips(&col_weights);
    w.write_event(XmlEvent::Start(BytesStart::new("w:tbl")))?;
    write_tbl_pr_and_grid(w, &col_widths)?;

    for row in &rows_data {
        w.write_event(XmlEvent::Start(BytesStart::new("w:tr")))?;
        w.write_event(XmlEvent::Start(BytesStart::new("w:trPr")))?;
        w.write_event(XmlEvent::Empty(BytesStart::new("w:cantSplit")))?;
        if row.first().is_some_and(|c| c.is_header) {
            w.write_event(XmlEvent::Empty(BytesStart::new("w:tblHeader")))?;
        }
        w.write_event(XmlEvent::End(BytesEnd::new("w:trPr")))?;

        for (c_idx, cell) in row.iter().enumerate() {
            let p_spec = ParaSpec {
                spacing: Some((40, 40)),
                jc: Some(cell.align.as_ooxml()),
                ..Default::default()
            };
            write_table_cell(w, col_widths[c_idx], 1, None, &p_spec, &cell.pieces)?;
        }
        w.write_event(XmlEvent::End(BytesEnd::new("w:tr")))?;
    }

    w.write_event(XmlEvent::End(BytesEnd::new("w:tbl")))?;
    write_table_truncation_note(w, truncated_rows, truncated_cols)?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HtmlRun {
    pub(super) text: String,
    pub(super) bold: bool,
    pub(super) italic: bool,
    pub(super) underline: bool,
    pub(super) strike: bool,
    pub(super) code: bool,
    pub(super) vert_align: Option<VertAlign>,
}

#[derive(Debug, Clone)]
pub(super) struct HtmlCell {
    pub(super) is_header: bool,
    pub(super) colspan: usize,
    pub(super) rowspan: usize,
    pub(super) align: CellAlign,
    pub(super) text: String,
    pub(super) runs: Vec<HtmlRun>,
}

#[derive(Debug, Clone)]
pub(super) enum HtmlSeqItem {
    Table {
        rows: Vec<Vec<HtmlCell>>,
        truncated_rows: usize,
    },
    Text(String),
}

pub(super) struct HtmlTableExtractor {
    max_rows: usize,
    pub(super) sequence: Vec<HtmlSeqItem>,
    current_table: Vec<Vec<HtmlCell>>,
    current_row: Vec<HtmlCell>,
    cell_text: String,
    cell_runs: Vec<HtmlRun>,
    current_truncated_rows: usize,
    in_table: bool,
    table_depth: usize,
    nested_table_rows: usize,
    in_tr: bool,
    in_cell: bool,
    cell_is_header: bool,
    cell_colspan: usize,
    cell_rowspan: usize,
    cell_align: CellAlign,
    bold_depth: usize,
    italic_depth: usize,
    underline_depth: usize,
    strike_depth: usize,
    code_depth: usize,
    sup_depth: usize,
    sub_depth: usize,
    rowspan_by_col: HashMap<usize, usize>,
}

impl HtmlTableExtractor {
    pub(super) fn new(max_rows: usize) -> Self {
        Self {
            max_rows,
            sequence: Vec::new(),
            current_table: Vec::new(),
            current_row: Vec::new(),
            cell_text: String::new(),
            cell_runs: Vec::new(),
            current_truncated_rows: 0,
            in_table: false,
            table_depth: 0,
            nested_table_rows: 0,
            in_tr: false,
            in_cell: false,
            cell_is_header: false,
            cell_colspan: 1,
            cell_rowspan: 1,
            cell_align: CellAlign::Left,
            bold_depth: 0,
            italic_depth: 0,
            underline_depth: 0,
            strike_depth: 0,
            code_depth: 0,
            sup_depth: 0,
            sub_depth: 0,
            rowspan_by_col: HashMap::new(),
        }
    }

    fn reset_cell_inline_state(&mut self) {
        self.cell_text.clear();
        self.cell_runs.clear();
        self.bold_depth = 0;
        self.italic_depth = 0;
        self.underline_depth = 0;
        self.strike_depth = 0;
        self.code_depth = 0;
        self.sup_depth = 0;
        self.sub_depth = 0;
    }

    fn push_cell_text(&mut self, data: &str) {
        if data.is_empty() {
            return;
        }
        self.cell_text.push_str(data);
        let bold = self.bold_depth > 0;
        let italic = self.italic_depth > 0;
        let underline = self.underline_depth > 0;
        let strike = self.strike_depth > 0;
        let code = self.code_depth > 0;
        let vert_align = if self.sup_depth > 0 {
            Some(VertAlign::Superscript)
        } else if self.sub_depth > 0 {
            Some(VertAlign::Subscript)
        } else {
            None
        };
        if let Some(last) = self.cell_runs.last_mut()
            && last.bold == bold
            && last.italic == italic
            && last.underline == underline
            && last.strike == strike
            && last.code == code
            && last.vert_align == vert_align
        {
            last.text.push_str(data);
        } else {
            self.cell_runs.push(HtmlRun {
                text: data.to_string(),
                bold,
                italic,
                underline,
                strike,
                code,
                vert_align,
            });
        }
    }

    pub(super) fn feed(&mut self, html: &str) {
        for token in Tokenizer::new(html).flatten() {
            match token {
                Token::StartTag(tag) => {
                    let name = String::from_utf8_lossy(&tag.name).to_ascii_lowercase();
                    self.handle_starttag(&name, &tag);
                }
                Token::EndTag(tag) => {
                    let name = String::from_utf8_lossy(&tag.name).to_ascii_lowercase();
                    self.handle_endtag(&name);
                }
                Token::String(s) => {
                    let text = String::from_utf8_lossy(&s);
                    self.handle_data(&text);
                }
                _ => {}
            }
        }
        self.close();
    }

    fn handle_starttag<S: html5gum::SpanBound>(
        &mut self,
        tag: &str,
        start_tag: &html5gum::StartTag<S>,
    ) {
        if tag == "table" {
            if self.in_cell || self.table_depth > 1 {
                self.table_depth += 1;
                self.nested_table_rows = 0;
                return;
            }
            if self.in_tr {
                self.flush_row();
            }
            if self.in_table || !self.current_table.is_empty() {
                self.flush_table();
            }
            self.in_table = true;
            self.table_depth = 1;
            self.current_table.clear();
            self.in_tr = false;
            self.in_cell = false;
            self.rowspan_by_col.clear();
            return;
        }

        if self.table_depth > 1 {
            if tag == "tr" {
                if self.nested_table_rows > 0
                    && !self.cell_text.is_empty()
                    && !self.cell_text.ends_with('\n')
                {
                    self.push_cell_text("\n");
                }
                self.nested_table_rows += 1;
                return;
            }
            if matches!(tag, "td" | "th") {
                if !self.cell_text.is_empty() && !self.cell_text.ends_with([' ', '\n']) {
                    self.push_cell_text(" ");
                }
                return;
            }
        }

        if matches!(tag, "tr" | "th" | "td") && !self.in_table {
            self.in_table = true;
            self.table_depth = 1;
        }

        match tag {
            "tr" => {
                if self.in_cell {
                    self.flush_cell();
                }
                if self.in_tr {
                    self.flush_row();
                }
                if self.current_table.len() >= self.max_rows {
                    self.current_truncated_rows += 1;
                    return;
                }
                self.in_tr = true;
                self.current_row.clear();
            }
            "th" | "td" => {
                if self.current_table.len() >= self.max_rows {
                    return;
                }
                if self.in_cell {
                    self.flush_cell();
                }
                if !self.in_tr {
                    self.in_tr = true;
                    self.current_row.clear();
                }
                self.in_cell = true;
                self.cell_is_header = tag == "th";
                let mut colspan = 1usize;
                let mut rowspan = 1usize;
                let mut align_attr: Option<String> = None;
                let mut style_compact: Option<String> = None;
                for (k, v) in &start_tag.attributes {
                    if k.as_slice().eq_ignore_ascii_case(b"colspan") {
                        if let Ok(parsed) = String::from_utf8_lossy(v.as_slice())
                            .trim()
                            .parse::<isize>()
                        {
                            colspan = parsed.clamp(1, MAX_ATTR_COLSPAN as isize) as usize;
                        }
                    } else if k.as_slice().eq_ignore_ascii_case(b"rowspan") {
                        if let Ok(parsed) = String::from_utf8_lossy(v.as_slice())
                            .trim()
                            .parse::<isize>()
                        {
                            rowspan = parsed.clamp(1, self.max_rows.max(1) as isize) as usize;
                        }
                    } else if k.as_slice().eq_ignore_ascii_case(b"align") {
                        align_attr = Some(
                            String::from_utf8_lossy(v.as_slice())
                                .trim()
                                .to_ascii_lowercase(),
                        );
                    } else if k.as_slice().eq_ignore_ascii_case(b"style") {
                        let compact: String = String::from_utf8_lossy(v.as_slice())
                            .to_ascii_lowercase()
                            .chars()
                            .filter(|c| !c.is_ascii_whitespace())
                            .collect();
                        style_compact = Some(compact);
                    }
                }
                self.cell_colspan = colspan;
                self.cell_rowspan = rowspan;

                let align_str = align_attr.as_deref().unwrap_or("");
                let style_str = style_compact.as_deref().unwrap_or("");
                self.cell_align =
                    if align_str == "center" || style_str.contains("text-align:center") {
                        CellAlign::Center
                    } else if align_str == "right" || style_str.contains("text-align:right") {
                        CellAlign::Right
                    } else if align_str == "justify" || style_str.contains("text-align:justify") {
                        CellAlign::Justify
                    } else {
                        CellAlign::Left
                    };
                self.reset_cell_inline_state();
            }
            "b" | "strong" if self.in_cell => self.bold_depth += 1,
            "i" | "em" if self.in_cell => self.italic_depth += 1,
            "u" if self.in_cell => self.underline_depth += 1,
            "s" | "del" | "strike" if self.in_cell => self.strike_depth += 1,
            "code" if self.in_cell => self.code_depth += 1,
            "sup" if self.in_cell => self.sup_depth += 1,
            "sub" if self.in_cell => self.sub_depth += 1,
            "p" => {
                if self.in_cell && !self.cell_text.is_empty() {
                    self.push_cell_text("\n");
                }
            }
            "br" => {
                if self.in_cell {
                    self.push_cell_text("\n");
                } else if !self.in_table {
                    self.append_non_table_text("\n");
                }
            }
            _ => {}
        }
    }

    fn handle_endtag(&mut self, tag: &str) {
        if tag == "table" {
            self.table_depth = self.table_depth.saturating_sub(1);
            if self.table_depth > 0 {
                self.nested_table_rows = 0;
                return;
            }
            if self.in_cell {
                self.flush_cell();
            }
            if self.in_tr {
                self.flush_row();
            }
            if self.in_table || !self.current_table.is_empty() {
                self.flush_table();
            }
            return;
        }

        if self.table_depth > 1 && matches!(tag, "th" | "td" | "tr") {
            return;
        }

        if matches!(tag, "th" | "td") {
            if self.in_cell {
                self.flush_cell();
            }
        } else if tag == "tr" {
            if self.in_cell {
                self.flush_cell();
            }
            if self.in_tr {
                self.flush_row();
            }
        } else if self.in_cell {
            match tag {
                "b" | "strong" => self.bold_depth = self.bold_depth.saturating_sub(1),
                "i" | "em" => self.italic_depth = self.italic_depth.saturating_sub(1),
                "u" => self.underline_depth = self.underline_depth.saturating_sub(1),
                "s" | "del" | "strike" => self.strike_depth = self.strike_depth.saturating_sub(1),
                "code" => self.code_depth = self.code_depth.saturating_sub(1),
                "sup" => self.sup_depth = self.sup_depth.saturating_sub(1),
                "sub" => self.sub_depth = self.sub_depth.saturating_sub(1),
                _ => {}
            }
        }
    }

    fn handle_data(&mut self, data: &str) {
        if self.in_cell {
            self.push_cell_text(data);
        } else if !self.in_table {
            self.append_non_table_text(data);
        }
    }

    fn append_non_table_text(&mut self, data: &str) {
        if let Some(HtmlSeqItem::Text(existing)) = self.sequence.last_mut() {
            existing.push_str(data);
        } else {
            self.sequence.push(HtmlSeqItem::Text(data.to_string()));
        }
    }

    fn flush_cell(&mut self) {
        if !self.in_cell {
            return;
        }
        let raw = std::mem::take(&mut self.cell_text);
        let trimmed = raw.trim();
        let text = if trimmed.len() == raw.len() {
            raw
        } else {
            trimmed.to_string()
        };
        let mut runs = std::mem::take(&mut self.cell_runs);
        while let Some(first) = runs.first_mut() {
            let t = first.text.trim_start();
            if t.is_empty() {
                runs.remove(0);
            } else {
                if t.len() != first.text.len() {
                    first.text = t.to_string();
                }
                break;
            }
        }
        while let Some(last) = runs.last_mut() {
            let t = last.text.trim_end();
            if t.is_empty() {
                runs.pop();
            } else {
                if t.len() != last.text.len() {
                    last.text = t.to_string();
                }
                break;
            }
        }
        self.current_row.push(HtmlCell {
            is_header: self.cell_is_header,
            colspan: self.cell_colspan,
            rowspan: self.cell_rowspan,
            align: self.cell_align,
            text,
            runs,
        });
        self.reset_cell_inline_state();
        self.in_cell = false;
        self.nested_table_rows = 0;
    }

    fn flush_row(&mut self) {
        let has_active_rowspan = self.rowspan_by_col.values().any(|&rem| rem > 0);
        if !self.current_row.is_empty() || has_active_rowspan {
            if self.current_table.len() < self.max_rows {
                self.current_table
                    .push(std::mem::take(&mut self.current_row));
            } else {
                self.current_row.clear();
            }
            let mut next_rowspans: HashMap<usize, usize> = self
                .rowspan_by_col
                .iter()
                .filter_map(|(&c, &rem)| if rem > 1 { Some((c, rem - 1)) } else { None })
                .collect();

            if let Some(last_row) = self.current_table.last() {
                let mut col = 0usize;
                for cell in last_row {
                    while self.rowspan_by_col.get(&col).copied().unwrap_or(0) > 0 {
                        col += 1;
                    }
                    let cspan = cell.colspan.min(MAX_WORD_TABLE_COLUMNS);
                    let rspan = cell.rowspan;
                    let mut eff_cspan = 1usize;
                    while eff_cspan < cspan
                        && self
                            .rowspan_by_col
                            .get(&(col + eff_cspan))
                            .copied()
                            .unwrap_or(0)
                            == 0
                    {
                        eff_cspan += 1;
                    }
                    if rspan > 1 {
                        for dc in 0..eff_cspan {
                            if col + dc < MAX_WORD_TABLE_COLUMNS {
                                let entry = next_rowspans.entry(col + dc).or_insert(0);
                                *entry = (*entry).max(rspan - 1);
                            }
                        }
                    }
                    col += eff_cspan;
                }
            }
            self.rowspan_by_col = next_rowspans;
        }
        self.in_tr = false;
    }

    fn flush_table(&mut self) {
        if !self.current_table.is_empty() {
            let table = std::mem::take(&mut self.current_table);
            self.sequence.push(HtmlSeqItem::Table {
                rows: table,
                truncated_rows: self.current_truncated_rows,
            });
        }
        self.rowspan_by_col.clear();
        self.current_truncated_rows = 0;
        self.in_table = false;
        self.table_depth = 0;
        self.nested_table_rows = 0;
    }

    fn close(&mut self) {
        if self.in_cell {
            self.flush_cell();
        }
        if self.in_tr {
            self.flush_row();
        }
        if self.in_table || !self.current_table.is_empty() {
            self.flush_table();
        }
        self.table_depth = 0;
        self.nested_table_rows = 0;
    }
}

#[derive(Debug, Clone, Copy)]
enum GridSlot<'a> {
    Anchor {
        cell: &'a HtmlCell,
        colspan: usize,
        rowspan: usize,
    },
    HorizontalCont,
    VerticalCont {
        colspan: usize,
    },
    Empty,
}

pub(super) fn render_parsed_html_table(
    w: &mut Writer<Vec<u8>>,
    table_data: &[Vec<HtmlCell>],
    truncated_rows: usize,
) -> Result<(), std::io::Error> {
    if table_data.is_empty() {
        return Ok(());
    }

    let mut occupied: HashSet<(usize, usize)> = HashSet::new();
    let mut placements: Vec<(usize, usize, &HtmlCell, usize, usize)> = Vec::new();
    let mut max_attempted_cols = 0usize;

    for (r, row) in table_data.iter().enumerate() {
        let mut col = 0usize;
        for cell in row {
            while occupied.contains(&(r, col)) {
                col += 1;
            }
            let raw_colspan = cell.colspan.max(1);
            let raw_rowspan = cell.rowspan.max(1);
            let mut effective_colspan = 1usize;
            while effective_colspan < raw_colspan
                && !occupied.contains(&(r, col + effective_colspan))
            {
                effective_colspan += 1;
            }

            let attempted_end_col = col + effective_colspan;
            if attempted_end_col > max_attempted_cols {
                max_attempted_cols = attempted_end_col;
            }

            if col < MAX_WORD_TABLE_COLUMNS {
                let colspan = effective_colspan.min(MAX_WORD_TABLE_COLUMNS - col);
                let rowspan = raw_rowspan.min(table_data.len().saturating_sub(r).max(1));
                for dr in 0..rowspan {
                    for dc in 0..colspan {
                        occupied.insert((r + dr, col + dc));
                    }
                }
                placements.push((r, col, cell, rowspan, colspan));
            }
            col += effective_colspan;
        }
    }

    if placements.is_empty() {
        return Ok(());
    }

    let mut total_rows = 0usize;
    let mut max_placed_end_col = 0usize;
    for &(r, col, _, rowspan, colspan) in &placements {
        total_rows = total_rows.max(r + rowspan);
        max_placed_end_col = max_placed_end_col.max(col + colspan);
    }

    let max_cols = max_placed_end_col;
    if total_rows == 0 || max_cols == 0 {
        return Ok(());
    }

    let mut grid = vec![vec![GridSlot::Empty; max_cols]; total_rows];
    for &(r, col, cell, rowspan, colspan) in &placements {
        grid[r][col] = GridSlot::Anchor {
            cell,
            colspan,
            rowspan,
        };
        for dc in 1..colspan {
            grid[r][col + dc] = GridSlot::HorizontalCont;
        }
        for dr in 1..rowspan {
            grid[r + dr][col] = GridSlot::VerticalCont { colspan };
            for dc in 1..colspan {
                grid[r + dr][col + dc] = GridSlot::HorizontalCont;
            }
        }
    }

    let mut col_weights = vec![MIN_COL_WEIGHT; max_cols];
    for &(_, col, cell, _, colspan) in &placements {
        let wt = dampen_line_weight(&cell.text);
        let per_col = if colspan > 1 {
            wt.div_ceil(colspan as u32)
        } else {
            wt
        };
        for slot_w in &mut col_weights[col..(col + colspan)] {
            *slot_w = (*slot_w).max(per_col);
        }
    }
    let col_widths = compute_col_widths_twips(&col_weights);
    w.write_event(XmlEvent::Start(BytesStart::new("w:tbl")))?;
    write_tbl_pr_and_grid(w, &col_widths)?;

    let mut header_contiguous = true;
    for (r_idx, row_slots) in grid.iter().enumerate() {
        w.write_event(XmlEvent::Start(BytesStart::new("w:tr")))?;
        w.write_event(XmlEvent::Start(BytesStart::new("w:trPr")))?;
        w.write_event(XmlEvent::Empty(BytesStart::new("w:cantSplit")))?;
        let is_header_row = header_contiguous
            && table_data
                .get(r_idx)
                .is_some_and(|row| !row.is_empty() && row.iter().all(|c| c.is_header));
        if is_header_row {
            w.write_event(XmlEvent::Empty(BytesStart::new("w:tblHeader")))?;
        } else {
            header_contiguous = false;
        }
        w.write_event(XmlEvent::End(BytesEnd::new("w:trPr")))?;

        for (c_idx, slot) in row_slots.iter().enumerate() {
            match slot {
                GridSlot::Anchor {
                    cell,
                    colspan,
                    rowspan,
                } => {
                    let span_w: u32 = col_widths[c_idx..(c_idx + *colspan)].iter().sum();
                    let p_spec = ParaSpec {
                        spacing: Some((40, 40)),
                        jc: Some(cell.align.as_ooxml()),
                        ..Default::default()
                    };
                    let mut pieces = Vec::new();
                    for run in &cell.runs {
                        let style = RunStyle {
                            bold: cell.is_header || run.bold,
                            italic: run.italic,
                            underline: run.underline,
                            strike: run.strike,
                            font_name: if run.code { Some("Consolas") } else { None },
                            font_size: Some(19),
                            vert_align: run.vert_align,
                            ..Default::default()
                        };
                        if run.code {
                            pieces.push(InlinePiece::Text {
                                text: run.text.clone(),
                                style,
                            });
                        } else {
                            pieces.extend(tokenize_math_spans(&run.text, &style, false));
                        }
                    }
                    let vm = if *rowspan > 1 {
                        Some(VMergeKind::Restart)
                    } else {
                        None
                    };
                    write_table_cell(w, span_w, *colspan, vm, &p_spec, &pieces)?;
                }
                GridSlot::VerticalCont { colspan } => {
                    let span_w: u32 = col_widths[c_idx..(c_idx + *colspan)].iter().sum();
                    write_table_cell(
                        w,
                        span_w,
                        *colspan,
                        Some(VMergeKind::Continue),
                        &ParaSpec::default(),
                        &[],
                    )?;
                }
                GridSlot::Empty => {
                    write_table_cell(w, col_widths[c_idx], 1, None, &ParaSpec::default(), &[])?;
                }
                GridSlot::HorizontalCont => {}
            }
        }
        w.write_event(XmlEvent::End(BytesEnd::new("w:tr")))?;
    }

    w.write_event(XmlEvent::End(BytesEnd::new("w:tbl")))?;
    let truncated_cols = max_attempted_cols.saturating_sub(MAX_WORD_TABLE_COLUMNS);
    write_table_truncation_note(w, truncated_rows, truncated_cols)?;
    Ok(())
}
