//! The local Provider's files and its `llama-server` lifecycle (GRAM-39). Downloads come from a
//! stub on the loopback; the server is an in-process stand-in on a Unix socket, so nothing here
//! needs the real 530 MB model.

#[path = "../../test-support/executable.rs"]
mod executable;

use executable::write_executable;
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use futures::{FutureExt, StreamExt, TryStreamExt, future::BoxFuture};
use gram::{
    SystemClock,
    daemon_log::DaemonLog,
    provider::{
        ConfiguredRewriter,
        local::{Asset, Launch, LocalAssets, LocalProvider, Running},
    },
};
use gram_core::{
    Clock, DownloadError, DownloadProgress, LocalModelTier, RewriteError, Rewriter, Tone, Trigger,
    testing::FakeClock,
};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, UnixListener},
    task::JoinHandle,
    time::timeout,
};

const LIMIT: Duration = Duration::from_secs(5);

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

// ---- Downloads -------------------------------------------------------------------------

/// What the stub serves at a path.
#[derive(Clone)]
enum Body {
    Whole(Vec<u8>),
    /// Sends the first `n` bytes of a body of the stated length, then stalls.
    Stall(Vec<u8>, usize),
    /// Hold the first request open for cancellation, then serve a complete retry.
    StallOnce(Vec<u8>, Arc<AtomicUsize>),
    Missing,
}

fn ok_head(length: usize) -> String {
    format!("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {length}\r\n\r\n")
}

/// One request per connection. Every answer says `Connection: close`: without it the client
/// keeps the connection for its next request, and that request fails if the close gets there late.
async fn stub(routes: Vec<(&'static str, Body)>) -> (String, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        loop {
            let Ok((conn, _)) = listener.accept().await else {
                return;
            };
            let routes = routes.clone();
            tokio::spawn(async move {
                let mut conn = BufReader::new(conn);
                let mut line = String::new();
                conn.read_line(&mut line).await.unwrap();
                let path = line.split_whitespace().nth(1).unwrap().to_owned();
                loop {
                    let mut header = String::new();
                    conn.read_line(&mut header).await.unwrap();
                    if header == "\r\n" || header.is_empty() {
                        break;
                    }
                }
                let body = routes
                    .iter()
                    .find(|(route, _)| *route == path)
                    .map_or(Body::Missing, |(_, body)| body.clone());
                let mut conn = conn.into_inner();
                match body {
                    Body::Missing => {
                        let _ = conn
                            .write_all(
                                b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
                            )
                            .await;
                    }
                    Body::Whole(bytes) => {
                        let head = ok_head(bytes.len());
                        let _ = conn.write_all(head.as_bytes()).await;
                        let _ = conn.write_all(&bytes).await;
                    }
                    Body::StallOnce(bytes, attempts) => {
                        let head = ok_head(bytes.len());
                        let _ = conn.write_all(head.as_bytes()).await;
                        if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                            let _ = conn.write_all(&bytes[..bytes.len() / 2]).await;
                            std::future::pending::<()>().await;
                        }
                        let _ = conn.write_all(&bytes).await;
                    }
                    Body::Stall(bytes, sent) => {
                        let head = ok_head(bytes.len());
                        let _ = conn.write_all(head.as_bytes()).await;
                        let _ = conn.write_all(&bytes[..sent]).await;
                        let _ = conn.flush().await;
                        tokio::time::sleep(Duration::from_secs(60)).await;
                    }
                }
            });
        }
    });
    (base, task)
}

/// A gzip tar like llama.cpp's: one top folder holding `llama-server`.
fn runtime_archive(folder: &Path) -> Vec<u8> {
    let top = folder.join("llama-test");
    fs::create_dir_all(&top).unwrap();
    fs::write(top.join("llama-server"), b"#!/bin/sh\n").unwrap();
    fs::write(top.join("libllama.so"), b"library").unwrap();
    let archive = folder.join("runtime.tar.gz");
    let status = Command::new("tar")
        .args(["-czf"])
        .arg(&archive)
        .arg("-C")
        .arg(folder)
        .arg("llama-test")
        .status()
        .unwrap();
    assert!(status.success());
    fs::read(archive).unwrap()
}

struct Files {
    root: tempfile::TempDir,
    model: Vec<u8>,
    runtime: Vec<u8>,
}

impl Files {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        // Three MiB, so progress is reported before the end.
        let model: Vec<u8> = (0..3 * 1024 * 1024).map(|n| (n % 251) as u8).collect();
        let scratch = tempfile::tempdir().unwrap();
        let runtime = runtime_archive(scratch.path());
        Self {
            root,
            model,
            runtime,
        }
    }

    fn assets(&self, base: &str) -> LocalAssets {
        LocalAssets::new(
            self.root.path().join("models/rev/model.gguf"),
            self.root.path().join("runtime/llama-test"),
            Asset {
                url: format!("{base}/model.gguf"),
                size: self.model.len() as u64,
                sha256: sha(&self.model),
            },
            Asset {
                url: format!("{base}/runtime.tar.gz"),
                size: self.runtime.len() as u64,
                sha256: sha(&self.runtime),
            },
        )
    }

    fn routes(&self) -> Vec<(&'static str, Body)> {
        vec![
            ("/model.gguf", Body::Whole(self.model.clone())),
            ("/runtime.tar.gz", Body::Whole(self.runtime.clone())),
        ]
    }
}

/// Every file under `root`. Empty folders are fine; a file means something was left behind.
fn files_under(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_owned()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                found.push(path);
            }
        }
    }
    found
}

#[tokio::test]
async fn downloads_checks_and_installs_the_model_and_the_runtime() {
    let files = Files::new();
    let (base, _stub) = stub(files.routes()).await;
    let assets = files.assets(&base);
    let total = (files.model.len() + files.runtime.len()) as u64;
    assert_eq!(assets.offer().unwrap().bytes, total);
    assert!(!assets.installed());

    let progress: Vec<_> = timeout(LIMIT, assets.download().collect::<Vec<_>>())
        .await
        .unwrap();
    assert!(progress.iter().all(Result::is_ok), "{progress:?}");
    let last = progress.last().unwrap().as_ref().unwrap();
    assert_eq!(*last, DownloadProgress { done: total, total });
    assert!(progress.len() > 2, "progress arrives along the way");

    assert!(assets.installed());
    assert_eq!(assets.offer(), None);
    assert_eq!(fs::read(assets.model_path()).unwrap(), files.model);
    assert!(assets.server_binary().is_file());
    assert_eq!(
        files_under(files.root.path()).len(),
        4,
        "the model, two runtime files, and runtime manifest, no leftovers"
    );
    assert!(assets.verify_model());
    assert!(assets.verify_runtime());
}

#[tokio::test]
async fn a_model_with_the_wrong_checksum_is_rejected_and_discarded() {
    let files = Files::new();
    let mut corrupt = files.model.clone();
    corrupt[1000] ^= 1;
    let (base, _stub) = stub(vec![
        ("/model.gguf", Body::Whole(corrupt)),
        ("/runtime.tar.gz", Body::Whole(files.runtime.clone())),
    ])
    .await;
    let assets = files.assets(&base);

    let results = timeout(LIMIT, assets.download().collect::<Vec<_>>())
        .await
        .unwrap();
    assert_eq!(results.last(), Some(&Err(DownloadError::Mismatch)));
    assert!(!assets.model_path().exists());
    assert!(!assets.installed());
    assert!(
        assets.offer().is_some(),
        "the next Rewrite asks again, for the model only"
    );
    assert_eq!(assets.offer().unwrap().bytes, files.model.len() as u64);
    assert_eq!(
        files_under(files.root.path()).len(),
        3,
        "only the runtime and its manifest"
    );
}

#[tokio::test]
async fn a_runtime_with_the_wrong_checksum_is_rejected_before_it_is_unpacked() {
    let files = Files::new();
    let mut corrupt = files.runtime.clone();
    corrupt[10] ^= 1;
    let (base, _stub) = stub(vec![
        ("/model.gguf", Body::Whole(files.model.clone())),
        ("/runtime.tar.gz", Body::Whole(corrupt)),
    ])
    .await;
    let assets = files.assets(&base);
    let results = timeout(LIMIT, assets.download().collect::<Vec<_>>())
        .await
        .unwrap();
    assert_eq!(results.last(), Some(&Err(DownloadError::Mismatch)));
    assert!(!assets.server_binary().exists());
    assert!(files_under(files.root.path()).is_empty());
}

