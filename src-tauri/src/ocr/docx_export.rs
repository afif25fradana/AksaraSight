use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Write};

use html5gum::{Token, Tokenizer};
use pulldown_cmark::{Alignment, Event as MdEvent, HeadingLevel, Options, Parser, Tag, TagEnd};
use quick_xml::Writer;
use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event as XmlEvent};
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

use crate::ocr::engine::JobStatus;
use crate::ocr::omml::{OmmlWriteError, write_omml};

pub const MAX_WORD_TABLE_COLUMNS: usize = 63;
pub const MAX_HTML_TABLE_ROWS: usize = 1000;
const MAX_ATTR_COLSPAN: usize = 1000;
const CONTENT_WIDTH_TWIPS: u32 = 9360;

const TABLE_TAG_FRAGMENTS: &[&str] = &[
    "<tr", "</tr", "<td", "</td", "<th", "</th", "</table", "<tbody", "</tbody", "<thead",
    "</thead", "<tfoot", "</tfoot",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportPage {
    pub page_num: u32,
    pub markdown: String,
    pub status: JobStatus,
}

#[derive(Debug, thiserror::Error)]
pub enum DocxExportError {
    #[error("ZIP archive error: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("XML serialization error: {0}")]
    Xml(#[from] std::io::Error),
}

pub fn generate_docx_bytes(
    pages: &[ExportPage],
    notice: Option<&str>,
    doc_error: Option<&str>,
) -> Result<Vec<u8>, DocxExportError> {
    generate_docx_bytes_with_options(pages, notice, doc_error, true)
}

pub fn generate_docx_bytes_with_options(
    pages: &[ExportPage],
    notice: Option<&str>,
    doc_error: Option<&str>,
    include_page_breaks: bool,
) -> Result<Vec<u8>, DocxExportError> {
    generate_docx_bytes_with_limits(
        pages,
        notice,
        doc_error,
        MAX_HTML_TABLE_ROWS,
        include_page_breaks,
    )
}

fn generate_docx_bytes_with_limits(
    pages: &[ExportPage],
    notice: Option<&str>,
    doc_error: Option<&str>,
    max_html_table_rows: usize,
    include_page_breaks: bool,
) -> Result<Vec<u8>, DocxExportError> {
    let document_xml = build_document_xml(
        pages,
        notice,
        doc_error,
        max_html_table_rows,
        include_page_breaks,
    )?;
    let mut buf = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut buf);
        let opts =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

        for (name, content) in [
            ("[Content_Types].xml", CONTENT_TYPES_XML.as_bytes()),
            ("_rels/.rels", ROOT_RELS_XML.as_bytes()),
            ("word/_rels/document.xml.rels", DOCUMENT_RELS_XML.as_bytes()),
            ("word/styles.xml", STYLES_XML.as_bytes()),
            ("word/numbering.xml", NUMBERING_XML.as_bytes()),
            ("word/settings.xml", SETTINGS_XML.as_bytes()),
            ("word/document.xml", document_xml.as_slice()),
        ] {
            zip.start_file(name, opts)?;
            zip.write_all(content)?;
        }
        zip.finish()?;
    }
    Ok(buf.into_inner())
}

fn is_valid_xml_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}')
}

fn sanitize_xml_text(s: &str) -> Cow<'_, str> {
    if s.chars().all(is_valid_xml_char) {
        Cow::Borrowed(s)
    } else {
        Cow::Owned(s.chars().filter(|&c| is_valid_xml_char(c)).collect())
    }
}

