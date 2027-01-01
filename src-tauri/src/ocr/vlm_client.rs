use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use crate::constants::VLM_MODEL_ALIAS;

pub const RETRYABLE_STATUS_CODES: &[u16] = &[429, 500, 502, 503, 504];
// 28x28 PNG satisfies PaddleOCR-VL's minimum patch_size(14) * merge_size(2) visual grid.
const PROBE_28X28_PNG_DATA_URL: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAABwAAAAcCAAAAABXZoBIAAAAFElEQVR42mP4jwcwjEqOSo5KwiQB0FYNHj6RzScAAAAASUVORK5CYII=";

#[derive(Debug, Error)]
pub enum VlmError {
    #[error("Cannot connect to local llama-server at '{0}'. Ensure the engine is running.")]
    ServerOffline(String),
    #[error("Request to '{0}' timed out after {1:.1}s.")]
    Timeout(String, f64),
    #[error("Local backend rejected request (HTTP {0}): {1}")]
    BadRequest(u16, String),
    #[error("Local backend returned HTTP {0}: {1}")]
    ServerError(u16, String),
    #[error("Failed to parse response from '{0}': {1}")]
    ResponseParsing(String, String),
    #[error("Inference cancelled by user")]
    Cancelled,
    #[error("HTTP request failed: {0}")]
    Client(String),
}

