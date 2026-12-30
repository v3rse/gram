use super::*;
use gram_core::{LocalModelTier, StepReport, setup::StepState};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    time::{Duration, timeout},
};

fn draft() -> Draft<'static> {
    Draft {
        category: Category::AppCompatibility,
        message: "Window stays open.\nPlease follow up.",
        contact_email: "test@example.invalid",
        attach: true,
    }
}

fn snapshot() -> Snapshot {
    let mut info = SettingsInfo::default();
    info.rewrite.local_model = LocalModelTier::Balanced;
    info.rewrite.model = "private-model".into();
    info.config.dictionary.insert("private-word".into());
    info.setup.steps.push(StepReport {
        id: "mac-accessibility".into(),
        title: "private-title".into(),
        applied_fix: false,
        needs_app_restart: false,
        state: StepState::Ready {
            warning: Some("private-warning".into()),
        },
    });
    let logs = "private prose\n2026-01-01T00:00:00Z INFO trigger flow=fix app=private toolkit=private\n2026-01-01T00:00:01Z WARN refused reason=focus_lost\n2026-01-01T00:00:02Z INFO setup step=tray result=ok\n";
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gram.log");
    std::fs::write(&path, format!("{}\n{logs}", "x".repeat(1024 * 1024))).unwrap();
    Snapshot::new(&info, "6.14".into(), &daemon_log::read_tail(&path).unwrap())
}

#[test]
fn uses_a_per_report_id_unless_stats_are_enabled_and_valid() {
    let mut info = SettingsInfo::default();
    let id = Uuid::new_v4();
    info.config.telemetry.install_id = Some(id.to_string());
    let first = Snapshot::new(&info, "unknown".into(), "");
    assert_ne!(first.id, id);
    assert_ne!(first.id, Snapshot::new(&info, "unknown".into(), "").id);
    assert_eq!(telemetry::install_id(&first.id.to_string()), Some(first.id));
    info.config.telemetry.enabled = true;
    info.rewrite.provider = RewriteChoice::OpenAi;
    let enabled = Snapshot::new(&info, "unknown".into(), "");
    assert_eq!(enabled.id, id);
    assert_eq!(enabled.tier, "external");
    info.config_error = Some("private".into());
    assert_ne!(Snapshot::new(&info, "unknown".into(), "").id, id);
    info.config_error = None;
    info.config.telemetry.install_id = Some("private".into());
    let invalid = Snapshot::new(&info, "unknown".into(), "");
    assert!(!invalid.render(&draft()).contains("private"));
}

#[test]
fn every_category_and_null_optional_key_match_v1() {
    let snapshot = snapshot();
    for (category, expected) in [
        (Category::Bug, "bug"),
        (Category::AppCompatibility, "app_compatibility"),
        (Category::Idea, "idea"),
        (Category::Other, "other"),
    ] {
        let body = snapshot.render(&Draft {
            category,
            contact_email: " ",
            attach: false,
            ..draft()
        });
        let value: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(value["category"], expected);
        for key in ["diagnostics", "contact_email"] {
            assert_eq!(value.get(key), Some(&Value::Null));
        }
        assert!(!body.contains("recent_log_lines"));
    }
}

async fn exchange(status: &str, response: &str, preview: String) -> Option<u64> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = intake::endpoint(&format!(
        "http://{}/api/feedback",
        listener.local_addr().unwrap()
    ));
    let server = async {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut data = Vec::new();
        loop {
            assert_ne!(stream.read_buf(&mut data).await.unwrap(), 0);
            let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") else {
                continue;
            };
            let headers = std::str::from_utf8(&data[..end])
                .unwrap()
                .to_ascii_lowercase();
            assert!(headers.starts_with("post /api/feedback http/1.1\r\n"));
            for header in [
                "x-gram-schema: 1",
                "content-type: application/json",
                concat!("user-agent: gram/", env!("CARGO_PKG_VERSION")),
            ] {
                assert!(headers.lines().any(|line| line == header));
            }
            assert!(headers.contains(&format!("content-length: {}", preview.len())));
            if data.len() < end + 4 + preview.len() {
                continue;
            }
            assert_eq!(&data[end + 4..], preview.as_bytes());
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
                response.len()
            );
            stream.write_all(reply.as_bytes()).await.unwrap();
            break;
        }
    };
    timeout(Duration::from_secs(5), async {
        tokio::join!(server, submit(url, preview.clone())).1
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn wire_is_the_exact_preview_and_contains_only_redacted_diagnostics() {
    let snapshot = snapshot();
    let body = snapshot.render(&draft());
    assert!(body.len() <= MAX_BYTES);
    assert!(!body.contains("private"));
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        json!({
            "schema_version":1,
            "install_id":snapshot.id,
            "app_version":env!("CARGO_PKG_VERSION"),
            "os":std::env::consts::OS,
            "os_version":"6.14",
            "arch":std::env::consts::ARCH,
            "model_tier":"balanced",
            "category":"app_compatibility",
            "message":draft().message,
            "contact_email":draft().contact_email,
            "diagnostics":{
                "permissions":"accessibility_ready",
                "recent_log_lines":[
                    "2026-01-01T00:00:00Z INFO trigger flow=fix",
                    "2026-01-01T00:00:01Z WARN refused reason=focus_lost",
                    "2026-01-01T00:00:02Z INFO setup step=tray result=ok"
                ]
            }
        })
    );
    assert_eq!(
        exchange("201 Created", r#"{"id":42,"status":"received"}"#, body).await,
        Some(42)
    );
}

#[tokio::test]
async fn no_receipt_on_errors_or_oversized_requests_and_no_public_test_endpoint() {
    assert!(intake::endpoint(ENDPOINT).is_none());
    let preview = snapshot().render(&draft());
    for (status, response) in [
        ("503 Unavailable", r#"{"id":1}"#),
        ("201 Created", "{}"),
        ("201 Created", "invalid"),
    ] {
        assert_eq!(exchange(status, response, preview.clone()).await, None);
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = intake::endpoint(&format!(
        "http://{}/api/feedback",
        listener.local_addr().unwrap()
    ));
    assert_eq!(submit(url.clone(), "x".repeat(MAX_BYTES + 1)).await, None);
    assert!(
        timeout(Duration::from_millis(50), listener.accept())
            .await
            .is_err()
    );
    drop(listener);
    assert_eq!(submit(url, preview).await, None);
}