#[tokio::test]
async fn cancelling_leaves_nothing_half_downloaded() {
    let files = Files::new();
    let (base, _stub) = stub(vec![
        ("/runtime.tar.gz", Body::Whole(files.runtime.clone())),
        (
            "/model.gguf",
            Body::Stall(files.model.clone(), 2 * 1024 * 1024),
        ),
    ])
    .await;
    let assets = files.assets(&base);
    let mut download = assets.download();
    // The runtime finishes, then two MiB of the model arrive and the server stalls.
    let runtime_len = files.runtime.len() as u64;
    let mut seen = 0;
    while seen <= runtime_len + 1024 * 1024 {
        let item = timeout(LIMIT, download.next()).await.unwrap();
        seen = item.expect("the model stalls before it ends").unwrap().done;
    }
    // Each byte is written before it is counted, so the partial file is complete up to `seen`.
    let partial = files_under(assets.model_path().parent().unwrap());
    assert_eq!(partial.len(), 1, "one temporary model file: {partial:?}");
    assert_ne!(partial[0], assets.model_path());
    assert_eq!(fs::metadata(&partial[0]).unwrap().len(), seen - runtime_len);
    drop(download);

    assert!(!assets.model_path().exists());
    let mut left = files_under(files.root.path());
    left.sort();
    let mut runtime = vec![
        assets.server_binary(),
        assets.server_binary().with_file_name("libllama.so"),
        assets.server_binary().with_file_name(".gram-runtime.json"),
    ];
    runtime.sort();
    assert_eq!(
        left, runtime,
        "only the finished runtime remains; no temporary or partial file"
    );
}

#[tokio::test]
async fn a_failed_request_is_a_failed_download() {
    let files = Files::new();
    let (base, _stub) = stub(vec![]).await;
    let assets = files.assets(&base);
    let results = timeout(LIMIT, assets.download().collect::<Vec<_>>())
        .await
        .unwrap();
    assert_eq!(results, [Err(DownloadError::Failed)]);
    assert!(files_under(files.root.path()).is_empty());
}

#[tokio::test]
async fn plain_http_to_another_host_is_refused() {
    let files = Files::new();
    let mut assets = files.assets("http://example.invalid");
    assets = LocalAssets::new(
        assets.model_path().to_owned(),
        files.root.path().join("runtime/llama-test"),
        Asset {
            url: "http://example.com/model.gguf".into(),
            size: 10,
            sha256: sha(b"x"),
        },
        Asset {
            url: "http://example.com/runtime.tar.gz".into(),
            size: 10,
            sha256: sha(b"x"),
        },
    );
    let results = timeout(LIMIT, assets.download().collect::<Vec<_>>())
        .await
        .unwrap();
    assert_eq!(results, [Err(DownloadError::Failed)]);
}

#[tokio::test]
async fn a_corrupt_model_on_disk_is_removed_so_the_download_is_offered_again() {
    let files = Files::new();
    let (base, _stub) = stub(files.routes()).await;
    let assets = files.assets(&base);
    let _ = assets.download().collect::<Vec<_>>().await;
    let mut damaged = files.model.clone();
    damaged[5] ^= 1;
    fs::write(assets.model_path(), damaged).unwrap();
    assert!(assets.installed(), "the quick check reads sizes only");
    assert!(!assets.verify_model());
    assert!(!assets.model_path().exists());
    assert_eq!(assets.offer().unwrap().bytes, files.model.len() as u64);
}

// ---- The server ------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Answer,
    AddedBreak,
    /// Sends one chunk, then drops the connection like a crash.
    DieMidAnswer,
}

#[derive(Clone)]
struct FakeLauncher {
    launches: Arc<AtomicUsize>,
    models: Arc<Mutex<Vec<PathBuf>>>,
    speculation: Arc<Mutex<Vec<bool>>>,
    stopped: Arc<AtomicUsize>,
    exited: Arc<AtomicBool>,
    fail: Arc<AtomicBool>,
    mode: Arc<Mutex<Mode>>,
    bodies: Arc<Mutex<Vec<serde_json::Value>>>,
}

impl FakeLauncher {
    fn new() -> Self {
        Self {
            launches: Arc::default(),
            models: Arc::default(),
            speculation: Arc::default(),
            stopped: Arc::default(),
            exited: Arc::default(),
            fail: Arc::default(),
            mode: Arc::new(Mutex::new(Mode::Answer)),
            bodies: Arc::default(),
        }
    }
}

struct FakeServer {
    socket: PathBuf,
    exited: Arc<AtomicBool>,
    stopped: Arc<AtomicUsize>,
    task: JoinHandle<()>,
    _folder: tempfile::TempDir,
}

impl Running for FakeServer {
    fn socket(&self) -> &Path {
        &self.socket
    }

    fn has_exited(&mut self) -> bool {
        self.exited.load(Ordering::SeqCst)
    }
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.stopped.fetch_add(1, Ordering::SeqCst);
        self.task.abort();
    }
}

impl Launch for FakeLauncher {
    fn launch(
        &self,
        model: PathBuf,
        speculative: bool,
    ) -> BoxFuture<'_, io::Result<Box<dyn Running>>> {
        async move {
            if self.fail.load(Ordering::SeqCst) {
                return Err(io::Error::other("no GPU, no CPU, no luck"));
            }
            self.models.lock().unwrap().push(model);
            self.speculation.lock().unwrap().push(speculative);
            self.launches.fetch_add(1, Ordering::SeqCst);
            self.exited.store(false, Ordering::SeqCst);
            let folder = tempfile::tempdir().unwrap();
            let socket = folder.path().join("llama.sock");
            let listener = UnixListener::bind(&socket).unwrap();
            let mode = self.mode.clone();
            let bodies = self.bodies.clone();
            let task = tokio::spawn(async move {
                loop {
                    let Ok((conn, _)) = listener.accept().await else {
                        return;
                    };
                    let mode = *mode.lock().unwrap();
                    let bodies = bodies.clone();
                    tokio::spawn(async move {
                        let mut conn = BufReader::new(conn);
                        let mut line = String::new();
                        conn.read_line(&mut line).await.unwrap();
                        let mut length = 0;
                        loop {
                            let mut header = String::new();
                            conn.read_line(&mut header).await.unwrap();
                            if header == "\r\n" || header.is_empty() {
                                break;
                            }
                            if let Some(value) =
                                header.to_ascii_lowercase().strip_prefix("content-length:")
                            {
                                length = value.trim().parse().unwrap();
                            }
                        }
                        let mut body = vec![0; length];
                        conn.read_exact(&mut body).await.unwrap();
                        let mut conn = conn.into_inner();
                        if line.starts_with("GET /health") {
                            let _ = conn
                                .write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: 15\r\n\r\n{\"status\":\"ok\"}")
                                .await;
                            return;
                        }
                        bodies
                            .lock()
                            .unwrap()
                            .push(serde_json::from_slice(&body).unwrap());
                        let head = "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n";
                        let _ = conn.write_all(head.as_bytes()).await;
                        let event = |text: &str| {
                            let data = format!(
                                "data: {{\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"{text}\"}}}}]}}\n\n"
                            );
                            format!("{:x}\r\n{data}\r\n", data.len())
                        };
                        let _ = conn.write_all(event("Hello").as_bytes()).await;
                        if mode == Mode::DieMidAnswer {
                            // Closing without the last chunk is how a dead server looks.
                            return;
                        }
                        let tail = if mode == Mode::AddedBreak { r"\nworld" } else { " world" };
                        let _ = conn.write_all(event(tail).as_bytes()).await;
                        let done = "data: [DONE]\n\n";
                        let _ = conn
                            .write_all(format!("{:x}\r\n{done}\r\n0\r\n\r\n", done.len()).as_bytes())
                            .await;
                    });
                }
            });
            Ok(Box::new(FakeServer {
                socket,
                exited: self.exited.clone(),
                stopped: self.stopped.clone(),
                task,
                _folder: folder,
            }) as Box<dyn Running>)
        }
        .boxed()
    }
}

/// A provider whose files are "installed" and whose server is the fake.
fn provider<C: Clock + Clone + Send + Sync + 'static>(
    launcher: &FakeLauncher,
    clock: &C,
) -> (LocalProvider<C>, tempfile::TempDir) {
    let root = tempfile::tempdir().unwrap();
    let model = root.path().join("model.gguf");
    fs::write(&model, b"model").unwrap();
    let runtime = root.path().join("runtime");
    fs::create_dir_all(&runtime).unwrap();
    fs::write(runtime.join("llama-server"), b"").unwrap();
    fs::write(runtime.join("libllama.so"), b"lib").unwrap();
    LocalAssets::write_runtime_manifest(&runtime).unwrap();
    let assets = LocalAssets::new(
        model,
        runtime,
        Asset {
            url: "http://127.0.0.1:1/model".into(),
            size: 5,
            sha256: sha(b"model"),
        },
        Asset {
            url: "http://127.0.0.1:1/runtime".into(),
            size: 1,
            sha256: sha(b""),
        },
    );
    (
        LocalProvider::new(assets, launcher.clone(), clock.clone()),
        root,
    )
}

async fn settle() {
    for _ in 0..5 {
        tokio::task::yield_now().await;
    }
}

