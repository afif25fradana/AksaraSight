use std::fs;
use std::path::PathBuf;

use aksarasight_lib::ocr::docx_export::{ExportPage, generate_docx_bytes};
use aksarasight_lib::ocr::engine::JobStatus;
use aksarasight_lib::ocr::formatter::convert_otsl_to_html;

#[test]
fn generate_word_verification_fixtures() {
    let Ok(dir_str) = std::env::var("AKSARASIGHT_WORD_FIXTURES_DIR") else {
        return;
    };
    let dir = PathBuf::from(dir_str);
    fs::create_dir_all(&dir).expect("create fixtures dir");

    // 1. 01_multipage_features.docx
    let multipage = vec![
        ExportPage {
            page_num: 1,
            markdown: "# Main Title\n\n## Sub Section\n\n### Detail Level\n\n\
                       Run `cli.main` with **bold**, *italic*, and ~~strike~~.\n\n\
                       ---\n\n\
                       Inline formula: $E = mc^2$ and ![diagram](flow.png)."
                .to_string(),
            status: JobStatus::Success,
        },
        ExportPage {
            page_num: 2,
            markdown: "- Bullet 1\n  - Nested Bullet\n- Bullet 2\n\n\
                       1. Ordered 1\n   1. Nested Ordered\n2. Ordered 2\n\n\
                       ```rust\nfn main() {\n    println!(\"hi\");\n}\n```\n\n\
                       > Supervised by Region Admin."
                .to_string(),
            status: JobStatus::Success,
        },
        ExportPage {
            page_num: 3,
            markdown: "Final page paragraph.\n\n$$\\sum_{i=1}^n x_i = X$$".to_string(),
            status: JobStatus::Success,
        },
    ];
    let bytes_1 = generate_docx_bytes(&multipage, None, None).expect("generate fixture 01");
    fs::write(dir.join("01_multipage_features.docx"), bytes_1).expect("write fixture 01");

    // 2. 02_otsl_merged_tables.docx
    let peserta_otsl = "No<fcel>Peserta<fcel>Jumlah<lcel><fcel>Total<fcel>Keterangan<nl>\
                        <ucel><ucel><fcel>Lk<fcel>Pr<ucel><ucel><nl>\
                        <fcel>1<fcel>Siswa<fcel>12<fcel>15<fcel>27<fcel>Aktif<nl>\
                        <fcel>2<fcel>Guru<fcel>3<fcel>5<fcel>8<fcel>Hadir<nl>";
    let komponen_rows: String = (1..=15)
        .map(|idx| format!("<fcel>{idx}<fcel>Komponen {idx}<fcel>✓<ecel><ecel><fcel>Baik<ecel><nl>"))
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
        },
        ExportPage {
            page_num: 2,
            markdown: convert_otsl_to_html(&komponen_otsl),
            status: JobStatus::Success,
        },
    ];
    let bytes_2 = generate_docx_bytes(&otsl_pages, None, None).expect("generate fixture 02");
    fs::write(dir.join("02_otsl_merged_tables.docx"), bytes_2).expect("write fixture 02");

    // 3. 03_clamped_wide_hostile.docx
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
    }];
    let bytes_3 = generate_docx_bytes(&clamped_pages, None, None).expect("generate fixture 03");
    fs::write(dir.join("03_clamped_wide_hostile.docx"), bytes_3).expect("write fixture 03");
}
