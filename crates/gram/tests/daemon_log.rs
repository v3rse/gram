use std::{
    fs,
    pin::pin,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use futures::{FutureExt, StreamExt, channel::mpsc, stream};
use gram::daemon_log::DaemonLog;
#[cfg(not(feature = "local-only"))]
use gram::{config, provider::ConfiguredRewriter};
use gram_core::{
    CaughtKey, Command, Core, Correction, RewriteError, RewriteStream, Rewriter, SurfaceState,
    Tone, Trigger,
    logline::{EventCode, Field, FieldKey, Level, parse_line},
    platform::{FieldGeometry, ScreenRect},
    testing::{FakeClock, FakeCorrector, FakeField, FakePlatformAdapter},
};
#[cfg(not(feature = "local-only"))]
use gram_core::{CorrectionEngine, SurfaceError, logline::Flow};
#[cfg(not(feature = "local-only"))]
use tokio::{io::AsyncWriteExt, time::timeout};

mod common;

const WORD: &str = "confidentialdraft";
const CORRECTION: &str = "privatecorrection";
const KEY: &str = "sk_test_seeded_key_52";

struct StubProvider {
    calls: AtomicUsize,
    key: &'static str,
}

impl Rewriter for StubProvider {
    fn rewrite(&self, text: String, _: Tone) -> RewriteStream<'_> {
        assert!(text.contains(WORD));
        let result = if self.calls.fetch_add(1, Ordering::Relaxed) == 0 {
            Ok(format!("Private Rewrite {text} {}", self.key))
        } else {
            Err(RewriteError::Auth)
        };
        stream::iter([result]).boxed()
    }
}

fn editor_field(text: &str) -> FakeField {
    let window = ScreenRect {
        x: 0.0,
        y: 0.0,
        width: 900.0,
        height: 600.0,
    };
    let bounds = ScreenRect {
        x: 100.0,
        y: 100.0,
        width: 480.0,
        height: 24.0,
    };
    let mut field = FakeField::new(text);
    field.app.name = format!("Private window {WORD}");
    field.geometry = Some(FieldGeometry {
        bounds: Some(bounds),
        visible_bounds: Some(bounds),
        caret: None,
        window,
        work_area: window,
    });
    field
}

#[test]
fn fix_review_rewrite_and_errors_keep_the_log_private_at_every_level() {
    let state_home = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let path = state_home.path().join("gram/gram.log");
    let typed = format!("teh {WORD}");
    let mut field = editor_field(&typed);
    let adapter = FakePlatformAdapter::new(field.clone());
    let mut core = Core::new(
        adapter.clone(),
        FakeCorrector::new([Correction::new(0..3, CORRECTION)]),
        FakeClock::default(),
    )
    .with_rewriter(StubProvider {
        calls: AtomicUsize::new(0),
        key: KEY,
    })
    .with_log(
        DaemonLog::new(path.clone())
            .with_min_level(Level::Trace)
            .sink(),
    );
    let (send, receive) = mpsc::unbounded();
    let surface = Mutex::new(SurfaceState::Idle);
    let mut run = pin!(core.run(receive, |state| *surface.lock().unwrap() = state));
    let mut advance = |command| {
        if let Some(command) = command {
            send.unbounded_send(command).unwrap();
        }
        assert!(run.as_mut().now_or_never().is_none());
    };

    advance(Some(Command::Trigger(Trigger::Fix)));
    assert!(adapter.field_text().unwrap().starts_with(CORRECTION));
    adapter.set_field_text(&typed);
    advance(Some(Command::Trigger(Trigger::Review)));
    let frame = match &*surface.lock().unwrap() {
        SurfaceState::Review { card, .. } => card.frame,
        _ => panic!("expected a Review card"),
    };
    advance(Some(Command::SurfaceDrawn(frame)));
    assert!(adapter.press_key(CaughtKey::Enter));
    advance(None);
    assert!(adapter.field_text().unwrap().starts_with(CORRECTION));

    advance(Some(Command::Trigger(Trigger::Rewrite)));
    let frame = match &*surface.lock().unwrap() {
        SurfaceState::Rewrite {
            card,
            streaming: false,
            ..
        } => card.frame,
        _ => panic!("expected a completed Rewrite preview"),
    };
    advance(Some(Command::SurfaceDrawn(frame)));
    assert!(adapter.press_key(CaughtKey::Enter));
    advance(None);
    assert!(adapter.field_text().unwrap().starts_with("Private Rewrite"));
    advance(Some(Command::Trigger(Trigger::Rewrite)));
    assert!(matches!(
        *surface.lock().unwrap(),
        SurfaceState::Error { .. }
    ));

    field.is_password = true;
    adapter.set_focused_field(Some(field));
    advance(Some(Command::Trigger(Trigger::Fix)));

    let log = fs::read_to_string(path).unwrap();
    let lines: Vec<_> = log
        .lines()
        .map(|line| parse_line(line).expect(line))
        .collect();
    for level in Level::ALL {
        assert!(
            lines.iter().any(|line| line.level == level),
            "missing {level:?}"
        );
    }
    for code in [EventCode::Trigger, EventCode::Read, EventCode::Replace] {
        for flow in ["fix", "review", "rewrite"] {
            assert!(
                lines.iter().any(|line| line.code == code
                    && line
                        .fields
                        .iter()
                        .any(|(key, value)| *key == FieldKey::Flow && value == flow)),
                "missing {code:?} {flow}"
            );
        }
    }
    for private in [WORD, CORRECTION, KEY, "Private Rewrite", "Private window"] {
        assert!(!log.contains(private), "private value in daemon log");
    }
    assert!(log.contains(" app=fake-editor toolkit=fake-toolkit"));
    assert!(log.contains(if cfg!(feature = "local-only") {
        "inference flow=rewrite kind=auth"
    } else {
        "provider flow=rewrite kind=auth"
    }));

    #[cfg(target_os = "linux")]
    {
        let report = run_report(state_home.path());
        for line in log.lines() {
            assert!(
                report.contains(line),
                "missing log line from the report: {line}"
            );
        }
    }
}

