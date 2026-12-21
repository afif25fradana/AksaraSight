use std::sync::{Arc, OnceLock};
use tauri::Manager;
use tauri::http::{Method, Request, Response, StatusCode, Uri, header};
use tokio::sync::Semaphore;

use crate::commands::AppState;
use crate::ocr::pdf_pipeline::{PipelineError, rasterize_page_png};
use crate::ocr::queue::DocumentRegistry;

pub(crate) const PREVIEW_CONCURRENCY_LIMIT: usize = 4;
static PREVIEW_SEMAPHORE: OnceLock<Semaphore> = OnceLock::new();

fn preview_semaphore() -> &'static Semaphore {
    PREVIEW_SEMAPHORE.get_or_init(|| Semaphore::new(PREVIEW_CONCURRENCY_LIMIT))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewRoute {
    pub doc_id: String,
    pub page_num: u32,
    pub dpi: u16,
}

fn contains_traversal_markers(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    raw.contains("..")
        || raw.contains('\\')
        || raw.contains('\0')
        || lower.contains("%2e")
        || lower.contains("%2f")
        || lower.contains("%5c")
}

fn is_valid_doc_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn parse_preview_route(uri: &Uri) -> Result<PreviewRoute, StatusCode> {
    let raw_uri = uri.to_string();
    let path = uri.path();
    if contains_traversal_markers(&raw_uri) {
        return Err(StatusCode::NOT_FOUND);
    }

    let trimmed = if let Some(rest) = path.strip_prefix("/preview/") {
        rest
    } else if uri.scheme_str() == Some("aksara") && uri.host() == Some("preview") {
        path.strip_prefix('/').unwrap_or(path)
    } else {
        return Err(StatusCode::NOT_FOUND);
    };

    let mut parts = trimmed.split('/');
    let doc_id = parts.next().unwrap_or("");
    let page_str = parts.next().unwrap_or("");
    if parts.next().is_some() || !is_valid_doc_id(doc_id) || page_str.is_empty() {
        return Err(StatusCode::NOT_FOUND);
    }

    let page_num = page_str
        .parse::<u32>()
        .ok()
        .filter(|&n| n >= 1)
        .ok_or(StatusCode::NOT_FOUND)?;

    let mut dpi: u16 = 100;
    if let Some(query) = uri.query() {
        for pair in query.split('&') {
            if pair.is_empty() {
                continue;
            }
            if let Some((k, v)) = pair.split_once('=')
                && k == "dpi"
            {
                let parsed = v.parse::<u16>().map_err(|_| StatusCode::BAD_REQUEST)?;
                dpi = parsed.clamp(72, 300);
            }
        }
    }

    Ok(PreviewRoute {
        doc_id: doc_id.to_string(),
        page_num,
        dpi,
    })
}

fn text_response(status: StatusCode, body: &str) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .body(body.as_bytes().to_vec())
        .unwrap_or_else(|_| Response::new(Vec::new()))
}

pub async fn handle_preview_request(
    req: &Request<Vec<u8>>,
    registry: Arc<DocumentRegistry>,
) -> Response<Vec<u8>> {
    if req.method() != Method::GET {
        return text_response(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed");
    }

    let route = match parse_preview_route(req.uri()) {
        Ok(r) => r,
        Err(status) => {
            let msg = if status == StatusCode::BAD_REQUEST {
                "Invalid query parameter"
            } else {
                "Not Found"
            };
            return text_response(status, msg);
        }
    };

    let Some((path, page_count)) = registry.get_preview_target(&route.doc_id) else {
        return text_response(StatusCode::NOT_FOUND, "Document not found");
    };
    if route.page_num > page_count {
        return text_response(StatusCode::NOT_FOUND, "Page out of bounds");
    }

    let page_idx = route.page_num - 1;
    let dpi = route.dpi;
    let _permit = match preview_semaphore().acquire().await {
        Ok(permit) => permit,
        Err(_) => {
            return text_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "Preview renderer unavailable",
            );
        }
    };
    let raster =
        tokio::task::spawn_blocking(move || rasterize_page_png(&path, page_idx, dpi, None)).await;

    match raster {
        Ok(Ok(png_bytes)) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "image/png")
            .header(header::CACHE_CONTROL, "private, max-age=300")
            .body(png_bytes)
            .unwrap_or_else(|_| {
                text_response(StatusCode::INTERNAL_SERVER_ERROR, "Response build failed")
            }),
        Ok(Err(PipelineError::Preflight(msg))) => text_response(StatusCode::NOT_FOUND, &msg),
        Ok(Err(err)) => text_response(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
        Err(join_err) => text_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("Rasterization task failed: {join_err}"),
        ),
    }
}

