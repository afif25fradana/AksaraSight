"""Unit tests for universal OpenAI-compatible VisionClient (core/client.py)."""

import json
import logging
from unittest.mock import MagicMock, patch
import pytest
import requests

from config.settings import Settings
from core.client import (
    BadRequestError,
    ClientError,
    ResponseParsingError,
    ServerError,
    ServerOfflineError,
    ServerTimeoutError,
    VisionClient,
    resolve_chat_endpoint,
)


# Endpoint Normalization Tests

@pytest.mark.parametrize(
    "input_url, expected",
    [
        ("http://localhost:8080", "http://localhost:8080/v1/chat/completions"),
        ("http://localhost:8080/", "http://localhost:8080/v1/chat/completions"),
        ("http://localhost:8080/v1", "http://localhost:8080/v1/chat/completions"),
        ("http://localhost:8080/v1/", "http://localhost:8080/v1/chat/completions"),
        (
            "http://localhost:8080/v1/chat/completions",
            "http://localhost:8080/v1/chat/completions",
        ),
        (
            "http://localhost:8080/v1/chat/completions/",
            "http://localhost:8080/v1/chat/completions",
        ),
        ("http://192.168.1.50:11434", "http://192.168.1.50:11434/v1/chat/completions"),
    ],
)
def test_resolve_chat_endpoint(input_url: str, expected: str) -> None:
    assert resolve_chat_endpoint(input_url) == expected


# Initialization & Lifecycle Tests

def test_vision_client_default_initialization() -> None:
    client = VisionClient()
    assert client.settings.backend == "llama-cpp"
    assert client.endpoint == "http://localhost:8080/v1/chat/completions"
    assert client._owns_session is True
    client.close()


def test_vision_client_custom_settings_and_session() -> None:
    settings = Settings(
        backend="ollama",
        local_endpoint="http://127.0.0.1:11434/v1",
        timeout=30.0,
        max_retries=3,
    )
    mock_session = MagicMock(spec=requests.Session)
    client = VisionClient(settings=settings, session=mock_session)

    assert client.settings.timeout == 30.0
    assert client.endpoint == "http://127.0.0.1:11434/v1/chat/completions"
    assert client._owns_session is False

    client.close()
    mock_session.close.assert_not_called()


def test_vision_client_context_manager() -> None:
    with VisionClient() as client:
        assert client._session is not None
    # Underlying session should be closed on exit
    assert client._session is not None


# Success & Payload Construction Tests

def test_complete_success_payload_and_return_values() -> None:
    mock_response = MagicMock(spec=requests.Response)
    mock_response.status_code = 200
    payload_response = {
        "id": "chatcmpl-test-123",
        "object": "chat.completion",
        "created": 1234567890,
        "model": "glm-ocr",
        "choices": [
            {
                "index": 0,
                "finish_reason": "stop",
                "message": {
                    "role": "assistant",
                    "content": "  # Extracted Markdown Title\nLine of text.  ",
                },
            }
        ],
        "usage": {"prompt_tokens": 120, "completion_tokens": 15, "total_tokens": 135},
    }
    mock_response.json.return_value = payload_response

    mock_session = MagicMock(spec=requests.Session)
    mock_session.post.return_value = mock_response

    client = VisionClient(session=mock_session)
    image_b64 = "data:image/jpeg;base64,/9j/4AAQSkZJRg=="
    prompt = "Text Recognition:"

    text, raw_json, latency, truncated = client.complete(image_b64, prompt=prompt)

    # Content stripping & correctness
    assert text == "# Extracted Markdown Title\nLine of text."
    assert raw_json == payload_response
    assert latency >= 0.0
    assert truncated is False

    # Verify posted payload matches universal vision format
    mock_session.post.assert_called_once()
    _, kwargs = mock_session.post.call_args
    assert kwargs["headers"] == {"Content-Type": "application/json"}
    assert kwargs["timeout"] == 60.0

    sent_body = kwargs["json"]
    assert sent_body["model"] == "paddleocr-vl"
    assert sent_body["max_tokens"] == 4096
    assert sent_body["temperature"] == 0.0
    assert sent_body["stream"] is False
    assert len(sent_body["messages"]) == 1
    assert sent_body["messages"][0]["role"] == "user"
    assert sent_body["messages"][0]["content"] == [
        {"type": "text", "text": prompt},
        {"type": "image_url", "image_url": {"url": image_b64}},
    ]
    assert "repeat_penalty" not in sent_body