fn needs_space_preserve(s: &str) -> bool {
    s.starts_with(char::is_whitespace) || s.ends_with(char::is_whitespace) || s.contains("  ")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CellAlign {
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

#[derive(Debug, Clone, Default)]
struct RunStyle {
    bold: bool,
    italic: bool,
    strike: bool,
    font_name: Option<&'static str>,
    font_size: Option<u32>,
    color: Option<&'static str>,
}

#[derive(Debug, Clone)]
enum InlinePiece {
    Text { text: String, style: RunStyle },
    Math { latex: String, display: bool },
    LineBreak,
    PageBreak,
}

#[derive(Debug, Clone, Default)]
struct ParaSpec {
    style: Option<&'static str>,
    num_pr: Option<(usize, u32)>,
    spacing: Option<(u32, u32)>,
    indent: Option<(u32, Option<u32>)>,
    jc: Option<&'static str>,
}

fn write_para(
    w: &mut Writer<Vec<u8>>,
    spec: &ParaSpec,
    pieces: &[InlinePiece],
) -> Result<(), std::io::Error> {
    let has_p_pr = spec.style.is_some()
        || spec.num_pr.is_some()
        || spec.spacing.is_some()
        || spec.indent.is_some()
        || spec.jc.is_some();

    if !has_p_pr && pieces.is_empty() {
        w.write_event(XmlEvent::Empty(BytesStart::new("w:p")))?;
        return Ok(());
    }

    w.write_event(XmlEvent::Start(BytesStart::new("w:p")))?;
    if has_p_pr {
        w.write_event(XmlEvent::Start(BytesStart::new("w:pPr")))?;
        if let Some(style_id) = spec.style {
            let mut el = BytesStart::new("w:pStyle");
            el.push_attribute(("w:val", style_id));
            w.write_event(XmlEvent::Empty(el))?;
        }
        if let Some((ilvl, num_id)) = spec.num_pr {
            w.write_event(XmlEvent::Start(BytesStart::new("w:numPr")))?;
            let ilvl_str = ilvl.to_string();
            let mut el_ilvl = BytesStart::new("w:ilvl");
            el_ilvl.push_attribute(("w:val", ilvl_str.as_str()));
            w.write_event(XmlEvent::Empty(el_ilvl))?;

            let num_str = num_id.to_string();
            let mut el_num = BytesStart::new("w:numId");
            el_num.push_attribute(("w:val", num_str.as_str()));
            w.write_event(XmlEvent::Empty(el_num))?;
            w.write_event(XmlEvent::End(BytesEnd::new("w:numPr")))?;
        }
        if let Some((before, after)) = spec.spacing {
            let b_str = before.to_string();
            let a_str = after.to_string();
            let mut el = BytesStart::new("w:spacing");
            el.push_attribute(("w:before", b_str.as_str()));
            el.push_attribute(("w:after", a_str.as_str()));
            w.write_event(XmlEvent::Empty(el))?;
        }
        if let Some((left, hanging)) = spec.indent {
            let l_str = left.to_string();
            let h_str = hanging.map(|h| h.to_string());
            let mut el = BytesStart::new("w:ind");
            el.push_attribute(("w:left", l_str.as_str()));
            if let Some(ref hs) = h_str {
                el.push_attribute(("w:hanging", hs.as_str()));
            }
            w.write_event(XmlEvent::Empty(el))?;
        }
        if let Some(jc) = spec.jc {
            let mut el = BytesStart::new("w:jc");
            el.push_attribute(("w:val", jc));
            w.write_event(XmlEvent::Empty(el))?;
        }
        w.write_event(XmlEvent::End(BytesEnd::new("w:pPr")))?;
    }

    let mut display_math_count = 0usize;
    let mut has_non_display_content = false;
    for piece in pieces {
        match piece {
            InlinePiece::Math { display: true, .. } => display_math_count += 1,
            InlinePiece::Text { text, .. } if text.trim().is_empty() => {}
            _ => has_non_display_content = true,
        }
    }
    let allow_display_para = display_math_count == 1 && !has_non_display_content;

    for piece in pieces {
        match piece {
            InlinePiece::Text { text, style } => {
                if allow_display_para && text.trim().is_empty() {
                    continue;
                }
                write_styled_text_runs(w, text, style)?;
            }
            InlinePiece::Math { latex, display } => {
                let emit_display = *display && allow_display_para;
                match write_omml(w, latex, emit_display) {
                    Ok(()) => {}
                    Err(OmmlWriteError::Fallback) => {
                        let raw = if *display {
                            format!("$${latex}$$")
                        } else {
                            format!("${latex}$")
                        };
                        write_styled_text_runs(w, &raw, &RunStyle::default())?;
                    }
                    Err(OmmlWriteError::Io(err)) => return Err(err),
                }
            }
            InlinePiece::LineBreak => {
                w.write_event(XmlEvent::Start(BytesStart::new("w:r")))?;
                w.write_event(XmlEvent::Empty(BytesStart::new("w:br")))?;
                w.write_event(XmlEvent::End(BytesEnd::new("w:r")))?;
            }
            InlinePiece::PageBreak => {
                w.write_event(XmlEvent::Start(BytesStart::new("w:r")))?;
                let mut br = BytesStart::new("w:br");
                br.push_attribute(("w:type", "page"));
                w.write_event(XmlEvent::Empty(br))?;
                w.write_event(XmlEvent::End(BytesEnd::new("w:r")))?;
            }
        }
    }

    w.write_event(XmlEvent::End(BytesEnd::new("w:p")))?;
    Ok(())
}

fn write_r_pr(w: &mut Writer<Vec<u8>>, style: &RunStyle) -> Result<(), std::io::Error> {
    let has_r_pr = style.font_name.is_some()
        || style.bold
        || style.italic
        || style.strike
        || style.color.is_some()
        || style.font_size.is_some();
    if !has_r_pr {
        return Ok(());
    }
    w.write_event(XmlEvent::Start(BytesStart::new("w:rPr")))?;
    if let Some(font) = style.font_name {
        let mut el = BytesStart::new("w:rFonts");
        el.push_attribute(("w:ascii", font));
        el.push_attribute(("w:hAnsi", font));
        el.push_attribute(("w:cs", font));
        w.write_event(XmlEvent::Empty(el))?;
    }
    if style.bold {
        w.write_event(XmlEvent::Empty(BytesStart::new("w:b")))?;
    }
    if style.italic {
        w.write_event(XmlEvent::Empty(BytesStart::new("w:i")))?;
    }
    if style.strike {
        w.write_event(XmlEvent::Empty(BytesStart::new("w:strike")))?;
    }
    if let Some(color) = style.color {
        let mut el = BytesStart::new("w:color");
        el.push_attribute(("w:val", color));
        w.write_event(XmlEvent::Empty(el))?;
    }
    if let Some(sz) = style.font_size {
        let sz_str = sz.to_string();
        let mut el_sz = BytesStart::new("w:sz");
        el_sz.push_attribute(("w:val", sz_str.as_str()));
        w.write_event(XmlEvent::Empty(el_sz))?;

        let mut el_cs = BytesStart::new("w:szCs");
        el_cs.push_attribute(("w:val", sz_str.as_str()));
        w.write_event(XmlEvent::Empty(el_cs))?;
    }
    w.write_event(XmlEvent::End(BytesEnd::new("w:rPr")))?;
    Ok(())
}

fn write_styled_text_runs(
    w: &mut Writer<Vec<u8>>,
    raw: &str,
    style: &RunStyle,
) -> Result<(), std::io::Error> {
    let sanitized = sanitize_xml_text(raw);
    if sanitized.is_empty() {
        return Ok(());
    }
    let normalized = if sanitized.contains('\r') {
        Cow::Owned(sanitized.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        sanitized
    };
    let segments: Vec<&str> = normalized.split('\n').collect();
    for (idx, seg) in segments.iter().enumerate() {
        if !seg.is_empty() {
            w.write_event(XmlEvent::Start(BytesStart::new("w:r")))?;
            write_r_pr(w, style)?;
            let mut t = BytesStart::new("w:t");
            if needs_space_preserve(seg) {
                t.push_attribute(("xml:space", "preserve"));
            }
            w.write_event(XmlEvent::Start(t))?;
            w.write_event(XmlEvent::Text(BytesText::new(seg)))?;
            w.write_event(XmlEvent::End(BytesEnd::new("w:t")))?;
            w.write_event(XmlEvent::End(BytesEnd::new("w:r")))?;
        }
        if idx + 1 < segments.len() {
            w.write_event(XmlEvent::Start(BytesStart::new("w:r")))?;
            write_r_pr(w, style)?;
            w.write_event(XmlEvent::Empty(BytesStart::new("w:br")))?;
            w.write_event(XmlEvent::End(BytesEnd::new("w:r")))?;
        }
    }
    Ok(())
}

fn format_truncation_notice(truncated_rows: usize, truncated_cols: usize) -> Option<String> {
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

fn col_widths_twips(cols: usize) -> Vec<u32> {
    if cols == 0 {
        return Vec::new();
    }
    let c = cols as u32;
    let base = CONTENT_WIDTH_TWIPS / c;
    let rem = CONTENT_WIDTH_TWIPS % c;
    (0..c)
        .map(|i| if i < rem { base + 1 } else { base })
        .collect()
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
struct GfmCellData {
    is_header: bool,
    align: CellAlign,
    pieces: Vec<InlinePiece>,
}

fn render_gfm_table(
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

    let col_widths = col_widths_twips(cols_to_render);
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

#[derive(Debug, Clone)]
struct HtmlCell {
    is_header: bool,
    colspan: usize,
    rowspan: usize,
    align: CellAlign,
    text: String,
}

#[derive(Debug, Clone)]
enum HtmlSeqItem {
    Table {
        rows: Vec<Vec<HtmlCell>>,
        truncated_rows: usize,
    },
    Text(String),
}

struct HtmlTableExtractor {
    max_rows: usize,
    sequence: Vec<HtmlSeqItem>,
    current_table: Vec<Vec<HtmlCell>>,
    current_row: Vec<HtmlCell>,
    cell_text: String,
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
    rowspan_by_col: HashMap<usize, usize>,
}

impl HtmlTableExtractor {
    fn new(max_rows: usize) -> Self {
        Self {
            max_rows,
            sequence: Vec::new(),
            current_table: Vec::new(),
            current_row: Vec::new(),
            cell_text: String::new(),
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
            rowspan_by_col: HashMap::new(),
        }
    }

    fn feed(&mut self, html: &str) {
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
                    self.cell_text.push('\n');
                }
                self.nested_table_rows += 1;
                return;
            }
            if matches!(tag, "td" | "th") {
                if !self.cell_text.is_empty() && !self.cell_text.ends_with([' ', '\n']) {
                    self.cell_text.push(' ');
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
                self.cell_text.clear();
            }
            "p" => {
                if self.in_cell && !self.cell_text.is_empty() {
                    self.cell_text.push('\n');
                }
            }
            "br" => {
                if self.in_cell {
                    self.cell_text.push('\n');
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
        }
    }

    fn handle_data(&mut self, data: &str) {
        if self.in_cell {
            self.cell_text.push_str(data);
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
        self.current_row.push(HtmlCell {
            is_header: self.cell_is_header,
            colspan: self.cell_colspan,
            rowspan: self.cell_rowspan,
            align: self.cell_align,
            text,
        });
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

fn render_parsed_html_table(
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

    let col_widths = col_widths_twips(max_cols);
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
                    let pieces = if cell.text.is_empty() {
                        Vec::new()
                    } else {
                        let style = RunStyle {
                            bold: cell.is_header,
                            font_size: Some(19),
                            ..Default::default()
                        };
                        tokenize_math_spans(&cell.text, &style, false)
                    };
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListKind {
    Bullet,
    Ordered,
}

#[derive(Debug, Clone, Copy)]
struct ListItemState {
    needs_para: bool,
    tight_para_open: bool,
}

struct MdDocxRenderer {
    bold_depth: usize,
    italic_depth: usize,
    strike_depth: usize,
    blockquote_depth: usize,
    in_image: bool,
    image_alt: String,
    in_code_block: bool,
    code_block_buf: String,
    active_para_spec: Option<ParaSpec>,
    active_para_pieces: Vec<InlinePiece>,
    list_stack: Vec<ListKind>,
    item_stack: Vec<ListItemState>,
    in_table: bool,
    table_alignments: Vec<CellAlign>,
    table_rows: Vec<Vec<GfmCellData>>,
    current_row: Vec<GfmCellData>,
    in_table_head: bool,
    in_table_cell: bool,
    current_cell_pieces: Vec<InlinePiece>,
    current_cell_col: usize,
    max_html_table_rows: usize,
}

impl MdDocxRenderer {
    fn new(max_html_table_rows: usize) -> Self {
        Self {
            bold_depth: 0,
            italic_depth: 0,
            strike_depth: 0,
            blockquote_depth: 0,
            in_image: false,
            image_alt: String::new(),
            in_code_block: false,
            code_block_buf: String::new(),
            active_para_spec: None,
            active_para_pieces: Vec::new(),
            list_stack: Vec::new(),
            item_stack: Vec::new(),
            in_table: false,
            table_alignments: Vec::new(),
            table_rows: Vec::new(),
            current_row: Vec::new(),
            in_table_head: false,
            in_table_cell: false,
            current_cell_pieces: Vec::new(),
            current_cell_col: 0,
            max_html_table_rows,
        }
    }

    fn current_run_style(&self, base_bold: bool) -> RunStyle {
        if self.blockquote_depth > 0 {
            RunStyle {
                bold: base_bold || self.bold_depth > 0,
                italic: self.italic_depth > 0,
                strike: self.strike_depth > 0,
                font_name: Some("Consolas"),
                font_size: Some(19),
                color: None,
            }
        } else {
            RunStyle {
                bold: base_bold || self.bold_depth > 0,
                italic: self.italic_depth > 0,
                strike: self.strike_depth > 0,
                font_name: None,
                font_size: None,
                color: None,
            }
        }
    }

    fn list_para_spec(&self) -> ParaSpec {
        let depth = self.list_stack.len().saturating_sub(1);
        let ilvl = depth.min(8);
        let (style, num_id) = match self.list_stack.last().copied().unwrap_or(ListKind::Bullet) {
            ListKind::Bullet => ("ListBullet", 1),
            ListKind::Ordered => ("ListNumber", 2),
        };
        ParaSpec {
            style: Some(style),
            num_pr: Some((ilvl, num_id)),
            spacing: Some((0, 40)),
            indent: Some((360 * (depth as u32 + 1), Some(360))),
            jc: None,
        }
    }

    fn flush_active_para(&mut self, w: &mut Writer<Vec<u8>>) -> Result<(), std::io::Error> {
        if let Some(spec) = self.active_para_spec.take() {
            let pieces = std::mem::take(&mut self.active_para_pieces);
            write_para(w, &spec, &pieces)?;
        }
        Ok(())
    }

    fn close_tight_list_para_before_block(
        &mut self,
        w: &mut Writer<Vec<u8>>,
    ) -> Result<(), std::io::Error> {
        let was_open = if let Some(top) = self.item_stack.last_mut() {
            let open = top.tight_para_open;
            top.tight_para_open = false;
            top.needs_para = false;
            open
        } else {
            false
        };
        if was_open {
            self.flush_active_para(w)?;
        }
        Ok(())
    }

    fn ensure_inline_target_para(&mut self) {
        if self.in_table_cell || self.active_para_spec.is_some() {
            return;
        }
        if let Some(top) = self.item_stack.last_mut()
            && top.needs_para
        {
            top.needs_para = false;
            top.tight_para_open = true;
            self.active_para_spec = Some(self.list_para_spec());
            return;
        }
        self.active_para_spec = Some(if self.blockquote_depth > 0 {
            ParaSpec {
                spacing: Some((80, 80)),
                indent: Some((720, None)),
                ..Default::default()
            }
        } else {
            ParaSpec {
                spacing: Some((0, 120)),
                ..Default::default()
            }
        });
    }

    fn push_inline_piece(&mut self, piece: InlinePiece) {
        if self.in_table_cell {
            self.current_cell_pieces.push(piece);
        } else {
            self.ensure_inline_target_para();
            self.active_para_pieces.push(piece);
        }
    }

    fn render_markdown(&mut self, w: &mut Writer<Vec<u8>>, md: &str) -> Result<(), std::io::Error> {
        if md.trim().is_empty() {
            return Ok(());
        }
        let preprocessed = preprocess_latex_delimiters(md);
        let parser = Parser::new_ext(
            preprocessed.as_ref(),
            Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_MATH,
        );
        let events: Vec<MdEvent<'_>> = parser.collect();
        let mut idx = 0usize;

        while idx < events.len() {
            if matches!(events[idx], MdEvent::Start(Tag::HtmlBlock)) {
                let (block_html, next_idx) = collect_html_block(&events, idx);
                idx = next_idx;
                let block_lower = block_html.to_ascii_lowercase();
                let mut open_tables = update_open_table_balance(0, &block_lower);
                self.close_tight_list_para_before_block(w)?;
                self.flush_active_para(w)?;
                if open_tables > 0 {
                    let mut accumulated = vec![block_html];
                    while idx < events.len()
                        && open_tables > 0
                        && matches!(events[idx], MdEvent::Start(Tag::HtmlBlock))
                    {
                        let (peek_html, peek_next) = collect_html_block(&events, idx);
                        let peek_lower = peek_html.to_ascii_lowercase();
                        if TABLE_TAG_FRAGMENTS.iter().any(|f| peek_lower.contains(f))
                            && !peek_lower.trim_start().starts_with("<table")
                        {
                            open_tables = update_open_table_balance(open_tables, &peek_lower);
                            accumulated.push(peek_html);
                            idx = peek_next;
                        } else {
                            break;
                        }
                    }
                    let combined = accumulated.join("\n");
                    self.render_html_block(w, &combined)?;
                } else {
                    self.render_html_block(w, &block_html)?;
                }
                continue;
            }

            self.handle_md_event(w, &events[idx])?;
            idx += 1;
        }
        self.flush_active_para(w)?;
        Ok(())
    }

    fn render_html_block(
        &mut self,
        w: &mut Writer<Vec<u8>>,
        html: &str,
    ) -> Result<(), std::io::Error> {
        let mut ext = HtmlTableExtractor::new(self.max_html_table_rows);
        ext.feed(html);
        for item in &ext.sequence {
            match item {
                HtmlSeqItem::Table {
                    rows,
                    truncated_rows,
                } => {
                    render_parsed_html_table(w, rows, *truncated_rows)?;
                }
                HtmlSeqItem::Text(text) => {
                    for line in text.lines() {
                        let stripped = line.trim();
                        if !stripped.is_empty() {
                            let spec = ParaSpec {
                                spacing: Some((0, 120)),
                                ..Default::default()
                            };
                            let pieces = tokenize_math_spans(stripped, &RunStyle::default(), true);
                            write_para(w, &spec, &pieces)?;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn handle_md_event(
        &mut self,
        w: &mut Writer<Vec<u8>>,
        ev: &MdEvent<'_>,
    ) -> Result<(), std::io::Error> {
        match ev {
            MdEvent::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    self.close_tight_list_para_before_block(w)?;
                    self.flush_active_para(w)?;
                    let (style, spacing) = match level {
                        HeadingLevel::H1 => ("Heading1", (320, 120)),
                        HeadingLevel::H2 => ("Heading2", (240, 100)),
                        _ => ("Heading3", (200, 80)),
                    };
                    self.active_para_spec = Some(ParaSpec {
                        style: Some(style),
                        spacing: Some(spacing),
                        ..Default::default()
                    });
                }
                Tag::Paragraph => {
                    let spec = if let Some(top) = self.item_stack.last_mut()
                        && top.needs_para
                    {
                        top.needs_para = false;
                        self.list_para_spec()
                    } else if self.blockquote_depth > 0 {
                        ParaSpec {
                            spacing: Some((80, 80)),
                            indent: Some((720, None)),
                            ..Default::default()
                        }
                    } else {
                        ParaSpec {
                            spacing: Some((0, 120)),
                            ..Default::default()
                        }
                    };
                    self.flush_active_para(w)?;
                    self.active_para_spec = Some(spec);
                }
                Tag::CodeBlock(_) => {
                    self.close_tight_list_para_before_block(w)?;
                    self.flush_active_para(w)?;
                    self.in_code_block = true;
                    self.code_block_buf.clear();
                }
                Tag::BlockQuote(_) => {
                    self.close_tight_list_para_before_block(w)?;
                    self.flush_active_para(w)?;
                    self.blockquote_depth += 1;
                }
                Tag::List(start_num) => {
                    self.close_tight_list_para_before_block(w)?;
                    self.flush_active_para(w)?;
                    let kind = if start_num.is_some() {
                        ListKind::Ordered
                    } else {
                        ListKind::Bullet
                    };
                    self.list_stack.push(kind);
                }
                Tag::Item => {
                    self.flush_active_para(w)?;
                    self.item_stack.push(ListItemState {
                        needs_para: true,
                        tight_para_open: false,
                    });
                }
                Tag::Table(alignments) => {
                    self.close_tight_list_para_before_block(w)?;
                    self.flush_active_para(w)?;
                    self.in_table = true;
                    self.table_alignments =
                        alignments.iter().copied().map(CellAlign::from).collect();
                    self.table_rows.clear();
                }
                Tag::TableHead => {
                    self.in_table_head = true;
                    self.current_row.clear();
                    self.current_cell_col = 0;
                }
                Tag::TableRow => {
                    self.current_row.clear();
                    self.current_cell_col = 0;
                }
                Tag::TableCell => {
                    self.in_table_cell = true;
                    self.current_cell_pieces.clear();
                }
                Tag::Strong => self.bold_depth += 1,
                Tag::Emphasis => self.italic_depth += 1,
                Tag::Strikethrough => self.strike_depth += 1,
                Tag::Image { .. } => {
                    self.in_image = true;
                    self.image_alt.clear();
                }
                Tag::Link { .. }
                | Tag::FootnoteDefinition(_)
                | Tag::HtmlBlock
                | Tag::MetadataBlock(_)
                | Tag::DefinitionList
                | Tag::DefinitionListTitle
                | Tag::DefinitionListDefinition
                | Tag::Superscript
                | Tag::Subscript => {}
            },
            MdEvent::End(tag_end) => match tag_end {
                TagEnd::Heading(_) | TagEnd::Paragraph => {
                    self.flush_active_para(w)?;
                }
                TagEnd::CodeBlock => {
                    self.in_code_block = false;
                    let trimmed = self.code_block_buf.trim_end_matches('\n').to_string();
                    self.code_block_buf.clear();
                    let spec = ParaSpec {
                        spacing: Some((80, 80)),
                        indent: Some((720, None)),
                        ..Default::default()
                    };
                    let piece = InlinePiece::Text {
                        text: trimmed,
                        style: RunStyle {
                            font_name: Some("Consolas"),
                            font_size: Some(19),
                            ..Default::default()
                        },
                    };
                    write_para(w, &spec, &[piece])?;
                }
                TagEnd::BlockQuote(_) => {
                    self.flush_active_para(w)?;
                    self.blockquote_depth = self.blockquote_depth.saturating_sub(1);
                }
                TagEnd::Item => {
                    if let Some(top) = self.item_stack.pop() {
                        if top.tight_para_open {
                            self.flush_active_para(w)?;
                        } else if top.needs_para {
                            let spec = self.list_para_spec();
                            write_para(w, &spec, &[])?;
                        }
                    }
                }
                TagEnd::List(_) => {
                    self.list_stack.pop();
                }
                TagEnd::TableCell => {
                    self.in_table_cell = false;
                    let align = self
                        .table_alignments
                        .get(self.current_cell_col)
                        .copied()
                        .unwrap_or(CellAlign::Left);
                    self.current_row.push(GfmCellData {
                        is_header: self.in_table_head,
                        align,
                        pieces: std::mem::take(&mut self.current_cell_pieces),
                    });
                    self.current_cell_col += 1;
                }
                TagEnd::TableHead => {
                    if !self.current_row.is_empty() {
                        self.table_rows.push(std::mem::take(&mut self.current_row));
                    }
                    self.in_table_head = false;
                }
                TagEnd::TableRow => {
                    self.table_rows.push(std::mem::take(&mut self.current_row));
                }
                TagEnd::Table => {
                    self.in_table = false;
                    let rows = std::mem::take(&mut self.table_rows);
                    render_gfm_table(w, rows, self.max_html_table_rows)?;
                }
                TagEnd::Strong => self.bold_depth = self.bold_depth.saturating_sub(1),
                TagEnd::Emphasis => self.italic_depth = self.italic_depth.saturating_sub(1),
                TagEnd::Strikethrough => self.strike_depth = self.strike_depth.saturating_sub(1),
                TagEnd::Image => {
                    self.in_image = false;
                    let alt = std::mem::take(&mut self.image_alt);
                    let style = RunStyle {
                        bold: self.bold_depth > 0,
                        italic: self.italic_depth > 0,
                        ..Default::default()
                    };
                    self.push_inline_piece(InlinePiece::Text {
                        text: format!("[image: {alt}]"),
                        style,
                    });
                }
                _ => {}
            },
            MdEvent::Text(text) => {
                if self.in_code_block {
                    self.code_block_buf.push_str(text);
                } else if self.in_image {
                    self.image_alt.push_str(text);
                } else {
                    let style = self.current_run_style(self.in_table_head);
                    self.push_inline_piece(InlinePiece::Text {
                        text: text.to_string(),
                        style,
                    });
                }
            }
            MdEvent::Code(code) => {
                if self.in_image {
                    self.image_alt.push_str(code);
                } else {
                    let style = RunStyle {
                        bold: self.in_table_head || self.bold_depth > 0,
                        italic: self.italic_depth > 0,
                        strike: self.strike_depth > 0,
                        font_name: Some("Consolas"),
                        font_size: Some(if self.blockquote_depth > 0 { 19 } else { 20 }),
                        color: None,
                    };
                    self.push_inline_piece(InlinePiece::Text {
                        text: code.to_string(),
                        style,
                    });
                }
            }
            MdEvent::SoftBreak => {
                if self.in_image {
                    self.image_alt.push(' ');
                } else if !self.in_code_block {
                    let style = self.current_run_style(self.in_table_head);
                    self.push_inline_piece(InlinePiece::Text {
                        text: " ".to_string(),
                        style,
                    });
                }
            }
            MdEvent::HardBreak => {
                if !self.in_code_block && !self.in_image {
                    self.push_inline_piece(InlinePiece::LineBreak);
                }
            }
            MdEvent::Rule => {
                self.close_tight_list_para_before_block(w)?;
                self.flush_active_para(w)?;
                let spec = ParaSpec {
                    spacing: Some((120, 120)),
                    jc: Some("center"),
                    ..Default::default()
                };
                let piece = InlinePiece::Text {
                    text: "\u{2015}".repeat(32),
                    style: RunStyle {
                        color: Some("A0A0A0"),
                        ..Default::default()
                    },
                };
                write_para(w, &spec, &[piece])?;
            }
            MdEvent::InlineMath(latex) => {
                if self.in_image {
                    self.image_alt.push_str(latex);
                } else {
                    self.push_inline_piece(InlinePiece::Math {
                        latex: latex.to_string(),
                        display: false,
                    });
                }
            }
            MdEvent::DisplayMath(latex) => {
                if self.in_image {
                    self.image_alt.push_str(latex);
                } else {
                    self.push_inline_piece(InlinePiece::Math {
                        latex: latex.to_string(),
                        display: !self.in_table_cell,
                    });
                }
            }
            MdEvent::InlineHtml(html) => {
                let lower = html.trim().to_ascii_lowercase();
                if lower == "<br>" || lower == "<br/>" || lower == "<br />" {
                    self.push_inline_piece(InlinePiece::LineBreak);
                }
            }
            _ => {}
        }
        Ok(())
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
fn preprocess_latex_delimiters(md: &str) -> Cow<'_, str> {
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

fn tokenize_math_spans(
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
                                pieces.push(InlinePiece::Math {
                                    latex: inner.to_string(),
                                    display: false,
                                });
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
                                pieces.push(InlinePiece::Math {
                                    latex: inner.to_string(),
                                    display: allow_display,
                                });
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
                                pieces.push(InlinePiece::Math {
                                    latex: inner.to_string(),
                                    display: allow_display,
                                });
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
                            pieces.push(InlinePiece::Math {
                                latex: inner.to_string(),
                                display: false,
                            });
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

fn update_open_table_balance(mut open_tables: usize, html_lower: &str) -> usize {
    let bytes = html_lower.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let rest = &html_lower[i..];
            if rest.starts_with("<table")
                && rest
                    .as_bytes()
                    .get(6)
                    .is_none_or(|&b| b.is_ascii_whitespace() || b == b'>' || b == b'/')
            {
                open_tables = open_tables.saturating_add(1);
                i += 6;
                continue;
            }
            if rest.starts_with("</table")
                && rest
                    .as_bytes()
                    .get(7)
                    .is_none_or(|&b| b.is_ascii_whitespace() || b == b'>' || b == b'/')
            {
                open_tables = open_tables.saturating_sub(1);
                i += 7;
                continue;
            }
        }
        i += 1;
    }
    open_tables
}

fn collect_html_block(events: &[MdEvent<'_>], start_idx: usize) -> (String, usize) {
    let mut out = String::new();
    let mut i = start_idx + 1;
    while i < events.len() {
        match &events[i] {
            MdEvent::Html(s) | MdEvent::Text(s) => out.push_str(s),
            MdEvent::End(TagEnd::HtmlBlock) => {
                return (out, i + 1);
            }
            _ => {}
        }
        i += 1;
    }
    (out, i)
}

fn build_document_xml(
    pages: &[ExportPage],
    notice: Option<&str>,
    doc_error: Option<&str>,
    max_html_table_rows: usize,
    include_page_breaks: bool,
) -> Result<Vec<u8>, std::io::Error> {
    let mut w = Writer::new(Vec::new());
    w.write_event(XmlEvent::Decl(BytesDecl::new(
        "1.0",
        Some("UTF-8"),
        Some("yes"),
    )))?;

    let mut doc_el = BytesStart::new("w:document");
    doc_el.push_attribute((
        "xmlns:w",
        "http://schemas.openxmlformats.org/wordprocessingml/2006/main",
    ));
    doc_el.push_attribute((
        "xmlns:r",
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
    ));
    doc_el.push_attribute((
        "xmlns:m",
        "http://schemas.openxmlformats.org/officeDocument/2006/math",
    ));
    w.write_event(XmlEvent::Start(doc_el))?;
    w.write_event(XmlEvent::Start(BytesStart::new("w:body")))?;
    let body_start_len = w.get_ref().len();

    let valid_pages: Vec<&ExportPage> = pages
        .iter()
        .filter(|p| {
            matches!(p.status, JobStatus::Success | JobStatus::Partial)
                && !p.markdown.trim().is_empty()
        })
        .collect();

    if valid_pages.is_empty() {
        if let Some(msg) = notice {
            write_para(
                &mut w,
                &ParaSpec {
                    spacing: Some((240, 0)),
                    ..Default::default()
                },
                &[InlinePiece::Text {
                    text: format!("[Notice: {msg}]"),
                    style: RunStyle::default(),
                }],
            )?;
        } else if let Some(err) = doc_error {
            write_para(
                &mut w,
                &ParaSpec {
                    spacing: Some((240, 0)),
                    ..Default::default()
                },
                &[InlinePiece::Text {
                    text: format!("Error: {err}"),
                    style: RunStyle::default(),
                }],
            )?;
        }
    } else {
        if let Some(msg) = notice {
            write_para(
                &mut w,
                &ParaSpec {
                    spacing: Some((0, 240)),
                    ..Default::default()
                },
                &[InlinePiece::Text {
                    text: format!("[Notice: {msg}]"),
                    style: RunStyle {
                        italic: true,
                        font_size: Some(19),
                        ..Default::default()
                    },
                }],
            )?;
        }

        let total = valid_pages.len();
        for (page_idx, page) in valid_pages.iter().enumerate() {
            let mut renderer = MdDocxRenderer::new(max_html_table_rows);
            renderer.render_markdown(&mut w, &page.markdown)?;
            if include_page_breaks && page_idx + 1 < total {
                write_para(&mut w, &ParaSpec::default(), &[InlinePiece::PageBreak])?;
            }
        }
    }

    let wrote_body_block = w.get_ref().len() > body_start_len;
    if !wrote_body_block {
        write_para(&mut w, &ParaSpec::default(), &[])?;
    }

    w.write_event(XmlEvent::Start(BytesStart::new("w:sectPr")))?;
    let mut pg_sz = BytesStart::new("w:pgSz");
    pg_sz.push_attribute(("w:w", "12240"));
    pg_sz.push_attribute(("w:h", "15840"));
    w.write_event(XmlEvent::Empty(pg_sz))?;

    let mut pg_mar = BytesStart::new("w:pgMar");
    pg_mar.push_attribute(("w:top", "1440"));
    pg_mar.push_attribute(("w:right", "1440"));
    pg_mar.push_attribute(("w:bottom", "1440"));
    pg_mar.push_attribute(("w:left", "1440"));
    pg_mar.push_attribute(("w:header", "720"));
    pg_mar.push_attribute(("w:footer", "720"));
    pg_mar.push_attribute(("w:gutter", "0"));
    w.write_event(XmlEvent::Empty(pg_mar))?;
    w.write_event(XmlEvent::End(BytesEnd::new("w:sectPr")))?;

    w.write_event(XmlEvent::End(BytesEnd::new("w:body")))?;
    w.write_event(XmlEvent::End(BytesEnd::new("w:document")))?;
    Ok(w.into_inner())
}

const CONTENT_TYPES_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
  <Override PartName="/word/numbering.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml"/>
  <Override PartName="/word/settings.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml"/>
</Types>"#;

const ROOT_RELS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;

const DOCUMENT_RELS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/>
</Relationships>"#;

const SETTINGS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:settings xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">
  <m:mathPr>
    <m:mathFont m:val="Cambria Math"/>
    <m:brkBin m:val="before"/>
    <m:brkBinSub m:val="--"/>
    <m:smallFrac m:val="0"/>
    <m:dispDef/>
    <m:lMargin m:val="0"/>
    <m:rMargin m:val="0"/>
    <m:defJc m:val="centerGroup"/>
    <m:wrapIndent m:val="1440"/>
    <m:intLim m:val="subSup"/>
    <m:naryLim m:val="undOvr"/>
  </m:mathPr>
</w:settings>"#;

const STYLES_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:docDefaults>
    <w:rPrDefault>
      <w:rPr>
        <w:rFonts w:ascii="Calibri" w:eastAsia="Calibri" w:hAnsi="Calibri" w:cs="Calibri"/>
        <w:sz w:val="22"/>
        <w:szCs w:val="22"/>
      </w:rPr>
    </w:rPrDefault>
    <w:pPrDefault/>
  </w:docDefaults>
  <w:style w:type="paragraph" w:default="1" w:styleId="Normal">
    <w:name w:val="Normal"/>
    <w:qFormat/>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading1">
    <w:name w:val="heading 1"/>
    <w:basedOn w:val="Normal"/>
    <w:next w:val="Normal"/>
    <w:qFormat/>
    <w:pPr>
      <w:keepNext/>
      <w:outlineLvl w:val="0"/>
    </w:pPr>
    <w:rPr>
      <w:b/>
      <w:bCs/>
      <w:sz w:val="36"/>
      <w:szCs w:val="36"/>
    </w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading2">
    <w:name w:val="heading 2"/>
    <w:basedOn w:val="Normal"/>
    <w:next w:val="Normal"/>
    <w:qFormat/>
    <w:pPr>
      <w:keepNext/>
      <w:outlineLvl w:val="1"/>
    </w:pPr>
    <w:rPr>
      <w:b/>
      <w:bCs/>
      <w:sz w:val="28"/>
      <w:szCs w:val="28"/>
    </w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading3">
    <w:name w:val="heading 3"/>
    <w:basedOn w:val="Normal"/>
    <w:next w:val="Normal"/>
    <w:qFormat/>
    <w:pPr>
      <w:keepNext/>
      <w:outlineLvl w:val="2"/>
    </w:pPr>
    <w:rPr>
      <w:b/>
      <w:bCs/>
      <w:sz w:val="24"/>
      <w:szCs w:val="24"/>
    </w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="ListBullet">
    <w:name w:val="List Bullet"/>
    <w:basedOn w:val="Normal"/>
  </w:style>
  <w:style w:type="paragraph" w:styleId="ListNumber">
    <w:name w:val="List Number"/>
    <w:basedOn w:val="Normal"/>
  </w:style>
  <w:style w:type="table" w:default="1" w:styleId="TableNormal">
    <w:name w:val="Normal Table"/>
    <w:tblPr>
      <w:tblCellMar>
        <w:top w:w="0" w:type="dxa"/>
        <w:left w:w="108" w:type="dxa"/>
        <w:bottom w:w="0" w:type="dxa"/>
        <w:right w:w="108" w:type="dxa"/>
      </w:tblCellMar>
    </w:tblPr>
  </w:style>
  <w:style w:type="table" w:styleId="TableGrid">
    <w:name w:val="Table Grid"/>
    <w:basedOn w:val="TableNormal"/>
    <w:tblPr>
      <w:tblBorders>
        <w:top w:val="single" w:sz="4" w:space="0" w:color="auto"/>
        <w:left w:val="single" w:sz="4" w:space="0" w:color="auto"/>
        <w:bottom w:val="single" w:sz="4" w:space="0" w:color="auto"/>
        <w:right w:val="single" w:sz="4" w:space="0" w:color="auto"/>
        <w:insideH w:val="single" w:sz="4" w:space="0" w:color="auto"/>
        <w:insideV w:val="single" w:sz="4" w:space="0" w:color="auto"/>
      </w:tblBorders>
    </w:tblPr>
  </w:style>
</w:styles>"#;

const NUMBERING_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:abstractNum w:abstractNumId="0">
    <w:multiLevelType w:val="hybridMultilevel"/>
    <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="bullet"/><w:lvlText w:val="&#x2022;"/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="360" w:hanging="360"/></w:pPr></w:lvl>
    <w:lvl w:ilvl="1"><w:start w:val="1"/><w:numFmt w:val="bullet"/><w:lvlText w:val="o"/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr></w:lvl>
    <w:lvl w:ilvl="2"><w:start w:val="1"/><w:numFmt w:val="bullet"/><w:lvlText w:val="&#x25AA;"/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="1080" w:hanging="360"/></w:pPr></w:lvl>
    <w:lvl w:ilvl="3"><w:start w:val="1"/><w:numFmt w:val="bullet"/><w:lvlText w:val="&#x2022;"/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="1440" w:hanging="360"/></w:pPr></w:lvl>
    <w:lvl w:ilvl="4"><w:start w:val="1"/><w:numFmt w:val="bullet"/><w:lvlText w:val="o"/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="1800" w:hanging="360"/></w:pPr></w:lvl>
    <w:lvl w:ilvl="5"><w:start w:val="1"/><w:numFmt w:val="bullet"/><w:lvlText w:val="&#x25AA;"/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="2160" w:hanging="360"/></w:pPr></w:lvl>
    <w:lvl w:ilvl="6"><w:start w:val="1"/><w:numFmt w:val="bullet"/><w:lvlText w:val="&#x2022;"/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="2520" w:hanging="360"/></w:pPr></w:lvl>
    <w:lvl w:ilvl="7"><w:start w:val="1"/><w:numFmt w:val="bullet"/><w:lvlText w:val="o"/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="2880" w:hanging="360"/></w:pPr></w:lvl>
    <w:lvl w:ilvl="8"><w:start w:val="1"/><w:numFmt w:val="bullet"/><w:lvlText w:val="&#x25AA;"/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="3240" w:hanging="360"/></w:pPr></w:lvl>
  </w:abstractNum>
  <w:abstractNum w:abstractNumId="1">
    <w:multiLevelType w:val="hybridMultilevel"/>
    <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="360" w:hanging="360"/></w:pPr></w:lvl>
    <w:lvl w:ilvl="1"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%2."/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr></w:lvl>
    <w:lvl w:ilvl="2"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%3."/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="1080" w:hanging="360"/></w:pPr></w:lvl>
    <w:lvl w:ilvl="3"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%4."/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="1440" w:hanging="360"/></w:pPr></w:lvl>
    <w:lvl w:ilvl="4"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%5."/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="1800" w:hanging="360"/></w:pPr></w:lvl>
    <w:lvl w:ilvl="5"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%6."/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="2160" w:hanging="360"/></w:pPr></w:lvl>
    <w:lvl w:ilvl="6"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%7."/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="2520" w:hanging="360"/></w:pPr></w:lvl>
    <w:lvl w:ilvl="7"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%8."/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="2880" w:hanging="360"/></w:pPr></w:lvl>
    <w:lvl w:ilvl="8"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%9."/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="3240" w:hanging="360"/></w:pPr></w:lvl>
  </w:abstractNum>
  <w:num w:numId="1">
    <w:abstractNumId w:val="0"/>
  </w:num>
  <w:num w:numId="2">
    <w:abstractNumId w:val="1"/>
  </w:num>
</w:numbering>"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ocr::formatter::convert_otsl_to_html;
    use pulldown_cmark::{Event as MdEvent, Options as MdOptions, Parser as MdParser};
    use quick_xml::Reader;
    use quick_xml::events::Event as XmlEvent;
    use std::collections::HashMap;
    use std::io::Read;
    use tempfile::tempdir;
    use zip::ZipArchive;

    #[derive(Debug, Default, Clone)]
    struct ParsedRun {
        text: String,
        bold: bool,
        italic: bool,
        strike: bool,
        font_name: Option<String>,
        font_size: Option<u32>,
        color: Option<String>,
        has_page_break: bool,
        has_line_break: bool,
        has_space_preserve: bool,
    }

    #[derive(Debug, Default, Clone)]
    struct ParsedPara {
        style: Option<String>,
        num_id: Option<u32>,
        ilvl: Option<u32>,
        left_indent: Option<u32>,
        jc: Option<String>,
        runs: Vec<ParsedRun>,
    }

    impl ParsedPara {
        fn text(&self) -> String {
            let mut out = String::new();
            for r in &self.runs {
                out.push_str(&r.text);
                if r.has_line_break {
                    out.push('\n');
                }
            }
            out
        }
    }

    #[derive(Debug, Default, Clone)]
    struct ParsedCell {
        grid_span: usize,
        v_merge: Option<String>,
        paragraphs: Vec<ParsedPara>,
    }

    impl ParsedCell {
        fn text(&self) -> String {
            self.paragraphs
                .iter()
                .map(ParsedPara::text)
                .collect::<Vec<_>>()
                .join("\n")
        }
    }

    #[derive(Debug, Default, Clone)]
    struct ParsedRow {
        has_tbl_header: bool,
        has_cant_split: bool,
        cells: Vec<ParsedCell>,
    }

    #[derive(Debug, Default, Clone)]
    struct ParsedTable {
        style: Option<String>,
        grid_cols: Vec<u32>,
        rows: Vec<ParsedRow>,
    }

    impl ParsedTable {
        fn col_count(&self) -> usize {
            self.grid_cols.len()
        }

        fn grid_texts(&self) -> Vec<Vec<String>> {
            let cols = self.col_count();
            let mut grid: Vec<Vec<String>> = Vec::with_capacity(self.rows.len());
            for (r_idx, row) in self.rows.iter().enumerate() {
                let mut row_vec = vec![String::new(); cols];
                let mut col = 0usize;
                for cell in &row.cells {
                    let span = cell.grid_span.max(1);
                    let cell_text = match cell.v_merge.as_deref() {
                        Some("continue") if r_idx > 0 => {
                            grid[r_idx - 1].get(col).cloned().unwrap_or_default()
                        }
                        _ => cell.text(),
                    };
                    for dc in 0..span {
                        if col + dc < cols {
                            row_vec[col + dc] = cell_text.clone();
                        }
                    }
                    col += span;
                }
                grid.push(row_vec);
            }
            grid
        }
    }

    #[derive(Debug, Default)]
    struct ParsedDoc {
        paragraphs: Vec<ParsedPara>,
        tables: Vec<ParsedTable>,
        raw_document_xml: String,
        styles_xml: String,
        numbering_xml: String,
        entries: Vec<String>,
    }

    fn read_zip_entry(archive: &mut ZipArchive<Cursor<&[u8]>>, name: &str) -> String {
        let mut file = archive
            .by_name(name)
            .unwrap_or_else(|e| panic!("Missing ZIP entry '{name}': {e}"));
        let mut s = String::new();
        file.read_to_string(&mut s).unwrap();
        s
    }

    fn parse_docx_bytes(bytes: &[u8]) -> ParsedDoc {
        let cursor = Cursor::new(bytes);
        let mut archive = ZipArchive::new(cursor).expect("valid zip archive");
        let entries: Vec<String> = (0..archive.len())
            .map(|i| archive.by_index(i).unwrap().name().unwrap().into_owned())
            .collect();
        let raw_document_xml = read_zip_entry(&mut archive, "word/document.xml");
        let styles_xml = read_zip_entry(&mut archive, "word/styles.xml");
        let numbering_xml = read_zip_entry(&mut archive, "word/numbering.xml");

        let mut reader = Reader::from_str(&raw_document_xml);
        let mut doc = ParsedDoc {
            raw_document_xml: raw_document_xml.clone(),
            styles_xml,
            numbering_xml,
            entries,
            ..Default::default()
        };

        let mut in_body = false;
        let mut cur_table: Option<ParsedTable> = None;
        let mut cur_row: Option<ParsedRow> = None;
        let mut cur_cell: Option<ParsedCell> = None;
        let mut cur_para: Option<ParsedPara> = None;
        let mut cur_run: Option<ParsedRun> = None;
        let mut in_t = false;
        let mut in_p_pr = false;
        let mut in_r_pr = false;
        let mut in_tr_pr = false;
        let mut in_tc_pr = false;
        let mut in_tbl_pr = false;
        let mut in_num_pr = false;

        fn attr_val(e: &quick_xml::events::BytesStart<'_>, key: &str) -> Option<String> {
            for a in e.attributes().flatten() {
                if a.key.as_ref() == key {
                    return Some(a.value.as_ref().to_owned());
                }
            }
            None
        }

        loop {
            match reader.read_event() {
                Ok(XmlEvent::Start(ref e)) => match e.name().as_ref() {
                    "w:body" => in_body = true,
                    "w:tbl" if in_body => cur_table = Some(ParsedTable::default()),
                    "w:tblPr" if cur_table.is_some() => in_tbl_pr = true,
                    "w:tr" if cur_table.is_some() => cur_row = Some(ParsedRow::default()),
                    "w:trPr" if cur_row.is_some() => in_tr_pr = true,
                    "w:tc" if cur_row.is_some() => {
                        cur_cell = Some(ParsedCell {
                            grid_span: 1,
                            ..Default::default()
                        })
                    }
                    "w:tcPr" if cur_cell.is_some() => in_tc_pr = true,
                    "w:p" if in_body => cur_para = Some(ParsedPara::default()),
                    "w:pPr" if cur_para.is_some() => in_p_pr = true,
                    "w:numPr" if in_p_pr => in_num_pr = true,
                    "w:r" if cur_para.is_some() => cur_run = Some(ParsedRun::default()),
                    "w:rPr" if cur_run.is_some() => in_r_pr = true,
                    "w:t" if cur_run.is_some() => {
                        in_t = true;
                        if attr_val(e, "xml:space").as_deref() == Some("preserve")
                            && let Some(r) = cur_run.as_mut()
                        {
                            r.has_space_preserve = true;
                        }
                    }
                    _ => {}
                },
                Ok(XmlEvent::Empty(ref e)) => match e.name().as_ref() {
                    "w:tblStyle" if in_tbl_pr => {
                        if let Some(t) = cur_table.as_mut() {
                            t.style = attr_val(e, "w:val");
                        }
                    }
                    "w:gridCol" if cur_table.is_some() => {
                        if let (Some(t), Some(w)) = (cur_table.as_mut(), attr_val(e, "w:w"))
                            && let Ok(val) = w.parse::<u32>()
                        {
                            t.grid_cols.push(val);
                        }
                    }
                    "w:tblHeader" if in_tr_pr => {
                        if let Some(row) = cur_row.as_mut() {
                            row.has_tbl_header = true;
                        }
                    }
                    "w:cantSplit" if in_tr_pr => {
                        if let Some(row) = cur_row.as_mut() {
                            row.has_cant_split = true;
                        }
                    }
                    "w:gridSpan" if in_tc_pr => {
                        if let (Some(cell), Some(v)) = (cur_cell.as_mut(), attr_val(e, "w:val"))
                            && let Ok(span) = v.parse::<usize>()
                        {
                            cell.grid_span = span;
                        }
                    }
                    "w:vMerge" if in_tc_pr => {
                        if let Some(cell) = cur_cell.as_mut() {
                            cell.v_merge = Some(
                                attr_val(e, "w:val").unwrap_or_else(|| "continue".to_string()),
                            );
                        }
                    }
                    "w:p" if in_body => {
                        let p = ParsedPara::default();
                        if let Some(cell) = cur_cell.as_mut() {
                            cell.paragraphs.push(p);
                        } else {
                            doc.paragraphs.push(p);
                        }
                    }
                    "w:pStyle" if in_p_pr => {
                        if let Some(p) = cur_para.as_mut() {
                            p.style = attr_val(e, "w:val");
                        }
                    }
                    "w:ilvl" if in_num_pr => {
                        if let (Some(p), Some(v)) = (cur_para.as_mut(), attr_val(e, "w:val")) {
                            p.ilvl = v.parse().ok();
                        }
                    }
                    "w:numId" if in_num_pr => {
                        if let (Some(p), Some(v)) = (cur_para.as_mut(), attr_val(e, "w:val")) {
                            p.num_id = v.parse().ok();
                        }
                    }
                    "w:ind" if in_p_pr => {
                        if let (Some(p), Some(v)) = (cur_para.as_mut(), attr_val(e, "w:left")) {
                            p.left_indent = v.parse().ok();
                        }
                    }
                    "w:jc" if in_p_pr => {
                        if let Some(p) = cur_para.as_mut() {
                            p.jc = attr_val(e, "w:val");
                        }
                    }
                    "w:b" if in_r_pr => {
                        if let Some(r) = cur_run.as_mut() {
                            r.bold = true;
                        }
                    }
                    "w:i" if in_r_pr => {
                        if let Some(r) = cur_run.as_mut() {
                            r.italic = true;
                        }
                    }
                    "w:strike" if in_r_pr => {
                        if let Some(r) = cur_run.as_mut() {
                            r.strike = true;
                        }
                    }
                    "w:rFonts" if in_r_pr => {
                        if let Some(r) = cur_run.as_mut() {
                            r.font_name = attr_val(e, "w:ascii");
                        }
                    }
                    "w:sz" if in_r_pr => {
                        if let (Some(r), Some(v)) = (cur_run.as_mut(), attr_val(e, "w:val")) {
                            r.font_size = v.parse().ok();
                        }
                    }
                    "w:color" if in_r_pr => {
                        if let Some(r) = cur_run.as_mut() {
                            r.color = attr_val(e, "w:val");
                        }
                    }
                    "w:br" if cur_run.is_some() => {
                        if let Some(r) = cur_run.as_mut() {
                            if attr_val(e, "w:type").as_deref() == Some("page") {
                                r.has_page_break = true;
                            } else {
                                r.has_line_break = true;
                            }
                        }
                    }
                    _ => {}
                },
                Ok(XmlEvent::Text(e)) if in_t => {
                    if let Some(r) = cur_run.as_mut() {
                        r.text.push_str(&e);
                    }
                }
                Ok(XmlEvent::GeneralRef(e)) if in_t => {
                    if let Some(r) = cur_run.as_mut() {
                        let s: &str = e.as_ref();
                        let decoded = match s {
                            "amp" => "&",
                            "lt" => "<",
                            "gt" => ">",
                            "quot" => "\"",
                            "apos" => "'",
                            _ => s,
                        };
                        r.text.push_str(decoded);
                    }
                }
                Ok(XmlEvent::End(ref e)) => match e.name().as_ref() {
                    "w:body" => in_body = false,
                    "w:t" => in_t = false,
                    "w:rPr" => in_r_pr = false,
                    "w:r" => {
                        if let (Some(p), Some(r)) = (cur_para.as_mut(), cur_run.take()) {
                            p.runs.push(r);
                        }
                    }
                    "w:numPr" => in_num_pr = false,
                    "w:pPr" => in_p_pr = false,
                    "w:p" => {
                        if let Some(p) = cur_para.take() {
                            if let Some(cell) = cur_cell.as_mut() {
                                cell.paragraphs.push(p);
                            } else {
                                doc.paragraphs.push(p);
                            }
                        }
                    }
                    "w:tcPr" => in_tc_pr = false,
                    "w:tc" => {
                        if let (Some(row), Some(cell)) = (cur_row.as_mut(), cur_cell.take()) {
                            row.cells.push(cell);
                        }
                    }
                    "w:trPr" => in_tr_pr = false,
                    "w:tr" => {
                        if let (Some(t), Some(row)) = (cur_table.as_mut(), cur_row.take()) {
                            t.rows.push(row);
                        }
                    }
                    "w:tblPr" => in_tbl_pr = false,
                    "w:tbl" => {
                        if let Some(t) = cur_table.take() {
                            doc.tables.push(t);
                        }
                    }
                    _ => {}
                },
                Ok(XmlEvent::Eof) => break,
                Err(err) => panic!("Malformed word/document.xml: {err}"),
                _ => {}
            }
        }
        doc
    }

    fn page(page_num: u32, markdown: &str) -> ExportPage {
        ExportPage {
            page_num,
            markdown: markdown.to_string(),
            status: JobStatus::Success,
        }
    }

    fn style_display_name_map(styles_xml: &str) -> HashMap<String, String> {
        let mut map = HashMap::new();
        let mut reader = Reader::from_str(styles_xml);
        let mut cur_id: Option<String> = None;
        loop {
            match reader.read_event() {
                Ok(XmlEvent::Start(ref e)) if e.name().as_ref() == "w:style" => {
                    cur_id = e
                        .attributes()
                        .flatten()
                        .find(|a| a.key.as_ref() == "w:styleId")
                        .map(|a| a.value.as_ref().to_owned());
                }
                Ok(XmlEvent::Empty(ref e)) if e.name().as_ref() == "w:name" => {
                    if let Some(ref id) = cur_id
                        && let Some(val) =
                            e.attributes().flatten().find(|a| a.key.as_ref() == "w:val")
                    {
                        map.insert(id.clone(), val.value.as_ref().to_owned());
                    }
                }
                Ok(XmlEvent::End(ref e)) if e.name().as_ref() == "w:style" => cur_id = None,
                Ok(XmlEvent::Eof) => break,
                Err(e) => panic!("Malformed styles.xml: {e}"),
                _ => {}
            }
        }
        map
    }

    // 1. test_page_breaks_between_pages_only
    #[test]
    fn test_page_breaks_between_pages_only() {
        let pages = vec![
            page(1, "# Page One\nFirst page content."),
            page(2, "# Page Two\nSecond page content."),
            page(3, "# Page Three\nThird page content."),
        ];
        let bytes = generate_docx_bytes(&pages, None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        let page_break_count: usize = doc
            .paragraphs
            .iter()
            .flat_map(|p| &p.runs)
            .filter(|r| r.has_page_break)
            .count();
        assert_eq!(page_break_count, 2);
        let last_p = doc.paragraphs.last().unwrap();
        assert!(last_p.runs.iter().all(|r| !r.has_page_break));
    }

    // 2. test_internal_horizontal_rule_is_not_page_break
    #[test]
    fn test_internal_horizontal_rule_is_not_page_break() {
        let pages = vec![page(1, "Top Section\n\n---\n\nBottom Section")];
        let bytes = generate_docx_bytes(&pages, None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        let page_breaks: usize = doc
            .paragraphs
            .iter()
            .flat_map(|p| &p.runs)
            .filter(|r| r.has_page_break)
            .count();
        assert_eq!(page_breaks, 0);
        assert!(doc.paragraphs.iter().any(|p| p.text().contains('\u{2015}')));
    }

    // 3. test_table_ooxml_header_repeat_and_cant_split
    #[test]
    fn test_table_ooxml_header_repeat_and_cant_split() {
        let table_md = "| School Region | Total Enrolled | Pass Rate |\n\
                        |:---|:---:|---:|\n\
                        | Region 1 | 1,250 | 94.5% |\n\
                        | Region 2 | 890 | 88.2% |\n";
        let bytes = generate_docx_bytes(&[page(1, table_md)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert_eq!(doc.tables.len(), 1);
        let table = &doc.tables[0];
        assert_eq!(table.style.as_deref(), Some("TableGrid"));
        assert!(table.rows[0].has_tbl_header);
        assert!(table.rows[0].has_cant_split);
        assert!(table.rows[1].has_cant_split);
        assert!(!table.rows[1].has_tbl_header);
    }

    // 4. test_messy_table_edge_cases
    #[test]
    fn test_messy_table_edge_cases() {
        let messy_md = "| Metric \\| Name | Value | Percentage |\n\
                        |:---|---:|---:|\n\
                        | Total Revenue | 1,234,567.89 | +12.5% |\n\
                        | Ragged Row | -450.00 |\n\
                        | | empty cell test | |\n";
        let bytes = generate_docx_bytes(&[page(1, messy_md)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert_eq!(doc.tables.len(), 1);
        let table = &doc.tables[0];
        assert_eq!(table.col_count(), 3);
        let grid = table.grid_texts();
        assert_eq!(grid.len(), 4);
        assert_eq!(grid[0][0], "Metric | Name");
        assert_eq!(grid[1][1], "1,234,567.89");
        assert_eq!(grid[1][2], "+12.5%");
        assert_eq!(grid[2][1], "-450.00");
        assert_eq!(grid[2][2], "");
        assert_eq!(grid[3][0], "");
        assert_eq!(grid[3][1], "empty cell test");
        assert_eq!(grid[3][2], "");
    }

    // 5. test_headings_mapping
    #[test]
    fn test_headings_mapping() {
        let md = "# Main Title\n\n## Sub Section\n\n### Detail Level";
        let bytes = generate_docx_bytes(&[page(1, md)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        let names = style_display_name_map(&doc.styles_xml);
        assert_eq!(doc.paragraphs[0].text(), "Main Title");
        assert_eq!(doc.paragraphs[0].style.as_deref(), Some("Heading1"));
        assert_eq!(names.get("Heading1").map(String::as_str), Some("heading 1"));
        assert_eq!(doc.paragraphs[1].text(), "Sub Section");
        assert_eq!(doc.paragraphs[1].style.as_deref(), Some("Heading2"));
        assert_eq!(names.get("Heading2").map(String::as_str), Some("heading 2"));
        assert_eq!(doc.paragraphs[2].text(), "Detail Level");
        assert_eq!(doc.paragraphs[2].style.as_deref(), Some("Heading3"));
        assert_eq!(names.get("Heading3").map(String::as_str), Some("heading 3"));
    }

    // 6. test_bold_italic_and_lists
    #[test]
    fn test_bold_italic_and_lists() {
        let md = "Text with **bold words** and *italic words*.\n\n\
                  - Bullet item 1\n\
                  - Bullet item 2\n\n\
                  1. First numbered\n\
                  2. Second numbered\n";
        let bytes = generate_docx_bytes(&[page(1, md)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        let p0 = &doc.paragraphs[0];
        assert!(
            p0.runs
                .iter()
                .any(|r| r.bold && r.text.contains("bold words"))
        );
        assert!(
            p0.runs
                .iter()
                .any(|r| r.italic && r.text.contains("italic words"))
        );
        assert_eq!(doc.paragraphs[1].style.as_deref(), Some("ListBullet"));
        assert_eq!(doc.paragraphs[1].num_id, Some(1));
        assert!(doc.paragraphs[1].text().contains("Bullet item 1"));
        assert_eq!(doc.paragraphs[2].style.as_deref(), Some("ListBullet"));
        assert!(doc.paragraphs[2].text().contains("Bullet item 2"));
        assert_eq!(doc.paragraphs[3].style.as_deref(), Some("ListNumber"));
        assert_eq!(doc.paragraphs[3].num_id, Some(2));
        assert!(doc.paragraphs[3].text().contains("First numbered"));
        assert_eq!(doc.paragraphs[4].style.as_deref(), Some("ListNumber"));
        assert!(doc.paragraphs[4].text().contains("Second numbered"));
    }

    // 7. test_inline_code_vs_fenced_code_block_distinction
    #[test]
    fn test_inline_code_vs_fenced_code_block_distinction() {
        let md = "Run the `cli.main` command with `--format` flag.\n\n\
                  ```python\n\
                  def compute_total(a, b):\n\
                      return a + b\n\
                  ```\n\n\
                  > Supervised by Region Admin.\n";
        let bytes = generate_docx_bytes(&[page(1, md)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);

        let p_inline = &doc.paragraphs[0];
        assert!(p_inline.left_indent.is_none() || p_inline.left_indent == Some(0));
        let consolas: Vec<&ParsedRun> = p_inline
            .runs
            .iter()
            .filter(|r| r.font_name.as_deref() == Some("Consolas"))
            .collect();
        assert!(consolas.len() >= 2);
        assert!(consolas.iter().any(|r| r.text.contains("cli.main")));
        assert!(consolas.iter().any(|r| r.text.contains("--format")));
        assert!(p_inline.text().contains("Run the "));
        assert!(p_inline.text().contains(" command with "));

        let p_fenced = &doc.paragraphs[1];
        assert_eq!(p_fenced.left_indent, Some(720));
        assert!(p_fenced.text().contains("def compute_total(a, b):"));
        assert_eq!(p_fenced.runs[0].font_name.as_deref(), Some("Consolas"));

        let p_quote = &doc.paragraphs[2];
        assert_eq!(p_quote.left_indent, Some(720));
        assert!(p_quote.text().contains("Supervised by Region Admin."));
        assert_eq!(p_quote.runs[0].font_name.as_deref(), Some("Consolas"));
    }

    // 8. test_latex_formula_raw_text_preservation
    #[test]
    fn test_latex_formula_raw_text_preservation() {
        let latex_md = "Inline formula: $E = mc^2$ and $x_{1,2} = \\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a}$.\n\n\
                        Block equation: $$\\sum_{i=1}^n x_i = X$$\n";
        let bytes = generate_docx_bytes(&[page(1, latex_md)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert!(doc.paragraphs[0].text().contains("Inline formula: "));
        assert!(doc.paragraphs[1].text().contains("Block equation: "));
        assert!(
            doc.raw_document_xml.matches("<m:oMath>").count() >= 3,
            "expected 3 inline <m:oMath> elements in {}",
            doc.raw_document_xml
        );
        assert!(
            !doc.raw_document_xml.contains("<m:oMathPara>"),
            "mixed text + display math must stay inline <m:oMath>, not <m:oMathPara>"
        );
        assert!(doc.raw_document_xml.contains("<m:f>"));
        assert!(doc.raw_document_xml.contains("<m:rad>"));
        assert!(doc.raw_document_xml.contains("<m:nary>"));
    }

    // 9. test_export_to_docx_bytes
    #[test]
    fn test_export_to_docx_bytes() {
        let bytes =
            generate_docx_bytes(&[page(1, "# Test Header\nSample content.")], None, None).unwrap();
        assert!(!bytes.is_empty());
        let doc = parse_docx_bytes(&bytes);
        assert_eq!(doc.paragraphs[0].text(), "Test Header");
    }

    // 10. test_empty_or_failed_result_handled_cleanly
    #[test]
    fn test_empty_or_failed_result_handled_cleanly() {
        let bytes_empty = generate_docx_bytes(&[], None, None).unwrap();
        let doc_empty = parse_docx_bytes(&bytes_empty);
        assert!(doc_empty.tables.is_empty());

        let bytes_err = generate_docx_bytes(&[], None, Some("Corrupt PDF header")).unwrap();
        let doc_err = parse_docx_bytes(&bytes_err);
        assert!(
            doc_err.paragraphs[0]
                .text()
                .contains("Error: Corrupt PDF header")
        );
    }

    // 11. test_table_cell_alignment_left_center_right
    #[test]
    fn test_table_cell_alignment_left_center_right() {
        let table_md = "| Left Header | Center Header | Right Header |\n\
                        |:---|:---:|---:|\n\
                        | L Data | C Data | R Data |\n";
        let bytes = generate_docx_bytes(&[page(1, table_md)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        let t = &doc.tables[0];
        assert_eq!(t.rows[0].cells[0].paragraphs[0].jc.as_deref(), Some("left"));
        assert_eq!(
            t.rows[0].cells[1].paragraphs[0].jc.as_deref(),
            Some("center")
        );
        assert_eq!(
            t.rows[0].cells[2].paragraphs[0].jc.as_deref(),
            Some("right")
        );
        assert_eq!(t.rows[1].cells[0].paragraphs[0].jc.as_deref(), Some("left"));
        assert_eq!(
            t.rows[1].cells[1].paragraphs[0].jc.as_deref(),
            Some("center")
        );
        assert_eq!(
            t.rows[1].cells[2].paragraphs[0].jc.as_deref(),
            Some("right")
        );
    }

    // 12. test_table_cell_rich_inline_formatting
    #[test]
    fn test_table_cell_rich_inline_formatting() {
        let table_md = "| Feature Header |\n\
                        |:---|\n\
                        | **Bold** and *Italic* and ~~Strike~~ and `code_snippet` |\n";
        let bytes = generate_docx_bytes(&[page(1, table_md)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        let p_styled = &doc.tables[0].rows[1].cells[0].paragraphs[0];
        assert!(
            p_styled
                .runs
                .iter()
                .any(|r| r.bold && r.text.contains("Bold"))
        );
        assert!(
            p_styled
                .runs
                .iter()
                .any(|r| r.italic && r.text.contains("Italic"))
        );
        assert!(
            p_styled
                .runs
                .iter()
                .any(|r| r.strike && r.text.contains("Strike"))
        );
        assert!(
            p_styled
                .runs
                .iter()
                .any(|r| r.font_name.as_deref() == Some("Consolas")
                    && r.text.contains("code_snippet"))
        );
    }

    // 13. test_paragraph_softbreak_and_hardbreak
    #[test]
    fn test_paragraph_softbreak_and_hardbreak() {
        let md = "First Soft Line\nSecond Soft Line\n\nFirst Hard Line  \nSecond Hard Line";
        let bytes = generate_docx_bytes(&[page(1, md)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert!(
            doc.paragraphs[0]
                .text()
                .contains("First Soft Line Second Soft Line")
        );
        assert!(
            doc.paragraphs[1]
                .text()
                .contains("First Hard Line\nSecond Hard Line")
        );
    }

    // 14. test_table_empty_and_zero_cols_handling (Rust empty-table HTML equivalents)
    #[test]
    fn test_table_empty_and_zero_cols_handling() {
        let bytes_empty = generate_docx_bytes(&[page(1, "<table></table>")], None, None).unwrap();
        let doc_empty = parse_docx_bytes(&bytes_empty);
        assert!(doc_empty.tables.is_empty());

        let bytes_zero = generate_docx_bytes(
            &[page(1, "<table><tbody><tr></tr></tbody></table>")],
            None,
            None,
        )
        .unwrap();
        let doc_zero = parse_docx_bytes(&bytes_zero);
        assert!(doc_zero.tables.is_empty());
    }

    // 15. test_render_markdown_page_empty_and_fallback_node (Rust whitespace & non-table HTML fallback)
    #[test]
    fn test_render_markdown_page_empty_and_fallback_node() {
        let bytes_ws = generate_docx_bytes(&[page(1, "   \n\t  \n")], None, None).unwrap();
        let doc_ws = parse_docx_bytes(&bytes_ws);
        assert_eq!(doc_ws.paragraphs.len(), 1);
        assert!(doc_ws.paragraphs[0].text().is_empty());

        let bytes_div = generate_docx_bytes(
            &[page(1, "<div>Fallback raw content string</div>")],
            None,
            None,
        )
        .unwrap();
        let doc_div = parse_docx_bytes(&bytes_div);
        assert!(
            doc_div
                .paragraphs
                .iter()
                .any(|p| p.text().contains("Fallback raw content string"))
        );
    }

    // 16. test_multipage_with_failed_or_empty_pages_page_break_fidelity
    #[test]
    fn test_multipage_with_failed_or_empty_pages_page_break_fidelity() {
        let pages = vec![
            ExportPage {
                page_num: 1,
                markdown: "# Page 1 Valid\nContent.".to_string(),
                status: JobStatus::Success,
            },
            ExportPage {
                page_num: 2,
                markdown: String::new(),
                status: JobStatus::Failed,
            },
            ExportPage {
                page_num: 3,
                markdown: "   \n  ".to_string(),
                status: JobStatus::Success,
            },
            ExportPage {
                page_num: 4,
                markdown: "# Page 4 Valid\nFinal content.".to_string(),
                status: JobStatus::Success,
            },
        ];
        let bytes = generate_docx_bytes(&pages, None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        let page_breaks: usize = doc
            .paragraphs
            .iter()
            .flat_map(|p| &p.runs)
            .filter(|r| r.has_page_break)
            .count();
        assert_eq!(page_breaks, 1);
        assert!(doc.paragraphs[0].text().contains("Page 1 Valid"));
        assert!(
            doc.paragraphs
                .last()
                .unwrap()
                .runs
                .iter()
                .all(|r| !r.has_page_break)
        );
    }

    // 17. test_no_text_silently_dropped
    #[test]
    fn test_no_text_silently_dropped() {
        let md = "- level1\n\
                    - level2\n\
                      - level3\n\
                  - another1\n\n\
                  1. first ordered\n\
                     1. nested ordered\n\
                  2. second ordered\n\n\
                  ![my alt text](img.png)\n";

        let ast_texts: Vec<String> = MdParser::new_ext(
            md,
            MdOptions::ENABLE_TABLES | MdOptions::ENABLE_STRIKETHROUGH,
        )
        .filter_map(|ev| match ev {
            MdEvent::Text(t) => Some(t.into_string()),
            _ => None,
        })
        .collect();

        let bytes = generate_docx_bytes(&[page(1, md)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        let docx_text = doc
            .paragraphs
            .iter()
            .map(ParsedPara::text)
            .collect::<Vec<_>>()
            .join(" ");
        for t in ast_texts {
            assert!(
                docx_text.contains(&t),
                "Missing AST text {t:?} in DOCX text {docx_text:?}"
            );
        }
    }

    // 18. test_image_node_renders_as_placeholder
    #[test]
    fn test_image_node_renders_as_placeholder() {
        let md = "Before image. ![diagram of process](flow.png) After image.";
        let bytes = generate_docx_bytes(&[page(1, md)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        let para_text = doc.paragraphs[0].text();
        assert!(para_text.contains("[image: diagram of process]"));
        let stripped = para_text.replace("[image: diagram of process]", "");
        assert!(!stripped.contains("diagram of process"));
    }

    // 19. test_html_table_synthetic_fixtures
    #[test]
    fn test_html_table_synthetic_fixtures() {
        let receipt_html = "<table>\n<thead>\n\
            <tr><th>Item</th><th style=\"text-align: right\">Price</th></tr>\n\
            </thead>\n<tbody>\n\
            <tr><td>Espresso</td><td style=\"text-align: right\">$3.50</td></tr>\n\
            <tr><td>Croissant</td><td style=\"text-align: right\">$4.00</td></tr>\n\
            </tbody>\n</table>";
        let bytes_r = generate_docx_bytes(&[page(1, receipt_html)], None, None).unwrap();
        let doc_r = parse_docx_bytes(&bytes_r);
        assert_eq!(doc_r.tables.len(), 1);
        let g_r = doc_r.tables[0].grid_texts();
        assert_eq!(g_r.len(), 3);
        assert_eq!(g_r[0], vec!["Item", "Price"]);
        assert_eq!(g_r[1], vec!["Espresso", "$3.50"]);
        assert_eq!(g_r[2], vec!["Croissant", "$4.00"]);

        let wide_html = "<table class=\"table table-bordered\">\n<thead>\n\
            <tr><th>ID</th><th>First Name</th><th>Last Name</th><th>Role</th><th>Status</th></tr>\n\
            </thead>\n<tbody>\n\
            <tr><td>001</td><td>Alice</td><td>Smith</td><td>Admin</td><td>Active</td></tr>\n\
            <tr><td>002</td><td>Bob</td><td>Jones</td><td>User</td><td>Inactive</td></tr>\n\
            </tbody>\n</table>";
        let bytes_w = generate_docx_bytes(&[page(1, wide_html)], None, None).unwrap();
        let doc_w = parse_docx_bytes(&bytes_w);
        assert_eq!(doc_w.tables.len(), 1);
        let g_w = doc_w.tables[0].grid_texts();
        assert_eq!(g_w.len(), 3);
        assert_eq!(
            g_w[0],
            vec!["ID", "First Name", "Last Name", "Role", "Status"]
        );
        assert_eq!(g_w[1], vec!["001", "Alice", "Smith", "Admin", "Active"]);
        assert_eq!(g_w[2], vec!["002", "Bob", "Jones", "User", "Inactive"]);
    }

    // 20. test_html_table_with_blank_lines
    #[test]
    fn test_html_table_with_blank_lines() {
        let md = "<table>\n\n<thead>\n<tr><th>Region</th><th>Target</th></tr>\n</thead>\n\n\
                  <tbody>\n\n<tr><td>North</td><td>100</td></tr>\n\n\
                  <tr><td>South</td><td>200</td></tr>\n\n</tbody>\n</table>";
        let bytes = generate_docx_bytes(&[page(1, md)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert_eq!(doc.tables.len(), 1);
        let g = doc.tables[0].grid_texts();
        assert_eq!(g.len(), 3);
        assert_eq!(doc.tables[0].col_count(), 2);
        assert_eq!(g[0][0], "Region");
        assert_eq!(g[1][0], "North");
        assert_eq!(g[2][0], "South");
    }

    // 21. test_html_table_truncated_unclosed
    #[test]
    fn test_html_table_truncated_unclosed() {
        let md = "<table>\n<tr><th>Header 1</th><th>Header 2</th></tr>\n\
                  <tr><td>Row 1 Cell 1</td><td>Row 1 Cell 2</td></tr>\n\
                  <tr><td>Truncated Cell";
        let bytes = generate_docx_bytes(&[page(1, md)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert_eq!(doc.tables.len(), 1);
        let g = doc.tables[0].grid_texts();
        assert_eq!(g.len(), 3);
        assert_eq!(g[0][0], "Header 1");
        assert_eq!(g[1][0], "Row 1 Cell 1");
        assert_eq!(g[2][0], "Truncated Cell");
    }

    // 22. test_html_table_entities_and_merged_cells
    #[test]
    fn test_html_table_entities_and_merged_cells() {
        let md = "<table>\n\
                  <tr><th colspan=\"2\">Q1 &amp; Q2 Summary</th><th>Notes &gt; Remarks</th></tr>\n\
                  <tr><td rowspan=\"2\">Group A</td><td>Metric 1</td><td>Pass</td></tr>\n\
                  <tr><td>Metric 2</td><td>Pass</td></tr>\n\
                  </table>";
        let bytes = generate_docx_bytes(&[page(1, md)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert_eq!(doc.tables.len(), 1);
        assert_eq!(doc.tables[0].rows.len(), 3);
        assert_eq!(doc.tables[0].col_count(), 3);
        let g = doc.tables[0].grid_texts();
        assert_eq!(g[0][0], "Q1 & Q2 Summary");
        assert_eq!(g[0][1], "Q1 & Q2 Summary");
        assert_eq!(g[0][2], "Notes > Remarks");
        assert_eq!(g[1][0], "Group A");
        assert_eq!(g[2][0], "Group A");
        assert_eq!(g[1][1], "Metric 1");
        assert_eq!(g[2][1], "Metric 2");
    }

    // 23. test_html_block_non_table_text_preservation
    #[test]
    fn test_html_block_non_table_text_preservation() {
        let md = "<table>\n<tr><td>Row 1</td></tr>\n</table>\nFootnote: text after table";
        let bytes = generate_docx_bytes(&[page(1, md)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert_eq!(doc.tables.len(), 1);
        assert!(
            doc.paragraphs
                .iter()
                .any(|p| p.text().contains("Footnote: text after table"))
        );
    }

    // 24. test_html_table_hostile_spans
    #[test]
    fn test_html_table_hostile_spans() {
        let hostile = "<table\n\
                       <tr><th colspan=\"100000\" rowspan=\"-5\">Header</th><th colspan=\"invalid\">Col2</th></tr>\n\
                       <tr><td rowspan=\"99999\">Cell1</td><td>Cell2</td></tr>\n\
                       </table>";
        let bytes = generate_docx_bytes(&[page(1, hostile)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert_eq!(doc.tables.len(), 1);
        assert!(doc.tables[0].col_count() <= 63);
        assert_eq!(doc.tables[0].grid_texts()[0][0], "Header");
    }

    // 25. test_html_table_truncated_with_blank_lines_and_trailing_markdown
    #[test]
    fn test_html_table_truncated_with_blank_lines_and_trailing_markdown() {
        let md = "<table>\n<tr><th>Col 1</th><th>Col 2</th></tr>\n\n\
                  <tr><td>Row 1</td><td>Data 1</td></tr>\n\n\
                  This is normal trailing prose that should remain a paragraph.";
        let bytes = generate_docx_bytes(&[page(1, md)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert_eq!(doc.tables.len(), 1);
        assert_eq!(doc.tables[0].rows.len(), 2);
        assert!(
            doc.paragraphs.iter().any(
                |p| p.text() == "This is normal trailing prose that should remain a paragraph."
            )
        );
    }

    // 26. test_html_table_real_captured_fixtures
    #[test]
    fn test_html_table_real_captured_fixtures() {
        let receipt_html = "<table><thead><tr><th>Item Description</th><th>Qty</th><th>Rate</th><th>Subtotal</th></tr></thead>\
            <tbody>\
            <tr><td>Thermal Transfer Ribbon 110mm x 300m (Pack of 2)</td><td>2</td><td>$12.00</td><td>$24.00</td></tr>\
            <tr><td>Precision Optical Sensor Calibration Pack</td><td>5</td><td>$25.00</td><td>$125.00</td></tr>\
            <tr><td>USB-C 3.2 Gen2 High-Speed Host Interface Cable 2m</td><td>1</td><td>$18.50</td><td>$18.50</td></tr>\
            </tbody><tfoot>\
            <tr><td>Subtotal:</td><td></td><td>$167.50</td><td></td></tr>\
            <tr><td>Goods &amp; Services Tax (GST 9%)</td><td></td><td>$15.08</td><td></td></tr>\
            <tr><td>Total Amount Paid:</td><td></td><td>$182.58</td><td></td></tr>\
            </tfoot></table>";
        let bytes_r = generate_docx_bytes(&[page(1, receipt_html)], None, None).unwrap();
        let doc_r = parse_docx_bytes(&bytes_r);
        assert_eq!(doc_r.tables.len(), 1);
        let g_r = doc_r.tables[0].grid_texts();
        assert_eq!(g_r.len(), 7);
        assert_eq!(doc_r.tables[0].col_count(), 4);
        assert_eq!(g_r[5][0], "Goods & Services Tax (GST 9%)");
        assert_eq!(g_r[6][2], "$182.58");

        let wide_html = "<table class=\"table table-bordered\"><thead>\
            <tr><th>Region / Unit</th><th>Gross Billings</th><th>Direct Costs</th><th>Gross Margin</th><th>Overhead</th><th>Net Operating Profit</th><th>Margin %</th></tr>\
            </thead><tbody>\
            <tr><td>North America East</td><td>$4,850,000</td><td>$2,100,000</td><td>$2,750,000</td><td>$890,000</td><td>$1,860,000</td><td>38.4%</td></tr>\
            <tr><td>North America West</td><td>$5,240,000</td><td>$2,350,000</td><td>$2,890,000</td><td>$940,000</td><td>$1,950,000</td><td>37.2%</td></tr>\
            <tr><td>Western Europe (EMEA)</td><td>$3,920,000</td><td>$1,880,000</td><td>$2,040,000</td><td>$710,000</td><td>$1,330,000</td><td>33.9%</td></tr>\
            <tr><td>Asia-Pacific (APAC)</td><td>$4,150,000</td><td>$1,620,000</td><td>$2,530,000</td><td>$680,000</td><td>$1,850,000</td><td>44.6%</td></tr>\
            <tr><td>Latin America (LATAM)</td><td>$1,450,000</td><td>$820,000</td><td>$630,000</td><td>$340,000</td><td>$290,000</td><td>20.0%</td></tr>\
            <tr><td>Consolidated Total</td><td>$19,610,000</td><td>$8,770,000</td><td>$10,840,000</td><td>$3,560,000</td><td>$7,280,000</td><td>37.1%</td></tr>\
            </tbody></table>";
        let bytes_w = generate_docx_bytes(&[page(1, wide_html)], None, None).unwrap();
        let doc_w = parse_docx_bytes(&bytes_w);
        assert_eq!(doc_w.tables.len(), 1);
        let g_w = doc_w.tables[0].grid_texts();
        assert_eq!(g_w.len(), 7);
        assert_eq!(doc_w.tables[0].col_count(), 7);
        assert_eq!(g_w[0][0], "Region / Unit");
        assert_eq!(g_w[6][1], "$19,610,000");
    }

    // 27. test_html_table_cell_paragraphs
    #[test]
    fn test_html_table_cell_paragraphs() {
        let md =
            "<table>\n<tr><td><p>First paragraph</p><p>Second paragraph</p></td></tr>\n</table>";
        let bytes = generate_docx_bytes(&[page(1, md)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert_eq!(doc.tables.len(), 1);
        assert_eq!(
            doc.tables[0].grid_texts()[0][0],
            "First paragraph\nSecond paragraph"
        );
    }

    // 28. test_html_table_docx_roundtrip_disk_reopen_and_ooxml_structure
    #[test]
    fn test_html_table_docx_roundtrip_disk_reopen_and_ooxml_structure() {
        let html = "<table>\n\
                    <tr><td colspan=\"100\" rowspan=\"5\">Clamped Spans Cell</td><td>Col 2</td></tr>\n\
                    <tr><td>Row 2</td></tr>\n\
                    <tr><td>Row 3</td></tr>\n\
                    <tr><td>Row 4</td></tr>\n\
                    <tr><td>Row 5</td></tr>\n\
                    </table>";
        let bytes = generate_docx_bytes(&[page(1, html)], None, None).unwrap();
        let dir = tempdir().unwrap();
        let path = dir.path().join("clamped.docx");
        std::fs::write(&path, &bytes).unwrap();
        let reopened_bytes = std::fs::read(&path).unwrap();
        let doc = parse_docx_bytes(&reopened_bytes);
        assert_eq!(doc.tables.len(), 1);
        assert!(doc.tables[0].col_count() <= 63);
        assert_eq!(doc.tables[0].grid_texts()[0][0], "Clamped Spans Cell");
        assert!(doc.raw_document_xml.contains("<w:tbl>"));
        assert!(doc.raw_document_xml.contains("<w:tblGrid>"));
        assert!(doc.tables[0].col_count() > 0 && doc.tables[0].col_count() <= 63);
        assert!(doc.raw_document_xml.contains("<w:gridSpan"));
        assert!(doc.raw_document_xml.contains("<w:vMerge"));
    }

    // 29. test_html_table_row_count_clamping
    #[test]
    fn test_html_table_row_count_clamping() {
        let rows_html: String = (0..25)
            .map(|i| format!("<tr><td>Row {i}</td></tr>\n"))
            .collect();
        let html = format!("<table>\n{rows_html}</table>");
        let bytes =
            generate_docx_bytes_with_limits(&[page(1, &html)], None, None, 5, true).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert_eq!(doc.tables.len(), 1);
        assert_eq!(doc.tables[0].rows.len(), 5);
        assert!(doc.paragraphs.iter().any(|p| {
            p.text()
                .contains("[Table truncated: 20 rows omitted to fit document limits]")
        }));

        let large_rows: String = (0..1005)
            .map(|i| format!("<tr><td>Row {i}</td></tr>\n"))
            .collect();
        let mut ext = HtmlTableExtractor::new(MAX_HTML_TABLE_ROWS);
        ext.feed(&format!("<table>\n{large_rows}</table>"));
        match &ext.sequence[0] {
            HtmlSeqItem::Table {
                rows,
                truncated_rows,
            } => {
                assert_eq!(rows.len(), 1000);
                assert_eq!(*truncated_rows, 5);
            }
            _ => panic!("expected table item"),
        }
    }

    // 30. test_html_table_nested_table_in_cell_safety
    #[test]
    fn test_html_table_nested_table_in_cell_safety() {
        let html = "<table><tr><td>Outer Cell <table><tr><td>Inner Cell</td></tr></table> More Outer</td></tr></table>";
        let bytes = generate_docx_bytes(&[page(1, html)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert_eq!(doc.tables.len(), 1);
        assert_eq!(doc.tables[0].rows.len(), 1);
        assert_eq!(doc.tables[0].col_count(), 1);
        assert_eq!(
            doc.tables[0].grid_texts()[0][0],
            "Outer Cell Inner Cell More Outer"
        );
    }

    // 31. test_html_table_column_clamping_visible_notice
    #[test]
    fn test_html_table_column_clamping_visible_notice() {
        let cells: String = (0..65).map(|i| format!("<td>C{i}</td>")).collect();
        let html = format!("<table><tr>{cells}</tr></table>");
        let bytes = generate_docx_bytes(&[page(1, &html)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert_eq!(doc.tables.len(), 1);
        assert_eq!(doc.tables[0].col_count(), 63);
        assert!(doc.paragraphs.iter().any(|p| {
            p.text()
                .contains("[Table truncated: 2 columns omitted to fit document limits]")
        }));
    }

    // 32. test_gfm_table_column_clamping_visible_notice
    #[test]
    fn test_gfm_table_column_clamping_visible_notice() {
        let header = format!(
            "| {} |",
            (0..65)
                .map(|i| format!("Col{i}"))
                .collect::<Vec<_>>()
                .join(" | ")
        );
        let delimiter = format!(
            "| {} |",
            (0..65).map(|_| "---").collect::<Vec<_>>().join(" | ")
        );
        let row = format!(
            "| {} |",
            (0..65)
                .map(|i| format!("Val{i}"))
                .collect::<Vec<_>>()
                .join(" | ")
        );
        let table_md = format!("{header}\n{delimiter}\n{row}\n");
        let bytes = generate_docx_bytes(&[page(1, &table_md)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert_eq!(doc.tables.len(), 1);
        assert_eq!(doc.tables[0].col_count(), 63);
        assert!(doc.paragraphs.iter().any(|p| {
            p.text()
                .contains("[Table truncated: 2 columns omitted to fit document limits]")
        }));
    }

    // 33. test_html_table_colspan_crossing_column_limit
    #[test]
    fn test_html_table_colspan_crossing_column_limit() {
        let first_60: String = (0..60).map(|i| format!("<td>C{i}</td>")).collect();
        let html = format!("<table><tr>{first_60}<td colspan=\"6\">Wide</td></tr></table>");
        let bytes = generate_docx_bytes(&[page(1, &html)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert_eq!(doc.tables.len(), 1);
        assert_eq!(doc.tables[0].col_count(), 63);
        assert!(doc.paragraphs.iter().any(|p| {
            p.text()
                .contains("[Table truncated: 3 columns omitted to fit document limits]")
        }));
    }

    // 34. test_row_cap_boundary_1000_vs_1001
    #[test]
    fn test_row_cap_boundary_1000_vs_1001() {
        let rows_1000: String = (0..1000)
            .map(|i| format!("<tr><td>R{i}</td></tr>"))
            .collect();
        let html_1000 = format!("<table>{rows_1000}</table>");
        let mut ext_1000 = HtmlTableExtractor::new(1000);
        ext_1000.feed(&html_1000);
        match &ext_1000.sequence[0] {
            HtmlSeqItem::Table {
                rows,
                truncated_rows,
            } => {
                assert_eq!(rows.len(), 1000);
                assert_eq!(*truncated_rows, 0);
            }
            _ => panic!("expected table"),
        }
        let doc_1000 =
            parse_docx_bytes(&generate_docx_bytes(&[page(1, &html_1000)], None, None).unwrap());
        assert!(
            !doc_1000
                .paragraphs
                .iter()
                .any(|p| p.text().contains("[Table truncated"))
        );

        let rows_1001: String = (0..1001)
            .map(|i| format!("<tr><td>R{i}</td></tr>"))
            .collect();
        let html_1001 = format!("<table>{rows_1001}</table>");
        let mut ext_1001 = HtmlTableExtractor::new(1000);
        ext_1001.feed(&html_1001);
        match &ext_1001.sequence[0] {
            HtmlSeqItem::Table {
                rows,
                truncated_rows,
            } => {
                assert_eq!(rows.len(), 1000);
                assert_eq!(*truncated_rows, 1);
            }
            _ => panic!("expected table"),
        }
        let doc_1001 =
            parse_docx_bytes(&generate_docx_bytes(&[page(1, &html_1001)], None, None).unwrap());
        assert!(doc_1001.paragraphs.iter().any(|p| {
            p.text()
                .contains("[Table truncated: 1 rows omitted to fit document limits]")
        }));
    }

    // 35. test_html_table_nested_table_text_separator
    #[test]
    fn test_html_table_nested_table_text_separator() {
        let html = "<table><tr><td>Outer <table><tr><td>Inner1</td><td>Inner2</td></tr>\
                    <tr><td>Inner3</td><td>Inner4</td></tr></table></td></tr></table>";
        let bytes = generate_docx_bytes(&[page(1, html)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert_eq!(doc.tables.len(), 1);
        assert_eq!(
            doc.tables[0].grid_texts()[0][0],
            "Outer Inner1 Inner2\nInner3 Inner4"
        );
    }

    // 36. test_table_both_rows_and_cols_truncated_notice
    #[test]
    fn test_table_both_rows_and_cols_truncated_notice() {
        assert_eq!(
            format_truncation_notice(5, 2).as_deref(),
            Some("[Table truncated: 5 rows and 2 columns omitted to fit document limits]")
        );
        let rows: String = (0..8)
            .map(|r| {
                let cols: String = (0..65).map(|c| format!("<td>R{r}C{c}</td>")).collect();
                format!("<tr>{cols}</tr>")
            })
            .collect();
        let html = format!("<table>{rows}</table>");
        let bytes =
            generate_docx_bytes_with_limits(&[page(1, &html)], None, None, 3, true).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert!(doc.paragraphs.iter().any(|p| {
            p.text()
                .contains("[Table truncated: 5 rows and 2 columns omitted to fit document limits]")
        }));
    }

    // 37. test_build_docx_with_incompleteness_notice
    #[test]
    fn test_build_docx_with_incompleteness_notice() {
        let notice = "Incomplete extraction: Extraction failed on page 2";
        let pages = vec![page(1, "# Page 1\nSome extracted text.")];
        let bytes =
            generate_docx_bytes(&pages, Some(notice), Some("Extraction failed on page 2")).unwrap();
        let doc = parse_docx_bytes(&bytes);
        let first_p = &doc.paragraphs[0];
        assert_eq!(first_p.text(), format!("[Notice: {notice}]"));
        assert!(first_p.runs[0].italic);
        assert_eq!(first_p.runs[0].font_size, Some(19));
    }

    // 38. test_docx_xml_content_invariance_for_success_export
    #[test]
    fn test_docx_xml_content_invariance_for_success_export() {
        let pages = vec![
            page(1, "# Page 1\nClean content."),
            page(2, "# Page 2\nSecond page content."),
        ];
        let b1 = generate_docx_bytes(&pages, None, None).unwrap();
        let b2 = generate_docx_bytes(&pages, None, None).unwrap();
        let d1 = parse_docx_bytes(&b1);
        let d2 = parse_docx_bytes(&b2);
        assert_eq!(d1.raw_document_xml, d2.raw_document_xml);
        assert!(!d1.raw_document_xml.contains("[Notice:"));
    }

    // 39. test_html_table_wide_colspan_does_not_clobber_active_rowspan
    #[test]
    fn test_html_table_wide_colspan_does_not_clobber_active_rowspan() {
        let html = "<table>\n\
                    <tr><td>R0C0</td><td rowspan=\"2\">Tall</td><td>R0C2</td></tr>\n\
                    <tr><td colspan=\"3\">Wide</td></tr>\n\
                    </table>";
        let bytes = generate_docx_bytes(&[page(1, html)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert_eq!(doc.tables.len(), 1);
        assert_eq!(doc.tables[0].rows.len(), 2);
        assert_eq!(doc.tables[0].col_count(), 3);
        let g = doc.tables[0].grid_texts();
        assert_eq!(g[0][1], "Tall");
        assert_eq!(g[1][1], "Tall");
        assert_eq!(g[1][0], "Wide");
    }

    // 40. test_html_table_preserves_trailing_empty_columns_and_colspan_tail
    #[test]
    fn test_html_table_preserves_trailing_empty_columns_and_colspan_tail() {
        let html_headerless = "<table>\n\
                               <tr><td>A</td><td>B</td><td></td></tr>\n\
                               <tr><td>1</td><td>2</td><td></td></tr>\n\
                               </table>";
        let doc = parse_docx_bytes(
            &generate_docx_bytes(&[page(1, html_headerless)], None, None).unwrap(),
        );
        assert_eq!(doc.raw_document_xml.matches("<w:gridCol ").count(), 3);
        assert_eq!(doc.tables[0].col_count(), 3);
        assert_eq!(doc.tables[0].rows[0].cells.len(), 3);
        assert_eq!(doc.tables[0].rows[1].cells.len(), 3);
        assert_eq!(doc.tables[0].grid_texts()[0], vec!["A", "B", ""]);
        assert_eq!(doc.tables[0].grid_texts()[1], vec!["1", "2", ""]);

        let html_span = "<table>\n\
                         <tr><td colspan=\"4\">Wide Header</td><td></td></tr>\n\
                         <tr><td>1</td><td>2</td><td></td><td></td><td></td></tr>\n\
                         </table>";
        let doc_span =
            parse_docx_bytes(&generate_docx_bytes(&[page(1, html_span)], None, None).unwrap());
        assert_eq!(doc_span.tables[0].col_count(), 5);
        assert_eq!(doc_span.tables[0].grid_texts()[0][0], "Wide Header");
        assert_eq!(doc_span.tables[0].grid_texts()[0][3], "Wide Header");
        assert_eq!(doc_span.tables[0].grid_texts()[0][4], "");

        let excess_empty_cells = "<td></td>".repeat(MAX_WORD_TABLE_COLUMNS + 4);
        let html_clamped = format!("<table><tr><td>A</td>{excess_empty_cells}</tr></table>");
        let doc_clamped =
            parse_docx_bytes(&generate_docx_bytes(&[page(1, &html_clamped)], None, None).unwrap());
        assert_eq!(
            doc_clamped.raw_document_xml.matches("<w:gridCol ").count(),
            MAX_WORD_TABLE_COLUMNS
        );
        assert_eq!(doc_clamped.tables[0].col_count(), MAX_WORD_TABLE_COLUMNS);
    }

    // 41. test_html_table_extractor_preserves_empty_tr_when_active_rowspan_spans_into_it
    #[test]
    fn test_html_table_extractor_preserves_empty_tr_when_active_rowspan_spans_into_it() {
        let html_spanned = "<table><tr><td rowspan=\"2\">Tall</td><td rowspan=\"2\">AlsoTall</td></tr><tr></tr></table>";
        let mut ext = HtmlTableExtractor::new(MAX_HTML_TABLE_ROWS);
        ext.feed(html_spanned);
        assert_eq!(ext.sequence.len(), 1);
        match &ext.sequence[0] {
            HtmlSeqItem::Table { rows, .. } => {
                assert_eq!(rows.len(), 2);
                assert!(rows[1].is_empty());
            }
            _ => panic!("expected table"),
        }

        let doc =
            parse_docx_bytes(&generate_docx_bytes(&[page(1, html_spanned)], None, None).unwrap());
        assert_eq!(doc.tables.len(), 1);
        assert_eq!(doc.tables[0].rows.len(), 2);
        let g = doc.tables[0].grid_texts();
        assert_eq!(g[0][0], "Tall");
        assert_eq!(g[1][0], "Tall");

        let html_idle = "<table><tr><td>Only</td></tr><tr></tr></table>";
        let mut ext_idle = HtmlTableExtractor::new(MAX_HTML_TABLE_ROWS);
        ext_idle.feed(html_idle);
        match &ext_idle.sequence[0] {
            HtmlSeqItem::Table { rows, .. } => assert_eq!(rows.len(), 1),
            _ => panic!("expected table"),
        }
    }

    // 42. test_otsl_missing_leading_fcel_docx_table_alignment
    #[test]
    fn test_otsl_missing_leading_fcel_docx_table_alignment() {
        let peserta_otsl = "No<fcel>Peserta<fcel>Jumlah<lcel><fcel>Total<fcel>Keterangan<nl>\
                            <ucel><ucel><fcel>Lk<fcel>Pr<ucel><ucel><nl>\
                            <fcel>1<fcel>Siswa<fcel>12<fcel>15<fcel>27<fcel>Aktif<nl>\
                            <fcel>2<fcel>Guru<fcel>3<fcel>5<fcel>8<fcel>Hadir<nl>";
        let peserta_doc = parse_docx_bytes(
            &generate_docx_bytes(&[page(1, &convert_otsl_to_html(peserta_otsl))], None, None)
                .unwrap(),
        );
        assert!(
            peserta_doc
                .paragraphs
                .iter()
                .all(|p| p.text().trim().is_empty())
        );
        assert_eq!(peserta_doc.tables.len(), 1);
        assert_eq!(peserta_doc.tables[0].rows.len(), 4);
        assert_eq!(peserta_doc.tables[0].col_count(), 6);
        let gp = peserta_doc.tables[0].grid_texts();
        assert_eq!(gp[0][0], "No");
        assert_eq!(gp[1][0], "No");
        assert_eq!(gp[0][1], "Peserta");
        assert_eq!(gp[1][1], "Peserta");
        assert_eq!(gp[0][2], "Jumlah");
        assert_eq!(gp[0][3], "Jumlah");
        assert_eq!(gp[0][4], "Total");
        assert_eq!(gp[1][4], "Total");
        assert_eq!(gp[0][5], "Keterangan");
        assert_eq!(gp[1][5], "Keterangan");
        assert_eq!(gp[1][2], "Lk");
        assert_eq!(gp[1][3], "Pr");

        let komponen_rows: String = (1..=15)
            .map(|idx| {
                format!("<fcel>{idx}<fcel>Komponen {idx}<fcel>✓<ecel><ecel><fcel>Baik<ecel><nl>")
            })
            .collect();
        let komponen_otsl = format!(
            "No<fcel>Komponen Kegiatan<fcel>Hasil Monitoring<lcel><lcel><lcel><lcel><nl>\
             <ucel><ucel><fcel>Ada Lengkap<fcel>Ada Tidak Lengkap<fcel>Tidak Ada<fcel>Ket<fcel>Catatan<nl>\
             {komponen_rows}"
        );
        let komponen_doc = parse_docx_bytes(
            &generate_docx_bytes(
                &[page(1, &convert_otsl_to_html(&komponen_otsl))],
                None,
                None,
            )
            .unwrap(),
        );
        assert!(
            komponen_doc
                .paragraphs
                .iter()
                .all(|p| p.text().trim().is_empty())
        );
        assert_eq!(komponen_doc.tables.len(), 1);
        assert_eq!(komponen_doc.tables[0].rows.len(), 17);
        assert_eq!(komponen_doc.tables[0].col_count(), 7);
        let gk = komponen_doc.tables[0].grid_texts();
        assert_eq!(gk[0][0], "No");
        assert_eq!(gk[1][0], "No");
        assert_eq!(gk[0][1], "Komponen Kegiatan");
        assert_eq!(gk[1][1], "Komponen Kegiatan");
        assert_eq!(&gk[0][2..7], &["Hasil Monitoring"; 5]);
        assert_eq!(
            &gk[1][2..7],
            &[
                "Ada Lengkap",
                "Ada Tidak Lengkap",
                "Tidak Ada",
                "Ket",
                "Catatan"
            ]
        );
        assert_eq!(gk[2][0], "1");
        assert_eq!(gk[2][1], "Komponen 1");
        assert_eq!(gk[2][2], "✓");
    }

    // 43. Rust-specific: XML escaping in text nodes and attributes (neither raw nor double-escaped)
    #[test]
    fn test_xml_escaping_in_text_and_attributes_no_double_escape() {
        let md = "Text with & < > and \"quotes\"";
        let notice = "Warn & check <tag> > \"ok\"";
        let bytes = generate_docx_bytes(&[page(1, md)], Some(notice), None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert!(doc.raw_document_xml.contains("&amp;"));
        assert!(doc.raw_document_xml.contains("&lt;"));
        assert!(doc.raw_document_xml.contains("&gt;"));
        assert!(!doc.raw_document_xml.contains("&amp;amp;"));
        assert!(!doc.raw_document_xml.contains("&amp;lt;"));
        assert_eq!(doc.paragraphs[0].text(), format!("[Notice: {notice}]"));
        assert_eq!(doc.paragraphs[1].text(), md);

        let mut writer = quick_xml::Writer::new(Vec::new());
        let mut start = quick_xml::events::BytesStart::new("w:attrTest");
        start.push_attribute(("w:val", notice));
        writer.write_event(XmlEvent::Empty(start)).unwrap();
        let attr_xml = String::from_utf8(writer.into_inner()).unwrap();
        assert!(attr_xml.contains("w:val=\"Warn &amp; check &lt;tag&gt; &gt; &quot;ok&quot;\""));
        assert!(!attr_xml.contains("&amp;amp;"));
    }

    // 44. Rust-specific: XML 1.0 control-char stripping and xml:space="preserve"
    #[test]
    fn test_xml_control_chars_stripped_and_space_preserved() {
        let md = "Run the `cli.main`  with \u{0000}null\u{0007}bell\u{000B}vt\u{FFFE}bom";
        let bytes = generate_docx_bytes(&[page(1, md)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        for illegal in ['\u{0000}', '\u{0007}', '\u{000B}', '\u{FFFE}', '\u{FFFF}'] {
            assert!(!doc.raw_document_xml.contains(illegal));
        }
        let p = &doc.paragraphs[0];
        assert!(
            p.runs
                .iter()
                .any(|r| r.text == "Run the " && r.has_space_preserve)
        );
        assert!(
            p.runs
                .iter()
                .any(|r| r.text.contains("  with ") && r.has_space_preserve)
        );
    }

    // 45. Rust-specific: OOXML package parts & XSD ordering invariants
    #[test]
    fn test_ooxml_package_parts_and_xsd_element_ordering() {
        let md = "- Item 1\n\n<table><tr><td rowspan=\"2\">A</td><td>B</td></tr><tr><td>C</td></tr></table>";
        let bytes = generate_docx_bytes(&[page(1, md)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        for part in [
            "[Content_Types].xml",
            "_rels/.rels",
            "word/_rels/document.xml.rels",
            "word/styles.xml",
            "word/numbering.xml",
            "word/document.xml",
        ] {
            assert!(
                doc.entries.contains(&part.to_string()),
                "Missing part {part}"
            );
        }
        let last_abs = doc.numbering_xml.rfind("</w:abstractNum>").unwrap();
        let first_num = doc.numbering_xml.find("<w:num ").unwrap();
        assert!(
            last_abs < first_num,
            "abstractNum must precede num in numbering.xml"
        );

        assert_eq!(
            doc.tables[0].rows[1].cells[0].v_merge.as_deref(),
            Some("continue")
        );
        assert!(!doc.tables[0].rows[1].cells[0].paragraphs.is_empty());

        let tbl_pr = doc.raw_document_xml.find("<w:tblPr>").unwrap();
        let tbl_grid = doc.raw_document_xml.find("<w:tblGrid>").unwrap();
        let tr = doc.raw_document_xml.find("<w:tr>").unwrap();
        assert!(tbl_pr < tbl_grid && tbl_grid < tr);
    }

    #[test]
    fn test_html_table_cell_align_justify_whitespace() {
        let html = "<table><tr>\
            <td style=\"text-align:justify\">A</td>\
            <td style=\"text-align: justify\">B</td>\
            <td style=\"text-align : justify\">C</td>\
            <td align=\"justify\">D</td>\
            </tr></table>";
        let bytes = generate_docx_bytes(&[page(1, html)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        let row = &doc.tables[0].rows[0];
        assert_eq!(row.cells.len(), 4);
        for (idx, cell) in row.cells.iter().enumerate() {
            assert_eq!(
                cell.paragraphs[0].jc.as_deref(),
                Some("both"),
                "cell {idx} should map to justify ('both')"
            );
        }
    }

    #[test]
    fn test_generate_docx_bytes_with_options_toggles_page_breaks() {
        let pages = vec![page(1, "First page"), page(2, "Second page")];

        let with_breaks = generate_docx_bytes_with_options(&pages, None, None, true).unwrap();
        let doc_with = parse_docx_bytes(&with_breaks);
        assert!(
            doc_with
                .raw_document_xml
                .contains("<w:br w:type=\"page\"/>")
        );
        assert!(
            doc_with
                .paragraphs
                .iter()
                .any(|p| p.runs.iter().any(|r| r.has_page_break))
        );
        assert!(doc_with.paragraphs.iter().any(|p| p.text() == "First page"));
        assert!(
            doc_with
                .paragraphs
                .iter()
                .any(|p| p.text() == "Second page")
        );

        let without_breaks = generate_docx_bytes_with_options(&pages, None, None, false).unwrap();
        let doc_without = parse_docx_bytes(&without_breaks);
        assert!(
            !doc_without
                .raw_document_xml
                .contains("<w:br w:type=\"page\"/>")
        );
        assert!(
            !doc_without
                .paragraphs
                .iter()
                .any(|p| p.runs.iter().any(|r| r.has_page_break))
        );
        assert!(
            doc_without
                .paragraphs
                .iter()
                .any(|p| p.text() == "First page")
        );
        assert!(
            doc_without
                .paragraphs
                .iter()
                .any(|p| p.text() == "Second page")
        );
    }

    #[test]
    fn continuation_table_after_closed_table_preserves_all_rows() {
        let md = "<table><tr><th>A</th></tr><tr><td>1</td></tr></table>\n\
                  <table>\n\
                  <tr><td>2</td></tr>\n\n\
                  <tr><td>3</td></tr>\n\
                  </table>";
        let bytes = generate_docx_bytes(&[page(1, md)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert_eq!(doc.tables.len(), 2);
        assert_eq!(doc.tables[0].grid_texts(), vec![vec!["A"], vec!["1"]]);
        assert_eq!(doc.tables[1].grid_texts(), vec![vec!["2"], vec!["3"]]);
    }

    #[test]
    fn orphan_tr_fragment_is_flushed() {
        let md = "<tr><td>Orphan 1</td><td>Orphan 2</td></tr>";
        let bytes = generate_docx_bytes(&[page(1, md)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert_eq!(doc.tables.len(), 1);
        assert_eq!(
            doc.tables[0].grid_texts(),
            vec![vec!["Orphan 1", "Orphan 2"]]
        );

        let md_before_table = "<tr><td>Before</td></tr><table><tr><td>Inside</td></tr></table>";
        let bytes2 = generate_docx_bytes(&[page(1, md_before_table)], None, None).unwrap();
        let doc2 = parse_docx_bytes(&bytes2);
        assert_eq!(doc2.tables.len(), 2);
        assert_eq!(doc2.tables[0].grid_texts(), vec![vec!["Before"]]);
        assert_eq!(doc2.tables[1].grid_texts(), vec![vec!["Inside"]]);
    }

    #[test]
    fn row_header_th_does_not_mark_body_rows_as_tbl_header() {
        let html = "<table>\n\
                    <tr><th>Metric</th><th>Value</th></tr>\n\
                    <tr><th>Revenue</th><td>100</td></tr>\n\
                    <tr><th>Total</th><th>100</th></tr>\n\
                    </table>";
        let bytes = generate_docx_bytes(&[page(1, html)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert_eq!(doc.tables.len(), 1);
        assert_eq!(doc.tables[0].rows.len(), 3);
        assert!(doc.tables[0].rows[0].has_tbl_header);
        assert!(!doc.tables[0].rows[1].has_tbl_header);
        assert!(!doc.tables[0].rows[2].has_tbl_header);
    }

    #[test]
    fn html_table_in_tight_list_item_emits_no_trailing_empty_bullet() {
        let md = "- <table><tr><td>Cell</td></tr></table>\n- Next item";
        let bytes = generate_docx_bytes(&[page(1, md)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert_eq!(doc.tables.len(), 1);
        let empty_bullets = doc
            .paragraphs
            .iter()
            .filter(|p| p.style.as_deref() == Some("ListBullet") && p.text().trim().is_empty())
            .count();
        assert_eq!(empty_bullets, 0);
        assert!(
            doc.paragraphs
                .iter()
                .any(|p| p.style.as_deref() == Some("ListBullet") && p.text() == "Next item")
        );
    }

    #[test]
    fn empty_table_page_still_emits_body_paragraph_before_sectpr() {
        for bytes in [
            generate_docx_bytes(&[page(1, "<table></table>")], None, None).unwrap(),
            generate_docx_bytes(&[], None, None).unwrap(),
        ] {
            let doc = parse_docx_bytes(&bytes);
            assert!(doc.tables.is_empty());
            assert_eq!(doc.paragraphs.len(), 1);
            let p_pos = doc
                .raw_document_xml
                .find("<w:p")
                .expect("expected fallback paragraph in body");
            let sect_pos = doc
                .raw_document_xml
                .find("<w:sectPr>")
                .expect("expected sectPr in body");
            assert!(p_pos < sect_pos);
        }
    }

    #[test]
    fn ocr_backslash_delimiters_emit_omml_without_backslash_stripping() {
        let md = "Rate: \\( l_{rate} = d_{\\text{model}}^{-0.5} \\)\n\n\\[\\frac{a}{b}\\]";
        let bytes = generate_docx_bytes(&[page(1, md)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert!(doc.raw_document_xml.contains("<m:oMath>"));
        assert!(doc.raw_document_xml.contains("<m:oMathPara>"));
        assert!(doc.raw_document_xml.contains("<m:f>"));
        assert!(doc.raw_document_xml.contains("<m:sSubSup>"));
        assert!(doc.raw_document_xml.contains("model"));
        assert!(doc.raw_document_xml.contains("<m:rPr><m:nor/></m:rPr>"));
    }

    #[test]
    fn underscore_math_emits_omml_not_italic_emphasis() {
        let md = "Formula $a_i + b_j$ done.";
        let bytes = generate_docx_bytes(&[page(1, md)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert!(doc.raw_document_xml.contains("<m:oMath>"));
        assert!(doc.raw_document_xml.contains("<m:sSub>"));
        assert!(
            !doc.raw_document_xml.contains("<w:i/>"),
            "underscores inside $...$ must not turn into italic emphasis"
        );
    }

    #[test]
    fn code_spans_and_fenced_code_preserve_literal_delimiters() {
        let md = "Inline `\\(not math\\)` and `$x+1$`.\n\n```tex\n\\[\\frac{a}{b}\\]\n$y = 2$\n```";
        let bytes = generate_docx_bytes(&[page(1, md)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert!(
            !doc.raw_document_xml.contains("<m:oMath"),
            "code spans and fenced code blocks must not emit OMML"
        );
        assert!(doc.paragraphs[0].text().contains("\\(not math\\)"));
        assert!(doc.paragraphs[0].text().contains("$x+1$"));
        assert!(doc.paragraphs[1].text().contains("\\[\\frac{a}{b}\\]"));
        assert!(doc.paragraphs[1].text().contains("$y = 2$"));
    }

    #[test]
    fn currency_ranges_remain_plain_text_not_math() {
        let md = "Prices: $10 and $20, $5-$10, $5/$10, $5,$10, $5.50-$10.00, $1,000-$2,000, $5\u{2013}$10, $5\u{2014}$10.";
        let bytes = generate_docx_bytes(&[page(1, md)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert!(
            !doc.raw_document_xml.contains("<m:oMath"),
            "currency ranges must not parse as math: {}",
            doc.raw_document_xml
        );
        let text = doc.paragraphs[0].text();
        for expected in [
            "$10 and $20",
            "$5-$10",
            "$5/$10",
            "$5,$10",
            "$5.50-$10.00",
            "$1,000-$2,000",
            "$5\u{2013}$10",
            "$5\u{2014}$10",
        ] {
            assert!(
                text.contains(expected),
                "missing literal currency {expected:?} in {text:?}"
            );
        }
    }

    #[test]
    fn html_table_cells_render_inline_omml_and_preserve_currency() {
        let html = "<table><tr><th>Metric</th><th>Value</th></tr>\
                    <tr><td>\\(d_k\\)</td><td>$5.50-$10.00</td></tr>\
                    <tr><td>\\[\\frac{1}{n}\\]</td><td>$x^2$</td></tr></table>";
        let bytes = generate_docx_bytes(&[page(1, html)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert_eq!(doc.tables.len(), 1);
        assert!(
            doc.raw_document_xml.contains("<w:tc>") && doc.raw_document_xml.contains("<m:oMath>"),
            "HTML table cells must emit inline <m:oMath>"
        );
        assert!(
            !doc.raw_document_xml.contains("<m:oMathPara>"),
            "table cell math must always be inline <m:oMath>"
        );
        assert!(doc.raw_document_xml.contains("<m:sSub>"));
        assert!(doc.raw_document_xml.contains("<m:f>"));
        assert!(doc.raw_document_xml.contains("<m:sSup>"));
        assert_eq!(doc.tables[0].grid_texts()[1][1], "$5.50-$10.00");
    }

    #[test]
    fn unsupported_latex_macro_falls_back_to_raw_text_losslessly() {
        let md = "Inline $\\unknownmacro{x}$ end.\n\n$$\\unknownmacro{y}$$";
        let bytes = generate_docx_bytes(&[page(1, md)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert!(
            !doc.raw_document_xml.contains("<m:oMath"),
            "unsupported macros must fall back without emitting <m:oMath>"
        );
        assert!(doc.paragraphs[0].text().contains("$\\unknownmacro{x}$"));
        assert!(doc.paragraphs[1].text().contains("$$\\unknownmacro{y}$$"));
    }

    #[test]
    fn docx_package_includes_math_namespace_and_settings_part() {
        let bytes = generate_docx_bytes(&[page(1, "$x + 1$")], None, None).unwrap();
        let mut archive = ZipArchive::new(Cursor::new(bytes.as_slice())).unwrap();
        let document_xml = read_zip_entry(&mut archive, "word/document.xml");
        let content_types = read_zip_entry(&mut archive, "[Content_Types].xml");
        let document_rels = read_zip_entry(&mut archive, "word/_rels/document.xml.rels");
        let settings_xml = read_zip_entry(&mut archive, "word/settings.xml");

        assert!(
            document_xml
                .contains("xmlns:m=\"http://schemas.openxmlformats.org/officeDocument/2006/math\"")
        );
        assert!(content_types.contains(
            "PartName=\"/word/settings.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml\""
        ));
        assert!(document_rels.contains(
            "Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings\" Target=\"settings.xml\""
        ));
        assert!(settings_xml.contains("<m:mathPr>"));
        assert!(settings_xml.contains("<m:mathFont m:val=\"Cambria Math\"/>"));
        assert!(settings_xml.contains("<m:naryLim m:val=\"undOvr\"/>"));
    }

    #[test]
    fn test_heading_styles_sizes_and_graduated_spacing() {
        let md = "# Main Title\n\n## Sub Section\n\n### Detail Level\n\n#### Deeper Level";
        let bytes = generate_docx_bytes(&[page(1, md)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);

        let style_block = |style_id: &str| -> &str {
            let marker = format!("w:styleId=\"{style_id}\"");
            let start = doc
                .styles_xml
                .find(&marker)
                .unwrap_or_else(|| panic!("missing style block {style_id}"));
            let rest = &doc.styles_xml[start..];
            let end = rest
                .find("</w:style>")
                .unwrap_or_else(|| panic!("unterminated style block {style_id}"));
            &rest[..end]
        };

        for (style_id, expected_sz) in [("Heading1", "36"), ("Heading2", "28"), ("Heading3", "24")]
        {
            let block = style_block(style_id);
            let sz_tag = format!("<w:sz w:val=\"{expected_sz}\"/>");
            let sz_cs_tag = format!("<w:szCs w:val=\"{expected_sz}\"/>");
            assert!(
                block.contains(&sz_tag) && block.contains(&sz_cs_tag),
                "{style_id} must set w:sz and w:szCs to {expected_sz}, got:\n{block}"
            );
        }

        for expected_p_pr in [
            "<w:pStyle w:val=\"Heading1\"/><w:spacing w:before=\"320\" w:after=\"120\"/>",
            "<w:pStyle w:val=\"Heading2\"/><w:spacing w:before=\"240\" w:after=\"100\"/>",
            "<w:pStyle w:val=\"Heading3\"/><w:spacing w:before=\"200\" w:after=\"80\"/>",
        ] {
            assert!(
                doc.raw_document_xml.contains(expected_p_pr),
                "word/document.xml missing {expected_p_pr}\nXML: {}",
                doc.raw_document_xml
            );
        }
        assert_eq!(
            doc.raw_document_xml
                .matches(
                    "<w:pStyle w:val=\"Heading3\"/><w:spacing w:before=\"200\" w:after=\"80\"/>"
                )
                .count(),
            2,
            "H3 and H4 must both emit Heading3 with (200, 80) spacing"
        );
    }

    #[test]
    fn html_table_extractor_preserves_nested_cells_attrs_and_spanned_math() {
        let html = concat!(
            "<table class=\"outer\" border=\"1\">",
            "<tr data-row=\"0\">",
            "<th COLSPAN=\"2\" ALIGN=\"RIGHT\">  Header $x^2$  </th>",
            "<th style=\"color: red; TEXT-ALIGN: center\">  Side  </th>",
            "</tr>",
            "<tr>",
            "<td rowspan=\"2\" style=\"text-align: justify\">Line 1<br class=\"ignored\">Line 2<p>Para 3</p></td>",
            "<td><table><tr><td>N1</td><td>N2</td></tr><tr><td>N3</td></tr></table></td>",
            "<td>Plain</td>",
            "</tr>",
            "<tr>",
            "<td colspan=\"2\">Bottom $a + b$</td>",
            "</tr>",
            "</table>"
        );

        let mut ext = HtmlTableExtractor::new(MAX_HTML_TABLE_ROWS);
        ext.feed(html);
        assert_eq!(ext.sequence.len(), 1);
        let HtmlSeqItem::Table {
            rows,
            truncated_rows,
        } = &ext.sequence[0]
        else {
            panic!("expected single table item");
        };
        assert_eq!(*truncated_rows, 0);
        assert_eq!(rows.len(), 3);
        assert!(rows[0][0].is_header);
        assert_eq!(rows[0][0].colspan, 2);
        assert_eq!(rows[0][0].align, CellAlign::Right);
        assert_eq!(rows[0][0].text, "Header $x^2$");
        assert_eq!(rows[0][1].align, CellAlign::Center);
        assert_eq!(rows[0][1].text, "Side");

        assert_eq!(rows[1][0].rowspan, 2);
        assert_eq!(rows[1][0].align, CellAlign::Justify);
        assert_eq!(rows[1][0].text, "Line 1\nLine 2\nPara 3");
        assert_eq!(rows[1][1].text, "N1 N2\nN3");

        let bytes = generate_docx_bytes(&[page(1, html)], None, None).unwrap();
        let doc = parse_docx_bytes(&bytes);
        assert!(doc.raw_document_xml.contains("<w:tblHeader/>"));
        assert!(doc.raw_document_xml.contains("<w:cantSplit/>"));
        assert!(doc.raw_document_xml.contains("<w:gridSpan w:val=\"2\"/>"));
        assert!(
            doc.raw_document_xml
                .contains("<w:vMerge w:val=\"restart\"/>")
        );
        assert!(doc.raw_document_xml.contains("<m:oMath>"));
    }
}
