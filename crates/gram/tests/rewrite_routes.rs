//! Shared request and response checks for the configured Rewrite routes.

mod common;

use std::{
    fs, io,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

use common::{EVENT_HEADERS, LIMIT, read_request, request_on, stub};
use futures::{StreamExt, future::BoxFuture};
use gram::{
    SystemClock,
    provider::{
        ConfiguredRewriter,
        local::{Asset, Launch, LocalAssets, LocalProvider, Running},
    },
};
use gram_core::{RewriteError, Rewriter, Tone};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncWrite, AsyncWriteExt},
    net::UnixListener,
    time::timeout,
};

#[derive(Clone, Copy, Debug)]
enum Route {
    Local,
    Compatible,
    Anthropic,
    OpenCode,
}

struct Passage {
    tone: Tone,
    style: &'static str,
    input: &'static str,
    answer: [&'static str; 2],
}

const PASSAGES: [Passage; 3] = [
    Passage {
        tone: Tone::Concise,
        style: "Remove needless words",
        input: "Bitte beachte, dass `worker.retry=3` vor dem nächsten Lauf gesetzt werden muss.",
        answer: ["Setze `worker.retry=3` ", "vor dem nächsten Lauf."],
    },
    Passage {
        tone: Tone::Friendly,
        style: "warm, approachable, natural voice",
        input: "実行前に `--dry-run` を指定してください。\nログは /tmp/run.log にあります。",
        answer: [
            "まずは `--dry-run` を付けて試してみてください。\n",
            "ログは /tmp/run.log で確認できます。",
        ],
    },
    Passage {
        tone: Tone::Formal,
        style: "clear, professional, respectful voice",
        input: "Le job \"batch-42\" a pris 4,5 ms. On garde le code E_CONNRESET.",
        answer: [
            "La tâche \"batch-42\" a duré 4,5 ms. ",
            "Le code E_CONNRESET est conservé.",
        ],
    },
];

#[tokio::test]
async fn configured_local_rewrite() {
    check_route(Route::Local).await;
}

#[tokio::test]
async fn configured_openai_compatible_rewrite() {
    check_route(Route::Compatible).await;
}

#[tokio::test]
async fn configured_anthropic_rewrite() {
    check_route(Route::Anthropic).await;
}

#[tokio::test]
async fn configured_opencode_rewrite() {
    check_route(Route::OpenCode).await;
}

async fn check_route(route: Route) {
    // All routes receive the same successful passages. Repeat one passage
    // with an incomplete response to check that it cannot finish successfully.
    for passage in &PASSAGES {
        check_passage(route, passage, true).await;
    }
    check_passage(route, &PASSAGES[0], false).await;
}

async fn check_passage(route: Route, passage: &Passage, complete: bool) {
    timeout(LIMIT, async {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.toml");
        match route {
            Route::Local => {
                let socket = dir.path().join("rewrite.sock");
                let listener = UnixListener::bind(&socket).unwrap();
                let local = local_provider(dir.path(), socket);
                fs::write(&config, "[rewrite]\nprovider = 'local'\n").unwrap();
                let rewriter =
                    ConfiguredRewriter::new(Some(config), Some(local));
                let server = async {
                    if passage.input.contains('\n') {
                        for (input, answer) in passage.input.lines().zip(passage.answer) {
                            let line = Passage {
                                input,
                                answer: [answer.trim_end(), ""],
                                ..*passage
                            };
                            let (conn, _) = listener.accept().await.unwrap();
                            reply(read_request(conn).await, route, &line, complete).await;
                        }
                    } else {
                        let (conn, _) = listener.accept().await.unwrap();
                        reply(read_request(conn).await, route, passage, complete).await;
                    }
                };
                tokio::join!(server, check_output(&rewriter, route, passage, complete));
            }
            Route::Compatible | Route::Anthropic | Route::OpenCode => {
                let (listener, url) = stub().await;
                let (provider, model) = match route {
                    Route::Compatible => ("llama_cpp", "fixture-model"),
                    Route::Anthropic => ("anthropic", "fixture-model"),
                    Route::OpenCode => ("opencode", "fixture/fixture-model"),
                    Route::Local => unreachable!(),
                };
                fs::write(
                    &config,
                    format!(
                        "[rewrite]\nprovider = '{provider}'\nmodel = '{model}'\nendpoint = '{url}/v1'\n"
                    ),
                )
                .unwrap();
                let service = dir.path().join("service.json");
                if matches!(route, Route::OpenCode) {
                    let file = fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(&service)
                        .unwrap();
                    serde_json::to_writer(
                        file,
                        &json!({"url": url, "pid": std::process::id(), "password": "fixture-only"}),
                    )
                    .unwrap();
                }
                let rewriter = ConfiguredRewriter::new(Some(config), None);
                #[cfg(not(feature = "local-only"))]
let rewriter = rewriter.with_opencode_service(service)
                    .with_keys(|name| (name == "GRAM_ANTHROPIC_API_KEY").then(|| "fixture-only".into()));
                if cfg!(feature = "local-only") {
                    let mut stream = rewriter.rewrite(passage.input.into(), passage.tone);
                    tokio::select! {
                        _ = listener.accept() => panic!("contacted {route:?}"),
                        answer = stream.next() => assert_eq!(answer, Some(Err(RewriteError::Unavailable))),
                    }
                    return;
                }
                let server = async {
                    if matches!(route, Route::OpenCode) {
                        let (mut conn, headers, _) = request_on(&listener).await;
                        assert!(headers.starts_with("GET /api/info HTTP/1.1\r\n"));
                        let info = json!({"pid": std::process::id(), "version": "2.4.3"});
                        conn.write_all(json_response(info).as_bytes()).await.unwrap();
                    }
                    reply(request_on(&listener).await, route, passage, complete).await;
                };
                tokio::join!(server, check_output(&rewriter, route, passage, complete));
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{route:?} {:?} timed out (complete={complete})", passage.tone));
}

async fn check_output(
    rewriter: &ConfiguredRewriter,
    route: Route,
    passage: &Passage,
    complete: bool,
) {
    let output: Vec<_> = rewriter
        .rewrite(passage.input.into(), passage.tone)
        .collect()
        .await;
    let [first, second] = passage.answer;
    let expected = match (route, complete) {
        (Route::Local, true) if passage.input.contains('\n') => {
            vec![
                Ok(first.trim_end().into()),
                Ok("\n".into()),
                Ok(second.into()),
            ]
        }
        (Route::OpenCode, true) => vec![Ok(passage.answer.concat())],
        (Route::OpenCode, false) => vec![Err(RewriteError::BadOutput)],
        (_, true) => vec![Ok(first.into()), Ok(second.into())],
        (_, false) => vec![Ok(first.into()), Err(RewriteError::BadOutput)],
    };
    assert_eq!(output, expected, "{route:?}, {:?}", passage.tone);
}

async fn reply<S: AsyncWrite + Unpin>(
    (mut conn, headers, body): (S, String, Value),
    route: Route,
    passage: &Passage,
    complete: bool,
) {
    let path = match route {
        Route::Local | Route::Compatible => "/v1/chat/completions",
        Route::Anthropic => "/v1/messages",
        Route::OpenCode => "/api/experimental/generate/text",
    };
    assert!(
        headers.starts_with(&format!("POST {path} HTTP/1.1\r\n")),
        "{headers}"
    );
    let user = json!({"role": "user", "content": passage.input});
    let instructions = match route {
        Route::Local | Route::Compatible => {
            assert_eq!(body["stream"], true);
            assert_eq!(body["messages"][0]["role"], "system");
            if matches!(route, Route::Local) {
                assert_eq!(body["temperature"], 0.0);
                let last = body["messages"].as_array().unwrap().last().unwrap();
                assert_eq!(last["role"], "user");
                assert!(
                    last["content"]
                        .as_str()
                        .unwrap()
                        .ends_with(&format!(": {}", passage.input))
                );
            } else {
                assert_eq!(body["messages"][1], user);
            }
            body["messages"][0]["content"].as_str().unwrap()
        }
        Route::Anthropic => {
            assert_eq!(body["stream"], true);
            assert_eq!(body["messages"], json!([user]));
            body["system"].as_str().unwrap()
        }
        Route::OpenCode => {
            let prompt = body["prompt"].as_str().unwrap();
            prompt
                .strip_suffix(&format!("\n\n<passage>\n{}\n</passage>", passage.input))
                .expect("OpenCode prompt must end with the exact passage")
        }
    };
    assert!(
        instructions.contains(passage.style)
            && instructions.contains("original language")
            && instructions.contains("Keep all facts and intent unchanged"),
        "{route:?} {:?}: {instructions}",
        passage.tone
    );
    conn.write_all(response(route, passage.answer, complete).as_bytes())
        .await
        .unwrap();
}

fn response(route: Route, answer: [&str; 2], complete: bool) -> String {
    if matches!(route, Route::OpenCode) {
        // A 200 with no text in the expected envelope is invalid output.
        return json_response(if complete {
            json!({"data": {"text": answer.concat()}})
        } else {
            json!({"data": {}})
        });
    }

    let mut response = EVENT_HEADERS.to_owned();
    for text in answer.into_iter().take(if complete { 2 } else { 1 }) {
        let event = match route {
            Route::Local | Route::Compatible => {
                json!({"choices": [{"index": 0, "delta": {"content": text}}]})
            }
            Route::Anthropic => json!({
                "type": "content_block_delta", "index": 0,
                "delta": {"type": "text_delta", "text": text}
            }),
            Route::OpenCode => unreachable!(),
        };
        response.push_str(&format!("data: {event}\n\n"));
    }
    // A stream that closes after a delta but before its completion marker is invalid.
    if complete {
        response.push_str(match route {
            Route::Local | Route::Compatible => "data: [DONE]\n\n",
            Route::Anthropic => concat!(
                "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n",
                "data: {\"type\":\"message_stop\"}\n\n",
            ),
            Route::OpenCode => unreachable!(),
        });
    }
    response
}

fn json_response(body: Value) -> String {
    let body = body.to_string();
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    )
}

// Only the process launch is faked. The local supervisor and HTTP client use
// this socket as they would the socket of an already-ready llama-server.
#[derive(Clone)]
struct ReadySocket(PathBuf);

impl Running for ReadySocket {
    fn socket(&self) -> &Path {
        &self.0
    }

    fn has_exited(&mut self) -> bool {
        false
    }
}

impl Launch for ReadySocket {
    fn launch(
        &self,
        _path: std::path::PathBuf,
        _speculative: bool,
    ) -> BoxFuture<'_, io::Result<Box<dyn Running>>> {
        Box::pin(async { Ok(Box::new(self.clone()) as Box<dyn Running>) })
    }
}

fn local_provider(dir: &Path, socket: PathBuf) -> LocalProvider<SystemClock> {
    let model = dir.join("model.gguf");
    let runtime = dir.join("runtime");
    fs::create_dir(&runtime).unwrap();
    fs::write(&model, b"fixture model").unwrap();
    fs::write(runtime.join("llama-server"), b"").unwrap();
    LocalAssets::write_runtime_manifest(&runtime).unwrap();
    let fixture = Asset {
        url: "http://127.0.0.1:1/unused".into(),
        size: b"fixture model".len() as u64,
        sha256: format!("{:x}", Sha256::digest(b"fixture model")),
    };
    LocalProvider::new(
        LocalAssets::new(model, runtime, fixture.clone(), fixture),
        ReadySocket(socket),
        SystemClock,
    )
}
