#![cfg(not(feature = "local-only"))]
use std::time::Duration;

use futures::StreamExt;
use gram::provider::OpenAiCompatible;
use gram_core::{RewriteError, Rewriter, Tone};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::oneshot,
    time::{sleep, timeout},
};

const LIMIT: Duration = Duration::from_secs(3);
const EVENT_HEADERS: &str =
    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
const FIRST: &[u8] =
    b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hello\"}}]}\r\n\r\n";

async fn stub() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    (listener, endpoint)
}

async fn request(listener: TcpListener) -> (TcpStream, String, serde_json::Value) {
    let (conn, _) = timeout(LIMIT, listener.accept()).await.unwrap().unwrap();
    let mut conn = BufReader::new(conn);
    let mut headers = String::new();
    let mut length = 0;
    loop {
        let mut line = String::new();
        conn.read_line(&mut line).await.unwrap();
        if line == "\r\n" {
            break;
        }
        assert!(!line.is_empty(), "request closed before headers");
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().unwrap();
        }
        headers.push_str(&line);
    }
    let mut body = vec![0; length];
    conn.read_exact(&mut body).await.unwrap();
    (
        conn.into_inner(),
        headers,
        serde_json::from_slice(&body).unwrap(),
    )
}

#[tokio::test]
async fn delivers_chat_completion_deltas_before_the_response_finishes() {
    let (listener, endpoint) = stub().await;
    let (send_rest, first_visible) = oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut conn, headers, body) = request(listener).await;
        assert!(headers.starts_with("POST /v1/chat/completions HTTP/1.1"));
        assert!(headers.contains("authorization: Bearer contract-key"));
        assert_eq!(body["model"], "stub-model");
        assert_eq!(body["stream"], true);
        assert!(body.get("max_tokens").is_none());
        assert!(body.get("max_completion_tokens").is_none());
        assert!(
            body["messages"][0]["content"]
                .as_str()
                .unwrap()
                .contains("Friendly")
        );
        assert_eq!(body["messages"][1]["content"], "A sample passage");
        conn.write_all(EVENT_HEADERS.as_bytes()).await.unwrap();
        conn.write_all(FIRST).await.unwrap();
        first_visible.await.unwrap();
        let data =
            "data: {\"choices\":[{\"index\":0,\r\ndata: \"delta\":{\"content\":\" 🐈\"}}]}\r\n\r\n";
        let split = data.find('🐈').unwrap() + 1;
        conn.write_all(&data.as_bytes()[..split]).await.unwrap();
        conn.write_all(&data.as_bytes()[split..]).await.unwrap();
        conn.write_all(b"data: [DONE]\r\n\r\n").await.unwrap();
    });
    let provider =
        OpenAiCompatible::new(&endpoint, "stub-model", Some("contract-key"), LIMIT).unwrap();
    let mut output = provider.rewrite("A sample passage".into(), Tone::Friendly);
    assert_eq!(
        timeout(LIMIT, output.next()).await.unwrap(),
        Some(Ok("Hello".into()))
    );
    send_rest.send(()).unwrap();
    assert_eq!(output.next().await, Some(Ok(" 🐈".into())));
    assert_eq!(output.next().await, None);
    server.await.unwrap();
}

#[tokio::test]
async fn dropping_a_stream_closes_the_in_flight_response() {
    let (listener, endpoint) = stub().await;
    let server = tokio::spawn(async move {
        let (mut conn, _, _) = request(listener).await;
        conn.write_all(EVENT_HEADERS.as_bytes()).await.unwrap();
        conn.write_all(FIRST).await.unwrap();
        let mut byte = [0];
        let stopped = timeout(LIMIT, conn.read(&mut byte)).await.unwrap();
        assert!(matches!(stopped, Ok(0) | Err(_)));
    });
    let provider = OpenAiCompatible::new(&endpoint, "stub-model", None, LIMIT).unwrap();
    let mut output = provider.rewrite("A sample passage".into(), Tone::Concise);
    assert_eq!(output.next().await, Some(Ok("Hello".into())));
    drop(output);
    server.await.unwrap();
}