#[cfg(not(feature = "local-only"))]
#[tokio::test]
async fn configured_provider_auth_failure_keeps_the_request_and_key_out_of_the_log() {
    let state_home = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let path = state_home.path().join("gram/gram.log");
    let config = state_home.path().join("config.toml");
    let (listener, url) = common::stub().await;
    fs::write(
        &config,
        format!("[rewrite]\nprovider = 'openai'\nendpoint = '{url}/v1'\nmodel = 'stub'\n"),
    )
    .unwrap();
    let server = tokio::spawn(async move {
        let (mut connection, headers, request) = common::request(listener).await;
        assert!(common::lower(&headers).contains(&format!("authorization: bearer {KEY}")));
        assert_eq!(request["messages"][1]["content"], WORD);
        let body = format!(r#"{{"error":{{"message":"Rejected {WORD} with {KEY}"}}}}"#);
        let response = format!(
            "HTTP/1.1 401 Unauthorized\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len(),
        );
        connection.write_all(response.as_bytes()).await.unwrap();
    });

    let log = DaemonLog::new(path.clone())
        .with_min_level(Level::Trace)
        .sink();
    let rewriter = ConfiguredRewriter::new(Some(config), None)
        .with_keys(|variable| (variable == "GRAM_OPENAI_API_KEY").then(|| KEY.to_owned()))
        .with_log(log.clone());
    let mut field = editor_field(WORD);
    field.app.id = KEY.to_owned();
    let mut core = Core::new(
        FakePlatformAdapter::new(field),
        FakeCorrector::new([]),
        FakeClock::default(),
    )
    .with_log(log)
    .with_rewriter(rewriter);
    let (send, commands) = mpsc::unbounded();
    let (emit, mut surfaces) = mpsc::unbounded();
    let run = tokio::spawn(async move {
        core.run(commands, |state| emit.unbounded_send(state).unwrap())
            .await;
    });
    send.unbounded_send(Command::Trigger(Trigger::Rewrite))
        .unwrap();
    let error = timeout(common::LIMIT, async {
        while let Some(state) = surfaces.next().await {
            if let SurfaceState::Error { error, .. } = state {
                return error;
            }
        }
        panic!("the core stopped before it reported an error");
    })
    .await
    .unwrap();
    assert_eq!(error, SurfaceError::Rewrite(RewriteError::Auth));
    drop(send);
    run.await.unwrap();
    server.await.unwrap();

    let log = fs::read_to_string(path).unwrap();
    assert_eq!(
        log.matches("INFO provider flow=rewrite provider=openai result=started")
            .count(),
        1
    );
    assert!(log.contains("ERROR provider flow=rewrite kind=auth"));
    assert!(!log.contains(WORD));
    assert!(!log.contains(KEY));
}

#[cfg(not(feature = "local-only"))]
#[tokio::test]
async fn dropping_a_prepared_provider_stream_does_not_log_started() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let (_listener, url) = common::stub().await;
    let config = dir.path().join("config.toml");
    fs::write(
        &config,
        format!("[rewrite]\nprovider = 'openai'\nendpoint = '{url}/v1'\nmodel = 'stub'\n"),
    )
    .unwrap();
    let rewrite = config::load_snapshot(&config).unwrap().rewrite;
    let path = dir.path().join("gram/gram.log");
    let rewriter = ConfiguredRewriter::new(Some(config), None)
        .with_keys(|_| Some(KEY.into()))
        .with_log(
            DaemonLog::new(path.clone())
                .with_min_level(Level::Trace)
                .sink(),
        );

    drop(rewriter.rewrite(WORD.into(), Tone::Concise));
    for flow in [Flow::Fix, Flow::Review, Flow::AlwaysOn] {
        drop(rewriter.correction(
            CorrectionEngine::Provider,
            rewrite.clone(),
            flow,
            WORD.into(),
            "Proofread".into(),
        ));
    }

    assert!(!path.exists(), "an unpolled request was logged");
}

