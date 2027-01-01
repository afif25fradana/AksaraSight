mod markdown;
mod math_preprocess;
mod table;
#[cfg(test)]
mod tests;
mod xml_writer;

use std::io::{Cursor, Write};

use quick_xml::Writer;
use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, Event as XmlEvent};
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

use crate::ocr::engine::{JobStatus, PageBlock};

use markdown::MdDocxRenderer;
use xml_writer::{
    DocxMediaPart, DocxRelAllocator, InlinePiece, ParaSpec, RunStyle, write_image_para, write_para,
};

pub const MAX_WORD_TABLE_COLUMNS: usize = 63;
pub const MAX_HTML_TABLE_ROWS: usize = 1000;

pub(super) const PAGE_WIDTH_TWIPS: u32 = 11_906;
pub(super) const PAGE_HEIGHT_TWIPS: u32 = 16_838;
pub(super) const PAGE_MARGIN_TWIPS: u32 = 1_440;
pub(super) const CONTENT_WIDTH_TWIPS: u32 = PAGE_WIDTH_TWIPS - 2 * PAGE_MARGIN_TWIPS; // 9_026
pub(super) const CONTENT_HEIGHT_TWIPS: u32 = PAGE_HEIGHT_TWIPS - 2 * PAGE_MARGIN_TWIPS; // 13_958
pub(super) const EMU_PER_TWIP: u64 = 635;
pub(super) const MAX_IMG_WIDTH_EMU: u64 = (CONTENT_WIDTH_TWIPS as u64) * EMU_PER_TWIP; // 5_731_510
pub(super) const MAX_IMG_HEIGHT_EMU: u64 = (CONTENT_HEIGHT_TWIPS as u64) * EMU_PER_TWIP; // 8_863_330

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportPage {
    pub page_num: u32,
    pub markdown: String,
    pub status: JobStatus,
    pub blocks: Vec<PageBlock>,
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

struct BuiltDocument {
    document_xml: Vec<u8>,
    document_rels_xml: Vec<u8>,
    content_types_xml: String,
    media_parts: Vec<DocxMediaPart>,
}

fn generate_docx_bytes_with_limits(
    pages: &[ExportPage],
    notice: Option<&str>,
    doc_error: Option<&str>,
    max_html_table_rows: usize,
    include_page_breaks: bool,
) -> Result<Vec<u8>, DocxExportError> {
    let built = build_document_xml(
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
            ("[Content_Types].xml", built.content_types_xml.as_bytes()),
            ("_rels/.rels", ROOT_RELS_XML.as_bytes()),
            (
                "word/_rels/document.xml.rels",
                built.document_rels_xml.as_slice(),
            ),
            ("word/styles.xml", STYLES_XML.as_bytes()),
            ("word/numbering.xml", NUMBERING_XML.as_bytes()),
            ("word/settings.xml", SETTINGS_XML.as_bytes()),
            ("word/document.xml", built.document_xml.as_slice()),
        ] {
            zip.start_file(name, opts)?;
            zip.write_all(content)?;
        }

        let stored_opts =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for part in built.media_parts {
            zip.start_file(&part.zip_path, stored_opts)?;
            zip.write_all(&part.bytes)?;
        }
        zip.finish()?;
    }
    Ok(buf.into_inner())
}

fn clamp_image_emu(width_px: u32, height_px: u32) -> (u64, u64) {
    let raw_w = (width_px as u64).saturating_mul(9525).max(1);
    let raw_h = (height_px as u64).saturating_mul(9525).max(1);
    let scale_w = if raw_w > MAX_IMG_WIDTH_EMU {
        MAX_IMG_WIDTH_EMU as f64 / raw_w as f64
    } else {
        1.0
    };
    let scale_h = if raw_h > MAX_IMG_HEIGHT_EMU {
        MAX_IMG_HEIGHT_EMU as f64 / raw_h as f64
    } else {
        1.0
    };
    let scale = scale_w.min(scale_h);
    if scale >= 1.0 {
        (raw_w, raw_h)
    } else {
        let cx = ((raw_w as f64 * scale).round() as u64).clamp(1, MAX_IMG_WIDTH_EMU);
        let cy = ((raw_h as f64 * scale).round() as u64).clamp(1, MAX_IMG_HEIGHT_EMU);
        (cx, cy)
    }
}

fn build_content_types_xml(has_jpg: bool, has_png: bool) -> String {
    let mut media_defaults = String::new();
    if has_jpg {
        media_defaults.push_str("\n  <Default Extension=\"jpg\" ContentType=\"image/jpeg\"/>");
    }
    if has_png {
        media_defaults.push_str("\n  <Default Extension=\"png\" ContentType=\"image/png\"/>");
    }
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>{media_defaults}
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
  <Override PartName="/word/numbering.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml"/>
  <Override PartName="/word/settings.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml"/>
</Types>"#
    )
}

