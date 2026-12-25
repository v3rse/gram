#![cfg(not(feature = "local-only"))]
mod common;

use std::time::Duration;

use common::{EVENT_HEADERS, LIMIT, lower, request, stub};
use futures::StreamExt;
use gram::provider::{Anthropic, ConfiguredRewriter};
use gram_core::{RewriteError, Rewriter, Tone};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::oneshot,
    time::{sleep, timeout},
};

const START: &str = "event: message_start\r\n\
    data: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"role\":\"assistant\",\"content\":[]}}\r\n\r\n\
    event: content_block_start\r\n\
    data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\r\n\r\n\
    event: ping\r\ndata: {\"type\":\"ping\"}\r\n\r\n";
const HELLO: &str = "event: content_block_delta\r\n\
    data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello\"}}\r\n\r\n";
const FINISH: &str = "event: message_delta\r\n\
    data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\r\n\r\n\
    event: message_stop\r\ndata: {\"type\":\"message_stop\"}\r\n\r\n";

fn provider(url: &str, deadline: Duration) -> Anthropic {
    Anthropic::new(&format!("{url}/v1"), "stub-model", "contract-key", deadline).unwrap()
}

#[tokio::test]
async fn delivers_text_deltas_before_the_message_finishes() {
    let (listener, url) = stub().await;
    let (send_rest, first_visible) = oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut conn, headers, body) = request(listener).await;
        let headers = lower(&headers);
        assert!(headers.starts_with("post /v1/messages http/1.1"));
        assert!(headers.contains("x-api-key: contract-key"));
        assert!(headers.contains("anthropic-version: 2023-06-01"));
        assert!(!headers.contains("authorization"));
        assert_eq!(body["model"], "stub-model");
        assert_eq!(body["stream"], true);
        // An unknown model gets no `thinking` field: some models reject it.
        assert!(body.get("thinking").is_none());
        assert!(body["max_tokens"].as_u64().unwrap() > 0);
        assert!(body["system"].as_str().unwrap().contains("Friendly"));
        assert_eq!(
            body["messages"],
            serde_json::json!([{ "role": "user", "content": "A sample passage" }])
        );
        conn.write_all(EVENT_HEADERS.as_bytes()).await.unwrap();
        conn.write_all(START.as_bytes()).await.unwrap();
        conn.write_all(HELLO.as_bytes()).await.unwrap();
        first_visible.await.unwrap();
        // A delta that is not text is ignored. A character split across
        // network chunks arrives whole.
        let data = "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{}\"}}\r\n\r\n\
            data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\" 🐈\"}}\r\n\r\n";
        let split = data.find('🐈').unwrap() + 1;
        conn.write_all(&data.as_bytes()[..split]).await.unwrap();
        conn.write_all(&data.as_bytes()[split..]).await.unwrap();
        conn.write_all(FINISH.as_bytes()).await.unwrap();
    });
    let provider = provider(&url, LIMIT);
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
    let (listener, url) = stub().await;
    let server = tokio::spawn(async move {
        let (mut conn, _, _) = request(listener).await;
        conn.write_all(EVENT_HEADERS.as_bytes()).await.unwrap();
        conn.write_all(START.as_bytes()).await.unwrap();
        conn.write_all(HELLO.as_bytes()).await.unwrap();
        let mut byte = [0];
        let stopped = timeout(LIMIT, conn.read(&mut byte)).await.unwrap();
        assert!(matches!(stopped, Ok(0) | Err(_)));
    });
    let provider = provider(&url, LIMIT);
    let mut output = provider.rewrite("A sample passage".into(), Tone::Concise);
    assert_eq!(output.next().await, Some(Ok("Hello".into())));
    drop(output);
    server.await.unwrap();
}

#[tokio::test]
async fn dropping_a_stream_before_the_first_chunk_closes_the_request() {
    let (listener, url) = stub().await;
    let server = tokio::spawn(async move {
        let (mut conn, _, _) = request(listener).await;
        let mut byte = [0];
        let stopped = timeout(LIMIT, conn.read(&mut byte)).await.unwrap();
        assert!(matches!(stopped, Ok(0) | Err(_)));
    });
    let provider = provider(&url, LIMIT);
    let mut output = provider.rewrite("A sample passage".into(), Tone::Concise);
    // Polling once sends the request; the Provider has not answered.
    assert!(
        timeout(Duration::from_millis(200), output.next())
            .await
            .is_err()
    );
    drop(output);
    server.await.unwrap();
}

