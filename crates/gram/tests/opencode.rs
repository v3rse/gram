#![cfg(not(feature = "local-only"))]
mod common;

use std::{fs, os::unix::fs::PermissionsExt, path::Path, time::Duration};

use common::{LIMIT, lower, request_on, stub};
use futures::StreamExt;
use gram::{
    daemon_log::DaemonLog,
    provider::{ConfiguredRewriter, OpenCode},
};
use gram_core::{RewriteError, Rewriter, Tone};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
    time::{sleep, timeout},
};

const PASSWORD: &str = "service-secret";
// base64("opencode:service-secret")
const BASIC: &str = "b3BlbmNvZGU6c2VydmljZS1zZWNyZXQ=";

fn service(dir: &Path, url: &str) -> std::path::PathBuf {
    service_with(dir, url, std::process::id(), 0o600)
}

fn service_with(dir: &Path, url: &str, pid: u32, mode: u32) -> std::path::PathBuf {
    let path = dir.join("service.json");
    fs::write(
        &path,
        format!(
            "{{\"id\":\"x\",\"version\":\"2.4.3\",\"url\":\"{url}\",\"pid\":{pid},\
             \"password\":\"{PASSWORD}\"}}"
        ),
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
    path
}

fn json(status: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    )
}

/// Answers OpenCode's `GET /api/info` with this process's PID, as the real
/// service does for the PID in its file, then returns the next request.
async fn identified(listener: TcpListener) -> (TcpStream, String, serde_json::Value) {
    let (mut conn, headers, _) = request_on(&listener).await;
    assert!(headers.starts_with("GET /api/info HTTP/1.1"), "{headers}");
    assert!(headers.contains(BASIC));
    let info = format!("{{\"version\":\"2.4.3\",\"pid\":{}}}", std::process::id());
    conn.write_all(json("200 OK", &info).as_bytes())
        .await
        .unwrap();
    request_on(&listener).await
}

async fn first(provider: &OpenCode) -> Option<Result<String, RewriteError>> {
    provider
        .rewrite("A sample passage".into(), Tone::Formal)
        .next()
        .await
}

#[tokio::test]
async fn asks_generate_text_with_basic_auth_and_returns_the_answer_as_one_chunk() {
    let (listener, url) = stub().await;
    let dir = tempfile::tempdir().unwrap();
    let service = service(dir.path(), &url);
    let server = tokio::spawn(async move {
        let (mut conn, headers, body) = identified(listener).await;
        assert!(headers.starts_with("POST /api/experimental/generate/text HTTP/1.1"));
        assert!(lower(&headers).contains("authorization: basic "));
        assert!(headers.contains(BASIC));
        let prompt = body["prompt"].as_str().unwrap();
        assert!(prompt.contains("Friendly"));
        assert!(prompt.contains("<passage>\nA sample passage\n</passage>"));
        assert_eq!(
            body["model"],
            serde_json::json!({ "providerID": "opencode-go", "id": "deepseek-v4-flash" })
        );
        conn.write_all(json("200 OK", "{\"data\":{\"text\":\"Hello 🐈\"}}").as_bytes())
            .await
            .unwrap();
    });
    let provider = OpenCode::new(&service, "opencode-go/deepseek-v4-flash", LIMIT).unwrap();
    let mut output = provider.rewrite("A sample passage".into(), Tone::Friendly);
    assert_eq!(output.next().await, Some(Ok("Hello 🐈".into())));
    assert_eq!(output.next().await, None);
    server.await.unwrap();
}

#[tokio::test]
async fn leaves_the_model_to_opencode_when_none_is_chosen() {
    let (listener, url) = stub().await;
    let dir = tempfile::tempdir().unwrap();
    let service = service(dir.path(), &url);
    let server = tokio::spawn(async move {
        let (mut conn, _, body) = identified(listener).await;
        assert!(body.get("model").is_none());
        conn.write_all(json("200 OK", "{\"data\":{\"text\":\"Ok\"}}").as_bytes())
            .await
            .unwrap();
    });
    let provider = OpenCode::new(&service, "", LIMIT).unwrap();
    assert_eq!(first(&provider).await, Some(Ok("Ok".into())));
    server.await.unwrap();
}

#[test]
fn a_model_without_a_provider_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let service = service(dir.path(), "http://127.0.0.1:1");
    for model in ["deepseek", "/x", "x/"] {
        assert!(
            matches!(
                OpenCode::new(&service, model, LIMIT),
                Err(RewriteError::Unavailable)
            ),
            "{model}"
        );
    }
}