fn build_document_xml(
    pages: &[ExportPage],
    notice: Option<&str>,
    doc_error: Option<&str>,
    max_html_table_rows: usize,
    include_page_breaks: bool,
) -> Result<BuiltDocument, std::io::Error> {
    let mut rels = DocxRelAllocator::new();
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
    doc_el.push_attribute((
        "xmlns:wp",
        "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing",
    ));
    doc_el.push_attribute((
        "xmlns:a",
        "http://schemas.openxmlformats.org/drawingml/2006/main",
    ));
    doc_el.push_attribute((
        "xmlns:pic",
        "http://schemas.openxmlformats.org/drawingml/2006/picture",
    ));
    w.write_event(XmlEvent::Start(doc_el))?;
    w.write_event(XmlEvent::Start(BytesStart::new("w:body")))?;
    let body_start_len = w.get_ref().len();

    let valid_pages: Vec<&ExportPage> = pages
        .iter()
        .filter(|p| {
            matches!(p.status, JobStatus::Success | JobStatus::Partial)
                && (!p.markdown.trim().is_empty() || !p.blocks.is_empty())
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
            if page.blocks.is_empty() {
                let mut renderer = MdDocxRenderer::new(max_html_table_rows, &mut rels);
                renderer.render_markdown(&mut w, &page.markdown)?;
            } else {
                for block in &page.blocks {
                    match block {
                        PageBlock::Markdown { text, alignment } => {
                            let mut renderer = MdDocxRenderer::new(max_html_table_rows, &mut rels);
                            renderer.render_markdown_with_alignment(&mut w, text, *alignment)?;
                        }
                        PageBlock::Image {
                            bytes,
                            format,
                            width_px,
                            height_px,
                            alt,
                        } => {
                            let (rel_id, docpr_id) = rels.add_image(bytes.clone(), *format);
                            let (cx, cy) = clamp_image_emu(*width_px, *height_px);
                            write_image_para(
                                &mut w,
                                &ParaSpec {
                                    spacing: Some((120, 120)),
                                    ..Default::default()
                                },
                                &rel_id,
                                docpr_id,
                                cx,
                                cy,
                                alt,
                            )?;
                        }
                    }
                }
            }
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
    let page_w = PAGE_WIDTH_TWIPS.to_string();
    let page_h = PAGE_HEIGHT_TWIPS.to_string();
    let mut pg_sz = BytesStart::new("w:pgSz");
    pg_sz.push_attribute(("w:w", page_w.as_str()));
    pg_sz.push_attribute(("w:h", page_h.as_str()));
    w.write_event(XmlEvent::Empty(pg_sz))?;

    let margin = PAGE_MARGIN_TWIPS.to_string();
    let mut pg_mar = BytesStart::new("w:pgMar");
    pg_mar.push_attribute(("w:top", margin.as_str()));
    pg_mar.push_attribute(("w:right", margin.as_str()));
    pg_mar.push_attribute(("w:bottom", margin.as_str()));
    pg_mar.push_attribute(("w:left", margin.as_str()));
    pg_mar.push_attribute(("w:header", "720"));
    pg_mar.push_attribute(("w:footer", "720"));
    pg_mar.push_attribute(("w:gutter", "0"));
    w.write_event(XmlEvent::Empty(pg_mar))?;
    w.write_event(XmlEvent::End(BytesEnd::new("w:sectPr")))?;

    w.write_event(XmlEvent::End(BytesEnd::new("w:body")))?;
    w.write_event(XmlEvent::End(BytesEnd::new("w:document")))?;
    let document_rels_xml = rels.to_xml()?;
    let content_types_xml = build_content_types_xml(rels.has_jpg, rels.has_png);
    Ok(BuiltDocument {
        document_xml: w.into_inner(),
        document_rels_xml,
        content_types_xml,
        media_parts: rels.media_parts,
    })
}

const ROOT_RELS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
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
  <w:style w:type="paragraph" w:styleId="BlockQuote">
    <w:name w:val="Quote"/>
    <w:basedOn w:val="Normal"/>
    <w:qFormat/>
    <w:pPr>
      <w:pBdr>
        <w:left w:val="single" w:sz="12" w:space="8" w:color="CBD5E1"/>
      </w:pBdr>
      <w:ind w:left="720"/>
    </w:pPr>
    <w:rPr>
      <w:i/>
      <w:iCs/>
      <w:color w:val="475569"/>
    </w:rPr>
  </w:style>
  <w:style w:type="character" w:default="1" w:styleId="DefaultParagraphFont">
    <w:name w:val="Default Paragraph Font"/>
    <w:semiHidden/>
  </w:style>
  <w:style w:type="character" w:styleId="Hyperlink">
    <w:name w:val="Hyperlink"/>
    <w:basedOn w:val="DefaultParagraphFont"/>
    <w:rPr>
      <w:color w:val="0563C1"/>
      <w:u w:val="single"/>
    </w:rPr>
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
