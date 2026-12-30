//! End-to-end tests with a synthetic editor and a loopback-only collector.
use futures::FutureExt;
use gram::{config::ValidatedConfig, telemetry::Telemetry};
use gram_core::{
    Command, Core, Correction, SurfaceError, Trigger,
    logline::ReplaceReason,
    telemetry::{Flow, Outcome},
    testing::{FakeClock, FakeCorrector, FakeField, FakePlatformAdapter},
};
use gram_shell::SettingsInfo;
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    time::timeout,
};
use uuid::Uuid;

fn enabled() -> ValidatedConfig {
    let mut snapshot = ValidatedConfig::default();
    snapshot.core.telemetry.enabled = true;
    snapshot.core.telemetry.install_id = Some(Uuid::new_v4().to_string());
    snapshot
}

fn apply(telemetry: &Telemetry, snapshot: &ValidatedConfig, view: &Arc<Mutex<SettingsInfo>>) {
    view.lock().unwrap().config = snapshot.core.clone();
    telemetry.configure(Some(snapshot), view);
}

async fn listener() -> (TcpListener, String) {
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/api/telemetry", server.local_addr().unwrap());
    (server, url)
}

async fn receive(server: &TcpListener) -> Value {
    let (mut stream, _) = server.accept().await.unwrap();
    let mut data = Vec::new();
    loop {
        assert_ne!(stream.read_buf(&mut data).await.unwrap(), 0);
        let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") else {
            continue;
        };
        let headers = std::str::from_utf8(&data[..end])
            .unwrap()
            .to_ascii_lowercase();
        let size: usize = headers
            .lines()
            .find_map(|h| h.strip_prefix("content-length: "))
            .unwrap()
            .parse()
            .unwrap();
        assert!(size <= 16384);
        if data.len() < end + 4 + size {
            continue;
        }
        assert!(headers.starts_with("post /api/telemetry http/1.1\r\n"));
        for header in [
            "x-gram-schema: 1",
            "content-type: application/json",
            concat!("user-agent: gram/", env!("CARGO_PKG_VERSION")),
        ] {
            assert!(headers.lines().any(|line| line == header), "{headers}");
        }
        stream
            .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        return serde_json::from_slice(&data[end + 4..]).unwrap();
    }
}

#[tokio::test]
async fn only_fixed_fields_reach_the_wire_and_preview() {
    let (server, url) = listener().await;
    let telemetry = Telemetry::new(Some(&url));
    let view = Arc::new(Mutex::new(SettingsInfo::default()));
    let recorder = telemetry.recorder();
    apply(&telemetry, &ValidatedConfig::default(), &view);
    recorder.start(Flow::Review).finish(Outcome::Ok);
    assert!(
        timeout(Duration::from_millis(100), server.accept())
            .await
            .is_err()
    );
    let mut config = enabled();
    config.core.dictionary.insert("secret-dictionary".into());
    config.rewrite.endpoint = "https://secret.invalid".into();
    config.rewrite.model = "secret-model".into();
    apply(&telemetry, &config, &view);
    let mut field = FakeField::new("teh secret-passage secret@example.invalid");
    field.app.id = "secret-app".into();
    field.app.name = "secret-title".into();
    let mut core = Core::new(
        FakePlatformAdapter::new(field),
        FakeCorrector::new([Correction::new(0..3, "the")]),
        FakeClock::default(),
    )
    .with_telemetry(recorder.clone());
    let (tx, rx) = futures::channel::mpsc::unbounded();
    tx.unbounded_send(Command::Trigger(Trigger::Fix)).unwrap();
    assert!(core.run(rx, |_| {}).now_or_never().is_none());
    let attempt = recorder.start(Flow::Rewrite);
    attempt.failure(SurfaceError::WriteRefused(ReplaceReason::SelectionMismatch));
    drop(attempt);
    let body = timeout(Duration::from_secs(8), receive(&server))
        .await
        .unwrap();
    let events = &body["events"];
    let event = |i: usize, flow: &str, outcome: &str, reason: Value, kind: Value, count: u32| {
        assert!(events[i]["ts_ms"].as_u64().unwrap() > 0);
        assert!(events[i]["latency_ms"].as_u64().unwrap() <= u64::from(u32::MAX));
        json!({"ts_ms":events[i]["ts_ms"],"flow":flow,"outcome":outcome,"reason":reason,"kind":kind,
            "model_tier":"fast","editor_kind":"unknown","edit_count":count,"latency_ms":events[i]["latency_ms"]})
    };
    let version = body["os_version"].as_str().unwrap();
    assert!(
        version == "unknown"
            || version
                .split_once('.')
                .is_some_and(|(a, b)| a.parse::<u16>().is_ok() && b.parse::<u16>().is_ok())
    );
    let expected = json!({
        "schema_version":1,"install_id":config.core.telemetry.install_id,
        "app_version":env!("CARGO_PKG_VERSION"),"os":std::env::consts::OS,"os_version":body["os_version"],"arch":std::env::consts::ARCH,
        "events":[event(0,"fix","ok",Value::Null,Value::Null,1),event(1,"rewrite","refused",json!("selection_mismatch"),json!("text_changed"),0)]
    });
    assert_eq!(body, expected);
    assert!(!body.to_string().contains("secret"));
    let preview = view.lock().unwrap().last_telemetry_event.clone().unwrap();
    assert_eq!(serde_json::from_str::<Value>(&preview).unwrap(), events[1]);
    let old = recorder.start(Flow::Review);
    apply(&telemetry, &enabled(), &view);
    old.finish(Outcome::Ok);
    assert!(view.lock().unwrap().last_telemetry_event.is_none());
    recorder.start(Flow::Fix).finish(Outcome::Ok);
    apply(&telemetry, &ValidatedConfig::default(), &view);
    assert!(
        timeout(Duration::from_millis(2100), server.accept())
            .await
            .is_err()
    );
    assert!(view.lock().unwrap().last_telemetry_event.is_none());
}

#[tokio::test]
async fn offline_batches_are_not_retried() {
    let (server, url) = listener().await;
    let telemetry = Telemetry::new(Some(&url));
    let view = Arc::new(Mutex::new(SettingsInfo::default()));
    apply(&telemetry, &enabled(), &view);
    let recorder = telemetry.recorder();
    for _ in 0..50 {
        recorder.start(Flow::Fix).finish(Outcome::Ok);
    }
    // Leave the first POST unanswered. Recording more work must finish
    // while the worker is still waiting for the server.
    let (mut stalled, _) = timeout(Duration::from_secs(8), server.accept())
        .await
        .unwrap()
        .unwrap();
    let mut first = [0; 1];
    stalled.read_exact(&mut first).await.unwrap();
    recorder.start(Flow::Undo).finish(Outcome::Ok);
    drop(stalled);
    let body = timeout(Duration::from_secs(8), receive(&server))
        .await
        .unwrap();
    assert_eq!(body["events"].as_array().unwrap().len(), 1);
    assert_eq!(body["events"][0]["flow"], "undo");
}