/// The `thinking` field a model accepts. Models that think by default and
/// accept `disabled` get it, to start the text sooner. Sonnet 5.5 and Opus 5.5
/// reject `disabled` with a 400 and Fable 5.2 rejects any explicit setting, so
/// those get no field, or `between_tools` where that turns thinking off.
#[tokio::test]
async fn sends_thinking_settings_only_to_models_that_accept_them() {
    let cases = [
        ("claude-haiku-5-5", Some("disabled")),
        ("claude-opus-5", Some("disabled")),
        ("claude-sonnet-5", Some("disabled")),
        ("claude-sonnet-5-5", Some("between_tools")),
        // These reject `disabled`; omitting the field is valid.
        ("claude-opus-5-5", None),
        ("claude-fable-5-2", None),
        ("claude-fable-5-1", None),
        ("claude-mythos-5-2", None),
        // Older models think only when asked to.
        ("claude-opus-4-8", None),
        ("claude-haiku-4-5", None),
        ("some-proxy-model", None),
    ];
    for (model, expected) in cases {
        let (listener, url) = stub().await;
        let server = tokio::spawn(async move {
            let (mut conn, _, body) = request(listener).await;
            let thinking = body.get("thinking");
            match expected {
                Some(kind) => assert_eq!(thinking, Some(&serde_json::json!({ "type": kind }))),
                None => assert!(thinking.is_none(), "{model}"),
            }
            conn.write_all(stream_of(&format!("{START}{HELLO}{FINISH}")).as_bytes())
                .await
                .unwrap();
        });
        let provider = Anthropic::new(&format!("{url}/v1"), model, "contract-key", LIMIT).unwrap();
        let mut output = provider.rewrite("A sample passage".into(), Tone::Friendly);
        assert_eq!(output.next().await, Some(Ok("Hello".into())), "{model}");
        server.await.unwrap();
    }
}

/// Models that think by default send a `thinking` block before the text. The
/// text is the first `text` block, wherever it sits, and thinking is never shown.
#[tokio::test]
async fn takes_the_text_from_the_first_text_block_after_thinking() {
    let (listener, url) = stub().await;
    let thinking = "event: content_block_start\r\n\
        data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\r\n\r\n\
        event: content_block_delta\r\n\
        data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"Hmm\"}}\r\n\r\n\
        event: content_block_delta\r\n\
        data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"abc\"}}\r\n\r\n\
        event: content_block_stop\r\ndata: {\"type\":\"content_block_stop\",\"index\":0}\r\n\r\n\
        event: content_block_start\r\n\
        data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\r\n\r\n";
    let text = |chunk: &str| {
        format!(
            "event: content_block_delta\r\n\
            data: {{\"type\":\"content_block_delta\",\"index\":1,\"delta\":{{\"type\":\"text_delta\",\"text\":\"{chunk}\"}}}}\r\n\r\n"
        )
    };
    let body = format!("{thinking}{}{}{FINISH}", text("Hello"), text(" again"));
    let server = tokio::spawn(async move {
        let (mut conn, _, _) = request(listener).await;
        conn.write_all(stream_of(&body).as_bytes()).await.unwrap();
    });
    let provider = provider(&url, LIMIT);
    let output: Vec<_> = provider
        .rewrite("A sample passage".into(), Tone::Friendly)
        .collect()
        .await;
    assert_eq!(output, [Ok("Hello".into()), Ok(" again".into())]);
    server.await.unwrap();
}

/// A message that only thinks and never writes text is not an answer.
#[tokio::test]
async fn thinking_without_text_is_bad_output() {
    let (listener, url) = stub().await;
    let body = "event: content_block_start\r\n\
        data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\r\n\r\n\
        event: content_block_delta\r\n\
        data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"Hmm\"}}\r\n\r\n";
    let body = format!("{body}{FINISH}");
    let server = tokio::spawn(async move {
        let (mut conn, _, _) = request(listener).await;
        conn.write_all(stream_of(&body).as_bytes()).await.unwrap();
    });
    let provider = provider(&url, LIMIT);
    let mut output = provider.rewrite("A sample passage".into(), Tone::Friendly);
    assert_eq!(output.next().await, Some(Err(RewriteError::BadOutput)));
    server.await.unwrap();
}

fn stream_of(events: &str) -> String {
    format!("{EVENT_HEADERS}{events}")
}