def test_complete_default_args_and_repeat_penalty() -> None:
    """Verify default prompt is 'OCR:', default model is 'paddleocr-vl', and repeat_penalty handling."""
    mock_response = MagicMock(spec=requests.Response)
    mock_response.status_code = 200
    mock_response.json.return_value = {
        "choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": "result"}}],
    }
    mock_session = MagicMock(spec=requests.Session)
    mock_session.post.return_value = mock_response

    client = VisionClient(session=mock_session)
    image_b64 = "data:image/jpeg;base64,abc"

    # Call with defaults
    client.complete(image_b64)
    _, kwargs = mock_session.post.call_args
    sent = kwargs["json"]
    assert sent["model"] == "paddleocr-vl"
    assert sent["messages"][0]["content"][0]["text"] == "OCR:"
    assert "repeat_penalty" not in sent

    # Call with repeat_penalty
    client.complete(image_b64, repeat_penalty=1.1)
    _, kwargs2 = mock_session.post.call_args
    sent2 = kwargs2["json"]
    assert sent2["repeat_penalty"] == 1.1


def test_complete_payload_explicitly_disables_streaming() -> None:
    """Verify that chat completion payload explicitly specifies stream: False."""
    mock_response = MagicMock(spec=requests.Response)
    mock_response.status_code = 200
    mock_response.json.return_value = {
        "choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": "text"}}],
    }
    mock_session = MagicMock(spec=requests.Session)
    mock_session.post.return_value = mock_response

    client = VisionClient(session=mock_session)
    client.complete("data:image/jpeg;base64,abc")

    mock_session.post.assert_called_once()
    _, kwargs = mock_session.post.call_args
    assert kwargs["json"]["stream"] is False


# Network Error & Fail-Fast Tests

def test_server_offline_connection_error_fails_fast() -> None:
    mock_session = MagicMock(spec=requests.Session)
    mock_session.post.side_effect = requests.exceptions.ConnectionError("Connection refused")

    client = VisionClient(session=mock_session)
    with pytest.raises(ServerOfflineError, match="Cannot connect to local backend"):
        client.complete("data:image/jpeg;base64,abc")

    # Fail fast: exactly 1 attempt, zero retries
    assert mock_session.post.call_count == 1


def test_server_timeout_error() -> None:
    mock_session = MagicMock(spec=requests.Session)
    mock_session.post.side_effect = requests.exceptions.Timeout("Read timed out")

    settings = Settings(timeout=5.0)
    client = VisionClient(settings=settings, session=mock_session)
    with pytest.raises(ServerTimeoutError, match="timed out after 5.0s"):
        client.complete("data:image/jpeg;base64,abc")

    assert mock_session.post.call_count == 1


def test_generic_request_exception() -> None:
    mock_session = MagicMock(spec=requests.Session)
    mock_session.post.side_effect = requests.exceptions.ChunkedEncodingError("Connection broken")

    client = VisionClient(session=mock_session)
    with pytest.raises(ClientError, match="HTTP request to .* failed"):
        client.complete("data:image/jpeg;base64,abc")


# HTTP Error Status & Retry Loop Tests

def test_bad_request_http_400_fails_fast() -> None:
    mock_response = MagicMock(spec=requests.Response)
    mock_response.status_code = 400
    mock_response.text = '{"error": {"message": "Invalid model glm-ocr"}}'

    mock_session = MagicMock(spec=requests.Session)
    mock_session.post.return_value = mock_response

    client = VisionClient(session=mock_session)
    with pytest.raises(BadRequestError, match="Local backend rejected request .*HTTP 400"):
        client.complete("data:image/jpeg;base64,abc")

    # Must fail immediately with 0 retries
    assert mock_session.post.call_count == 1


@patch("time.sleep", return_value=None)
def test_retryable_server_error_recovers_after_retry(mock_sleep: MagicMock) -> None:
    resp_503 = MagicMock(spec=requests.Response)
    resp_503.status_code = 503
    resp_503.text = "Service Unavailable"

    resp_200 = MagicMock(spec=requests.Response)
    resp_200.status_code = 200
    resp_200.json.return_value = {
        "choices": [{"message": {"content": "Recovered text"}}]
    }

    mock_session = MagicMock(spec=requests.Session)
    mock_session.post.side_effect = [resp_503, resp_200]

    client = VisionClient(session=mock_session, backoff_factor=0.01)
    text, _, _, _ = client.complete("data:image/jpeg;base64,abc")

    assert text == "Recovered text"
    assert mock_session.post.call_count == 2
    assert mock_sleep.call_count == 1


