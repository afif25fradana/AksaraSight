use super::table::{CellAlign, HtmlSeqItem, HtmlTableExtractor, format_truncation_notice};
use super::*;
use crate::ocr::formatter::convert_otsl_to_html;
use pulldown_cmark::{Event as MdEvent, Options as MdOptions, Parser as MdParser};
use quick_xml::Reader;
use quick_xml::events::Event as XmlEvent;
use std::collections::HashMap;
use std::io::{Cursor, Read};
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
                        cell.v_merge =
                            Some(attr_val(e, "w:val").unwrap_or_else(|| "continue".to_string()));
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
        blocks: Vec::new(),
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
                    && let Some(val) = e.attributes().flatten().find(|a| a.key.as_ref() == "w:val")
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
    assert_eq!(p_quote.style.as_deref(), Some("BlockQuote"));
    assert_eq!(p_quote.left_indent, Some(720));
    assert!(p_quote.text().contains("Supervised by Region Admin."));
    assert!(p_quote.runs[0].italic);
    assert_eq!(p_quote.runs[0].color.as_deref(), Some("475569"));
    assert_ne!(p_quote.runs[0].font_name.as_deref(), Some("Consolas"));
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
            .any(|r| r.font_name.as_deref() == Some("Consolas") && r.text.contains("code_snippet"))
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
            blocks: Vec::new(),
        },
        ExportPage {
            page_num: 2,
            markdown: String::new(),
            status: JobStatus::Failed,
            blocks: Vec::new(),
        },
        ExportPage {
            page_num: 3,
            markdown: "   \n  ".to_string(),
            status: JobStatus::Success,
            blocks: Vec::new(),
        },
        ExportPage {
            page_num: 4,
            markdown: "# Page 4 Valid\nFinal content.".to_string(),
            status: JobStatus::Success,
            blocks: Vec::new(),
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
        doc.paragraphs
            .iter()
            .any(|p| p.text() == "This is normal trailing prose that should remain a paragraph.")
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
    let md = "<table>\n<tr><td><p>First paragraph</p><p>Second paragraph</p></td></tr>\n</table>";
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
    let bytes = generate_docx_bytes_with_limits(&[page(1, &html)], None, None, 5, true).unwrap();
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
    let bytes = generate_docx_bytes_with_limits(&[page(1, &html)], None, None, 3, true).unwrap();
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
    let doc =
        parse_docx_bytes(&generate_docx_bytes(&[page(1, html_headerless)], None, None).unwrap());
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

    let doc = parse_docx_bytes(&generate_docx_bytes(&[page(1, html_spanned)], None, None).unwrap());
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
        &generate_docx_bytes(&[page(1, &convert_otsl_to_html(peserta_otsl))], None, None).unwrap(),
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
    let md =
        "- Item 1\n\n<table><tr><td rowspan=\"2\">A</td><td>B</td></tr><tr><td>C</td></tr></table>";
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

    for (style_id, expected_sz) in [("Heading1", "36"), ("Heading2", "28"), ("Heading3", "24")] {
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
            .matches("<w:pStyle w:val=\"Heading3\"/><w:spacing w:before=\"200\" w:after=\"80\"/>")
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

fn direct_child_tags(xml: &str, target_parent: &str) -> Vec<Vec<String>> {
    let mut reader = Reader::from_str(xml);
    let mut stack: Vec<String> = Vec::new();
    let mut active: Vec<Vec<String>> = Vec::new();
    let mut results: Vec<Vec<String>> = Vec::new();

    loop {
        match reader.read_event() {
            Ok(XmlEvent::Start(ref e)) => {
                let name = e.name().as_ref().to_owned();
                if stack.last().map(String::as_str) == Some(target_parent)
                    && let Some(children) = active.last_mut()
                {
                    children.push(name.clone());
                }
                if name == target_parent {
                    active.push(Vec::new());
                }
                stack.push(name);
            }
            Ok(XmlEvent::Empty(ref e)) => {
                let name = e.name().as_ref().to_owned();
                if stack.last().map(String::as_str) == Some(target_parent)
                    && let Some(children) = active.last_mut()
                {
                    children.push(name);
                }
            }
            Ok(XmlEvent::End(ref e)) => {
                let name = e.name().as_ref().to_owned();
                stack.pop();
                if name == target_parent
                    && let Some(children) = active.pop()
                {
                    results.push(children);
                }
            }
            Ok(XmlEvent::Eof) => break,
            Err(err) => panic!("malformed XML: {err}"),
            _ => {}
        }
    }
    results
}

fn assert_subsequence_order(actual: &[String], expected_order: &[&str]) {
    let mut last_pos = None;
    for &tag in expected_order {
        let Some(pos) = actual.iter().position(|t| t == tag) else {
            panic!("missing tag <{tag}> in {actual:?}");
        };
        if let Some(prev) = last_pos {
            assert!(
                pos > prev,
                "expected <{tag}> after index {prev}, found at {pos} in {actual:?}"
            );
        }
        last_pos = Some(pos);
    }
}

#[test]
fn a4_page_geometry_and_table_width_ssot() {
    let bytes =
        generate_docx_bytes(&[page(1, "| A | B |\n|---|---|\n| 1 | 2 |")], None, None).unwrap();
    let doc = parse_docx_bytes(&bytes);
    assert!(
        doc.raw_document_xml
            .contains("<w:pgSz w:w=\"11906\" w:h=\"16838\"/>"),
        "expected A4 pgSz in {}",
        doc.raw_document_xml
    );
    assert!(
        doc.raw_document_xml
            .contains("<w:pgMar w:top=\"1440\" w:right=\"1440\" w:bottom=\"1440\" w:left=\"1440\""),
        "expected 1440 margins in {}",
        doc.raw_document_xml
    );
    assert!(
        doc.raw_document_xml
            .contains("<w:tblW w:w=\"9026\" w:type=\"dxa\"/>"),
        "expected tblW=9026 in {}",
        doc.raw_document_xml
    );
    let col_sum: u32 = doc.tables[0].grid_cols.iter().sum();
    assert_eq!(col_sum, 9026);
}

#[test]
fn blockquote_style_and_ct_ppr_order() {
    let md = "> Quoted **bold** and `code_val`.\n\n```rust\nlet x = 1;\n```\n\nInline `ok`.";
    let bytes = generate_docx_bytes(&[page(1, md)], None, None).unwrap();
    let doc = parse_docx_bytes(&bytes);

    assert!(doc.styles_xml.contains("w:styleId=\"BlockQuote\""));
    assert!(doc.styles_xml.contains("w:color=\"CBD5E1\""));
    assert!(doc.styles_xml.contains("w:val=\"475569\""));

    let p_quote = &doc.paragraphs[0];
    assert_eq!(p_quote.style.as_deref(), Some("BlockQuote"));
    assert_eq!(p_quote.left_indent, Some(720));
    assert!(p_quote.runs[0].italic);
    assert_eq!(p_quote.runs[0].color.as_deref(), Some("475569"));
    assert_ne!(p_quote.runs[0].font_name.as_deref(), Some("Consolas"));
    assert!(
        p_quote
            .runs
            .iter()
            .any(|r| r.text.contains("code_val") && r.font_name.as_deref() == Some("Consolas"))
    );

    let p_fenced = &doc.paragraphs[1];
    assert_eq!(p_fenced.runs[0].font_name.as_deref(), Some("Consolas"));
    let p_inline = &doc.paragraphs[2];
    assert!(
        p_inline
            .runs
            .iter()
            .any(|r| r.text.contains("ok") && r.font_name.as_deref() == Some("Consolas"))
    );

    let p_prs = direct_child_tags(&doc.raw_document_xml, "w:pPr");
    assert_subsequence_order(&p_prs[0], &["w:pStyle", "w:pBdr", "w:spacing", "w:ind"]);
    assert!(
        doc.raw_document_xml.contains(
            "<w:pBdr><w:left w:val=\"single\" w:sz=\"12\" w:space=\"8\" w:color=\"CBD5E1\"/></w:pBdr>"
        ),
        "missing blockquote pBdr in {}",
        doc.raw_document_xml
    );
}

#[test]
fn proportional_fixed_table_widths_and_63_col_sum() {
    use super::table::compute_col_widths_twips;

    assert!(compute_col_widths_twips(&[]).is_empty());
    assert_eq!(compute_col_widths_twips(&[5]), vec![9026]);

    let w3 = compute_col_widths_twips(&[2, 16, 48]);
    assert_eq!(w3.iter().sum::<u32>(), 9026);
    assert!(w3[0] < w3[1] && w3[1] < w3[2]);

    let w_empty = compute_col_widths_twips(&[0, 0, 0]);
    assert_eq!(w_empty.iter().sum::<u32>(), 9026);

    for cols in 1..=MAX_WORD_TABLE_COLUMNS {
        let weights: Vec<u32> = (0..cols).map(|i| ((i * 7) % 47 + 2) as u32).collect();
        let widths = compute_col_widths_twips(&weights);
        assert_eq!(widths.len(), cols);
        let eff_min = 180u32.min(9026 / cols as u32);
        assert!(
            widths.iter().all(|&w| w >= eff_min),
            "cols={cols} eff_min={eff_min} widths={widths:?}"
        );
        assert_eq!(widths.iter().sum::<u32>(), 9026, "cols={cols} sum mismatch");
    }

    let html = "<table>\
        <tr><th>#</th><th>Very long description column that spans wide content</th><th colspan=\"2\">Merged header summary</th></tr>\
        <tr><td>1</td><td>Another substantial row of narrative text here</td><td>A</td><td>B</td></tr>\
        </table>";
    let bytes = generate_docx_bytes(&[page(1, html)], None, None).unwrap();
    let doc = parse_docx_bytes(&bytes);
    let cols = &doc.tables[0].grid_cols;
    assert_eq!(cols.len(), 4);
    assert_eq!(cols.iter().sum::<u32>(), 9026);
    assert!(cols[1] > cols[0], "expected proportional widths: {cols:?}");

    let span_sum: u32 = cols[2] + cols[3];
    assert!(
        doc.raw_document_xml
            .contains(&format!("<w:tcW w:w=\"{span_sum}\" w:type=\"dxa\"/>")),
        "expected colspan tcW={span_sum} in {}",
        doc.raw_document_xml
    );
}

#[test]
fn html_cell_inline_tags_and_ct_tblpr_order() {
    let html = concat!(
        "<table><tr>",
        "<td><b>b</b> <strong>s</strong> <i>i</i> <em>e</em> <u>u</u> ",
        "<s>x</s> <del>d</del> <strike>k</strike> ",
        "<code>fn()</code> x<sup>2</sup> H<sub>2</sub>O<br/>next</td>",
        "</tr></table>"
    );
    let mut ext = HtmlTableExtractor::new(MAX_HTML_TABLE_ROWS);
    ext.feed(html);
    let HtmlSeqItem::Table { rows, .. } = &ext.sequence[0] else {
        panic!("expected table");
    };
    let cell = &rows[0][0];
    assert!(cell.runs.iter().any(|r| r.bold && r.text.contains('b')));
    assert!(cell.runs.iter().any(|r| r.bold && r.text.contains('s')));
    assert!(cell.runs.iter().any(|r| r.italic && r.text.contains('i')));
    assert!(cell.runs.iter().any(|r| r.italic && r.text.contains('e')));
    assert!(
        cell.runs
            .iter()
            .any(|r| r.underline && r.text.contains('u'))
    );
    assert!(cell.runs.iter().any(|r| r.strike && r.text.contains('x')));
    assert!(cell.runs.iter().any(|r| r.strike && r.text.contains('d')));
    assert!(cell.runs.iter().any(|r| r.strike && r.text.contains('k')));
    assert!(cell.runs.iter().any(|r| r.code && r.text.contains("fn()")));
    assert!(
        cell.runs
            .iter()
            .any(|r| r.vert_align == Some(xml_writer::VertAlign::Superscript)
                && r.text.contains('2'))
    );
    assert!(
        cell.runs
            .iter()
            .any(|r| r.vert_align == Some(xml_writer::VertAlign::Subscript)
                && r.text.contains('2'))
    );

    let bytes = generate_docx_bytes(&[page(1, html)], None, None).unwrap();
    let doc = parse_docx_bytes(&bytes);
    let xml = &doc.raw_document_xml;
    assert!(xml.contains("<w:tblLayout w:type=\"fixed\"/>"));
    assert!(xml.contains(
        "<w:tblCellMar><w:top w:w=\"40\" w:type=\"dxa\"/><w:left w:w=\"80\" w:type=\"dxa\"/><w:bottom w:w=\"40\" w:type=\"dxa\"/><w:right w:w=\"80\" w:type=\"dxa\"/></w:tblCellMar>"
    ));
    let tbl_prs = direct_child_tags(xml, "w:tblPr");
    assert_subsequence_order(
        &tbl_prs[0],
        &[
            "w:tblStyle",
            "w:tblW",
            "w:tblBorders",
            "w:tblLayout",
            "w:tblCellMar",
        ],
    );
    assert!(xml.contains("<w:u w:val=\"single\"/>"));
    assert!(xml.contains("<w:vertAlign w:val=\"superscript\"/>"));
    assert!(xml.contains("<w:vertAlign w:val=\"subscript\"/>"));
    assert!(xml.contains("Consolas"));
}

#[test]
fn allowlisted_hyperlinks_rel_dedup_and_blocked_schemes() {
    use super::xml_writer::is_allowed_hyperlink_url;

    let over_limit = format!("https://example.com/{}", "a".repeat(2040));
    assert!(is_allowed_hyperlink_url("http://example.com/a?b=1&c=2"));
    assert!(is_allowed_hyperlink_url("HTTPS://EXAMPLE.ORG/doc"));
    assert!(is_allowed_hyperlink_url("mailto:user@example.com"));
    assert!(!is_allowed_hyperlink_url(""));
    assert!(!is_allowed_hyperlink_url("https://"));
    assert!(!is_allowed_hyperlink_url("mailto:"));
    assert!(!is_allowed_hyperlink_url("javascript:alert(1)"));
    assert!(!is_allowed_hyperlink_url("file:///C:/Windows/win.ini"));
    assert!(!is_allowed_hyperlink_url("data:text/html,hi"));
    assert!(!is_allowed_hyperlink_url("vbscript:msgbox(1)"));
    assert!(!is_allowed_hyperlink_url(r"\\server\share\file"));
    assert!(!is_allowed_hyperlink_url("https://example.com/a b"));
    assert!(!is_allowed_hyperlink_url("https://example.com/a\nb"));
    assert!(!is_allowed_hyperlink_url("https://example.com/\u{FFFE}"));
    assert!(!is_allowed_hyperlink_url("https://example.com/\u{FFFF}"));
    assert!(!is_allowed_hyperlink_url(&over_limit));

    let md = concat!(
        "[Query](http://example.com/p?a=1&b=2) ",
        "[Dup1](https://example.org/x) ",
        "[Dup2](https://example.org/x) ",
        "[Mail](mailto:hi@example.org) ",
        "[BadJS](javascript:alert(1)) ",
        "[BadFile](file:///etc/passwd) ",
        "[BadUNC](\\\\host\\share\\a)"
    );
    let bytes = generate_docx_bytes(&[page(1, md)], None, None).unwrap();
    let doc = parse_docx_bytes(&bytes);
    let mut archive = ZipArchive::new(Cursor::new(bytes.as_slice())).unwrap();
    let rels = read_zip_entry(&mut archive, "word/_rels/document.xml.rels");

    assert!(
        doc.styles_xml
            .contains("w:styleId=\"DefaultParagraphFont\"")
    );
    assert!(doc.styles_xml.contains("w:styleId=\"Hyperlink\""));
    assert!(doc.styles_xml.contains("0563C1"));

    assert_eq!(doc.raw_document_xml.matches("<w:hyperlink ").count(), 4);
    assert!(doc.raw_document_xml.contains("r:id=\"rId4\""));
    assert!(doc.raw_document_xml.contains("r:id=\"rId5\""));
    assert_eq!(doc.raw_document_xml.matches("r:id=\"rId5\"").count(), 2);
    assert!(doc.raw_document_xml.contains("r:id=\"rId6\""));

    assert!(rels.contains("Target=\"http://example.com/p?a=1&amp;b=2\" TargetMode=\"External\""));
    assert_eq!(rels.matches("https://example.org/x").count(), 1);
    assert!(rels.contains("Target=\"mailto:hi@example.org\" TargetMode=\"External\""));
    assert!(!rels.contains("javascript:"));
    assert!(!rels.contains("file:"));
    assert!(!rels.contains("host"));
    assert_eq!(rels.matches("TargetMode=\"External\"").count(), 3);

    assert!(doc.raw_document_xml.contains("BadJS"));
    assert!(doc.raw_document_xml.contains("BadFile"));
    assert!(doc.raw_document_xml.contains("BadUNC"));

    let r_prs = direct_child_tags(&doc.raw_document_xml, "w:rPr");
    assert_subsequence_order(&r_prs[0], &["w:rStyle", "w:color", "w:u"]);
}

#[test]
fn bare_scripts_emit_native_vert_align_and_preserve_currency() {
    let md = concat!(
        "Notes $^{4}$ and ${}_{2}$ and $^2$ and $_i$ and $^{\\text{st}}$ and $_{\\mathrm{eff}}$.\n\n",
        "Prices: $5-$10, $5.50-$10.00, $1,000-$2,000, $5\u{2013}$10 and ~not_sub~.\n\n",
        "<table><tr><td>Cell $^{4}$ ${}_{2}$ $^2$ $_i$</td></tr></table>"
    );
    let bytes = generate_docx_bytes(&[page(1, md)], None, None).unwrap();
    let doc = parse_docx_bytes(&bytes);
    let xml = &doc.raw_document_xml;

    assert!(
        !xml.contains("<m:oMath>"),
        "bare scripts must not use OMML: {xml}"
    );
    assert_eq!(
        xml.matches("<w:vertAlign w:val=\"superscript\"/>").count(),
        5
    );
    assert_eq!(xml.matches("<w:vertAlign w:val=\"subscript\"/>").count(), 5);
    assert_eq!(
        doc.paragraphs[0].text(),
        "Notes 4 and 2 and 2 and i and st and eff."
    );
    let prices_text = doc.paragraphs[1].text();
    assert!(prices_text.contains("$5-$10"), "got: {prices_text}");
    assert!(prices_text.contains("$5.50-$10.00"), "got: {prices_text}");
    assert!(prices_text.contains("$1,000-$2,000"), "got: {prices_text}");
    assert!(prices_text.contains("$5\u{2013}$10"), "got: {prices_text}");
    assert!(prices_text.contains("not_sub"), "got: {prices_text}");
    assert_eq!(doc.tables[0].rows[0].cells[0].text(), "Cell 4 2 2 i");

    let table_r_pr = direct_child_tags(xml, "w:rPr")
        .into_iter()
        .find(|tags| tags.iter().any(|t| t == "w:szCs") && tags.iter().any(|t| t == "w:vertAlign"))
        .expect("expected table cell run with w:szCs and w:vertAlign");
    assert_subsequence_order(&table_r_pr, &["w:sz", "w:szCs", "w:vertAlign"]);
}

#[test]
fn drawingml_images_embed_stored_media_strict_inline_order_and_shared_ids() {
    use crate::ocr::engine::{BlockAlignment, EmbeddedImageFormat, PageBlock};

    let fake_jpg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0xFF, 0xD9];
    let fake_png = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];

    let pages = vec![
        ExportPage {
            page_num: 1,
            markdown: "# Centered Title".into(),
            status: JobStatus::Success,
            blocks: vec![
                PageBlock::Markdown {
                    text: "# Centered Title".into(),
                    alignment: Some(BlockAlignment::Center),
                },
                PageBlock::Markdown {
                    text: "[Link](https://example.com)".into(),
                    alignment: None,
                },
                PageBlock::Image {
                    bytes: fake_jpg.clone(),
                    format: EmbeddedImageFormat::Jpeg,
                    width_px: 2000, // base 19_050_000 > MAX_IMG_WIDTH_EMU (5_731_510)
                    height_px: 1000,
                    alt: "Wide \"Figure\" & <1>\x01".into(),
                },
                PageBlock::Image {
                    bytes: fake_png.clone(),
                    format: EmbeddedImageFormat::Png,
                    width_px: 0, // degenerate clamps to 1 EMU
                    height_px: 0,
                    alt: "Tiny".into(),
                },
            ],
        },
        // Image-only page (empty markdown, non-empty blocks) must NOT be skipped
        ExportPage {
            page_num: 2,
            markdown: String::new(),
            status: JobStatus::Success,
            blocks: vec![PageBlock::Image {
                bytes: fake_jpg.clone(),
                format: EmbeddedImageFormat::Jpeg,
                width_px: 100,
                height_px: 50,
                alt: "Page 2 Figure".into(),
            }],
        },
    ];

    let bytes = generate_docx_bytes(&pages, None, None).unwrap();
    let doc = parse_docx_bytes(&bytes);
    let mut archive = ZipArchive::new(Cursor::new(bytes.as_slice())).unwrap();

    // Media stored uncompressed with exact bytes
    {
        let mut f1 = archive
            .by_name("word/media/image1.jpg")
            .expect("image1.jpg");
        assert_eq!(f1.compression(), zip::CompressionMethod::Stored);
        let mut out = Vec::new();
        f1.read_to_end(&mut out).unwrap();
        assert_eq!(out, fake_jpg);
    }
    {
        let mut f2 = archive
            .by_name("word/media/image2.png")
            .expect("image2.png");
        assert_eq!(f2.compression(), zip::CompressionMethod::Stored);
        let mut out = Vec::new();
        f2.read_to_end(&mut out).unwrap();
        assert_eq!(out, fake_png);
    }
    assert!(archive.by_name("word/media/image3.jpg").is_ok());

    let content_types = read_zip_entry(&mut archive, "[Content_Types].xml");
    assert!(content_types.contains("Extension=\"jpg\" ContentType=\"image/jpeg\""));
    assert!(content_types.contains("Extension=\"png\" ContentType=\"image/png\""));

    let rels = read_zip_entry(&mut archive, "word/_rels/document.xml.rels");
    assert!(rels.contains(
        "Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"media/image1.jpg\"/>"
    ));
    assert!(rels.contains("Target=\"media/image2.png\"/>"));
    assert!(rels.contains("Target=\"media/image3.jpg\"/>"));
    assert_eq!(rels.matches("TargetMode=\"External\"").count(), 1);
    // Shared rId allocator: hyperlink rId4, images rId5/rId6/rId7
    assert!(rels.contains("Id=\"rId4\""));
    assert!(rels.contains("Id=\"rId5\""));
    assert!(rels.contains("Id=\"rId6\""));
    assert!(rels.contains("Id=\"rId7\""));

    let xml = &doc.raw_document_xml;
    assert!(xml.contains(
        "xmlns:wp=\"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing\""
    ));
    assert!(xml.contains("xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\""));
    assert!(xml.contains("xmlns:pic=\"http://schemas.openxmlformats.org/drawingml/2006/picture\""));

    // Page break between page 1 and image-only page 2
    assert_eq!(xml.matches("<w:br w:type=\"page\"/>").count(), 1);

    // Centered heading emits w:jc center in CT_PPr
    assert_eq!(doc.paragraphs[0].jc.as_deref(), Some("center"));
    assert_eq!(doc.paragraphs[0].text(), "Centered Title");
    let first_p_pr = direct_child_tags(xml, "w:pPr")[0].clone();
    assert_subsequence_order(&first_p_pr, &["w:pStyle", "w:spacing", "w:jc"]);

    // Strict CT_Inline child sequence
    let inlines = direct_child_tags(xml, "wp:inline");
    assert_eq!(inlines.len(), 3);
    for inline_children in &inlines {
        assert_eq!(
            inline_children,
            &vec![
                "wp:extent",
                "wp:effectExtent",
                "wp:docPr",
                "wp:cNvGraphicFramePr",
                "a:graphic",
            ]
        );
    }

    // Check docPr ids are unique and >= 1, and EMU clamping matches a:ext == wp:extent
    let mut reader = Reader::from_str(xml);
    let mut docpr_ids = Vec::new();
    let mut docpr_descrs = Vec::new();
    let mut cnvpr_descrs = Vec::new();
    let mut wp_extents = Vec::new();
    let mut a_exts = Vec::new();
    loop {
        match reader.read_event() {
            Ok(XmlEvent::Empty(ref e)) => match e.name().as_ref() {
                "wp:docPr" => {
                    let id: u32 = e
                        .attributes()
                        .flatten()
                        .find(|a| a.key.as_ref() == "id")
                        .unwrap()
                        .value
                        .as_ref()
                        .parse()
                        .unwrap();
                    docpr_ids.push(id);
                    let descr = e
                        .attributes()
                        .flatten()
                        .find(|a| a.key.as_ref() == "descr")
                        .unwrap()
                        .normalized_value(quick_xml::XmlVersion::default())
                        .unwrap()
                        .into_owned();
                    docpr_descrs.push(descr);
                }
                "pic:cNvPr" => {
                    let descr = e
                        .attributes()
                        .flatten()
                        .find(|a| a.key.as_ref() == "descr")
                        .unwrap()
                        .normalized_value(quick_xml::XmlVersion::default())
                        .unwrap()
                        .into_owned();
                    cnvpr_descrs.push(descr);
                }
                "wp:extent" | "a:ext" => {
                    let cx: u64 = e
                        .attributes()
                        .flatten()
                        .find(|a| a.key.as_ref() == "cx")
                        .unwrap()
                        .value
                        .as_ref()
                        .parse()
                        .unwrap();
                    let cy: u64 = e
                        .attributes()
                        .flatten()
                        .find(|a| a.key.as_ref() == "cy")
                        .unwrap()
                        .value
                        .as_ref()
                        .parse()
                        .unwrap();
                    if e.name().as_ref() == "wp:extent" {
                        wp_extents.push((cx, cy));
                    } else {
                        a_exts.push((cx, cy));
                    }
                }
                _ => {}
            },
            Ok(XmlEvent::Eof) => break,
            Err(e) => panic!("malformed xml: {e}"),
            _ => {}
        }
    }
    assert_eq!(docpr_ids, vec![1, 2, 3]);
    let expected_descrs = vec![
        "Wide \"Figure\" & <1>".to_string(),
        "Tiny".to_string(),
        "Page 2 Figure".to_string(),
    ];
    assert_eq!(docpr_descrs, expected_descrs);
    assert_eq!(cnvpr_descrs, expected_descrs);
    assert_eq!(wp_extents, a_exts);
    assert_eq!(wp_extents[0], (MAX_IMG_WIDTH_EMU, 2_865_755));
    assert_eq!(wp_extents[1], (1, 1));
    assert_eq!(wp_extents[2], (952_500, 476_250));
}
