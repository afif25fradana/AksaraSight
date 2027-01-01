use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::State;

use crate::commands::AppState;
use crate::ocr::docx_export::generate_docx_bytes_with_options;
use crate::ocr::formatter::{sanitize_filename_stem, write_bytes_atomic, write_markdown_atomic};
use crate::ocr::queue::DocumentRegistry;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExportFormat {
    Md,
    Docx,
}

pub fn strip_export_extension(file_name: &str, format: ExportFormat) -> &str {
    let trimmed = file_name.trim();
    let ext = match format {
        ExportFormat::Md => ".md",
        ExportFormat::Docx => ".docx",
    };
    match trimmed.len().checked_sub(ext.len()) {
        Some(idx)
            if trimmed
                .get(idx..)
                .is_some_and(|s| s.eq_ignore_ascii_case(ext)) =>
        {
            &trimmed[..idx]
        }
        _ => trimmed,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportOptions {
    pub page_number: Option<u32>,
    pub include_page_breaks: bool,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            page_number: None,
            include_page_breaks: true,
        }
    }
}

pub fn export_document_inner(
    registry: &DocumentRegistry,
    doc_id: &str,
    format: ExportFormat,
    dest_path: &Path,
) -> Result<PathBuf, String> {
    export_document_with_options(
        registry,
        doc_id,
        format,
        dest_path,
        ExportOptions::default(),
    )
}

pub fn export_document_with_options(
    registry: &DocumentRegistry,
    doc_id: &str,
    format: ExportFormat,
    dest_path: &Path,
    options: ExportOptions,
) -> Result<PathBuf, String> {
    if options.page_number == Some(0) {
        return Err("Page number must be >= 1".to_string());
    }
    let raw_str = dest_path.to_string_lossy();
    if dest_path.as_os_str().is_empty() || raw_str.trim().is_empty() {
        return Err("Destination path cannot be empty".to_string());
    }
    if raw_str.ends_with('/') || raw_str.ends_with('\\') || dest_path.is_dir() {
        return Err("Destination path must include a file name, not a directory".to_string());
    }
    let raw_file_name = dest_path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| "Destination path must include a valid UTF-8 file name".to_string())?;

    let raw_stem = strip_export_extension(raw_file_name, format);
    let safe_stem = sanitize_filename_stem(raw_stem);
    let ext = match format {
        ExportFormat::Md => "md",
        ExportFormat::Docx => "docx",
    };
    let file_name = format!("{safe_stem}.{ext}");
    let sanitized_path = match dest_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(file_name),
        _ => PathBuf::from(file_name),
    };

    match format {
        ExportFormat::Md => {
            let (_name, markdown) = registry
                .get_export_markdown_scoped(
                    doc_id,
                    options.page_number,
                    options.include_page_breaks,
                )
                .ok_or_else(|| format!("Document '{doc_id}' not found"))?;
            if markdown.trim().is_empty() {
                return Err("No extracted text available to export".to_string());
            }
            write_markdown_atomic(&sanitized_path, &markdown)
                .map_err(|e| format!("Failed to write Markdown file: {e}"))?;
        }
        ExportFormat::Docx => {
            let (_name, pages) = registry
                .get_export_pages_scoped(doc_id, options.page_number)
                .ok_or_else(|| format!("Document '{doc_id}' not found"))?;
            if pages.is_empty() {
                return Err("No extracted text available to export".to_string());
            }
            let bytes =
                generate_docx_bytes_with_options(&pages, None, None, options.include_page_breaks)
                    .map_err(|e| format!("Failed to generate Word document: {e}"))?;
            write_bytes_atomic(&sanitized_path, &bytes)
                .map_err(|e| format!("Failed to write Word document: {e}"))?;
        }
    }

    Ok(sanitized_path)
}