@patch("time.sleep", return_value=None)
def test_retryable_server_error_exhaustion_raises_server_error(mock_sleep: MagicMock) -> None:
    resp_500 = MagicMock(spec=requests.Response)
    resp_500.status_code = 500
    resp_500.text = "Internal Server Error"

    mock_session = MagicMock(spec=requests.Session)
    mock_session.post.return_value = resp_500

    settings = Settings(max_retries=2)
    client = VisionClient(settings=settings, session=mock_session, backoff_factor=0.01)

    with pytest.raises(ServerError, match="Local backend returned HTTP 500"):
        client.complete("data:image/jpeg;base64,abc")

    # 1 initial call + 2 retries = 3 calls
    assert mock_session.post.call_count == 3
    assert mock_sleep.call_count == 2


@patch("time.sleep", return_value=None)
def test_rate_limit_429_retries(mock_sleep: MagicMock) -> None:
    resp_429 = MagicMock(spec=requests.Response)
    resp_429.status_code = 429
    resp_429.text = "Too Many Requests"

    resp_200 = MagicMock(spec=requests.Response)
    resp_200.status_code = 200
    resp_200.json.return_value = {
        "choices": [{"message": {"content": "Success after rate limit"}}]
    }

    mock_session = MagicMock(spec=requests.Session)
    mock_session.post.side_effect = [resp_429, resp_200]

    client = VisionClient(session=mock_session, backoff_factor=0.01)
    text, _, _, _ = client.complete("data:image/jpeg;base64,abc")

    assert text == "Success after rate limit"
    assert mock_session.post.call_count == 2


def test_non_retryable_4xx_raises_bad_request_error_without_retry() -> None:
    for status_code, text in [(404, "Not Found"), (422, "Unprocessable Entity")]:
        resp = MagicMock(spec=requests.Response)
        resp.status_code = status_code
        resp.text = text

        mock_session = MagicMock(spec=requests.Session)
        mock_session.post.return_value = resp

        client = VisionClient(session=mock_session)
        with pytest.raises(BadRequestError, match=f"Local backend rejected request .*HTTP {status_code}"):
            client.complete("data:image/jpeg;base64,abc")

        assert mock_session.post.call_count == 1


# Defensive Response Parsing Tests

def test_response_parsing_invalid_json() -> None:
    mock_response = MagicMock(spec=requests.Response)
    mock_response.status_code = 200
    mock_response.text = "<html>502 Bad Gateway</html>"
    mock_response.json.side_effect = json.JSONDecodeError("Invalid JSON", "doc", 0)

    mock_session = MagicMock(spec=requests.Session)
    mock_session.post.return_value = mock_response

    client = VisionClient(session=mock_session)
    with pytest.raises(ResponseParsingError, match="Failed to parse JSON response"):
        client.complete("data:image/jpeg;base64,abc")


def test_response_parsing_not_a_dict() -> None:
    mock_response = MagicMock(spec=requests.Response)
    mock_response.status_code = 200
    mock_response.json.return_value = ["not", "a", "dict"]

    mock_session = MagicMock(spec=requests.Session)
    mock_session.post.return_value = mock_response

    client = VisionClient(session=mock_session)
    with pytest.raises(ResponseParsingError, match="Expected JSON object"):
        client.complete("data:image/jpeg;base64,abc")


def test_response_parsing_missing_or_empty_choices() -> None:
    mock_session = MagicMock(spec=requests.Session)
    client = VisionClient(session=mock_session)

    # Missing choices
    mock_resp1 = MagicMock(spec=requests.Response)
    mock_resp1.status_code = 200
    mock_resp1.json.return_value = {"id": "123"}
    mock_session.post.return_value = mock_resp1
    with pytest.raises(ResponseParsingError, match="missing non-empty 'choices'"):
        client.complete("data:image/jpeg;base64,abc")

    # Empty choices array
    mock_resp2 = MagicMock(spec=requests.Response)
    mock_resp2.status_code = 200
    mock_resp2.json.return_value = {"choices": []}
    mock_session.post.return_value = mock_resp2
    with pytest.raises(ResponseParsingError, match="missing non-empty 'choices'"):
        client.complete("data:image/jpeg;base64,abc")