#[tokio::test]
async fn reports_the_five_provider_errors() {
    for (response, expected) in [
        (
            "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n",
            RewriteError::Unavailable,
        ),
        (
            "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n",
            RewriteError::Auth,
        ),
        (
            "HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\n\r\n",
            RewriteError::RateLimited,
        ),
        (
            "HTTP/1.1 524 A Timeout Occurred\r\nContent-Length: 0\r\n\r\n",
            RewriteError::Timeout,
        ),
        (
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: not JSON\n\n",
            RewriteError::BadOutput,
        ),
        ("", RewriteError::Timeout),
    ] {
        let (listener, endpoint) = stub().await;
        let server = tokio::spawn(async move {
            let (mut conn, _, _) = request(listener).await;
            if response.is_empty() {
                sleep(LIMIT).await;
            } else {
                conn.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let deadline = if response.is_empty() {
            Duration::from_millis(150)
        } else {
            LIMIT
        };
        let provider = OpenAiCompatible::new(&endpoint, "stub-model", None, deadline).unwrap();
        let mut output = provider.rewrite("A sample passage".into(), Tone::Formal);
        assert_eq!(output.next().await, Some(Err(expected)));
        assert_eq!(output.next().await, None);
        server.abort();
    }
}

#[test]
fn requires_https_except_on_loopback() {
    for endpoint in [
        "http://api.example.com/v1",
        "http://localhost.example.com/v1",
        "http://192.168.1.1/v1",
        "http://128.0.0.1/v1",
        "http://[::2]/v1",
    ] {
        assert!(
            matches!(
                OpenAiCompatible::new(endpoint, "model", Some("key"), LIMIT),
                Err(RewriteError::Unavailable)
            ),
            "{endpoint}"
        );
    }
    for endpoint in [
        "https://api.example.com/v1",
        "http://127.0.0.1:8080/v1",
        "http://127.255.255.254/v1",
        "http://[::1]:8080/v1",
        "http://localhost:8080/v1",
    ] {
        assert!(
            OpenAiCompatible::new(endpoint, "model", Some("key"), LIMIT).is_ok(),
            "{endpoint}"
        );
    }
}

#[tokio::test]
async fn reports_a_rate_limit_sent_after_streaming_has_started() {
    let (listener, endpoint) = stub().await;
    let server = tokio::spawn(async move {
        let (mut conn, _, _) = request(listener).await;
        conn.write_all(EVENT_HEADERS.as_bytes()).await.unwrap();
        conn.write_all(FIRST).await.unwrap();
        conn.write_all(b"data: {\"error\":{\"code\":429,\"message\":\"Provider detail\"}}\n\n")
            .await
            .unwrap();
    });
    let provider = OpenAiCompatible::new(&endpoint, "stub-model", None, LIMIT).unwrap();
    let mut output = provider.rewrite("A sample passage".into(), Tone::Concise);
    assert_eq!(output.next().await, Some(Ok("Hello".into())));
    assert_eq!(output.next().await, Some(Err(RewriteError::RateLimited)));
    assert_eq!(output.next().await, None);
    server.await.unwrap();
}

#[tokio::test]
async fn does_not_follow_a_redirect_to_another_endpoint() {
    let (listener, endpoint) = stub().await;
    let (redirected, _) = stub().await;
    let location = format!("http://{}/other", redirected.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut conn, _, _) = request(listener).await;
        let response = format!(
            "HTTP/1.1 307 Temporary Redirect\r\nLocation: {location}\r\nContent-Length: 0\r\n\r\n"
        );
        conn.write_all(response.as_bytes()).await.unwrap();
    });
    let provider =
        OpenAiCompatible::new(&endpoint, "stub-model", Some("contract-key"), LIMIT).unwrap();
    let mut output = provider.rewrite("A sample passage".into(), Tone::Concise);
    assert_eq!(output.next().await, Some(Err(RewriteError::Unavailable)));
    assert!(
        timeout(Duration::from_millis(100), redirected.accept())
            .await
            .is_err()
    );
    server.await.unwrap();
}

#[cfg(not(feature = "local-only"))]
#[tokio::test]
async fn reads_the_provider_from_config_without_using_a_key_written_there() {
    let (listener, endpoint) = stub().await;
    let config = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(
        config.path(),
        format!(
            "[rewrite]\nprovider = \"llama_cpp\"\nendpoint = \"{endpoint}/chat/completions\"\n\
             model = \"chosen-model\"\napi_key = \"ignore-this-config-value\""
        ),
    )
    .unwrap();
    let server = tokio::spawn(async move {
        let (mut conn, headers, body) = request(listener).await;
        assert!(headers.starts_with("POST /v1/chat/completions HTTP/1.1"));
        assert!(!headers.contains("ignore-this-config-value"));
        assert_eq!(body["model"], "chosen-model");
        conn.write_all(EVENT_HEADERS.as_bytes()).await.unwrap();
        conn.write_all(FIRST).await.unwrap();
        conn.write_all(b"data: [DONE]\n\n").await.unwrap();
    });
    let provider = gram::provider::ConfiguredRewriter::new(Some(config.path().into()), None);
    let mut output = provider.rewrite("A sample passage".into(), Tone::Concise);
    assert_eq!(output.next().await, Some(Ok("Hello".into())));
    assert_eq!(output.next().await, None);
    server.await.unwrap();
}

#[tokio::test]
async fn the_key_never_appears_in_debug_output_or_a_provider_error() {
    const KEY: &str = "sk-contract-secret-key";
    let (listener, endpoint) = stub().await;
    let server = tokio::spawn(async move {
        let (mut conn, headers, _) = request(listener).await;
        assert!(headers.contains(KEY));
        // A Provider that echoes the credential back in its error text.
        let body = format!("{{\"error\":{{\"message\":\"Bad key {KEY}\"}}}}");
        let response = format!(
            "HTTP/1.1 401 Unauthorized\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        conn.write_all(response.as_bytes()).await.unwrap();
    });
    let provider = OpenAiCompatible::new(&endpoint, "stub-model", Some(KEY), LIMIT).unwrap();
    assert!(!format!("{provider:?}").contains(KEY));
    let mut output = provider.rewrite("A sample passage".into(), Tone::Concise);
    let error = output.next().await;
    assert_eq!(error, Some(Err(RewriteError::Auth)));
    assert!(!format!("{error:?}").contains(KEY));
    server.await.unwrap();
}