const FIFTEEN: Option<Duration> = Some(Duration::from_secs(15 * 60));

#[tokio::test]
async fn rewrites_through_the_server_with_the_most_likely_text() {
    let launcher = FakeLauncher::new();
    let clock = FakeClock::default();
    let (provider, _root) = provider(&launcher, &clock);
    let chunks: Vec<_> = provider
        .rewrite(FIFTEEN, "Me and him goes".into(), Tone::Concise)
        .collect()
        .await;
    assert_eq!(chunks, [Ok("Hello".into()), Ok(" world".into())]);
    let bodies = launcher.bodies.lock().unwrap();
    assert_eq!(bodies[0]["temperature"], 0.0);
    let turns = bodies[0]["messages"].as_array().unwrap();
    assert_eq!(
        turns.last().unwrap()["content"],
        "Make concise: Me and him goes"
    );
    assert_eq!(turns[turns.len() - 2]["role"], "assistant");
}

#[tokio::test]
async fn local_rewrite_keeps_blank_lines_and_indentation_out_of_the_model() {
    let launcher = FakeLauncher::new();
    let (provider, _root) = provider(&launcher, &SystemClock);
    for tone in Tone::ALL {
        let chunks: Result<String, _> = provider
            .rewrite(
                FIFTEEN,
                "\n  One \r\n\t\r\n- Two\n\n• Three\u{2029}".into(),
                tone,
            )
            .try_collect()
            .await;
        assert_eq!(
            chunks.unwrap(),
            "\n  Hello world \r\n\t\r\n- Hello world\n\n• Hello world\u{2029}"
        );
    }
    assert_rewrite_inputs(&launcher, &["One", "Two", "Three"]);
}

#[tokio::test]
async fn local_rewrite_copies_placeholder_lines_without_requesting_prose() {
    let launcher = FakeLauncher::new();
    let (provider, _root) = provider(&launcher, &SystemClock);
    let gap = "\n\u{feff}\n\u{fffc}\n\u{200b}\n\t\u{200c} \u{200d}\u{2060}\u{a0}\n";
    let first = "It was very, very cold.";
    let second = "Ask \u{fffc} about the 👩\u{200d}💻.";
    let mut previews = Vec::new();
    for tone in Tone::ALL {
        let preview: String = provider
            .rewrite(FIFTEEN, format!("{first}{gap}{second}"), tone)
            .try_collect()
            .await
            .unwrap();
        previews.push(preview);
    }
    assert_rewrite_inputs(&launcher, &[first, second]);
    for preview in previews {
        assert_eq!(preview, format!("Hello world{gap}Hello world"));
    }
}

fn assert_rewrite_inputs(launcher: &FakeLauncher, lines: &[&str]) {
    let bodies = launcher.bodies.lock().unwrap();
    assert_eq!(bodies.len(), Tone::ALL.len() * lines.len());
    for (body, line) in bodies.iter().zip(lines.iter().cycle()) {
        let last = body["messages"].as_array().unwrap().last().unwrap();
        assert!(
            last["content"]
                .as_str()
                .unwrap()
                .ends_with(&format!(": {line}"))
        );
    }
}