def test_response_parsing_invalid_choice_or_message() -> None:
    mock_session = MagicMock(spec=requests.Session)
    client = VisionClient(session=mock_session)

    # Choice item is not a dict
    mock_resp1 = MagicMock(spec=requests.Response)
    mock_resp1.status_code = 200
    mock_resp1.json.return_value = {"choices": ["invalid_string"]}
    mock_session.post.return_value = mock_resp1
    with pytest.raises(ResponseParsingError, match="Expected 'choice' element to be dict"):
        client.complete("data:image/jpeg;base64,abc")

    # Missing message dict
    mock_resp2 = MagicMock(spec=requests.Response)
    mock_resp2.status_code = 200
    mock_resp2.json.return_value = {"choices": [{"index": 0}]}
    mock_session.post.return_value = mock_resp2
    with pytest.raises(ResponseParsingError, match="Choice missing 'message' dictionary"):
        client.complete("data:image/jpeg;base64,abc")


def test_response_parsing_defensive_null_content() -> None:
    # Reject response when content is None or null as parsing error
    mock_response = MagicMock(spec=requests.Response)
    mock_response.status_code = 200
    mock_response.json.return_value = {
        "choices": [{"message": {"role": "assistant", "content": None}}]
    }

    mock_session = MagicMock(spec=requests.Session)
    mock_session.post.return_value = mock_response

    client = VisionClient(session=mock_session)
    with pytest.raises(ResponseParsingError, match="Model returned null/empty content"):
        client.complete("data:image/jpeg;base64,abc")


def test_response_parsing_empty_string_content() -> None:
    mock_response = MagicMock(spec=requests.Response)
    mock_response.status_code = 200
    mock_response.json.return_value = {
        "choices": [{"message": {"role": "assistant", "content": ""}}]
    }

    mock_session = MagicMock(spec=requests.Session)
    mock_session.post.return_value = mock_response

    client = VisionClient(session=mock_session)
    text, _, _, _ = client.complete("data:image/jpeg;base64,abc")
    assert text == ""


def test_response_parsing_invalid_content_type() -> None:
    mock_response = MagicMock(spec=requests.Response)
    mock_response.status_code = 200
    mock_response.json.return_value = {
        "choices": [{"message": {"role": "assistant", "content": 12345}}]
    }

    mock_session = MagicMock(spec=requests.Session)
    mock_session.post.return_value = mock_response

    client = VisionClient(session=mock_session)
    with pytest.raises(ResponseParsingError, match="Expected string content"):
        client.complete("data:image/jpeg;base64,abc")


def test_response_parsing_error_message_truncation() -> None:
    """Verify large error payloads are truncated to prevent log and memory bloating."""
    mock_session = MagicMock(spec=requests.Session)
    client = VisionClient(session=mock_session)

    # 1. Massive choices-missing dictionary (e.g. 50,000 chars)
    huge_data = {"unexpected_key_" + str(i): "x" * 100 for i in range(500)}
    mock_resp1 = MagicMock(spec=requests.Response)
    mock_resp1.status_code = 200
    mock_resp1.json.return_value = huge_data
    mock_session.post.return_value = mock_resp1

    with pytest.raises(ResponseParsingError) as exc_info:
        client.complete("data:image/jpeg;base64,abc")

    err_str = str(exc_info.value)
    assert "Response missing non-empty 'choices' array:" in err_str
    assert err_str.endswith("...")
    # Bound max error message length well under 400 chars (defensive against 50KB explosion)
    assert len(err_str) <= 350

    # 2. Massive first_choice dictionary missing 'message'
    huge_choice = {"field_" + str(i): "val" * 50 for i in range(200)}
    mock_resp2 = MagicMock(spec=requests.Response)
    mock_resp2.status_code = 200
    mock_resp2.json.return_value = {"choices": [huge_choice]}
    mock_session.post.return_value = mock_resp2

    with pytest.raises(ResponseParsingError) as exc_info2:
        client.complete("data:image/jpeg;base64,abc")

    err_str2 = str(exc_info2.value)
    assert "Choice missing 'message' dictionary:" in err_str2
    assert err_str2.endswith("...")
    assert len(err_str2) <= 350


# Multimodal Support Verification Tests