#[tauri::command]
pub async fn export_document(
    doc_id: String,
    format: ExportFormat,
    dest_path: String,
    page_number: Option<u32>,
    include_page_breaks: Option<bool>,
    state: State<'_, AppState>,
) -> Result<String, String> {
    if page_number == Some(0) {
        return Err("Page number must be >= 1".to_string());
    }
    let options = ExportOptions {
        page_number,
        include_page_breaks: include_page_breaks.unwrap_or(true),
    };
    let registry = Arc::clone(&state.registry);
    tokio::task::spawn_blocking(move || {
        let written = export_document_with_options(
            &registry,
            &doc_id,
            format,
            Path::new(&dest_path),
            options,
        )?;
        Ok(written.to_string_lossy().to_string())
    })
    .await
    .map_err(|e| format!("Export task failed: {e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ocr::engine::{JobStatus, PageResult};
    use crate::ocr::queue::{QueueDocStatus, StoredDocument};
    use crate::settings::PromptMode;
    use std::collections::HashMap;
    use tempfile::tempdir;
    use tokio_util::sync::CancellationToken;

    fn seed_doc(registry: &DocumentRegistry, id: &str, markdown: &str) {
        let mut pages_data = HashMap::new();
        if !markdown.is_empty() {
            pages_data.insert(
                1,
                PageResult {
                    page_num: 1,
                    markdown: markdown.to_string(),
                    latency: 0.2,
                    status: JobStatus::Success,
                    error: None,
                    truncated: false,
                    tokens: Some(12),
                    blocks: Vec::new(),
                },
            );
        }
        registry.insert(StoredDocument {
            id: id.to_string(),
            name: "sample.pdf".to_string(),
            path: PathBuf::from(r"C:\docs\sample.pdf"),
            page_count: 1,
            size_label: "1.0 KB".to_string(),
            status: QueueDocStatus::Done,
            status_note: None,
            prompt_mode: PromptMode::Text,
            dpi: 100,
            pages_data,
            cancel_token: CancellationToken::new(),
        });
    }

    #[test]
    fn exports_markdown_atomically_and_sanitizes_reserved_names() {
        let dir = tempdir().unwrap();
        let registry = DocumentRegistry::new();
        seed_doc(&registry, "doc-1", "# Title\n\nBody text");

        let requested = dir.path().join("CON.md");
        let written =
            export_document_inner(&registry, "doc-1", ExportFormat::Md, &requested).unwrap();
        assert_eq!(written, dir.path().join("_CON.md"));
        assert_eq!(
            std::fs::read_to_string(&written).unwrap(),
            "# Title\n\nBody text"
        );
    }

    #[test]
    fn exports_docx_atomically_and_rejects_missing_or_empty_docs() {
        let dir = tempdir().unwrap();
        let registry = DocumentRegistry::new();
        seed_doc(&registry, "doc-empty", "");
        seed_doc(&registry, "doc-ok", "# Title\n\nContent");

        let written = export_document_inner(
            &registry,
            "doc-ok",
            ExportFormat::Docx,
            &dir.path().join("report.v2.DOCX"),
        )
        .unwrap();
        assert_eq!(written, dir.path().join("report.v2.docx"));
        let bytes = std::fs::read(&written).unwrap();
        assert!(bytes.starts_with(b"PK\x03\x04"));

        let reserved = export_document_inner(
            &registry,
            "doc-ok",
            ExportFormat::Docx,
            &dir.path().join("CON.docx"),
        )
        .unwrap();
        assert_eq!(reserved, dir.path().join("_CON.docx"));

        for fmt in [ExportFormat::Md, ExportFormat::Docx] {
            let empty_err =
                export_document_inner(&registry, "doc-empty", fmt, &dir.path().join("empty"))
                    .unwrap_err();
            assert!(empty_err.contains("No extracted text"));

            let missing_err =
                export_document_inner(&registry, "missing", fmt, &dir.path().join("missing"))
                    .unwrap_err();
            assert!(missing_err.contains("not found"));
        }
    }

    #[test]
    fn strip_export_extension_strips_target_extension_case_insensitively() {
        assert_eq!(
            strip_export_extension("report.v2.md", ExportFormat::Md),
            "report.v2"
        );
        assert_eq!(
            strip_export_extension("REPORT.MD", ExportFormat::Md),
            "REPORT"
        );
        assert_eq!(
            strip_export_extension("report.v2.docx", ExportFormat::Md),
            "report.v2.docx"
        );
        assert_eq!(
            strip_export_extension("report.v2.DOCX", ExportFormat::Docx),
            "report.v2"
        );
        assert_eq!(
            strip_export_extension("  draft.docx  ", ExportFormat::Docx),
            "draft"
        );
        assert_eq!(
            strip_export_extension("report.v2.md", ExportFormat::Docx),
            "report.v2.md"
        );
    }

    #[test]
    fn preserves_multi_dot_stems_sanitizes_dotted_reserved_and_rejects_invalid_paths() {
        let dir = tempdir().unwrap();
        let registry = DocumentRegistry::new();
        seed_doc(&registry, "doc-1", "# Report");

        let w1 = export_document_inner(
            &registry,
            "doc-1",
            ExportFormat::Md,
            &dir.path().join("report.v2"),
        )
        .unwrap();
        assert_eq!(w1, dir.path().join("report.v2.md"));

        let w2 = export_document_inner(
            &registry,
            "doc-1",
            ExportFormat::Md,
            &dir.path().join("report.v2.md"),
        )
        .unwrap();
        assert_eq!(w2, dir.path().join("report.v2.md"));

        let w3 = export_document_inner(
            &registry,
            "doc-1",
            ExportFormat::Md,
            &dir.path().join("REPORT.MD"),
        )
        .unwrap();
        assert_eq!(w3, dir.path().join("REPORT.md"));

        let w4 = export_document_inner(
            &registry,
            "doc-1",
            ExportFormat::Md,
            &dir.path().join("CON.2026.md"),
        )
        .unwrap();
        assert_eq!(w4, dir.path().join("_CON.2026.md"));

        let w5 = export_document_inner(
            &registry,
            "doc-1",
            ExportFormat::Md,
            &dir.path().join("LPT\u{00B3}.md"),
        )
        .unwrap();
        assert_eq!(w5, dir.path().join("_LPT\u{00B3}.md"));

        let w6 = export_document_inner(
            &registry,
            "doc-1",
            ExportFormat::Md,
            &dir.path().join("draft... .md"),
        )
        .unwrap();
        assert_eq!(w6, dir.path().join("draft.md"));

        for invalid in [
            Path::new(""),
            Path::new("   "),
            Path::new(r"C:\exports\"),
            dir.path(),
            Path::new("."),
            Path::new(".."),
        ] {
            let err =
                export_document_inner(&registry, "doc-1", ExportFormat::Md, invalid).unwrap_err();
            assert!(!err.is_empty());
        }
    }

    #[test]
    fn export_document_with_options_supports_scoped_pages_page_breaks_and_validation() {
        use std::io::Read;
        use zip::ZipArchive;

        let dir = tempdir().unwrap();
        let registry = DocumentRegistry::new();

        let mut pages_data = HashMap::new();
        pages_data.insert(
            1,
            PageResult {
                page_num: 1,
                markdown: "Alpha page".to_string(),
                latency: 0.2,
                status: JobStatus::Success,
                error: None,
                truncated: false,
                tokens: Some(10),
                blocks: Vec::new(),
            },
        );
        pages_data.insert(
            2,
            PageResult {
                page_num: 2,
                markdown: "Beta page".to_string(),
                latency: 0.2,
                status: JobStatus::Success,
                error: None,
                truncated: false,
                tokens: Some(10),
                blocks: Vec::new(),
            },
        );
        pages_data.insert(
            3,
            PageResult {
                page_num: 3,
                markdown: "Failed page".to_string(),
                latency: 0.2,
                status: JobStatus::Failed,
                error: Some("ocr error".to_string()),
                truncated: false,
                tokens: None,
                blocks: Vec::new(),
            },
        );
        registry.insert(StoredDocument {
            id: "doc-multi".to_string(),
            name: "multi.pdf".to_string(),
            path: PathBuf::from(r"C:\docs\multi.pdf"),
            page_count: 3,
            size_label: "2.0 KB".to_string(),
            status: QueueDocStatus::Truncated,
            status_note: Some("Page 3 failed".to_string()),
            prompt_mode: PromptMode::Text,
            dpi: 100,
            pages_data,
            cancel_token: CancellationToken::new(),
        });

        let read_docx_xml = |path: &Path| -> String {
            let bytes = std::fs::read(path).unwrap();
            let mut archive = ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
            let mut file = archive.by_name("word/document.xml").unwrap();
            let mut xml = String::new();
            file.read_to_string(&mut xml).unwrap();
            xml
        };

        let md_scoped = export_document_with_options(
            &registry,
            "doc-multi",
            ExportFormat::Md,
            &dir.path().join("page2.md"),
            ExportOptions {
                page_number: Some(2),
                include_page_breaks: true,
            },
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(&md_scoped).unwrap(), "Beta page");

        let md_no_breaks = export_document_with_options(
            &registry,
            "doc-multi",
            ExportFormat::Md,
            &dir.path().join("all_no_breaks.md"),
            ExportOptions {
                page_number: None,
                include_page_breaks: false,
            },
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(&md_no_breaks).unwrap(),
            "Alpha page\n\nBeta page"
        );

        let docx_no_breaks = export_document_with_options(
            &registry,
            "doc-multi",
            ExportFormat::Docx,
            &dir.path().join("all_no_breaks.docx"),
            ExportOptions {
                page_number: None,
                include_page_breaks: false,
            },
        )
        .unwrap();
        let xml_no_breaks = read_docx_xml(&docx_no_breaks);
        assert!(xml_no_breaks.contains("Alpha page"));
        assert!(xml_no_breaks.contains("Beta page"));
        assert!(!xml_no_breaks.contains("<w:br w:type=\"page\"/>"));
        assert!(!xml_no_breaks.contains("[Notice:"));
        assert!(!xml_no_breaks.contains("Page 3 failed"));

        let docx_scoped = export_document_with_options(
            &registry,
            "doc-multi",
            ExportFormat::Docx,
            &dir.path().join("page2.docx"),
            ExportOptions {
                page_number: Some(2),
                include_page_breaks: true,
            },
        )
        .unwrap();
        let xml_scoped = read_docx_xml(&docx_scoped);
        assert!(xml_scoped.contains("Beta page"));
        assert!(!xml_scoped.contains("Alpha page"));
        assert!(!xml_scoped.contains("<w:br w:type=\"page\"/>"));
        assert!(!xml_scoped.contains("Page 3 failed"));

        for fmt in [ExportFormat::Md, ExportFormat::Docx] {
            let zero_err = export_document_with_options(
                &registry,
                "doc-multi",
                fmt,
                &dir.path().join("zero"),
                ExportOptions {
                    page_number: Some(0),
                    include_page_breaks: true,
                },
            )
            .unwrap_err();
            assert_eq!(zero_err, "Page number must be >= 1");

            let failed_page_err = export_document_with_options(
                &registry,
                "doc-multi",
                fmt,
                &dir.path().join("failed_page"),
                ExportOptions {
                    page_number: Some(3),
                    include_page_breaks: true,
                },
            )
            .unwrap_err();
            assert_eq!(failed_page_err, "No extracted text available to export");
        }
    }
}