#[tokio::test]
async fn local_rewrite_stops_on_an_invented_break_or_cancellation() {
    let launcher = FakeLauncher::new();
    let (provider, _root) = provider(&launcher, &SystemClock);
    let rewrite = || provider.rewrite(FIFTEEN, "First.\n\nSecond.".into(), Tone::Formal);
    let mut cancelled = rewrite();
    assert_eq!(cancelled.next().await, Some(Ok("Hello".into())));
    drop(cancelled);
    *launcher.mode.lock().unwrap() = Mode::AddedBreak;
    let chunks: Vec<_> = rewrite().collect().await;
    assert_eq!(chunks, [Ok("Hello".into()), Err(RewriteError::BadOutput)]);
    assert_eq!(launcher.bodies.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn stopping_a_lease_prevents_the_next_line_even_when_polled_again() {
    let launcher = FakeLauncher::new();
    let (provider, _root) = provider(&launcher, &SystemClock);
    let mut stream = provider.rewrite(FIFTEEN, "First.\nSecond.".into(), Tone::Friendly);
    assert_eq!(stream.next().await, Some(Ok("Hello".into())));
    assert_eq!(stream.next().await, Some(Ok(" world".into())));
    provider.supervisor().stop();
    assert_eq!(stream.next().await, Some(Err(RewriteError::Unavailable)));
    assert_eq!(stream.next().await, None);
    assert_eq!(launcher.bodies.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn local_correction_requests_cap_output_proportionally() {
    let launcher = FakeLauncher::new();
    let (provider, root) = provider(&launcher, &SystemClock);
    let config = root.path().join("config.toml");
    fs::write(&config, "").unwrap();
    let log = root.path().join("gram.log");
    let rewriter = ConfiguredRewriter::new(Some(config), Some(provider))
        .with_log(DaemonLog::new(log.clone()).sink());

    let short = "Café";
    let longer = "The café is on the other side of the street.";
    let digits = "0123456789".repeat(40);
    for response in [
        rewriter.complete_local(short.into(), "Correct this".into()),
        rewriter.complete_configured(longer.into(), "Correct this".into()),
        rewriter.rewrite(longer.into(), Tone::Concise),
        rewriter.complete_local(digits.clone(), "Correct this".into()),
    ] {
        let chunks: Vec<_> = response.collect().await;
        assert_eq!(chunks, [Ok("Hello".into()), Ok(" world".into())]);
    }

    let log = fs::read_to_string(log).unwrap();
    #[cfg(feature = "local-only")]
    {
        assert_eq!(
            log.matches("INFO inference flow=fix engine=local_llm backend=local result=started")
                .count(),
            3
        );
        assert!(log.contains("INFO inference flow=rewrite backend=local result=started"));
    }
    #[cfg(not(feature = "local-only"))]
    {
        assert_eq!(
            log.matches("INFO provider flow=fix engine=local_llm provider=local result=started")
                .count(),
            2
        );
        assert_eq!(
            log.matches("INFO provider flow=fix engine=provider provider=local result=started")
                .count(),
            1
        );
        assert_eq!(
            log.matches("INFO provider flow=rewrite provider=local result=started")
                .count(),
            1
        );
    }

    let bodies = launcher.bodies.lock().unwrap();
    assert_eq!(bodies[0]["max_tokens"], 64 + short.len().div_ceil(2));
    assert_eq!(bodies[1]["max_tokens"], 64 + longer.len().div_ceil(2));
    assert!(bodies[2].get("max_tokens").is_none());
    // One token for each digit still fits.
    assert_eq!(bodies[3]["max_tokens"], 64 + digits.len());
}

#[tokio::test]
async fn one_server_serves_every_request_until_it_idles_out() {
    let launcher = FakeLauncher::new();
    let clock = FakeClock::default();
    let (provider, _root) = provider(&launcher, &clock);
    for _ in 0..3 {
        let _: Vec<_> = provider
            .rewrite(FIFTEEN, "text".into(), Tone::Concise)
            .collect()
            .await;
    }
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn the_server_unloads_after_the_idle_time_and_the_next_rewrite_loads_it_again() {
    let launcher = FakeLauncher::new();
    let clock = FakeClock::default();
    let (provider, _root) = provider(&launcher, &clock);
    let _: Vec<_> = provider
        .rewrite(FIFTEEN, "text".into(), Tone::Concise)
        .collect()
        .await;
    assert!(provider.supervisor().is_running());

    clock.advance(Duration::from_secs(14 * 60));
    settle().await;
    assert!(provider.supervisor().is_running(), "not idle long enough");

    clock.advance(Duration::from_secs(60));
    settle().await;
    assert!(!provider.supervisor().is_running());
    assert_eq!(launcher.stopped.load(Ordering::SeqCst), 1);

    let chunks: Vec<_> = provider
        .rewrite(FIFTEEN, "text".into(), Tone::Concise)
        .collect()
        .await;
    assert_eq!(chunks.len(), 2);
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn the_idle_time_is_configurable_and_zero_never_unloads() {
    let launcher = FakeLauncher::new();
    let clock = FakeClock::default();
    let (provider, _root) = provider(&launcher, &clock);
    let _: Vec<_> = provider
        .rewrite(Some(Duration::from_secs(60)), "text".into(), Tone::Concise)
        .collect()
        .await;
    clock.advance(Duration::from_secs(61));
    settle().await;
    assert!(!provider.supervisor().is_running());

    let _: Vec<_> = provider
        .rewrite(None, "text".into(), Tone::Concise)
        .collect()
        .await;
    clock.advance(Duration::from_secs(24 * 3600));
    settle().await;
    assert!(provider.supervisor().is_running());
}

#[tokio::test]
async fn a_request_in_flight_keeps_the_server_loaded_and_the_idle_time_starts_after_it() {
    let launcher = FakeLauncher::new();
    let clock = FakeClock::default();
    let (provider, _root) = provider(&launcher, &clock);
    let mut answer = provider.rewrite(FIFTEEN, "text".into(), Tone::Concise);
    assert_eq!(answer.next().await, Some(Ok("Hello".into())));

    clock.advance(Duration::from_secs(20 * 60));
    settle().await;
    assert!(provider.supervisor().is_running(), "still answering");

    drop(answer);
    clock.advance(Duration::from_secs(14 * 60));
    settle().await;
    assert!(
        provider.supervisor().is_running(),
        "idle time counts from the end"
    );
    clock.advance(Duration::from_secs(60));
    settle().await;
    assert!(!provider.supervisor().is_running());
}

#[tokio::test]
async fn labs_startup_warms_only_an_installed_model_with_consent() {
    let launcher = FakeLauncher::new();
    let (provider, root) = provider(&launcher, &SystemClock);
    let shared = gram::config::SharedConfig::default();
    let rewriter = ConfiguredRewriter::from_snapshot(shared.clone(), Some(provider));
    rewriter.warm_up().await;
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 0);
    shared.set(gram::config::parse_snapshot("[labs]\nwarm_up_on_startup = true").unwrap());
    rewriter.warm_up().await;
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 1);
    rewriter.stop_local();
    fs::remove_file(root.path().join("model.gguf")).unwrap();
    rewriter.warm_up().await;
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 1);
    assert_eq!(
        rewriter.local_download_snapshot(),
        gram::provider::local::DownloadSnapshot::Idle
    );
    assert!(rewriter.download_offer(Trigger::Rewrite).is_some());
}

#[tokio::test]
async fn labs_speculation_drains_an_answer_then_relaunches_with_the_new_flags() {
    let launcher = FakeLauncher::new();
    let (provider, _root) = provider(&launcher, &SystemClock);
    let shared = gram::config::SharedConfig::default();
    let rewriter = ConfiguredRewriter::from_snapshot(shared.clone(), Some(provider));
    let mut answer = rewriter.rewrite("sample".into(), Tone::Formal);
    assert_eq!(answer.next().await, Some(Ok("Hello".into())));
    shared.set(gram::config::parse_snapshot("[labs]\nspeculative_decoding = true").unwrap());
    assert_eq!(launcher.stopped.load(Ordering::SeqCst), 0);
    let mut next = rewriter.rewrite("next".into(), Tone::Formal);
    assert!(next.next().now_or_never().is_none());
    assert_eq!(answer.collect::<Vec<_>>().await, [Ok(" world".into())]);
    assert_eq!(launcher.stopped.load(Ordering::SeqCst), 1);
    assert_eq!(
        timeout(LIMIT, next.collect::<Vec<_>>()).await.unwrap(),
        [Ok("Hello".into()), Ok(" world".into())]
    );
    shared.set(Default::default());
    assert_eq!(launcher.stopped.load(Ordering::SeqCst), 2);
    assert_eq!(
        rewriter
            .complete_local("last".into(), "Correct".into())
            .collect::<Vec<_>>()
            .await,
        [Ok("Hello".into()), Ok(" world".into())]
    );
    assert_eq!(*launcher.speculation.lock().unwrap(), [false, true, false]);
}

#[tokio::test]
async fn warming_up_loads_the_server_before_the_first_rewrite() {
    let launcher = FakeLauncher::new();
    let clock = FakeClock::default();
    let (provider, _root) = provider(&launcher, &clock);
    provider.warm_up(FIFTEEN).await.unwrap();
    assert!(provider.supervisor().is_running());
    let _: Vec<_> = provider
        .rewrite(FIFTEEN, "text".into(), Tone::Concise)
        .collect()
        .await;
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn warm_up_alone_obeys_the_idle_timeout() {
    let launcher = FakeLauncher::new();
    let clock = FakeClock::default();
    let (provider, _root) = provider(&launcher, &clock);
    provider
        .warm_up(Some(Duration::from_secs(60)))
        .await
        .unwrap();
    settle().await;
    clock.advance(Duration::from_secs(60));
    settle().await;
    assert!(!provider.supervisor().is_running());
    provider.warm_up(None).await.unwrap();
    clock.advance(Duration::from_secs(3600));
    settle().await;
    assert!(provider.supervisor().is_running());
    provider.supervisor().set_idle(FIFTEEN);
    settle().await;
    assert!(!provider.supervisor().is_running());
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn warming_up_without_the_files_loads_nothing() {
    let launcher = FakeLauncher::new();
    let clock = FakeClock::default();
    let (provider, root) = provider(&launcher, &clock);
    fs::remove_file(root.path().join("model.gguf")).unwrap();
    provider.warm_up(FIFTEEN).await.unwrap();
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_crash_mid_answer_is_unavailable_and_the_next_rewrite_starts_a_new_server() {
    let launcher = FakeLauncher::new();
    let clock = FakeClock::default();
    let (provider, _root) = provider(&launcher, &clock);
    *launcher.mode.lock().unwrap() = Mode::DieMidAnswer;
    launcher.exited.store(false, Ordering::SeqCst);

    let mut answer = provider.rewrite(FIFTEEN, "text".into(), Tone::Concise);
    assert_eq!(answer.next().await, Some(Ok("Hello".into())));
    launcher.exited.store(true, Ordering::SeqCst);
    assert_eq!(answer.next().await, Some(Err(RewriteError::Unavailable)));
    drop(answer);

    *launcher.mode.lock().unwrap() = Mode::Answer;
    let chunks: Vec<_> = provider
        .rewrite(FIFTEEN, "text".into(), Tone::Concise)
        .collect()
        .await;
    assert_eq!(chunks, [Ok("Hello".into()), Ok(" world".into())]);
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 2);
    assert!(provider.supervisor().is_running());

    // The replacement idles out like the first server did, with no request to nudge it.
    clock.advance(Duration::from_secs(14 * 60));
    settle().await;
    assert!(provider.supervisor().is_running(), "not idle long enough");
    clock.advance(Duration::from_secs(60));
    settle().await;
    assert!(!provider.supervisor().is_running());
    assert_eq!(
        launcher.stopped.load(Ordering::SeqCst),
        2,
        "the crashed server and the replacement"
    );
}

#[tokio::test]
async fn a_server_that_cannot_start_is_unavailable() {
    let launcher = FakeLauncher::new();
    launcher.fail.store(true, Ordering::SeqCst);
    let clock = FakeClock::default();
    let (provider, _root) = provider(&launcher, &clock);
    let chunks: Vec<_> = provider
        .rewrite(FIFTEEN, "text".into(), Tone::Concise)
        .collect()
        .await;
    assert_eq!(chunks, [Err(RewriteError::Unavailable)]);
}

#[tokio::test]
async fn a_model_of_the_right_size_with_the_wrong_hash_is_removed_and_never_started() {
    let launcher = FakeLauncher::new();
    let clock = FakeClock::default();
    let (provider, root) = provider(&launcher, &clock);
    let model = root.path().join("model.gguf");
    fs::write(&model, b"wrong").unwrap();
    assert!(
        provider.assets().installed(),
        "the quick check reads sizes only"
    );

    let chunks: Vec<_> = provider
        .rewrite(FIFTEEN, "text".into(), Tone::Concise)
        .collect()
        .await;
    assert_eq!(chunks, [Err(RewriteError::Unavailable)]);
    assert!(!model.exists());
    assert!(!provider.assets().installed());
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn nothing_is_installed_means_unavailable_not_a_download() {
    let launcher = FakeLauncher::new();
    let clock = FakeClock::default();
    let (provider, root) = provider(&launcher, &clock);
    fs::remove_file(root.path().join("model.gguf")).unwrap();
    let chunks: Vec<_> = provider
        .rewrite(FIFTEEN, "text".into(), Tone::Concise)
        .collect()
        .await;
    assert_eq!(chunks, [Err(RewriteError::Unavailable)]);
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 0);
}

// ---- The real command ------------------------------------------------------------------

/// A stand-in `llama-server` that writes the arguments it got, one per line, and exits.
#[tokio::test]
async fn llama_server_starts_with_its_arguments_and_no_shell() {
    check_server_arguments(false).await;
    check_server_arguments(true).await;
}

async fn check_server_arguments(speculative: bool) {
    let root = tempfile::tempdir().unwrap();
    let report = root.path().join("args.txt");
    let binary = root.path().join("llama-server");
    write_executable(
        &binary,
        &format!(
            "#!/bin/sh\nfor arg in \"$@\"; do printf '%s\\n' \"$arg\"; done > '{}'\n",
            report.display()
        ),
    );
    // Spaces and shell syntax stay one argument: nothing runs through a shell.
    let model = root.path().join("a model; $(touch pwned).gguf");
    let launcher =
        gram::provider::local::ProcessLauncher::new(binary, Some(root.path().to_owned()), 6)
            .with_supervisor(PathBuf::from(env!("CARGO_BIN_EXE_gram")));

    // The stand-in exits at once, so the launch fails; the arguments are what is under test.
    // A just-written script can briefly be busy while another test forks, so try again.
    let mut launched = None;
    for _ in 0..5 {
        launched = Some(
            timeout(LIMIT, launcher.launch(model.clone(), speculative))
                .await
                .unwrap(),
        );
        if report.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(launched.unwrap().is_err());

    let report = fs::read_to_string(&report).unwrap();
    let args: Vec<_> = report.lines().collect();
    let socket = Path::new(args[3]);
    assert_eq!(socket.file_name().unwrap(), "llama.sock");
    assert!(socket.starts_with(root.path()), "inside the given parent");
    let mut expected = vec![
        "--model",
        model.to_str().unwrap(),
        "--host",
        socket.to_str().unwrap(),
        "--no-webui",
        "--no-mmproj",
        "--ctx-size",
        "16384",
        "--parallel",
        "1",
        "--threads",
        "6",
        "--threads-batch",
        "6",
        "--gpu-layers",
        "999",
        "--reasoning",
        "off",
        "--cache-prompt",
        "--cache-ram",
        "0",
    ];
    if speculative {
        expected.extend([
            "--spec-type",
            "ngram-simple",
            "--spec-ngram-simple-size-n",
            "3",
            "--spec-ngram-simple-size-m",
            "16",
        ]);
    }
    assert_eq!(args, expected);
    assert!(!root.path().join("pwned").exists());
}

// ---- Choosing the Provider -------------------------------------------------------------

fn configured(config: Option<&str>) -> (ConfiguredRewriter, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    if let Some(config) = config {
        fs::write(&path, config).unwrap();
    }
    let local = LocalProvider::installed_under(dir.path().join("data"), None, gram::SystemClock);
    (ConfiguredRewriter::new(Some(path), Some(local)), dir)
}

#[tokio::test]
async fn the_local_provider_is_the_default_and_offers_the_whole_download() {
    let runtime_size = if cfg!(target_os = "macos") {
        16_968_447
    } else {
        37_437_143
    };
    for config in [None, Some(""), Some("[rewrite]\nprovider = \"local\"\n")] {
        let (rewriter, dir) = configured(config);
        let offer = rewriter.download_offer(Trigger::Rewrite).expect("an offer");
        assert_eq!(offer.name, "Qwen3.5-0.8B");
        assert_eq!(offer.bytes, 532_517_120 + runtime_size);
        assert!(
            !dir.path().join("data").exists(),
            "asking does not create anything"
        );
    }
}

#[tokio::test]
async fn nothing_downloads_when_another_provider_is_chosen() {
    for config in [
        "[rewrite]\nprovider = \"openai\"\nmodel = \"gpt\"\n",
        "[rewrite]\nprovider = \"llama_cpp\"\nmodel = \"m\"\n",
        "[rewrite]\nprovider = \"ollama\"\nmodel = \"m\"\n",
    ] {
        let (rewriter, dir) = configured(Some(config));
        if cfg!(feature = "local-only") {
            assert!(rewriter.download_offer(Trigger::Rewrite).is_some());
            rewriter.warm_up().await;
        } else {
            assert_eq!(rewriter.download_offer(Trigger::Rewrite), None);
            for trigger in [Trigger::Fix, Trigger::Review] {
                assert!(rewriter.download_offer(trigger).is_some());
                let (remote, _dir) = configured(Some(&format!(
                    "{config}[corrections]\nengine = 'provider'\n"
                )));
                assert!(remote.download_offer(trigger).is_none());
            }
            let stale = gram_core::DownloadOffer {
                name: "Qwen3.5-0.8B".into(),
                bytes: 532_517_120,
            };
            assert_eq!(
                rewriter.download(Trigger::Rewrite, &stale).next().await,
                Some(Err(DownloadError::Cancelled))
            );
        }
        assert!(!dir.path().join("data").exists());
    }
}

#[tokio::test]
async fn an_unreadable_config_offers_nothing() {
    let (rewriter, _dir) = configured(Some("[rewrite\n"));
    assert_eq!(rewriter.download_offer(Trigger::Rewrite), None);
    let chunks: Vec<_> = rewriter
        .rewrite("text".into(), Tone::Concise)
        .collect()
        .await;
    assert_eq!(chunks, [Err(RewriteError::Unavailable)]);
}

#[tokio::test]
async fn an_invalid_unrelated_key_prevents_choosing_a_remote_provider() {
    let (rewriter, _dir) = configured(Some(
        "[always_on]\npause_ms = 999\n[rewrite]\nprovider = \"openai\"\nmodel = \"gpt\"\n",
    ));
    assert_eq!(rewriter.download_offer(Trigger::Rewrite), None);
    let chunks: Vec<_> = rewriter
        .rewrite("text".into(), Tone::Concise)
        .collect()
        .await;
    assert_eq!(chunks, [Err(RewriteError::Unavailable)]);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn shared_snapshot_keeps_last_good_provider_when_an_unrelated_key_is_invalid() {
    use gram::config::{ConfigWatcher, SharedConfig, Update, WatchUpdate};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    fs::write(&path, "[always_on]\npause_ms = 700\n").unwrap();

    let shared = SharedConfig::default();
    let local = LocalProvider::installed_under(dir.path().join("data"), None, gram::SystemClock);
    let rewriter = gram::provider::ConfiguredRewriter::from_snapshot(shared.clone(), Some(local));
    let mut watcher = ConfigWatcher::new(path.clone());

    assert!(matches!(
        watcher.poll_snapshot(),
        Some(WatchUpdate::Update(Update::Changed(_)))
    ));
    shared.set(watcher.current().clone());
    assert!(rewriter.download_offer(Trigger::Rewrite).is_some());

    // Break an unrelated key while trying to switch to OpenAI.
    fs::write(
        &path,
        "[always_on]\npause_ms = 999\n[rewrite]\nprovider = \"openai\"\nmodel = \"gpt\"\n",
    )
    .unwrap();
    assert!(matches!(
        watcher.poll_snapshot(),
        Some(WatchUpdate::Update(Update::Invalid(_)))
    ));
    // Core kept the last good config, so the provider must still be Local.
    assert!(rewriter.download_offer(Trigger::Rewrite).is_some());

    // Fix the unrelated key: both core and the provider update together.
    fs::write(
        &path,
        "[always_on]\npause_ms = 700\n[rewrite]\nprovider = \"openai\"\nmodel = \"gpt\"\n",
    )
    .unwrap();
    assert!(matches!(
        watcher.poll_snapshot(),
        Some(WatchUpdate::Update(Update::Restored))
    ));
    shared.set(watcher.current().clone());
    assert_eq!(
        rewriter.download_offer(Trigger::Rewrite).is_some(),
        cfg!(feature = "local-only")
    );
    let chunks: Vec<_> = rewriter
        .rewrite("text".into(), Tone::Concise)
        .collect()
        .await;
    let missing = if cfg!(feature = "local-only") {
        RewriteError::Unavailable
    } else {
        RewriteError::Auth
    };
    assert_eq!(chunks, [Err(missing)]);
}

#[tokio::test]
async fn deleting_the_model_stops_the_server_and_frees_its_disk_space() {
    let launcher = FakeLauncher::new();
    let clock = FakeClock::default();
    let (provider, _root) = provider(&launcher, &clock);
    let _: Vec<_> = provider
        .rewrite(FIFTEEN, "text".into(), Tone::Concise)
        .collect()
        .await;
    assert!(provider.supervisor().is_running());
    assert!(provider.on_disk() > 0);
    provider.delete().unwrap();
    assert!(!provider.supervisor().is_running());
    assert_eq!(provider.on_disk(), 0);
    assert!(!provider.assets().installed());
}

#[tokio::test]
async fn the_local_provider_without_its_files_is_unavailable_never_a_hidden_download() {
    let (rewriter, dir) = configured(None);
    let chunks: Vec<_> = rewriter
        .rewrite("text".into(), Tone::Concise)
        .collect()
        .await;
    assert_eq!(chunks, [Err(RewriteError::Unavailable)]);
    assert!(!dir.path().join("data").exists());
}

#[tokio::test]
async fn deleting_the_model_cancels_an_in_flight_start() {
    struct CancelledServer {
        socket: PathBuf,
        alive: Arc<AtomicUsize>,
    }

    impl Running for CancelledServer {
        fn socket(&self) -> &Path {
            &self.socket
        }

        fn has_exited(&mut self) -> bool {
            false
        }
    }

    impl Drop for CancelledServer {
        fn drop(&mut self) {
            self.alive.fetch_sub(1, Ordering::SeqCst);
        }
    }

    struct BlockingLauncher {
        started: Arc<tokio::sync::Notify>,
        gate: Arc<tokio::sync::Notify>,
        socket: PathBuf,
        alive: Arc<AtomicUsize>,
    }

    impl Launch for BlockingLauncher {
        fn launch(
            &self,
            _model: PathBuf,
            _speculative: bool,
        ) -> BoxFuture<'_, io::Result<Box<dyn Running>>> {
            let started = Arc::clone(&self.started);
            let gate = Arc::clone(&self.gate);
            let socket = self.socket.clone();
            let alive = Arc::clone(&self.alive);
            Box::pin(async move {
                started.notify_one();
                gate.notified().await;
                alive.fetch_add(1, Ordering::SeqCst);
                Ok(Box::new(CancelledServer { socket, alive }) as Box<dyn Running>)
            })
        }
    }

    let root = tempfile::tempdir().unwrap();
    let started = Arc::new(tokio::sync::Notify::new());
    let gate = Arc::new(tokio::sync::Notify::new());
    let alive = Arc::new(AtomicUsize::new(0));
    let launcher = BlockingLauncher {
        started: Arc::clone(&started),
        gate: Arc::clone(&gate),
        socket: root.path().join("unused.sock"),
        alive: Arc::clone(&alive),
    };
    let clock = FakeClock::default();
    let model = root.path().join("model.gguf");
    let runtime = root.path().join("runtime");
    fs::write(&model, b"model").unwrap();
    fs::create_dir_all(&runtime).unwrap();
    fs::write(runtime.join("llama-server"), b"server").unwrap();
    LocalAssets::write_runtime_manifest(&runtime).unwrap();
    let assets = LocalAssets::new(
        model,
        runtime,
        Asset {
            url: String::new(),
            size: 5,
            sha256: sha(b"model"),
        },
        Asset {
            url: String::new(),
            size: 0,
            sha256: String::new(),
        },
    );
    let provider = Arc::new(LocalProvider::new(assets, launcher, clock));

    let in_flight = Arc::clone(&provider);
    let request = tokio::spawn(async move {
        in_flight
            .rewrite(FIFTEEN, "text".into(), Tone::Concise)
            .collect::<Vec<_>>()
            .await
    });
    timeout(LIMIT, started.notified()).await.unwrap();

    // Deleting while launch is still blocked must cancel the start right away without waiting
    // on START_DEADLINE or releasing the gate, and leave no server running afterwards.
    provider.delete().unwrap();
    let chunks = timeout(LIMIT, request).await.unwrap().unwrap();
    assert_eq!(chunks, [Err(RewriteError::Unavailable)]);
    assert!(!provider.supervisor().is_running());
    assert_eq!(alive.load(Ordering::SeqCst), 0);
    gate.notify_waiters();
    tokio::task::yield_now().await;
    assert!(!provider.supervisor().is_running());
}

#[test]
#[ignore]
fn pdeathsig_fake_server() {
    #[cfg(feature = "local-only")]
    for name in ["GRAM_OPENAI_API_KEY", "LLAMA_ARG_API_KEY", "HF_TOKEN"] {
        assert!(
            std::env::var_os(name).is_none(),
            "{name} reached the model process"
        );
    }
    let socket = std::env::var_os("GRAM_TEST_SOCKET").expect("GRAM_TEST_SOCKET");
    let pid_file = std::env::var_os("GRAM_TEST_CHILD_PID").expect("GRAM_TEST_CHILD_PID");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    fs::write(pid_file, std::process::id().to_string()).unwrap();
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { break };
        let mut buf = [0u8; 512];
        let _ = io::Read::read(&mut stream, &mut buf);
        let _ = io::Write::write_all(
            &mut stream,
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
        );
    }
}

#[test]
#[ignore]
fn pdeathsig_parent_helper() {
    let binary = PathBuf::from(std::env::var_os("GRAM_TEST_BINARY").unwrap());
    let model = PathBuf::from(std::env::var_os("GRAM_TEST_MODEL").unwrap());
    let sock_dir = PathBuf::from(std::env::var_os("GRAM_TEST_SOCK_DIR").unwrap());
    let ready = PathBuf::from(std::env::var_os("GRAM_TEST_PARENT_READY").unwrap());
    let mut running = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let launcher = gram::provider::local::ProcessLauncher::new(binary, Some(sock_dir), 1)
                .with_supervisor(PathBuf::from(env!("CARGO_BIN_EXE_gram")));
            launcher.launch(model.clone(), false).await.unwrap()
        })
    })
    .join()
    .unwrap();
    // Give the kernel time to deliver a parent-thread death signal.
    std::thread::sleep(Duration::from_millis(100));
    assert!(!running.has_exited(), "the launch caller's thread exited");
    fs::write(&ready, b"ready").unwrap();
    loop {
        std::thread::park();
    }
}

fn fake_llama_wrapper(root: &Path, exe: &Path, pid_file: &Path) -> PathBuf {
    let wrapper = root.join("fake-llama-server.sh");
    let pid_export = format!("export GRAM_TEST_CHILD_PID='{}'\n", pid_file.display());
    write_executable(
        &wrapper,
        &format!(
            "#!/bin/sh\n{pid_export}while [ $# -gt 0 ]; do\n  if [ \"$1\" = \"--host\" ]; then export GRAM_TEST_SOCKET=\"$2\"; break; fi\n  shift\ndone\nexec '{}' --ignored --exact pdeathsig_fake_server\n",
            exe.display()
        ),
    );
    wrapper
}

fn process_exited(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        let proc_dir = PathBuf::from(format!("/proc/{pid}"));
        if !proc_dir.exists() {
            return true;
        }
        fs::read_to_string(proc_dir.join("stat"))
            .map(|stat| stat.contains(") Z "))
            .unwrap_or(true)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let output = Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        if !output.status.success() {
            return true;
        }
        let stat = String::from_utf8_lossy(&output.stdout);
        let trimmed = stat.trim();
        trimmed.is_empty() || trimmed.starts_with('Z')
    }
}