#[cfg(not(feature = "local-only"))]
#[tokio::test]
async fn validation_failure_does_not_log_provider_started() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let path = dir.path().join("gram/gram.log");
    let config = dir.path().join("config.toml");
    fs::write(
        &config,
        "[rewrite]\nprovider = 'anthropic'\nmodel = 'claude'\n",
    )
    .unwrap();

    let log = DaemonLog::new(path.clone())
        .with_min_level(Level::Trace)
        .sink();
    let rewriter = ConfiguredRewriter::new(Some(config), None)
        .with_keys(|_| None)
        .with_log(log.clone());
    let mut core = Core::new(
        FakePlatformAdapter::new(editor_field(WORD)),
        FakeCorrector::new([]),
        FakeClock::default(),
    )
    .with_log(log)
    .with_rewriter(rewriter);
    let (send, commands) = mpsc::unbounded();
    let (emit, mut surfaces) = mpsc::unbounded();
    let run = tokio::spawn(async move {
        core.run(commands, |state| emit.unbounded_send(state).unwrap())
            .await;
    });
    send.unbounded_send(Command::Trigger(Trigger::Rewrite))
        .unwrap();
    let error = timeout(common::LIMIT, async {
        while let Some(state) = surfaces.next().await {
            if let SurfaceState::Error { error, .. } = state {
                return error;
            }
        }
        panic!("expected rewrite error");
    })
    .await
    .unwrap();
    assert_eq!(error, SurfaceError::Rewrite(RewriteError::Auth));
    drop(send);
    run.await.unwrap();

    let log = fs::read_to_string(path).unwrap();
    assert!(
        !log.lines()
            .any(|line| line.contains(" provider ") && line.contains("result=started")),
        "{log}"
    );
    assert!(
        log.contains("ERROR provider flow=rewrite kind=auth"),
        "{log}"
    );
}

/// `gram report` runs only on Linux.
#[cfg(target_os = "linux")]
fn run_report(state_home: &std::path::Path) -> String {
    use std::{
        io::Write,
        process::{Command as Process, Stdio},
    };

    let mut child = Process::new(env!("CARGO_BIN_EXE_gram"))
        .arg("report")
        .env_clear()
        .env("HOME", state_home)
        .env("XDG_STATE_HOME", state_home)
        .env("XDG_CONFIG_HOME", state_home.join("config"))
        .env("XDG_DATA_HOME", state_home.join("data"))
        .env("XDG_RUNTIME_DIR", state_home.join("runtime"))
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            "unix:path=/nonexistent/gram-test-bus",
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"n\n").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn the_default_log_drops_trace_and_debug_before_creating_files() {
    let state_home = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let directory = state_home.path().join("gram");
    let path = directory.join("gram.log");
    let sink = DaemonLog::new(path.clone()).sink();
    for level in [Level::Trace, Level::Debug] {
        sink.record(level, EventCode::Read, &[]);
    }
    assert!(!directory.exists());

    for level in Level::ALL {
        sink.record(level, EventCode::Update, &[]);
    }
    let log = fs::read_to_string(path).unwrap();
    let levels: Vec<_> = log
        .lines()
        .map(|line| parse_line(line).unwrap().level)
        .collect();
    assert_eq!(levels, [Level::Info, Level::Warn, Level::Error]);
}

#[test]
fn rotation_keeps_recent_complete_lines_within_one_mebibyte() {
    const LIMIT: u64 = 1024 * 1024;
    let state_home = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let path = state_home.path().join("gram/gram.log");
    let sink = DaemonLog::new(path.clone()).sink();
    sink.record(Level::Info, EventCode::Update, &[Field::count(0)]);
    let interrupted = path.with_extension("log.rotate");
    fs::write(&interrupted, "incomplete rotation").unwrap();
    for i in 1..=16_000 {
        sink.record(
            Level::Info,
            EventCode::Update,
            &[
                Field::count(i),
                Field::duration(std::time::Duration::from_secs(999_999)),
            ],
        );
        assert!(fs::metadata(&path).unwrap().len() <= LIMIT);
    }
    assert!(!interrupted.exists());
    let log = fs::read_to_string(&path).unwrap();
    assert!(log.lines().all(|line| parse_line(line).is_some()));
    assert!(!log.lines().any(|line| line.ends_with(" count=0")));
    assert!(log.lines().last().unwrap().contains(" count=16000 "));
    assert!(log.lines().nth_back(1).unwrap().contains(" count=15999 "));
    #[cfg(target_os = "linux")]
    assert!(run_report(state_home.path()).contains(log.lines().last().unwrap()));
}