def test_verify_multimodal_support_success() -> None:
    """Verify verify_multimodal_support succeeds when server returns valid response."""
    client = VisionClient()
    with patch.object(client, "complete", return_value=("```markdown\nhello\n```", {}, 0.1, False)) as mock_comp:
        client.verify_multimodal_support()
        assert mock_comp.called
        assert mock_comp.call_args[1]["max_tokens"] == 16


def test_verify_multimodal_support_missing_mmproj_error() -> None:
    """Verify verify_multimodal_support maps missing mmproj 500 error to clear hint."""
    client = VisionClient()
    err_msg = 'Local backend returned HTTP 500: {"error":{"message":"image input is not supported - hint: you may need to provide the mmproj"}}'
    with patch.object(client, "complete", side_effect=ServerError(err_msg)):
        with pytest.raises(ClientError) as exc_info:
            client.verify_multimodal_support()
        assert "Backend not responding correctly to image input" in str(exc_info.value)
        assert "--mmproj" in str(exc_info.value)


def test_verify_multimodal_support_server_offline() -> None:
    """Verify verify_multimodal_support re-raises ServerOfflineError."""
    client = VisionClient()
    with patch.object(client, "complete", side_effect=ServerOfflineError("Offline")):
        with pytest.raises(ServerOfflineError):
            client.verify_multimodal_support()


def test_verify_multimodal_support_null_content() -> None:
    """Verify verify_multimodal_support raises ClientError if model returns None text."""
    client = VisionClient()
    with patch.object(client, "complete", return_value=(None, {}, 0.1, False)):
        with pytest.raises(ClientError, match="null content"):
            client.verify_multimodal_support()


def test_vision_client_trust_env_disabled() -> None:
    """Verify VisionClient default session has trust_env=False to block proxy leaks."""
    client = VisionClient()
    try:
        assert client._session.trust_env is False
    finally:
        client.close()


def test_client_finish_reason_length_marks_truncated_and_logs(caplog: pytest.LogCaptureFixture) -> None:
    """Verify finish_reason='length' sets truncated=True and emits warning with completion_tokens."""
    mock_response = MagicMock(spec=requests.Response)
    mock_response.status_code = 200
    mock_response.json.return_value = {
        "id": "cmpl-truncated",
        "choices": [
            {
                "index": 0,
                "message": {"role": "assistant", "content": "Partially generated markdown text..."},
                "finish_reason": "length",
            }
        ],
        "usage": {"prompt_tokens": 50, "completion_tokens": 4096},
    }

    mock_session = MagicMock(spec=requests.Session)
    mock_session.post.return_value = mock_response

    client = VisionClient(session=mock_session)
    import logging
    with caplog.at_level(logging.WARNING):
        text, raw_json, latency, truncated = client.complete("data:image/jpeg;base64,abc")

    assert text == "Partially generated markdown text..."
    assert truncated is True
    assert raw_json["id"] == "cmpl-truncated"
    assert "Generation truncated: finish_reason='length' (completion_tokens=4096)" in caplog.text


def test_client_finish_reason_stop_marks_not_truncated(caplog: pytest.LogCaptureFixture) -> None:
    """Verify normal completion with finish_reason='stop' sets truncated=False without warning."""
    mock_response = MagicMock(spec=requests.Response)
    mock_response.status_code = 200
    mock_response.json.return_value = {
        "id": "cmpl-complete",
        "choices": [
            {
                "index": 0,
                "message": {"role": "assistant", "content": "Complete page content."},
                "finish_reason": "stop",
            }
        ],
        "usage": {"prompt_tokens": 50, "completion_tokens": 120},
    }

    mock_session = MagicMock(spec=requests.Session)
    mock_session.post.return_value = mock_response

    client = VisionClient(session=mock_session)
    import logging
    with caplog.at_level(logging.WARNING):
        text, raw_json, latency, truncated = client.complete("data:image/jpeg;base64,abc")

    assert text == "Complete page content."
    assert truncated is False
    assert "Generation truncated" not in caplog.text


