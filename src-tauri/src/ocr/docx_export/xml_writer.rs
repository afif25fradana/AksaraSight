use std::borrow::Cow;
use std::collections::HashMap;

use quick_xml::Writer;
use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event as XmlEvent};

use crate::ocr::omml::{OmmlWriteError, write_omml};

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
pub(super) enum VertAlign {
    Superscript,
    Subscript,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct RunStyle {
    pub(super) r_style: Option<&'static str>,
    pub(super) bold: bool,
    pub(super) italic: bool,
    pub(super) strike: bool,
    pub(super) font_name: Option<&'static str>,
    pub(super) font_size: Option<u32>,
    pub(super) color: Option<&'static str>,
    pub(super) underline: bool,
    pub(super) vert_align: Option<VertAlign>,
}

#[derive(Debug, Clone)]
pub(super) enum InlinePiece {
    Text {
        text: String,
        style: RunStyle,
    },
    Math {
        latex: String,
        display: bool,
    },
    Hyperlink {
        rel_id: String,
        pieces: Vec<InlinePiece>,
    },
    LineBreak,
    PageBreak,
}

#[derive(Debug, Clone, Default)]
pub(super) struct ParaSpec {
    pub(super) style: Option<&'static str>,
    pub(super) num_pr: Option<(usize, u32)>,
    pub(super) left_border: Option<(&'static str, u32, u32)>,
    pub(super) spacing: Option<(u32, u32)>,
    pub(super) indent: Option<(u32, Option<u32>)>,
    pub(super) jc: Option<&'static str>,
}

pub(super) fn is_allowed_hyperlink_url(url: &str) -> bool {
    if url.is_empty() || url.len() > 2048 {
        return false;
    }
    if url.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return false;
    }
    let lower = url.to_ascii_lowercase();
    lower
        .strip_prefix("http://")
        .or_else(|| lower.strip_prefix("https://"))
        .or_else(|| lower.strip_prefix("mailto:"))
        .is_some_and(|rest| !rest.is_empty())
}

pub(super) struct DocxRelAllocator {
    next_rel_id: u32,
    #[allow(dead_code)]
    pub(super) next_docpr_id: u32,
    hyperlink_ids: HashMap<String, String>,
    rels: Vec<(String, &'static str, String, bool)>,
}

impl DocxRelAllocator {
    pub(super) fn new() -> Self {
        Self {
            next_rel_id: 4,
            next_docpr_id: 1,
            hyperlink_ids: HashMap::new(),
            rels: vec![
                (
                    "rId1".to_string(),
                    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles",
                    "styles.xml".to_string(),
                    false,
                ),
                (
                    "rId2".to_string(),
                    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering",
                    "numbering.xml".to_string(),
                    false,
                ),
                (
                    "rId3".to_string(),
                    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings",
                    "settings.xml".to_string(),
                    false,
                ),
            ],
        }
    }

    pub(super) fn add_hyperlink(&mut self, url: &str) -> String {
        if let Some(existing) = self.hyperlink_ids.get(url) {
            return existing.clone();
        }
        let id = format!("rId{}", self.next_rel_id);
        self.next_rel_id += 1;
        self.rels.push((
            id.clone(),
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink",
            url.to_string(),
            true,
        ));
        self.hyperlink_ids.insert(url.to_string(), id.clone());
        id
    }

    pub(super) fn to_xml(&self) -> Result<Vec<u8>, std::io::Error> {
        let mut w = Writer::new(Vec::new());
        w.write_event(XmlEvent::Decl(BytesDecl::new(
            "1.0",
            Some("UTF-8"),
            Some("yes"),
        )))?;
        let mut root = BytesStart::new("Relationships");
        root.push_attribute((
            "xmlns",
            "http://schemas.openxmlformats.org/package/2006/relationships",
        ));
        w.write_event(XmlEvent::Start(root))?;
        for (id, rel_type, target, external) in &self.rels {
            let mut el = BytesStart::new("Relationship");
            el.push_attribute(("Id", id.as_str()));
            el.push_attribute(("Type", *rel_type));
            el.push_attribute(("Target", target.as_str()));
            if *external {
                el.push_attribute(("TargetMode", "External"));
            }
            w.write_event(XmlEvent::Empty(el))?;
        }
        w.write_event(XmlEvent::End(BytesEnd::new("Relationships")))?;
        Ok(w.into_inner())
    }
}

pub(super) fn write_para(
    w: &mut Writer<Vec<u8>>,
    spec: &ParaSpec,
    pieces: &[InlinePiece],
) -> Result<(), std::io::Error> {
    let has_p_pr = spec.style.is_some()
        || spec.num_pr.is_some()
        || spec.left_border.is_some()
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
        if let Some((color, sz, space)) = spec.left_border {
            w.write_event(XmlEvent::Start(BytesStart::new("w:pBdr")))?;
            let sz_str = sz.to_string();
            let space_str = space.to_string();
            let mut left = BytesStart::new("w:left");
            left.push_attribute(("w:val", "single"));
            left.push_attribute(("w:sz", sz_str.as_str()));
            left.push_attribute(("w:space", space_str.as_str()));
            left.push_attribute(("w:color", color));
            w.write_event(XmlEvent::Empty(left))?;
            w.write_event(XmlEvent::End(BytesEnd::new("w:pBdr")))?;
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

    write_inline_pieces(w, pieces, allow_display_para)?;

    w.write_event(XmlEvent::End(BytesEnd::new("w:p")))?;
    Ok(())
}

fn write_inline_pieces(
    w: &mut Writer<Vec<u8>>,
    pieces: &[InlinePiece],
    allow_display_para: bool,
) -> Result<(), std::io::Error> {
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
            InlinePiece::Hyperlink { rel_id, pieces } => {
                let mut el = BytesStart::new("w:hyperlink");
                el.push_attribute(("r:id", rel_id.as_str()));
                w.write_event(XmlEvent::Start(el))?;
                write_inline_pieces(w, pieces, false)?;
                w.write_event(XmlEvent::End(BytesEnd::new("w:hyperlink")))?;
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
    Ok(())
}

fn write_r_pr(w: &mut Writer<Vec<u8>>, style: &RunStyle) -> Result<(), std::io::Error> {
    let has_r_pr = style.r_style.is_some()
        || style.font_name.is_some()
        || style.bold
        || style.italic
        || style.strike
        || style.color.is_some()
        || style.font_size.is_some()
        || style.underline
        || style.vert_align.is_some();
    if !has_r_pr {
        return Ok(());
    }
    w.write_event(XmlEvent::Start(BytesStart::new("w:rPr")))?;
    if let Some(r_style) = style.r_style {
        let mut el = BytesStart::new("w:rStyle");
        el.push_attribute(("w:val", r_style));
        w.write_event(XmlEvent::Empty(el))?;
    }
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
    if style.underline {
        let mut el = BytesStart::new("w:u");
        el.push_attribute(("w:val", "single"));
        w.write_event(XmlEvent::Empty(el))?;
    }
    if let Some(va) = style.vert_align {
        let mut el = BytesStart::new("w:vertAlign");
        let val = match va {
            VertAlign::Superscript => "superscript",
            VertAlign::Subscript => "subscript",
        };
        el.push_attribute(("w:val", val));
        w.write_event(XmlEvent::Empty(el))?;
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