pub fn handle_aksara_protocol<R: tauri::Runtime>(
    ctx: tauri::UriSchemeContext<'_, R>,
    req: Request<Vec<u8>>,
    responder: tauri::UriSchemeResponder,
) {
    let registry = Arc::clone(&ctx.app_handle().state::<AppState>().registry);
    tauri::async_runtime::spawn(async move {
        let resp = handle_preview_request(&req, registry).await;
        responder.respond(resp);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ocr::queue::{QueueDocStatus, StoredDocument};
    use crate::settings::PromptMode;
    use image::{Rgb, RgbImage};
    use std::collections::HashMap;
    use std::path::PathBuf;
    use tempfile::tempdir;
    use tokio_util::sync::CancellationToken;

    fn make_doc(id: &str, path: PathBuf, page_count: u32) -> StoredDocument {
        StoredDocument {
            id: id.to_string(),
            name: "sample.png".to_string(),
            path,
            page_count,
            size_label: "1 KB".to_string(),
            status: QueueDocStatus::NotExtracted,
            status_note: None,
            prompt_mode: PromptMode::Text,
            dpi: 100,
            pages_data: HashMap::new(),
            cancel_token: CancellationToken::new(),
        }
    }

    #[tokio::test]
    async fn valid_registered_doc_returns_200_png_with_cache_control() {
        let dir = tempdir().unwrap();
        let img_path = dir.path().join("page.png");
        RgbImage::from_pixel(32, 32, Rgb([120, 180, 240]))
            .save(&img_path)
            .unwrap();

        let registry = Arc::new(DocumentRegistry::new());
        registry.insert(make_doc("doc-abc-123", img_path, 1));

        let req = Request::builder()
            .method(Method::GET)
            .uri("http://aksara.localhost/preview/doc-abc-123/1?dpi=150")
            .body(Vec::new())
            .unwrap();

        let resp = handle_preview_request(&req, registry).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("image/png")
        );
        assert_eq!(
            resp.headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("private, max-age=300")
        );
        assert!(
            resp.headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .is_none()
        );
        assert!(resp.body().starts_with(b"\x89PNG\r\n\x1a\n"));
    }

    #[tokio::test]
    async fn unknown_doc_and_traversal_attempts_return_404() {
        let registry = Arc::new(DocumentRegistry::new());

        for uri in [
            "http://aksara.localhost/preview/unknown-doc/1",
            "http://aksara.localhost/preview/../secret/1",
            "http://aksara.localhost/preview/%2e%2e/1",
            "http://aksara.localhost/preview/doc1%5cfoo/1",
            "http://aksara.localhost/preview/doc1/1/extra",
            "http://aksara.localhost/other/doc1/1",
        ] {
            let req = Request::builder()
                .method(Method::GET)
                .uri(uri)
                .body(Vec::new())
                .unwrap();
            let resp = handle_preview_request(&req, Arc::clone(&registry)).await;
            assert_eq!(
                resp.status(),
                StatusCode::NOT_FOUND,
                "URI should 404: {uri}"
            );
        }
    }

    #[tokio::test]
    async fn out_of_bounds_page_returns_404_and_post_returns_405() {
        let dir = tempdir().unwrap();
        let img_path = dir.path().join("page.png");
        RgbImage::from_pixel(16, 16, Rgb([255, 255, 255]))
            .save(&img_path)
            .unwrap();

        let registry = Arc::new(DocumentRegistry::new());
        registry.insert(make_doc("doc-1", img_path, 1));

        for page in ["0", "2"] {
            let req = Request::builder()
                .method(Method::GET)
                .uri(format!("http://aksara.localhost/preview/doc-1/{page}"))
                .body(Vec::new())
                .unwrap();
            let resp = handle_preview_request(&req, Arc::clone(&registry)).await;
            assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        }

        let post_req = Request::builder()
            .method(Method::POST)
            .uri("http://aksara.localhost/preview/doc-1/1")
            .body(Vec::new())
            .unwrap();
        let post_resp = handle_preview_request(&post_req, registry).await;
        assert_eq!(post_resp.status(), StatusCode::METHOD_NOT_ALLOWED);
    }

    #[test]
    fn parse_preview_route_enforces_host_id_page_traversal_and_dpi_bounds() {
        let ok_scheme: Uri = "aksara://preview/doc_1-a/2?dpi=10".parse().unwrap();
        assert_eq!(
            parse_preview_route(&ok_scheme),
            Ok(PreviewRoute {
                doc_id: "doc_1-a".to_string(),
                page_num: 2,
                dpi: 72,
            })
        );

        let clamped_high: Uri = "http://aksara.localhost/preview/doc_1/3?dpi=999"
            .parse()
            .unwrap();
        assert_eq!(parse_preview_route(&clamped_high).unwrap().dpi, 300);

        let bad_dpi: Uri = "http://aksara.localhost/preview/doc_1/1?dpi=abc"
            .parse()
            .unwrap();
        assert_eq!(parse_preview_route(&bad_dpi), Err(StatusCode::BAD_REQUEST));

        let long_id = "a".repeat(129);
        let long_uri = format!("http://aksara.localhost/preview/{long_id}/1");
        for bad in [
            "aksara://other/doc-1/1",
            "http://aksara.localhost/preview/doc$bad/1",
            "http://aksara.localhost/preview/doc-1/notanumber",
            "http://aksara.localhost/preview/doc-1/0",
            "http://aksara.localhost/preview/doc-1/99999999999999999999",
            "http://aksara.localhost/preview/doc-1/1?q=%2fetc",
            "http://aksara.localhost/preview/doc-1/1?q=%2E%2E",
            long_uri.as_str(),
        ] {
            let uri: Uri = bad.parse().unwrap();
            assert_eq!(
                parse_preview_route(&uri),
                Err(StatusCode::NOT_FOUND),
                "URI should be rejected with 404: {bad}"
            );
        }
    }

    #[tokio::test]
    async fn preview_semaphore_permit_bound_is_positive_and_bounded() {
        assert!((2..=4).contains(&PREVIEW_CONCURRENCY_LIMIT));
        let sem = preview_semaphore();
        let permit = sem.acquire().await.expect("semaphore permit");
        assert!(sem.available_permits() < PREVIEW_CONCURRENCY_LIMIT);
        drop(permit);
        assert!(sem.available_permits() <= PREVIEW_CONCURRENCY_LIMIT);
    }

    #[tokio::test]
    async fn error_responses_include_cache_control_no_store() {
        let direct = text_response(StatusCode::INTERNAL_SERVER_ERROR, "failure");
        assert_eq!(
            direct
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-store")
        );

        let registry = Arc::new(DocumentRegistry::new());
        let req = Request::builder()
            .method(Method::GET)
            .uri("http://aksara.localhost/preview/missing-doc/1")
            .body(Vec::new())
            .unwrap();
        let resp = handle_preview_request(&req, registry).await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            resp.headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
    }
}
