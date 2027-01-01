use std::fs;
use std::io::{Cursor, Read};
use std::path::PathBuf;

use aksarasight_lib::ocr::docx_export::{ExportPage, generate_docx_bytes};
use aksarasight_lib::ocr::engine::{BlockAlignment, EmbeddedImageFormat, JobStatus, PageBlock};
use aksarasight_lib::ocr::formatter::convert_otsl_to_html;
use aksarasight_lib::ocr::pdf_pipeline::rgb_to_jpeg_bytes;
use image::{Rgb, RgbImage};
use quick_xml::Reader;
use quick_xml::events::Event as XmlEvent;
use zip::ZipArchive;

const REQUIRED_OOXML_PARTS: &[&str] = &[
    "[Content_Types].xml",
    "_rels/.rels",
    "word/_rels/document.xml.rels",
    "word/styles.xml",
    "word/numbering.xml",
    "word/settings.xml",
    "word/document.xml",
];

fn validate_docx_fixture(name: &str, bytes: &[u8], expected_markers: &[&str]) {
    let mut archive =
        ZipArchive::new(Cursor::new(bytes)).unwrap_or_else(|e| panic!("{name}: invalid ZIP: {e}"));
    for part in REQUIRED_OOXML_PARTS {
        assert!(
            archive.by_name(part).is_ok(),
            "{name}: missing required OOXML part {part}"
        );
    }

    let mut document_xml = String::new();
    archive
        .by_name("word/document.xml")
        .expect("word/document.xml")
        .read_to_string(&mut document_xml)
        .expect("read word/document.xml");

    let mut reader = Reader::from_str(&document_xml);
    let mut tag_stack: Vec<String> = Vec::new();
    let mut in_body = false;
    let mut saw_sect_pr = false;
    let mut saw_para_before_sect_pr = false;
    let mut in_w_t = false;
    let mut plain_text = String::new();

    loop {
        match reader.read_event() {
            Ok(XmlEvent::Start(ref e)) => {
                let tag = e.name().as_ref().to_owned();
                if tag == "w:body" {
                    in_body = true;
                } else if in_body && tag == "w:p" && !saw_sect_pr {
                    saw_para_before_sect_pr = true;
                } else if in_body && tag == "w:sectPr" {
                    saw_sect_pr = true;
                } else if tag == "w:t" {
                    in_w_t = true;
                }
                tag_stack.push(tag);
            }
            Ok(XmlEvent::Text(ref e)) if in_w_t => {
                plain_text.push_str(e);
            }
            Ok(XmlEvent::Empty(ref e)) => {
                let qname = e.name();
                let tag = qname.as_ref();
                if in_body && tag == "w:p" && !saw_sect_pr {
                    saw_para_before_sect_pr = true;
                } else if in_body && tag == "w:sectPr" {
                    saw_sect_pr = true;
                }
            }
            Ok(XmlEvent::End(ref e)) => {
                let qname = e.name();
                let tag = qname.as_ref();
                let open = tag_stack
                    .pop()
                    .unwrap_or_else(|| panic!("{name}: unexpected closing tag </{tag}>"));
                assert_eq!(open, tag, "{name}: mismatched XML tag <{open}> vs </{tag}>");
                if tag == "w:body" {
                    in_body = false;
                } else if tag == "w:t" {
                    in_w_t = false;
                }
            }
            Ok(XmlEvent::Eof) => break,
            Err(err) => panic!("{name}: malformed word/document.xml: {err}"),
            _ => {}
        }
    }

    assert!(
        tag_stack.is_empty(),
        "{name}: unclosed XML tags: {tag_stack:?}"
    );
    assert!(saw_sect_pr, "{name}: missing <w:sectPr> in <w:body>");
    assert!(
        saw_para_before_sect_pr,
        "{name}: expected at least one <w:p> before <w:sectPr> in <w:body>"
    );

    for marker in expected_markers {
        assert!(
            document_xml.contains(marker) || plain_text.contains(marker),
            "{name}: missing expected marker {marker:?}"
        );
    }
}