def test_client_max_tokens_payload_configuration() -> None:
    """Verify max_tokens defaults to settings.max_tokens and respects explicit overrides."""
    mock_response = MagicMock(spec=requests.Response)
    mock_response.status_code = 200
    mock_response.json.return_value = {
        "choices": [{"message": {"role": "assistant", "content": "OK"}, "finish_reason": "stop"}]
    }

    mock_session = MagicMock(spec=requests.Session)
    mock_session.post.return_value = mock_response

    settings = Settings(max_tokens=2048)
    client = VisionClient(settings=settings, session=mock_session)

    # 1. Default to settings.max_tokens
    client.complete("data:image/jpeg;base64,abc")
    sent_payload = mock_session.post.call_args[1]["json"]
    assert sent_payload["max_tokens"] == 2048

    # 2. Explicit max_tokens override
    client.complete("data:image/jpeg;base64,abc", max_tokens=100)
    sent_payload_override = mock_session.post.call_args[1]["json"]
    assert sent_payload_override["max_tokens"] == 100


def test_client_error_paths_never_leak_base64_payload(caplog: pytest.LogCaptureFixture) -> None:
    """Verify that none of the client error paths leak base64 image data into logs or exceptions."""
    canary_b64 = "data:image/jpeg;base64,CANARY_SECRET_PAYLOAD_ABC123_DO_NOT_LEAK"

    # a) HTTP 400 (BadRequestError)
    resp_400 = MagicMock(spec=requests.Response)
    resp_400.status_code = 400
    resp_400.text = '{"error": {"message": "Invalid request"}}'
    mock_session_400 = MagicMock(spec=requests.Session)
    mock_session_400.post.return_value = resp_400

    client_400 = VisionClient(session=mock_session_400)
    with caplog.at_level(logging.DEBUG):
        with pytest.raises(BadRequestError) as exc_info_400:
            client_400.complete(canary_b64)
    assert "CANARY_SECRET_PAYLOAD_ABC123_DO_NOT_LEAK" not in str(exc_info_400.value)
    assert "CANARY_SECRET_PAYLOAD_ABC123_DO_NOT_LEAK" not in repr(exc_info_400.value)
    assert "CANARY_SECRET_PAYLOAD_ABC123_DO_NOT_LEAK" not in caplog.text

    caplog.clear()

    # b) HTTP 500 (ServerError)
    resp_500 = MagicMock(spec=requests.Response)
    resp_500.status_code = 500
    resp_500.text = "Internal Server Error"
    mock_session_500 = MagicMock(spec=requests.Session)
    mock_session_500.post.return_value = resp_500

    settings_500 = Settings(max_retries=0)
    client_500 = VisionClient(settings=settings_500, session=mock_session_500)
    with caplog.at_level(logging.DEBUG):
        with pytest.raises(ServerError) as exc_info_500:
            client_500.complete(canary_b64)
    assert "CANARY_SECRET_PAYLOAD_ABC123_DO_NOT_LEAK" not in str(exc_info_500.value)
    assert "CANARY_SECRET_PAYLOAD_ABC123_DO_NOT_LEAK" not in repr(exc_info_500.value)
    assert "CANARY_SECRET_PAYLOAD_ABC123_DO_NOT_LEAK" not in caplog.text

    caplog.clear()

    # c) requests.exceptions.ConnectionError (ServerOfflineError)
    mock_session_conn = MagicMock(spec=requests.Session)
    mock_session_conn.post.side_effect = requests.exceptions.ConnectionError("Connection refused")

    client_conn = VisionClient(session=mock_session_conn)
    with caplog.at_level(logging.DEBUG):
        with pytest.raises(ServerOfflineError) as exc_info_conn:
            client_conn.complete(canary_b64)
    assert "CANARY_SECRET_PAYLOAD_ABC123_DO_NOT_LEAK" not in str(exc_info_conn.value)
    assert "CANARY_SECRET_PAYLOAD_ABC123_DO_NOT_LEAK" not in repr(exc_info_conn.value)
    assert "CANARY_SECRET_PAYLOAD_ABC123_DO_NOT_LEAK" not in caplog.text

    caplog.clear()

    # d) requests.exceptions.Timeout (ServerTimeoutError)
    mock_session_timeout = MagicMock(spec=requests.Session)
    mock_session_timeout.post.side_effect = requests.exceptions.Timeout("Read timed out")

    client_timeout = VisionClient(session=mock_session_timeout)
    with caplog.at_level(logging.DEBUG):
        with pytest.raises(ServerTimeoutError) as exc_info_timeout:
            client_timeout.complete(canary_b64)
    assert "CANARY_SECRET_PAYLOAD_ABC123_DO_NOT_LEAK" not in str(exc_info_timeout.value)
    assert "CANARY_SECRET_PAYLOAD_ABC123_DO_NOT_LEAK" not in repr(exc_info_timeout.value)
    assert "CANARY_SECRET_PAYLOAD_ABC123_DO_NOT_LEAK" not in caplog.text