#[derive(Debug, Clone, Default)]
pub struct SamplingOptions {
    pub temperature: Option<f64>,
    pub repeat_penalty: Option<f64>,
    pub dry_multiplier: Option<f64>,
    pub dry_base: Option<f64>,
    pub dry_allowed_length: Option<u32>,
    pub dry_penalty_last_n: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct VlmCompletion {
    pub text: String,
    pub latency_secs: f64,
    pub truncated: bool,
    pub completion_tokens: Option<u64>,
}

#[derive(Serialize)]
struct ChatPayload<'a> {
    model: &'a str,
    messages: [ChatMessage<'a>; 1],
    max_tokens: u32,
    temperature: f64,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    repeat_penalty: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dry_multiplier: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dry_base: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dry_allowed_length: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dry_penalty_last_n: Option<u32>,
}

#[derive(Serialize)]
struct ChatMessage<'a> {
    role: &'a str,
    content: [ChatContentPart<'a>; 2],
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ChatContentPart<'a> {
    Text { text: &'a str },
    ImageUrl { image_url: ImageUrlRef<'a> },
}

#[derive(Serialize)]
struct ImageUrlRef<'a> {
    url: &'a str,
}

#[derive(Deserialize)]
struct ApiResponse {
    choices: Option<Vec<ApiChoice>>,
    usage: Option<ApiUsage>,
}

#[derive(Deserialize)]
struct ApiChoice {
    message: Option<ApiMessage>,
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct ApiMessage {
    content: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct ApiUsage {
    completion_tokens: Option<u64>,
}

pub fn resolve_chat_endpoint(endpoint: &str) -> String {
    let cleaned = endpoint.trim().trim_end_matches('/');
    if cleaned.ends_with("/chat/completions") {
        cleaned.to_string()
    } else if cleaned.ends_with("/v1") {
        format!("{cleaned}/chat/completions")
    } else {
        format!("{cleaned}/v1/chat/completions")
    }
}

fn truncate_snippet(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let prefix: String = s.chars().take(max_chars).collect();
        format!("{prefix}...")
    }
}

fn jitter_sleep_duration(backoff_factor: f64, attempt: u32) -> Duration {
    let bf = if backoff_factor.is_finite() && backoff_factor > 0.0 {
        backoff_factor
    } else {
        0.5
    };
    let max_sleep = (bf * 2.0_f64.powi(attempt.min(10) as i32)).min(60.0);
    // Lightweight deterministic-free jitter using subsecond nanos
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(1337);
    let unit = f64::from(nanos % 10_000) / 10_000.0;
    Duration::from_secs_f64((max_sleep * unit).max(0.0))
}

#[derive(Clone)]
pub struct VlmClient {
    client: reqwest::Client,
    backoff_factor: f64,
}

impl VlmClient {
    pub fn new(backoff_factor: f64) -> Self {
        let client = reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("reqwest no_proxy client");
        Self {
            client,
            backoff_factor,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn complete(
        &self,
        endpoint: &str,
        image_data_url: &str,
        prompt: &str,
        max_tokens: u32,
        timeout_secs: f64,
        max_retries: u32,
        sampling: &SamplingOptions,
        cancel: &CancellationToken,
    ) -> Result<VlmCompletion, VlmError> {
        let url = resolve_chat_endpoint(endpoint);
        let temperature = sampling
            .temperature
            .filter(|t| t.is_finite())
            .map(|t| t.clamp(0.0, 2.0))
            .unwrap_or(0.0);
        let payload = ChatPayload {
            model: VLM_MODEL_ALIAS,
            messages: [ChatMessage {
                role: "user",
                content: [
                    ChatContentPart::Text { text: prompt },
                    ChatContentPart::ImageUrl {
                        image_url: ImageUrlRef {
                            url: image_data_url,
                        },
                    },
                ],
            }],
            max_tokens,
            temperature,
            stream: false,
            repeat_penalty: sampling.repeat_penalty,
            dry_multiplier: sampling.dry_multiplier,
            dry_base: sampling.dry_base,
            dry_allowed_length: sampling.dry_allowed_length,
            dry_penalty_last_n: sampling.dry_penalty_last_n,
        };

        let effective_timeout_secs = if timeout_secs.is_finite() {
            timeout_secs.clamp(0.1, 600.0)
        } else {
            60.0
        };
        let capped_retries = max_retries.min(10);

        for attempt in 0..=capped_retries {
            if cancel.is_cancelled() {
                return Err(VlmError::Cancelled);
            }

            let t0 = Instant::now();
            let req = self
                .client
                .post(&url)
                .json(&payload)
                .timeout(Duration::from_secs_f64(effective_timeout_secs));

            let resp = tokio::select! {
                _ = cancel.cancelled() => return Err(VlmError::Cancelled),
                res = req.send() => match res {
                    Ok(r) => r,
                    Err(e) if e.is_timeout() => {
                        return Err(VlmError::Timeout(url, effective_timeout_secs));
                    }
                    Err(e) if e.is_connect() => return Err(VlmError::ServerOffline(url)),
                    Err(e) => return Err(VlmError::Client(e.to_string())),
                }
            };
            let status = resp.status();

            if status == StatusCode::OK {
                let body_text = tokio::select! {
                    _ = cancel.cancelled() => return Err(VlmError::Cancelled),
                    b = resp.text() => match b {
                        Ok(t) => t,
                        Err(e) if e.is_timeout() => {
                            return Err(VlmError::Timeout(url, effective_timeout_secs));
                        }
                        Err(e) => return Err(VlmError::Client(e.to_string())),
                    },
                };
                let latency_secs = t0.elapsed().as_secs_f64();
                return Self::parse_response(&url, &body_text, latency_secs);
            }

            let code = status.as_u16();
            let body_snippet = tokio::select! {
                _ = cancel.cancelled() => return Err(VlmError::Cancelled),
                b = resp.text() => match b {
                    Ok(t) => truncate_snippet(&t, 200),
                    Err(e) if e.is_timeout() => {
                        return Err(VlmError::Timeout(url, effective_timeout_secs));
                    }
                    Err(err) => {
                        tracing::warn!(
                            "Failed to read HTTP {code} error response body from '{url}': {err}"
                        );
                        String::new()
                    }
                },
            };

            if (400..500).contains(&code) && !RETRYABLE_STATUS_CODES.contains(&code) {
                return Err(VlmError::BadRequest(code, body_snippet));
            }

            if RETRYABLE_STATUS_CODES.contains(&code) && attempt < capped_retries {
                let delay = jitter_sleep_duration(self.backoff_factor, attempt);
                tokio::select! {
                    _ = cancel.cancelled() => return Err(VlmError::Cancelled),
                    _ = tokio::time::sleep(delay) => continue,
                }
            }

            return Err(VlmError::ServerError(code, body_snippet));
        }

        unreachable!("retry loop always returns on final attempt")
    }

    fn parse_response(
        url: &str,
        body_text: &str,
        latency_secs: f64,
    ) -> Result<VlmCompletion, VlmError> {
        let parsed: ApiResponse = serde_json::from_str(body_text).map_err(|e| {
            VlmError::ResponseParsing(
                url.to_string(),
                format!(
                    "Invalid JSON ({}): {}",
                    truncate_snippet(&e.to_string(), 120),
                    truncate_snippet(body_text, 200)
                ),
            )
        })?;

        let choices = parsed.choices.ok_or_else(|| {
            VlmError::ResponseParsing(
                url.to_string(),
                format!(
                    "Response missing non-empty 'choices' array: {}",
                    truncate_snippet(body_text, 250)
                ),
            )
        })?;

        let first = choices.into_iter().next().ok_or_else(|| {
            VlmError::ResponseParsing(
                url.to_string(),
                "Response missing non-empty 'choices' array".to_string(),
            )
        })?;

        let msg = first.message.ok_or_else(|| {
            VlmError::ResponseParsing(
                url.to_string(),
                "Choice missing 'message' object".to_string(),
            )
        })?;

        let content_val = msg.content.ok_or_else(|| {
            VlmError::ResponseParsing(
                url.to_string(),
                "Model returned null/empty content in message".to_string(),
            )
        })?;

        let text = match content_val {
            serde_json::Value::String(s) => s.trim().to_string(),
            serde_json::Value::Null => {
                return Err(VlmError::ResponseParsing(
                    url.to_string(),
                    "Model returned null/empty content in message".to_string(),
                ));
            }
            other => {
                return Err(VlmError::ResponseParsing(
                    url.to_string(),
                    format!("Expected string content in message, got {other}"),
                ));
            }
        };

        let truncated = first.finish_reason.as_deref() == Some("length");
        let completion_tokens = parsed.usage.and_then(|u| u.completion_tokens);

        Ok(VlmCompletion {
            text,
            latency_secs,
            truncated,
            completion_tokens,
        })
    }

    pub async fn verify_multimodal_support(
        &self,
        endpoint: &str,
        cancel: &CancellationToken,
    ) -> Result<(), VlmError> {
        match self
            .complete(
                endpoint,
                PROBE_28X28_PNG_DATA_URL,
                "OCR:",
                16,
                30.0,
                2,
                &SamplingOptions::default(),
                cancel,
            )
            .await
        {
            Ok(_) => Ok(()),
            Err(VlmError::ServerOffline(u)) => Err(VlmError::ServerOffline(u)),
            Err(VlmError::Cancelled) => Err(VlmError::Cancelled),
            Err(err) => {
                let lower = err.to_string().to_ascii_lowercase();
                if lower.contains("mmproj") || lower.contains("image input is not supported") {
                    Err(VlmError::Client(
                        "Backend not responding correctly to image input. Ensure llama-server was launched with --mmproj.".to_string(),
                    ))
                } else {
                    Err(VlmError::Client(format!(
                        "Backend not responding correctly to image input: {err}"
                    )))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn serve_sequence(
        responses: Vec<(u16, &'static str)>,
    ) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let mut bodies = Vec::new();
            for (code, body) in responses {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap();
                bodies.push(String::from_utf8_lossy(&buf[..n]).to_string());
                let resp = format!(
                    "HTTP/1.1 {code} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
            bodies
        });
        (format!("http://{addr}"), handle)
    }

    #[test]
    fn resolves_chat_endpoints_consistently() {
        assert_eq!(
            resolve_chat_endpoint("http://127.0.0.1:8080"),
            "http://127.0.0.1:8080/v1/chat/completions"
        );
        assert_eq!(
            resolve_chat_endpoint("http://127.0.0.1:8080/v1/"),
            "http://127.0.0.1:8080/v1/chat/completions"
        );
        assert_eq!(
            resolve_chat_endpoint("http://127.0.0.1:8080/v1/chat/completions/"),
            "http://127.0.0.1:8080/v1/chat/completions"
        );
    }

    #[tokio::test]
    async fn complete_sends_dry_sampling_and_parses_finish_reason() {
        let body = r#"{"id":"c1","choices":[{"finish_reason":"length","message":{"role":"assistant","content":"  hello  "}}],"usage":{"completion_tokens":4096}}"#;
        let (ep, srv) = serve_sequence(vec![(200, body)]).await;
        let client = VlmClient::new(0.01);
        let cancel = CancellationToken::new();
        let sampling = SamplingOptions {
            dry_multiplier: Some(0.5),
            dry_base: Some(1.75),
            dry_allowed_length: Some(3),
            dry_penalty_last_n: Some(256),
            ..Default::default()
        };

        let res = client
            .complete(
                &ep,
                "data:image/jpeg;base64,abc",
                "OCR:",
                4096,
                5.0,
                0,
                &sampling,
                &cancel,
            )
            .await
            .unwrap();

        assert_eq!(res.text, "hello");
        assert!(res.truncated);
        assert_eq!(res.completion_tokens, Some(4096));
        let reqs = srv.await.unwrap();
        assert!(reqs[0].contains("\"dry_multiplier\":0.5"));
        assert!(reqs[0].contains("\"stream\":false"));
    }

    #[tokio::test]
    async fn retries_503_and_fails_fast_on_400_without_leaking_base64() {
        let ok_body = r#"{"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"ok"}}]}"#;
        let (ep, srv) = serve_sequence(vec![(503, "busy"), (200, ok_body)]).await;
        let client = VlmClient::new(0.005);
        let cancel = CancellationToken::new();

        let res = client
            .complete(
                &ep,
                "data:image/jpeg;base64,CANARY",
                "OCR:",
                100,
                5.0,
                2,
                &SamplingOptions::default(),
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(res.text, "ok");
        assert_eq!(srv.await.unwrap().len(), 2);

        let (ep400, srv400) = serve_sequence(vec![(400, "bad request")]).await;
        let err = client
            .complete(
                &ep400,
                "data:image/jpeg;base64,CANARY_SECRET_123",
                "OCR:",
                100,
                5.0,
                2,
                &SamplingOptions::default(),
                &cancel,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, VlmError::BadRequest(400, _)));
        assert!(!err.to_string().contains("CANARY_SECRET_123"));
        assert_eq!(srv400.await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn cancellation_token_aborts_immediately() {
        let cancel = CancellationToken::new();
        cancel.cancel();
        let client = VlmClient::new(10.0);
        let err = client
            .complete(
                "http://127.0.0.1:9",
                "data:image/jpeg;base64,abc",
                "OCR:",
                100,
                5.0,
                3,
                &SamplingOptions::default(),
                &cancel,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, VlmError::Cancelled));
    }

    #[tokio::test]
    async fn non_200_error_body_read_aborts_on_cancel() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hold_open = tokio::sync::Notify::new();
        let hold_arc = std::sync::Arc::new(hold_open);
        let hold_srv = std::sync::Arc::clone(&hold_arc);

        let srv = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let headers = "HTTP/1.1 500 Internal Server Error\r\nContent-Type: text/plain\r\nContent-Length: 4096\r\n\r\n";
            let _ = sock.write_all(headers.as_bytes()).await;
            hold_srv.notified().await;
        });

        let client = VlmClient::new(0.01);
        let cancel = CancellationToken::new();
        let cancel_trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            cancel_trigger.cancel();
        });

        let res = tokio::time::timeout(
            Duration::from_millis(500),
            client.complete(
                &format!("http://{addr}"),
                "data:image/jpeg;base64,abc",
                "OCR:",
                64,
                10.0,
                0,
                &SamplingOptions::default(),
                &cancel,
            ),
        )
        .await;

        hold_arc.notify_one();
        let _ = srv.await;

        let err = res
            .expect("stalled non-200 body read must abort on cancel instead of hanging")
            .unwrap_err();
        assert!(matches!(err, VlmError::Cancelled));

        let ok_body = r#"{"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"ok"}}]}"#;
        let (ep, ok_srv) = serve_sequence(vec![(200, ok_body)]).await;
        let active = CancellationToken::new();
        let comp = client
            .complete(
                &ep,
                "data:image/jpeg;base64,abc",
                "OCR:",
                64,
                f64::INFINITY,
                0,
                &SamplingOptions::default(),
                &active,
            )
            .await
            .expect("non-finite timeout_secs must fallback safely instead of panicking");
        assert_eq!(comp.text, "ok");
        ok_srv.await.unwrap();
    }

    #[tokio::test]
    async fn malformed_json_and_http_500_retry_exhaustion_fail_loud() {
        let url = "http://127.0.0.1:8080/v1/chat/completions";
        for bad_body in [
            "not-json",
            "[1, 2, 3]",
            r#"{}"#,
            r#"{"choices":[]}"#,
            r#"{"choices":[{}]}"#,
            r#"{"choices":[{"message":{"content":null}}]}"#,
            r#"{"choices":[{"message":{"content":123}}]}"#,
        ] {
            let err = VlmClient::parse_response(url, bad_body, 0.01).unwrap_err();
            assert!(
                matches!(err, VlmError::ResponseParsing(_, _)),
                "expected ResponseParsing for body {bad_body}, got {err:?}"
            );
        }

        let (ep, srv) = serve_sequence(vec![(500, "err1"), (500, "err2"), (500, "err3")]).await;
        let client = VlmClient::new(0.001);
        let cancel = CancellationToken::new();
        let err = client
            .complete(
                &ep,
                "data:image/jpeg;base64,abc",
                "OCR:",
                64,
                5.0,
                2,
                &SamplingOptions::default(),
                &cancel,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, VlmError::ServerError(500, ref msg) if msg == "err3"));
        assert_eq!(srv.await.unwrap().len(), 3);
    }

    #[test]
    fn multimodal_probe_png_meets_28x28_minimum_patch_dimensions() {
        use base64::Engine as _;
        let b64 = PROBE_28X28_PNG_DATA_URL
            .strip_prefix("data:image/png;base64,")
            .expect("png data url prefix");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .expect("valid base64");
        let img = image::load_from_memory(&bytes).expect("valid png");
        assert!(
            img.width() >= 28 && img.height() >= 28,
            "probe PNG must be at least 28x28, got {}x{}",
            img.width(),
            img.height()
        );
    }

    #[tokio::test]
    async fn verify_multimodal_support_retries_503_during_warmup() {
        let ok_body = r#"{"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"ok"}}]}"#;
        let (ep, srv) = serve_sequence(vec![(503, "loading"), (200, ok_body)]).await;
        let client = VlmClient::new(0.005);
        let cancel = CancellationToken::new();

        client
            .verify_multimodal_support(&ep, &cancel)
            .await
            .expect("probe should retry 503 warmup");
        assert_eq!(srv.await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn complete_serializes_custom_temperature_and_defaults_to_zero() {
        let ok_body = r#"{"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"ok"}}]}"#;
        let (ep, srv) = serve_sequence(vec![(200, ok_body), (200, ok_body), (200, ok_body)]).await;
        let client = VlmClient::new(0.01);
        let cancel = CancellationToken::new();

        client
            .complete(
                &ep,
                "data:image/jpeg;base64,abc",
                "OCR:",
                64,
                5.0,
                0,
                &SamplingOptions::default(),
                &cancel,
            )
            .await
            .unwrap();

        let custom = SamplingOptions {
            temperature: Some(0.2),
            ..Default::default()
        };
        client
            .complete(
                &ep,
                "data:image/jpeg;base64,abc",
                "OCR:",
                64,
                5.0,
                0,
                &custom,
                &cancel,
            )
            .await
            .unwrap();

        let clamped = SamplingOptions {
            temperature: Some(5.0),
            ..Default::default()
        };
        client
            .complete(
                &ep,
                "data:image/jpeg;base64,abc",
                "OCR:",
                64,
                5.0,
                0,
                &clamped,
                &cancel,
            )
            .await
            .unwrap();

        let reqs = srv.await.unwrap();
        assert!(reqs[0].contains("\"temperature\":0.0"));
        assert!(reqs[1].contains("\"temperature\":0.2"));
        assert!(reqs[2].contains("\"temperature\":2.0"));
    }
}