#[test]
fn generate_word_verification_fixtures() {
    let multipage = vec![
        ExportPage {
            page_num: 1,
            markdown: "# Main Title\n\n## Sub Section\n\n### Detail Level\n\n\
                       Run `cli.main` with **bold**, *italic*, and ~~strike~~.\n\n\
                       ---\n\n\
                       Inline formula: $E = mc^2$ and ![diagram](flow.png)."
                .to_string(),
            status: JobStatus::Success,
            blocks: Vec::new(),
        },
        ExportPage {
            page_num: 2,
            markdown: "- Bullet 1\n  - Nested Bullet\n- Bullet 2\n\n\
                       1. Ordered 1\n   1. Nested Ordered\n2. Ordered 2\n\n\
                       ```rust\nfn main() {\n    println!(\"hi\");\n}\n```\n\n\
                       > Supervised by Region Admin."
                .to_string(),
            status: JobStatus::Success,
            blocks: Vec::new(),
        },
        ExportPage {
            page_num: 3,
            markdown: "Final page paragraph.\n\n$$\\sum_{i=1}^n x_i = X$$".to_string(),
            status: JobStatus::Success,
            blocks: Vec::new(),
        },
    ];
    let bytes_1 = generate_docx_bytes(&multipage, None, None).expect("generate fixture 01");
    validate_docx_fixture(
        "01_multipage_features.docx",
        &bytes_1,
        &[
            "Main Title",
            "cli.main",
            "Nested Bullet",
            "Supervised by Region Admin.",
            "Final page paragraph.",
            "<w:br w:type=\"page\"/>",
        ],
    );

    let peserta_otsl = "No<fcel>Peserta<fcel>Jumlah<lcel><fcel>Total<fcel>Keterangan<nl>\
                        <ucel><ucel><fcel>Lk<fcel>Pr<ucel><ucel><nl>\
                        <fcel>1<fcel>Siswa<fcel>12<fcel>15<fcel>27<fcel>Aktif<nl>\
                        <fcel>2<fcel>Guru<fcel>3<fcel>5<fcel>8<fcel>Hadir<nl>";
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
    let otsl_pages = vec![
        ExportPage {
            page_num: 1,
            markdown: convert_otsl_to_html(peserta_otsl),
            status: JobStatus::Success,
            blocks: Vec::new(),
        },
        ExportPage {
            page_num: 2,
            markdown: convert_otsl_to_html(&komponen_otsl),
            status: JobStatus::Success,
            blocks: Vec::new(),
        },
    ];
    let bytes_2 = generate_docx_bytes(&otsl_pages, None, None).expect("generate fixture 02");
    validate_docx_fixture(
        "02_otsl_merged_tables.docx",
        &bytes_2,
        &[
            "<w:tbl>",
            "<w:gridSpan",
            "<w:vMerge",
            "Peserta",
            "Komponen 15",
        ],
    );

    let cells_65: String = (0..65).map(|i| format!("<td>C{i}</td>")).collect();
    let wide_html = format!("<table><tr>{cells_65}</tr></table>");
    let hostile_html = "<table>\n\
                        <tr><th colspan=\"100000\" rowspan=\"-5\">Header</th><th colspan=\"invalid\">Col2</th></tr>\n\
                        <tr><td rowspan=\"2\">Tall</td><td>Cell1</td><td>Cell2</td></tr>\n\
                        <tr><td colspan=\"3\">Wide</td></tr>\n\
                        </table>";
    let clamped_pages = vec![ExportPage {
        page_num: 1,
        markdown: format!("{wide_html}\n\n{hostile_html}"),
        status: JobStatus::Success,
        blocks: Vec::new(),
    }];
    let bytes_3 = generate_docx_bytes(&clamped_pages, None, None).expect("generate fixture 03");
    validate_docx_fixture(
        "03_clamped_wide_hostile.docx",
        &bytes_3,
        &[
            "<w:tbl>",
            "[Table truncated: 2 columns omitted to fit document limits]",
            "Header",
            "Tall",
            "Wide",
        ],
    );

    let omml_pages = vec![ExportPage {
        page_num: 1,
        markdown: "Inline OCR math: \\( l_{rate} = d_{\\text{model}}^{-0.5} \\) and currency $5.50-$10.00.\n\n\
                   \\[\\sum_{i=1}^{n} \\frac{x_i}{n}\\]\n\n\
                   <table><tr><th>Symbol</th><th>Price</th></tr>\
                   <tr><td>\\(d_k\\)</td><td>$1,000-$2,000</td></tr></table>"
            .to_string(),
        status: JobStatus::Success,
        blocks: Vec::new(),
    }];
    let bytes_4 = generate_docx_bytes(&omml_pages, None, None).expect("generate fixture 04");
    validate_docx_fixture(
        "04_omml_math_and_currency.docx",
        &bytes_4,
        &[
            "xmlns:m=\"http://schemas.openxmlformats.org/officeDocument/2006/math\"",
            "<m:oMath>",
            "<m:oMathPara>",
            "<m:rPr><m:nor/></m:rPr><w:rPr>",
            "$5.50-$10.00",
            "$1,000-$2,000",
        ],
    );

    let mut sample_img = RgbImage::new(16, 16);
    for (x, y, p) in sample_img.enumerate_pixels_mut() {
        *p = Rgb([(x * 15) as u8, (y * 15) as u8, 128]);
    }
    let sample_jpeg = rgb_to_jpeg_bytes(&sample_img, 85).expect("encode 16x16 JPEG fixture");

    let rich_pages = vec![
        ExportPage {
            page_num: 1,
            markdown: String::new(),
            status: JobStatus::Success,
            blocks: vec![
                PageBlock::Markdown {
                    text: "# Rich v2.3.0 Verification".to_string(),
                    alignment: Some(BlockAlignment::Center),
                },
                PageBlock::Markdown {
                    text: "See [AksaraSight Docs](https://example.org/docs?a=1&b=2) with bare scripts $^{4}$ and $_{2}$.\n\n\
                           <table><tr><th>Item</th><th>Note</th></tr>\
                           <tr><td><b>Bold</b> <i>Italic</i> <u>Under</u></td><td>X<sup>2</sup> + H<sub>2</sub>O</td></tr></table>\n\n\
                           Inline substack: $W_i^K \\in \\mathbb{R}^{d_{\\substack{\\text{model}}} \\times d_k}$\n\n\
                           $$\\sum_{\\substack{0 \\le i \\le m \\\\ 0 < j < n}} P(i, j)$$"
                        .to_string(),
                    alignment: None,
                },
                PageBlock::Image {
                    bytes: sample_jpeg.clone(),
                    format: EmbeddedImageFormat::Jpeg,
                    width_px: 16,
                    height_px: 16,
                    alt: "Figure 1".to_string(),
                },
            ],
        },
        ExportPage {
            page_num: 2,
            markdown: String::new(),
            status: JobStatus::Success,
            blocks: vec![PageBlock::Image {
                bytes: sample_jpeg,
                format: EmbeddedImageFormat::Jpeg,
                width_px: 16,
                height_px: 16,
                alt: "Figure 2".to_string(),
            }],
        },
    ];
    let bytes_5 = generate_docx_bytes(&rich_pages, None, None).expect("generate fixture 05");
    validate_docx_fixture(
        "05_v230_rich_features.docx",
        &bytes_5,
        &[
            "Rich v2.3.0 Verification",
            "w:jc w:val=\"center\"",
            "<w:hyperlink ",
            "<w:vertAlign w:val=\"superscript\"/>",
            "<w:vertAlign w:val=\"subscript\"/>",
            "<w:tbl>",
            "<m:oMath>",
            "<m:oMathPara>",
            "<wp:inline",
            "<w:br w:type=\"page\"/>",
        ],
    );

    if let Ok(dir_str) = std::env::var("AKSARASIGHT_WORD_FIXTURES_DIR") {
        let dir = PathBuf::from(dir_str);
        fs::create_dir_all(&dir).expect("create fixtures dir");
        fs::write(dir.join("01_multipage_features.docx"), &bytes_1).expect("write fixture 01");
        fs::write(dir.join("02_otsl_merged_tables.docx"), &bytes_2).expect("write fixture 02");
        fs::write(dir.join("03_clamped_wide_hostile.docx"), &bytes_3).expect("write fixture 03");
        fs::write(dir.join("04_omml_math_and_currency.docx"), &bytes_4).expect("write fixture 04");
        fs::write(dir.join("05_v230_rich_features.docx"), &bytes_5).expect("write fixture 05");
    }
}