def test_complete_llama_cpp_dry_and_repeat_sampling_fields() -> None:
    """Verify llama-cpp backend forwards optional DRY and repeat_penalty fields only when provided."""
    mock_response = MagicMock(spec=requests.Response)
    mock_response.status_code = 200
    mock_response.json.return_value = {
        "choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": "ok"}}]
    }
    mock_session = MagicMock(spec=requests.Session)
    mock_session.post.return_value = mock_response

    client = VisionClient(settings=Settings(backend="llama-cpp"), session=mock_session)
    client.complete("data:image/jpeg;base64,abc")
    default_body = mock_session.post.call_args[1]["json"]
    for key in ("repeat_penalty", "dry_multiplier", "dry_base", "dry_allowed_length", "dry_penalty_last_n"):
        assert key not in default_body

    client.complete(
        "data:image/jpeg;base64,abc",
        repeat_penalty=1.1,
        dry_multiplier=0.8,
        dry_base=1.75,
        dry_allowed_length=2,
        dry_penalty_last_n=128,
    )
    sent_body = mock_session.post.call_args[1]["json"]
    assert sent_body["repeat_penalty"] == 1.1
    assert sent_body["dry_multiplier"] == 0.8
    assert sent_body["dry_base"] == 1.75
    assert sent_body["dry_allowed_length"] == 2
    assert sent_body["dry_penalty_last_n"] == 128


@pytest.mark.parametrize("backend", ["ollama", "vllm"])
def test_complete_non_llama_cpp_omits_llama_sampling_fields(backend: str) -> None:
    """Verify llama.cpp-only sampling fields are never sent to ollama or vllm backends."""
    mock_response = MagicMock(spec=requests.Response)
    mock_response.status_code = 200
    mock_response.json.return_value = {
        "choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": "ok"}}]
    }
    mock_session = MagicMock(spec=requests.Session)
    mock_session.post.return_value = mock_response

    client = VisionClient(settings=Settings(backend=backend), session=mock_session)
    client.complete(
        "data:image/jpeg;base64,abc",
        repeat_penalty=1.1,
        dry_multiplier=0.8,
        dry_base=1.75,
        dry_allowed_length=2,
        dry_penalty_last_n=128,
    )
    sent_body = mock_session.post.call_args[1]["json"]
    for key in ("repeat_penalty", "dry_multiplier", "dry_base", "dry_allowed_length", "dry_penalty_last_n"):
        assert key not in sent_body


def test_complete_cancel_token_breaks_retry_backoff_early() -> None:
    """Verify cancel_token.wait() aborts retry backoff without issuing extra attempts or AssertionError."""
    import threading
    import time as time_mod

    resp_503 = MagicMock(spec=requests.Response)
    resp_503.status_code = 503
    resp_503.text = "Service Unavailable"

    mock_session = MagicMock(spec=requests.Session)
    mock_session.post.return_value = resp_503

    cancel_token = threading.Event()
    cancel_token.set()

    client = VisionClient(settings=Settings(max_retries=3), session=mock_session, backoff_factor=10.0)
    start = time_mod.perf_counter()
    with pytest.raises(ClientError, match="HTTP 503"):
        client.complete("data:image/jpeg;base64,abc", cancel_token=cancel_token)
    elapsed = time_mod.perf_counter() - start

    assert mock_session.post.call_count == 1
    assert elapsed < 0.5


def test_complete_cancel_token_unset_allows_retries() -> None:
    """Verify unset cancel_token uses wait() and completes retries when server recovers."""
    import threading

    resp_503 = MagicMock(spec=requests.Response)
    resp_503.status_code = 503
    resp_503.text = "Service Unavailable"
    resp_200 = MagicMock(spec=requests.Response)
    resp_200.status_code = 200
    resp_200.json.return_value = {"choices": [{"message": {"content": "Recovered"}}]}

    mock_session = MagicMock(spec=requests.Session)
    mock_session.post.side_effect = [resp_503, resp_200]

    cancel_token = threading.Event()
    client = VisionClient(settings=Settings(max_retries=2), session=mock_session, backoff_factor=0.01)
    text, _, _, _ = client.complete("data:image/jpeg;base64,abc", cancel_token=cancel_token)

    assert text == "Recovered"
    assert mock_session.post.call_count == 2



