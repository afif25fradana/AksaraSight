use pulldown_cmark::{Event as MdEvent, HeadingLevel, Options, Parser, Tag, TagEnd};
use quick_xml::Writer;

use crate::ocr::engine::BlockAlignment;

use super::math_preprocess::{parse_bare_script, preprocess_latex_delimiters, tokenize_math_spans};
use super::table::{
    CellAlign, GfmCellData, HtmlSeqItem, HtmlTableExtractor, render_gfm_table,
    render_parsed_html_table,
};
use super::xml_writer::{
    DocxRelAllocator, InlinePiece, ParaSpec, RunStyle, is_allowed_hyperlink_url, write_para,
};

const TABLE_TAG_FRAGMENTS: &[&str] = &[
    "<tr", "</tr", "<td", "</td", "<th", "</th", "</table", "<tbody", "</tbody", "<thead",
    "</thead", "<tfoot", "</tfoot",
];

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

pub(super) struct MdDocxRenderer<'a> {
    bold_depth: usize,
    italic_depth: usize,
    strike_depth: usize,
    blockquote_depth: usize,
    in_image: bool,
    image_alt: String,
    active_link_rel_id: Option<String>,
    active_link_pieces: Vec<InlinePiece>,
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
    forced_jc: Option<&'static str>,
    rels: &'a mut DocxRelAllocator,
}

impl<'a> MdDocxRenderer<'a> {
    pub(super) fn new(max_html_table_rows: usize, rels: &'a mut DocxRelAllocator) -> Self {
        Self {
            bold_depth: 0,
            italic_depth: 0,
            strike_depth: 0,
            blockquote_depth: 0,
            in_image: false,
            image_alt: String::new(),
            active_link_rel_id: None,
            active_link_pieces: Vec::new(),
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
            forced_jc: None,
            rels,
        }
    }

    pub(super) fn render_markdown_with_alignment(
        &mut self,
        w: &mut Writer<Vec<u8>>,
        md: &str,
        alignment: Option<BlockAlignment>,
    ) -> Result<(), std::io::Error> {
        self.forced_jc = alignment.map(|a| match a {
            BlockAlignment::Center => "center",
        });
        let res = self.render_markdown(w, md);
        self.forced_jc = None;
        res
    }

    fn apply_link_style(&self, mut style: RunStyle) -> RunStyle {
        if self.active_link_rel_id.is_some() {
            style.r_style = Some("Hyperlink");
            style.color = Some("0563C1");
            style.underline = true;
        }
        style
    }

    fn current_run_style(&self, base_bold: bool) -> RunStyle {
        let base = if self.blockquote_depth > 0 {
            RunStyle {
                bold: base_bold || self.bold_depth > 0,
                italic: true,
                strike: self.strike_depth > 0,
                color: Some("475569"),
                ..Default::default()
            }
        } else {
            RunStyle {
                bold: base_bold || self.bold_depth > 0,
                italic: self.italic_depth > 0,
                strike: self.strike_depth > 0,
                ..Default::default()
            }
        };
        self.apply_link_style(base)
    }

    fn blockquote_para_spec() -> ParaSpec {
        ParaSpec {
            style: Some("BlockQuote"),
            left_border: Some(("CBD5E1", 12, 8)),
            spacing: Some((80, 80)),
            indent: Some((720, None)),
            ..Default::default()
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
            ..Default::default()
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
            Self::blockquote_para_spec()
        } else {
            ParaSpec {
                spacing: Some((0, 120)),
                jc: self.forced_jc,
                ..Default::default()
            }
        });
    }

    fn push_inline_piece(&mut self, piece: InlinePiece) {
        if self.active_link_rel_id.is_some() {
            self.active_link_pieces.push(piece);
        } else if self.in_table_cell {
            self.current_cell_pieces.push(piece);
        } else {
            self.ensure_inline_target_para();
            self.active_para_pieces.push(piece);
        }
    }

    pub(super) fn render_markdown(
        &mut self,
        w: &mut Writer<Vec<u8>>,
        md: &str,
    ) -> Result<(), std::io::Error> {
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
                                jc: self.forced_jc,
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
                        jc: self.forced_jc,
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
                        Self::blockquote_para_spec()
                    } else {
                        ParaSpec {
                            spacing: Some((0, 120)),
                            jc: self.forced_jc,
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
                Tag::Link { dest_url, .. } => {
                    if self.active_link_rel_id.is_none() && is_allowed_hyperlink_url(dest_url) {
                        self.active_link_rel_id = Some(self.rels.add_hyperlink(dest_url));
                        self.active_link_pieces.clear();
                    }
                }
                Tag::FootnoteDefinition(_)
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
                TagEnd::Link => {
                    if let Some(rel_id) = self.active_link_rel_id.take() {
                        let pieces = std::mem::take(&mut self.active_link_pieces);
                        self.push_inline_piece(InlinePiece::Hyperlink { rel_id, pieces });
                    }
                }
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
                    let style = self.apply_link_style(RunStyle {
                        bold: self.in_table_head || self.bold_depth > 0,
                        italic: self.italic_depth > 0,
                        strike: self.strike_depth > 0,
                        font_name: Some("Consolas"),
                        font_size: Some(if self.blockquote_depth > 0 { 19 } else { 20 }),
                        ..Default::default()
                    });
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
                } else if let Some((vert_align, text)) = parse_bare_script(latex) {
                    let mut style = self.current_run_style(self.in_table_head);
                    style.vert_align = Some(vert_align);
                    self.push_inline_piece(InlinePiece::Text { text, style });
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