#[test]
fn llama_server_dies_with_parent_on_sigkill() {
    let root = tempfile::tempdir().unwrap();
    let exe = std::env::current_exe().unwrap();
    let pid_file = root.path().join("child.pid");
    let wrapper = fake_llama_wrapper(root.path(), &exe, &pid_file);

    let model = root.path().join("model.gguf");
    fs::write(&model, b"m").unwrap();
    let ready = root.path().join("parent.ready");

    let mut parent = Command::new(&exe)
        .args(["--ignored", "--exact", "pdeathsig_parent_helper"])
        .env("GRAM_TEST_BINARY", &wrapper)
        .env("GRAM_TEST_MODEL", &model)
        .env("GRAM_TEST_SOCK_DIR", root.path())
        .env("GRAM_OPENAI_API_KEY", "fixture")
        .env("LLAMA_ARG_API_KEY", "fixture")
        .env("HF_TOKEN", "fixture")
        .env("GRAM_TEST_PARENT_READY", &ready)
        .spawn()
        .unwrap();

    let deadline = std::time::Instant::now() + LIMIT;
    while !ready.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "parent helper did not start"
        );
        assert!(
            parent.try_wait().unwrap().is_none(),
            "parent helper exited early"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let child_pid: u32 = fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();

    parent.kill().unwrap();
    let _ = parent.wait();

    let kill_deadline = std::time::Instant::now() + LIMIT;
    while !process_exited(child_pid) {
        assert!(
            std::time::Instant::now() < kill_deadline,
            "child llama-server {child_pid} survived SIGKILL of parent"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[tokio::test]
async fn llama_server_stops_when_running_handle_is_dropped() {
    let root = tempfile::tempdir().unwrap();
    let exe = std::env::current_exe().unwrap();
    let pid_file = root.path().join("child.pid");
    let wrapper = fake_llama_wrapper(root.path(), &exe, &pid_file);
    let model = root.path().join("model.gguf");
    fs::write(&model, b"m").unwrap();

    let launcher =
        gram::provider::local::ProcessLauncher::new(wrapper, Some(root.path().to_owned()), 1)
            .with_supervisor(PathBuf::from(env!("CARGO_BIN_EXE_gram")));

    let mut running = timeout(LIMIT, launcher.launch(model.clone(), false))
        .await
        .unwrap()
        .unwrap();
    assert!(!running.has_exited());
    let child_pid: u32 = fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(!process_exited(child_pid));

    drop(running);

    let kill_deadline = std::time::Instant::now() + LIMIT;
    while !process_exited(child_pid) {
        assert!(
            std::time::Instant::now() < kill_deadline,
            "child llama-server {child_pid} survived drop of Running handle"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn llama_server_handle_reports_exit_when_child_exits() {
    let root = tempfile::tempdir().unwrap();
    let exe = std::env::current_exe().unwrap();
    let pid_file = root.path().join("child.pid");
    let wrapper = fake_llama_wrapper(root.path(), &exe, &pid_file);
    let model = root.path().join("model.gguf");
    fs::write(&model, b"m").unwrap();

    let launcher =
        gram::provider::local::ProcessLauncher::new(wrapper, Some(root.path().to_owned()), 1)
            .with_supervisor(PathBuf::from(env!("CARGO_BIN_EXE_gram")));

    let mut running = timeout(LIMIT, launcher.launch(model.clone(), false))
        .await
        .unwrap()
        .unwrap();
    let child_pid: u32 = fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();

    let killed = Command::new("kill")
        .args(["-KILL", &child_pid.to_string()])
        .status()
        .unwrap();
    assert!(killed.success());

    let deadline = std::time::Instant::now() + LIMIT;
    while !running.has_exited() {
        assert!(
            std::time::Instant::now() < deadline,
            "Running handle did not observe child exit"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn missing_runtime_library_or_manifest_marks_runtime_uninstalled() {
    let launcher = FakeLauncher::new();
    let clock = FakeClock::default();
    let (provider, root) = provider(&launcher, &clock);
    assert!(provider.assets().installed());

    // Delete libllama.so while leaving llama-server in place.
    fs::remove_file(root.path().join("runtime/libllama.so")).unwrap();
    assert!(!provider.assets().installed());
    assert!(provider.download_offer().is_some());

    // Restore libllama.so, then remove the manifest itself.
    fs::write(root.path().join("runtime/libllama.so"), b"lib").unwrap();
    assert!(provider.assets().installed());
    fs::remove_file(root.path().join("runtime/.gram-runtime.json")).unwrap();
    assert!(!provider.assets().installed());
    assert!(provider.download_offer().is_some());
}

#[tokio::test]
async fn a_corrupt_runtime_library_is_removed_and_never_started() {
    let launcher = FakeLauncher::new();
    let (provider, root) = provider(&launcher, &SystemClock);
    // Same byte length as "lib", wrong content.
    let lib = root.path().join("runtime/libllama.so");
    fs::write(&lib, b"bad").unwrap();
    assert!(provider.assets().installed());

    let log = root.path().join("gram.log");
    let rewriter = ConfiguredRewriter::new(Some(root.path().join("config.toml")), Some(provider))
        .with_log(DaemonLog::new(log.clone()).sink());
    let chunks: Vec<_> = rewriter
        .complete_local("text".into(), "Proofread".into())
        .collect()
        .await;
    assert_eq!(chunks, [Err(RewriteError::Unavailable)]);
    assert!(!root.path().join("runtime").exists());
    assert!(!rewriter.local_status().0);
    assert!(rewriter.download_offer(Trigger::Rewrite).is_some());
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 0);
    assert!(!log.exists(), "the model was never ready for dispatch");
}

#[tokio::test]
async fn persistent_download_survives_dropped_subscriber_and_reattaches_while_cancel_aborts() {
    let files = Files::new();
    let (base, _stub) = stub(files.routes()).await;
    let assets = files.assets(&base);
    let launcher = FakeLauncher::new();
    let clock = FakeClock::default();
    let provider = LocalProvider::new(assets, launcher.clone(), clock.clone());

    // Attach first subscriber, read initial progress, then drop it (simulating focus change).
    let mut first = provider.download();
    let first_item = timeout(LIMIT, first.next()).await.unwrap();
    assert!(matches!(first_item, Some(Ok(_))), "{first_item:?}");
    drop(first);

    // Re-attach a second subscriber: the background task keeps running and finishes cleanly.
    let rest: Vec<_> = timeout(LIMIT, provider.download().collect::<Vec<_>>())
        .await
        .unwrap();
    assert!(rest.iter().all(Result::is_ok), "{rest:?}");
    assert!(provider.assets().installed());
    assert_eq!(provider.download_progress(), None);

    // Explicit cancel aborts a stalled background download and cleans up partial files.
    let stalled_files = Files::new();
    let (stall_base, _stall_stub) = stub(vec![
        (
            "/runtime.tar.gz",
            Body::Whole(stalled_files.runtime.clone()),
        ),
        (
            "/model.gguf",
            Body::Stall(stalled_files.model.clone(), 2 * 1024 * 1024),
        ),
    ])
    .await;
    let stalled_provider = LocalProvider::new(stalled_files.assets(&stall_base), launcher, clock);
    stalled_provider.start_download();
    let mut sub = stalled_provider.subscribe_download();
    let runtime_len = stalled_files.runtime.len() as u64;
    timeout(LIMIT, async {
        loop {
            if let gram::provider::local::DownloadSnapshot::Running(progress) = *sub.borrow()
                && progress.done > runtime_len
            {
                break;
            }
            sub.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    assert!(stalled_provider.download_progress().is_some());
    stalled_provider.cancel_download();
    assert_eq!(stalled_provider.download_progress(), None);
    assert_eq!(
        stalled_provider.download_snapshot(),
        gram::provider::local::DownloadSnapshot::Idle
    );
    // Give the aborted task a moment to run its drop cleanup for the temporary model file.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!stalled_provider.assets().model_path().exists());
    let mut left = files_under(stalled_files.root.path());
    left.sort();
    let mut expected_runtime = vec![
        stalled_provider.assets().server_binary(),
        stalled_provider
            .assets()
            .server_binary()
            .with_file_name("libllama.so"),
        stalled_provider
            .assets()
            .server_binary()
            .with_file_name(".gram-runtime.json"),
    ];
    expected_runtime.sort();
    assert_eq!(
        left, expected_runtime,
        "cancelling removes all temporary download files"
    );

    // Cancel an actively running task followed immediately by a restart: the old task's
    // drop guard must not reset or fail the newly started download.
    let restart_files = Files::new();
    let (restart_base, _restart_stub) = stub(vec![
        (
            "/runtime.tar.gz",
            Body::Whole(restart_files.runtime.clone()),
        ),
        (
            "/model.gguf",
            Body::Stall(restart_files.model.clone(), 2 * 1024 * 1024),
        ),
    ])
    .await;
    let restart_provider = LocalProvider::new(
        restart_files.assets(&restart_base),
        FakeLauncher::new(),
        FakeClock::default(),
    );
    restart_provider.start_download();
    let mut restart_sub = restart_provider.subscribe_download();
    let restart_runtime_len = restart_files.runtime.len() as u64;
    timeout(LIMIT, async {
        loop {
            if let gram::provider::local::DownloadSnapshot::Running(progress) =
                *restart_sub.borrow()
                && progress.done > restart_runtime_len
            {
                break;
            }
            restart_sub.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    // Now the first task IS running with its drop guard live: cancel and immediately start a
    // second download without yielding in between.
    restart_provider.cancel_download();
    let mut second = restart_provider.download();
    let first_of_second = timeout(LIMIT, second.next()).await.unwrap();
    assert!(
        matches!(first_of_second, Some(Ok(_))),
        "restarted download must stay Running, got {first_of_second:?}"
    );
    // Let the aborted first task finish dropping and verify the second download is still active.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        restart_provider.download_progress().is_some(),
        "old task's drop guard must not reset the restarted download"
    );
    restart_provider.cancel_download();
}

#[tokio::test]
async fn onboarding_selection_offers_the_saved_tier_and_retries_a_cancelled_download() {
    use gram::{config, provider::local::DownloadSnapshot, rewrite_page};
    use gram_core::testing::FakePlatformAdapter;
    use gram_shell::{RewriteView, SettingsChange};

    let files = Files::new();
    let attempts = Arc::new(AtomicUsize::new(0));
    let (base, _server) = stub(vec![
        ("/runtime.tar.gz", Body::Whole(files.runtime.clone())),
        (
            "/balanced",
            Body::StallOnce(files.model.clone(), attempts.clone()),
        ),
    ])
    .await;
    let model_path = files.root.path().join("balanced.gguf");
    let assets = files.assets(&base).with_model(
        LocalModelTier::Balanced,
        model_path.clone(),
        Asset {
            url: format!("{base}/balanced"),
            size: files.model.len() as u64,
            sha256: sha(&files.model),
        },
    );
    let local = LocalProvider::new(assets, FakeLauncher::new(), SystemClock);
    let shared = config::SharedConfig::default();
    let rewriter = ConfiguredRewriter::from_snapshot(shared.clone(), Some(local));
    let path = files.root.path().join("config.toml");
    let cache = rewrite_page::KeyCache::default();
    let apply = |change| {
        rewrite_page::apply(
            change,
            &path,
            FakePlatformAdapter::default(),
            &rewriter,
            &cache,
        )
    };
    let tier = LocalModelTier::Balanced;
    apply(SettingsChange::LocalModel(tier)).await.unwrap();
    shared.set(config::load_snapshot(&path).unwrap());
    for trigger in Trigger::ALL {
        let offer = rewriter.download_offer(trigger).unwrap();
        assert_eq!(offer.name, tier.model_name());
    }
    assert_eq!(rewriter.local_download_snapshot(), DownloadSnapshot::Idle);
    assert_eq!(files_under(files.root.path()), std::slice::from_ref(&path));
    assert_eq!(attempts.load(Ordering::SeqCst), 0);
    let mut updates = rewriter.subscribe_local_download().unwrap();
    apply(SettingsChange::DownloadLocalModel(tier))
        .await
        .unwrap();
    let runtime_size = files.runtime.len() as u64;
    let transferring = updates.wait_for(|state| {
        matches!(state, DownloadSnapshot::Running(p) if p.done > runtime_size && p.done < p.total)
    });
    timeout(LIMIT, transferring).await.unwrap().unwrap();
    let mut view = RewriteView::default();
    rewrite_page::update_download(&mut view, &rewriter);
    assert!(
        matches!(view.download, gram_shell::LocalDownloadState::Downloading { done, total } if done > 0 && done < total)
    );
    apply(SettingsChange::CancelLocalModelDownload)
        .await
        .unwrap();
    assert_eq!(rewriter.local_download_snapshot(), DownloadSnapshot::Idle);
    assert!(!model_path.exists());
    apply(SettingsChange::DownloadLocalModel(tier))
        .await
        .unwrap();
    timeout(
        LIMIT,
        updates.wait_for(|state| matches!(state, DownloadSnapshot::Done)),
    )
    .await
    .unwrap()
    .unwrap();
    rewrite_page::update_download(&mut view, &rewriter);
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert!(view.model_installed);
    assert_eq!(view.ready_models, [tier]);
    assert_eq!(fs::read(model_path).unwrap(), files.model);
    for trigger in Trigger::ALL {
        assert_eq!(rewriter.download_offer(trigger), None);
    }
}

#[tokio::test]
async fn switching_tiers_verifies_each_model_restarts_the_server_and_shares_the_runtime() {
    use gram::config::SharedConfig;
    use gram_shell::RewriteView;
    let files = Files::new();
    let mut routes = files.routes();
    routes.push(("/balanced", Body::Whole(b"balanced".to_vec())));
    routes.push(("/accurate", Body::Whole(b"accurate".to_vec())));
    let (base, _server) = stub(routes).await;
    let mut assets = files.assets(&base);
    let fast = assets.model_path().to_owned();
    for tier in [LocalModelTier::Balanced, LocalModelTier::Accurate] {
        let id = tier.id();
        assets = assets.with_model(
            tier,
            files.root.path().join(id),
            Asset {
                url: format!("{base}/{id}"),
                size: id.len() as u64,
                sha256: sha(id.as_bytes()),
            },
        );
    }
    let launcher = FakeLauncher::new();
    let local = LocalProvider::new(assets, launcher.clone(), SystemClock);
    let shared = SharedConfig::default();
    let rewriter = ConfiguredRewriter::from_snapshot(shared.clone(), Some(local));
    let mut view = RewriteView::default();
    let mut disk = 0;
    let mut paths = Vec::new();
    for (i, tier) in LocalModelTier::ALL.into_iter().enumerate() {
        let mut next = shared.get();
        next.rewrite.local_model = tier;
        shared.set(next);
        assert_eq!(launcher.stopped.load(Ordering::SeqCst), i);
        assert_eq!(rewriter.local_status(), (false, disk));
        let offer = rewriter.download_offer(Trigger::Rewrite).unwrap();
        assert_eq!(offer.name, tier.model_name());
        if i == 0 {
            assert_eq!(
                offer.bytes,
                (files.model.len() + files.runtime.len()) as u64
            );
            paths.push(fast.clone());
        } else {
            assert_eq!(
                offer.bytes,
                tier.id().len() as u64,
                "runtime already installed"
            );
            paths.push(files.root.path().join(tier.id()));
        }
        let chunks = rewriter
            .rewrite("sample".into(), Tone::Formal)
            .collect::<Vec<_>>()
            .await;
        assert_eq!(chunks, [Err(RewriteError::Unavailable)]);
        assert_eq!(launcher.launches.load(Ordering::SeqCst), i);
        let progress = timeout(
            LIMIT,
            rewriter
                .download(Trigger::Rewrite, &offer)
                .collect::<Vec<_>>(),
        )
        .await
        .unwrap();
        assert!(progress.iter().all(Result::is_ok), "{progress:?}");
        assert!(rewriter.download_offer(Trigger::Rewrite).is_none());
        let (installed, bytes) = rewriter.local_status();
        assert!(installed);
        if i > 0 {
            assert_eq!(bytes, disk + offer.bytes);
        }
        disk = bytes;
        gram::rewrite_page::update_download(&mut view, &rewriter);
        assert_eq!(view.ready_models, LocalModelTier::ALL[..=i]);
        assert_eq!(view.model_bytes, disk);
        rewriter.warm_up_after_download().await;
        assert_eq!(*launcher.models.lock().unwrap(), paths);
        let answer = rewriter
            .complete_local("sample".into(), "Correct".into())
            .collect::<Vec<_>>()
            .await;
        assert_eq!(answer, [Ok("Hello".into()), Ok(" world".into())]);
        assert_eq!(
            launcher.bodies.lock().unwrap().last().unwrap()["model"],
            tier.model_name()
        );
    }
    let mut delayed = rewriter.rewrite("delayed".into(), Tone::Formal);
    let mut answering = rewriter.rewrite("answering".into(), Tone::Formal);
    assert_eq!(answering.next().await, Some(Ok("Hello".into())));
    shared.set(gram::config::parse_snapshot("[labs]\nwarm_up_on_startup = true").unwrap());
    rewriter.warm_up().await;
    assert_eq!(launcher.models.lock().unwrap().last(), Some(&fast));
    assert_eq!(delayed.next().await, Some(Err(RewriteError::Unavailable)));
    assert_eq!(answering.next().await, Some(Err(RewriteError::Unavailable)));
    let unrelated = fast.with_file_name("unrelated.gguf");
    fs::write(&unrelated, b"keep").unwrap();
    assert_eq!(rewriter.local_status(), (true, disk));
    rewriter.delete_local_model().unwrap();
    assert_eq!(launcher.stopped.load(Ordering::SeqCst), 4);
    assert_eq!(rewriter.local_status(), (false, 0));
    assert_eq!(files_under(files.root.path()), [unrelated]);
    assert_eq!(
        rewriter.download_offer(Trigger::Rewrite).unwrap().bytes,
        (files.model.len() + files.runtime.len()) as u64
    );
}

#[tokio::test]
async fn switching_tiers_cancels_the_old_download_and_rejects_stale_consent() {
    let dir = tempfile::tempdir().unwrap();
    let shared = gram::config::SharedConfig::default();
    let local = LocalProvider::installed_under(dir.path().into(), None, SystemClock);
    let rewriter = ConfiguredRewriter::from_snapshot(shared.clone(), Some(local));
    let fast = rewriter.download_offer(Trigger::Rewrite).unwrap();
    let mut next = shared.get();
    next.rewrite.local_model = LocalModelTier::Accurate;
    shared.set(next);
    assert_eq!(
        rewriter.download(Trigger::Rewrite, &fast).next().await,
        Some(Err(DownloadError::Cancelled))
    );
    assert!(rewriter.start_local_download(LocalModelTier::Fast).is_err());
    assert_eq!(rewriter.download_progress(), None);
    assert!(files_under(dir.path()).is_empty());

    let files = Files::new();
    let (base, _server) = stub(files.routes()).await;
    let assets = files.assets(&base).with_model(
        LocalModelTier::Balanced,
        files.root.path().join("balanced"),
        Asset {
            url: format!("{base}/balanced"),
            size: 7,
            sha256: sha(b"fixture"),
        },
    );
    let local = LocalProvider::new(assets, FakeLauncher::new(), SystemClock);
    let shared = gram::config::SharedConfig::default();
    let rewriter = ConfiguredRewriter::from_snapshot(shared.clone(), Some(local));
    let mut old = rewriter.download(
        Trigger::Rewrite,
        &rewriter.download_offer(Trigger::Rewrite).unwrap(),
    );
    assert!(old.next().await.unwrap().is_ok());
    let mut next = shared.get();
    next.rewrite.local_model = LocalModelTier::Balanced;
    shared.set(next);
    assert_eq!(
        rewriter.local_download_snapshot(),
        gram::provider::local::DownloadSnapshot::Idle
    );
    rewriter
        .start_local_download(LocalModelTier::Balanced)
        .unwrap();
    assert_eq!(old.next().await, Some(Err(DownloadError::Cancelled)));
    rewriter.delete_local_model().unwrap();
    settle().await;
    assert!(files_under(files.root.path()).is_empty());
}