#[tokio::test]
async fn reports_the_five_provider_errors() {
    let cases: Vec<(String, RewriteError)> = vec![
        // HTTP failures before any text.
        (
            "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n".into(),
            RewriteError::Unavailable,
        ),
        (
            "HTTP/1.1 529 Overloaded\r\nContent-Length: 0\r\n\r\n".into(),
            RewriteError::Unavailable,
        ),
        (
            "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n".into(),
            RewriteError::Auth,
        ),
        (
            "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n".into(),
            RewriteError::Auth,
        ),
        (
            "HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\n\r\n".into(),
            RewriteError::RateLimited,
        ),
        (
            "HTTP/1.1 504 Gateway Timeout\r\nContent-Length: 0\r\n\r\n".into(),
            RewriteError::Timeout,
        ),
        // An error event inside a stream that already started.
        (
            stream_of(
                "event: error\r\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\r\n\r\n",
            ),
            RewriteError::Unavailable,
        ),
        (
            stream_of(
                "data: {\"type\":\"error\",\"error\":{\"type\":\"rate_limit_error\",\"message\":\"x\"}}\r\n\r\n",
            ),
            RewriteError::RateLimited,
        ),
        (
            stream_of(
                "data: {\"type\":\"error\",\"error\":{\"type\":\"authentication_error\",\"message\":\"x\"}}\r\n\r\n",
            ),
            RewriteError::Auth,
        ),
        // Output the Rewrite cannot use.
        (stream_of("data: not JSON\r\n\r\n"), RewriteError::BadOutput),
        (
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}"
                .into(),
            RewriteError::BadOutput,
        ),
        // The message ends with no text.
        (
            stream_of(&format!("{START}{FINISH}")),
            RewriteError::BadOutput,
        ),
        // The model ran out of tokens: the text is cut off.
        (
            stream_of(&format!(
                "{START}{HELLO}data: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"max_tokens\"}}}}\r\n\r\n\
                 data: {{\"type\":\"message_stop\"}}\r\n\r\n"
            )),
            RewriteError::BadOutput,
        ),
        // The model refused.
        (
            stream_of(&format!(
                "{START}data: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"refusal\"}}}}\r\n\r\n\
                 data: {{\"type\":\"message_stop\"}}\r\n\r\n"
            )),
            RewriteError::BadOutput,
        ),
        // The connection closes before `message_stop`.
        (
            stream_of(&format!("{START}{HELLO}")),
            RewriteError::BadOutput,
        ),
        // The server never answers.
        (String::new(), RewriteError::Timeout),
    ];
    for (response, expected) in cases {
        let (listener, url) = stub().await;
        let hang = response.is_empty();
        let server = tokio::spawn(async move {
            let (mut conn, _, _) = request(listener).await;
            if hang {
                sleep(LIMIT).await;
            } else {
                conn.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let deadline = if hang {
            Duration::from_millis(150)
        } else {
            LIMIT
        };
        let provider = provider(&url, deadline);
        let mut output = provider.rewrite("A sample passage".into(), Tone::Formal);
        let mut last = None;
        while let Some(item) = output.next().await {
            last = Some(item);
            if matches!(last, Some(Err(_))) {
                break;
            }
        }
        assert_eq!(last, Some(Err(expected)), "{expected:?}");
        assert_eq!(output.next().await, None);
        server.abort();
    }
}

#[test]
fn requires_https_except_on_loopback() {
    for endpoint in [
        "http://api.example.com/v1",
        "http://192.168.1.1/v1",
        "http://localhost.example.com/v1",
    ] {
        assert!(matches!(
            Anthropic::new(endpoint, "model", "key", LIMIT),
            Err(RewriteError::Unavailable)
        ));
    }
    for endpoint in ["https://api.anthropic.com/v1", "http://127.0.0.1:1/v1"] {
        assert!(Anthropic::new(endpoint, "model", "key", LIMIT).is_ok());
    }
    assert!(matches!(
        Anthropic::new("https://api.anthropic.com/v1", " ", "key", LIMIT),
        Err(RewriteError::Unavailable)
    ));
}

#[tokio::test]
async fn does_not_follow_a_redirect_with_the_key() {
    let (listener, url) = stub().await;
    let (redirected, other) = stub().await;
    let server = tokio::spawn(async move {
        let (mut conn, _, _) = request(listener).await;
        let response = format!(
            "HTTP/1.1 307 Temporary Redirect\r\nLocation: {other}/x\r\nContent-Length: 0\r\n\r\n"
        );
        conn.write_all(response.as_bytes()).await.unwrap();
    });
    let provider = provider(&url, LIMIT);
    let mut output = provider.rewrite("A sample passage".into(), Tone::Concise);
    assert_eq!(output.next().await, Some(Err(RewriteError::Unavailable)));
    assert!(
        timeout(Duration::from_millis(100), redirected.accept())
            .await
            .is_err()
    );
    server.await.unwrap();
}

#[tokio::test]
async fn the_key_never_appears_in_debug_output_or_a_provider_error() {
    const KEY: &str = "sk-ant-contract-secret";
    let (listener, url) = stub().await;
    let server = tokio::spawn(async move {
        let (mut conn, headers, _) = request(listener).await;
        assert!(headers.contains(KEY));
        let body = format!("{{\"type\":\"error\",\"error\":{{\"message\":\"Bad key {KEY}\"}}}}");
        let response = format!(
            "HTTP/1.1 401 Unauthorized\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        conn.write_all(response.as_bytes()).await.unwrap();
    });
    let provider = Anthropic::new(&format!("{url}/v1"), "stub-model", KEY, LIMIT).unwrap();
    assert!(!format!("{provider:?}").contains(KEY));
    let mut output = provider.rewrite("A sample passage".into(), Tone::Concise);
    let error = output.next().await;
    assert_eq!(error, Some(Err(RewriteError::Auth)));
    assert!(!format!("{error:?}").contains(KEY));
    server.await.unwrap();
}

fn config(url: &str) -> tempfile::NamedTempFile {
    let config = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(
        config.path(),
        format!(
            "[rewrite]\nprovider = \"anthropic\"\nendpoint = \"{url}/v1\"\n\
             model = \"chosen-model\"\napi_key = \"ignore-this-config-value\""
        ),
    )
    .unwrap();
    config
}

#[tokio::test]
async fn config_selects_anthropic_and_reads_the_key_from_gram_anthropic_api_key() {
    let (listener, url) = stub().await;
    let config = config(&url);
    let server = tokio::spawn(async move {
        let (mut conn, headers, body) = request(listener).await;
        assert!(lower(&headers).contains("x-api-key: env-key"));
        assert!(!headers.contains("ignore-this-config-value"));
        assert_eq!(body["model"], "chosen-model");
        conn.write_all(EVENT_HEADERS.as_bytes()).await.unwrap();
        conn.write_all(START.as_bytes()).await.unwrap();
        conn.write_all(HELLO.as_bytes()).await.unwrap();
        conn.write_all(FINISH.as_bytes()).await.unwrap();
    });
    let rewriter = ConfiguredRewriter::new(Some(config.path().into()), None)
        .with_keys(|name| (name == "GRAM_ANTHROPIC_API_KEY").then(|| "env-key".to_owned()));
    let mut output = rewriter.rewrite("A sample passage".into(), Tone::Concise);
    assert_eq!(output.next().await, Some(Ok("Hello".into())));
    assert_eq!(output.next().await, None);
    server.await.unwrap();
}

#[tokio::test]
async fn a_correction_leaves_a_model_that_always_thinks_room_to_answer() {
    let (listener, url) = stub().await;
    let config = config(&url);
    let text = std::fs::read_to_string(config.path()).unwrap();
    std::fs::write(
        config.path(),
        text.replace("chosen-model", "claude-opus-5-5"),
    )
    .unwrap();
    let server = tokio::spawn(async move {
        let (mut conn, _, body) = request(listener).await;
        assert_eq!(body["model"], "claude-opus-5-5");
        assert!(body.get("thinking").is_none());
        // 64 + half of the seven input bytes, rounded up, plus the thinking headroom.
        assert_eq!(body["max_tokens"], 68 + 8_192);
        conn.write_all(EVENT_HEADERS.as_bytes()).await.unwrap();
        conn.write_all(START.as_bytes()).await.unwrap();
        conn.write_all(HELLO.as_bytes()).await.unwrap();
        conn.write_all(FINISH.as_bytes()).await.unwrap();
    });
    let rewriter = ConfiguredRewriter::new(Some(config.path().into()), None)
        .with_keys(|name| (name == "GRAM_ANTHROPIC_API_KEY").then(|| "env-key".to_owned()));
    let mut output = rewriter.complete_configured("teh dog".into(), "Correct this".into());
    assert_eq!(output.next().await, Some(Ok("Hello".into())));
    assert_eq!(output.next().await, None);
    server.await.unwrap();
}

#[tokio::test]
async fn a_missing_key_is_an_auth_error_without_a_request() {
    let (listener, url) = stub().await;
    let config = config(&url);
    for keys in [None, Some("  ")] {
        let rewriter = ConfiguredRewriter::new(Some(config.path().into()), None)
            .with_keys(move |_| keys.map(str::to_owned));
        let mut output = rewriter.rewrite("A sample passage".into(), Tone::Concise);
        assert_eq!(output.next().await, Some(Err(RewriteError::Auth)));
        assert_eq!(output.next().await, None);
    }
    // No fallback to another Provider and no request to this one.
    assert!(
        timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err()
    );
}