#[tokio::test]
async fn dropping_the_stream_closes_the_request() {
    let (listener, url) = stub().await;
    let dir = tempfile::tempdir().unwrap();
    let service = service(dir.path(), &url);
    let (sent, requested) = oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut conn, _, _) = identified(listener).await;
        sent.send(()).unwrap();
        // The model call is still running when gram goes away.
        let mut byte = [0];
        let closed = timeout(LIMIT, conn.read(&mut byte)).await.unwrap();
        assert!(matches!(closed, Ok(0) | Err(_)));
    });
    let provider = OpenCode::new(&service, "p/m", LIMIT).unwrap();
    let mut output = provider.rewrite("A sample passage".into(), Tone::Concise);
    let mut poll = Box::pin(output.next());
    tokio::select! {
        _ = &mut poll => panic!("no answer was sent"),
        _ = requested => {}
    }
    drop(poll);
    drop(output);
    server.await.unwrap();
}

#[tokio::test]
async fn reports_the_five_provider_errors() {
    let cases = [
        // Not signed in to the OpenCode service.
        (
            json(
                "401 Unauthorized",
                "{\"_tag\":\"UnauthorizedError\",\"message\":\"Authentication required\"}",
            ),
            RewriteError::Auth,
        ),
        // The model provider rejects the user's credentials.
        (
            json(
                "502 Bad Gateway",
                "{\"_tag\":\"ProviderRequestError\",\"providerID\":\"p\",\"reason\":\"authentication\",\"message\":\"x\"}",
            ),
            RewriteError::Auth,
        ),
        (
            json(
                "429 Too Many Requests",
                "{\"_tag\":\"ProviderRequestError\",\"providerID\":\"p\",\"reason\":\"rate_limit\",\"message\":\"x\",\"retryAfterMs\":1000}",
            ),
            RewriteError::RateLimited,
        ),
        (
            json(
                "502 Bad Gateway",
                "{\"_tag\":\"ProviderRequestError\",\"providerID\":\"p\",\"reason\":\"content_filter\",\"message\":\"x\"}",
            ),
            RewriteError::BadOutput,
        ),
        (
            json(
                "502 Bad Gateway",
                "{\"_tag\":\"ProviderRequestError\",\"providerID\":\"p\",\"reason\":\"overloaded\",\"status\":529,\"message\":\"x\"}",
            ),
            RewriteError::Unavailable,
        ),
        (
            json(
                "502 Bad Gateway",
                "{\"_tag\":\"ProviderRequestError\",\"providerID\":\"p\",\"reason\":\"provider\",\"status\":504,\"message\":\"x\"}",
            ),
            RewriteError::Timeout,
        ),
        (
            json(
                "404 Not Found",
                "{\"_tag\":\"ModelNotFoundError\",\"providerID\":\"p\",\"modelID\":\"m\",\"message\":\"Model not found: p/m\"}",
            ),
            RewriteError::Unavailable,
        ),
        (
            json(
                "400 Bad Request",
                "{\"_tag\":\"InvalidRequestError\",\"message\":\"x\"}",
            ),
            RewriteError::Unavailable,
        ),
        (
            json(
                "503 Service Unavailable",
                "{\"_tag\":\"UnavailableError\",\"message\":\"No model\"}",
            ),
            RewriteError::Unavailable,
        ),
        (
            "HTTP/1.1 504 Gateway Timeout\r\nContent-Length: 0\r\n\r\n".into(),
            RewriteError::Timeout,
        ),
        (json("200 OK", "not JSON"), RewriteError::BadOutput),
        (json("200 OK", "{\"data\":{}}"), RewriteError::BadOutput),
        (
            json("200 OK", "{\"data\":{\"text\":\"  \\n\"}}"),
            RewriteError::BadOutput,
        ),
        (String::new(), RewriteError::Timeout),
    ];
    for (response, expected) in cases {
        let (listener, url) = stub().await;
        let dir = tempfile::tempdir().unwrap();
        let service = service(dir.path(), &url);
        let hang = response.is_empty();
        let server = tokio::spawn(async move {
            let (mut conn, _, _) = identified(listener).await;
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
        let provider = OpenCode::new(&service, "p/m", deadline).unwrap();
        let mut output = provider.rewrite("A sample passage".into(), Tone::Formal);
        assert_eq!(output.next().await, Some(Err(expected)), "{expected:?}");
        assert_eq!(output.next().await, None);
        server.abort();
    }
}

#[tokio::test]
async fn opencode_not_running_is_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    // Nothing listens on this port.
    let (listener, url) = stub().await;
    drop(listener);
    let service = service(dir.path(), &url);
    let provider = OpenCode::new(&service, "p/m", LIMIT).unwrap();
    assert_eq!(first(&provider).await, Some(Err(RewriteError::Unavailable)));
}

#[test]
fn refuses_a_service_file_it_cannot_trust() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("nothing.json");
    assert!(matches!(
        OpenCode::new(&missing, "p/m", LIMIT),
        Err(RewriteError::Unavailable)
    ));
    // Readable by other users: the password is not private.
    let loose = service_with(dir.path(), "http://127.0.0.1:1", std::process::id(), 0o644);
    assert!(matches!(
        OpenCode::new(&loose, "p/m", LIMIT),
        Err(RewriteError::Unavailable)
    ));
    // The OpenCode that wrote it has exited.
    let stale = service_with(dir.path(), "http://127.0.0.1:1", u32::MAX, 0o600);
    assert!(matches!(
        OpenCode::new(&stale, "p/m", LIMIT),
        Err(RewriteError::Unavailable)
    ));
    // Only this machine: the password and passage never go elsewhere.
    for url in [
        "http://192.168.1.5:4096",
        "https://example.com",
        "http://opencode.example.com:4096",
        "http://user:pass@127.0.0.1:4096",
    ] {
        let remote = service_with(dir.path(), url, std::process::id(), 0o600);
        assert!(
            matches!(
                OpenCode::new(&remote, "p/m", LIMIT),
                Err(RewriteError::Unavailable)
            ),
            "{url}"
        );
    }
    fs::write(dir.path().join("broken.json"), "{").unwrap();
    fs::set_permissions(
        dir.path().join("broken.json"),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    assert!(matches!(
        OpenCode::new(&dir.path().join("broken.json"), "p/m", LIMIT),
        Err(RewriteError::Unavailable)
    ));
}

#[tokio::test]
async fn does_not_follow_a_redirect_with_the_password() {
    // Redirected on the identity check, and again on the Rewrite itself.
    for on_generate in [false, true] {
        let (listener, url) = stub().await;
        let (redirected, other) = stub().await;
        let dir = tempfile::tempdir().unwrap();
        let service = service(dir.path(), &url);
        let server = tokio::spawn(async move {
            let (mut conn, _, _) = if on_generate {
                identified(listener).await
            } else {
                request_on(&listener).await
            };
            let response = format!(
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: {other}/x\r\nContent-Length: 0\r\n\r\n"
            );
            conn.write_all(response.as_bytes()).await.unwrap();
        });
        let provider = OpenCode::new(&service, "p/m", LIMIT).unwrap();
        assert_eq!(first(&provider).await, Some(Err(RewriteError::Unavailable)));
        assert!(
            timeout(Duration::from_millis(100), redirected.accept())
                .await
                .is_err()
        );
        server.await.unwrap();
    }
}

#[tokio::test]
async fn sends_nothing_when_the_service_is_not_the_one_in_the_file() {
    // Whatever listens on the URL is not the OpenCode that wrote the file
    // (the PID was reused, or the port was taken): the passage must not go there.
    let other_pid = std::process::id() + 1;
    let answers = [
        json("200 OK", &format!("{{\"pid\":{other_pid}}}")),
        json("200 OK", "{\"version\":\"2.4.3\"}"),
        json("200 OK", "not JSON"),
        json("404 Not Found", "{}"),
        json("401 Unauthorized", "{\"_tag\":\"UnauthorizedError\"}"),
    ];
    for answer in answers {
        let (listener, url) = stub().await;
        let dir = tempfile::tempdir().unwrap();
        let service = service(dir.path(), &url);
        let config = dir.path().join("config.toml");
        fs::write(&config, "[rewrite]\nprovider = 'opencode'\n").unwrap();
        let log = dir.path().join("gram.log");
        let server = tokio::spawn(async move {
            let (mut conn, headers, _) = request_on(&listener).await;
            assert!(headers.starts_with("GET /api/info HTTP/1.1"), "{headers}");
            conn.write_all(answer.as_bytes()).await.unwrap();
            drop(conn);
            // No generate request follows.
            assert!(
                timeout(Duration::from_millis(200), listener.accept())
                    .await
                    .is_err()
            );
        });
        let provider = ConfiguredRewriter::new(Some(config), None)
            .with_opencode_service(service)
            .with_log(DaemonLog::new(log.clone()).sink());
        let mut output = provider.rewrite("A sample passage".into(), Tone::Concise);
        assert_eq!(output.next().await, Some(Err(RewriteError::Unavailable)));
        server.await.unwrap();
        assert!(!log.exists(), "the identity probe was logged as a Rewrite");
    }
}

#[tokio::test]
async fn dials_the_loopback_address_for_localhost() {
    let (listener, url) = stub().await;
    let dir = tempfile::tempdir().unwrap();
    let port = url.rsplit(':').next().unwrap();
    let service = service(dir.path(), &format!("http://localhost:{port}"));
    let server = tokio::spawn(async move {
        let (mut conn, headers, _) = identified(listener).await;
        assert!(lower(&headers).contains("host: 127.0.0.1:"), "{headers}");
        conn.write_all(json("200 OK", "{\"data\":{\"text\":\"Ok\"}}").as_bytes())
            .await
            .unwrap();
    });
    let provider = OpenCode::new(&service, "p/m", LIMIT).unwrap();
    assert_eq!(first(&provider).await, Some(Ok("Ok".into())));
    server.await.unwrap();
}

#[test]
fn refuses_a_service_file_that_is_a_symlink() {
    let dir = tempfile::tempdir().unwrap();
    let real = service(dir.path(), "http://127.0.0.1:1");
    let link = dir.path().join("link.json");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    assert!(matches!(
        OpenCode::new(&link, "p/m", LIMIT),
        Err(RewriteError::Unavailable)
    ));
    assert!(OpenCode::new(&real, "p/m", LIMIT).is_ok());
}

#[tokio::test]
async fn the_password_never_appears_in_debug_output_or_an_error() {
    let (listener, url) = stub().await;
    let dir = tempfile::tempdir().unwrap();
    let service = service(dir.path(), &url);
    let server = tokio::spawn(async move {
        let (mut conn, _, _) = identified(listener).await;
        let body = format!("{{\"_tag\":\"UnauthorizedError\",\"message\":\"Bad {PASSWORD}\"}}");
        conn.write_all(json("401 Unauthorized", &body).as_bytes())
            .await
            .unwrap();
    });
    let provider = OpenCode::new(&service, "p/m", LIMIT).unwrap();
    assert!(!format!("{provider:?}").contains(PASSWORD));
    let error = first(&provider).await;
    assert_eq!(error, Some(Err(RewriteError::Auth)));
    assert!(!format!("{error:?}").contains(PASSWORD));
    server.await.unwrap();
}

#[tokio::test]
async fn config_selects_opencode_and_never_falls_back() {
    let (listener, url) = stub().await;
    let dir = tempfile::tempdir().unwrap();
    let service = service(dir.path(), &url);
    let config = dir.path().join("config.toml");
    let log = dir.path().join("gram.log");
    fs::write(
        &config,
        "[rewrite]\nprovider = \"opencode\"\nmodel = \"opencode-go/fast\"\n",
    )
    .unwrap();
    let server = tokio::spawn(async move {
        let (mut conn, _, body) = identified(listener).await;
        assert_eq!(body["model"]["providerID"], "opencode-go");
        conn.write_all(json("200 OK", "{\"data\":{\"text\":\"Done\"}}").as_bytes())
            .await
            .unwrap();
    });
    let rewriter = ConfiguredRewriter::new(Some(config.clone()), None)
        .with_opencode_service(service)
        .with_keys(|_| panic!("OpenCode needs no key from gram"))
        .with_log(DaemonLog::new(log.clone()).sink());
    let mut output = rewriter.rewrite("A sample passage".into(), Tone::Concise);
    assert_eq!(output.next().await, Some(Ok("Done".into())));
    server.await.unwrap();
    assert_eq!(
        fs::read_to_string(log)
            .unwrap()
            .matches("INFO provider flow=rewrite provider=opencode result=started")
            .count(),
        1
    );

    // With OpenCode stopped, the Rewrite fails; it does not try another Provider.
    let gone = dir.path().join("gone.json");
    let rewriter = ConfiguredRewriter::new(Some(config), None).with_opencode_service(gone);
    let mut output = rewriter.rewrite("A sample passage".into(), Tone::Concise);
    assert_eq!(output.next().await, Some(Err(RewriteError::Unavailable)));
    assert_eq!(output.next().await, None);
}
