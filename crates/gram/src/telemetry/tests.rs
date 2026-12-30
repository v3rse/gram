use super::*;
use crate::config::{self, ConfigWatcher};

use gram_core::{
    logline::ReplaceReason,
    telemetry::{EditorKind, Outcome},
};
use gram_shell::SettingsChange;

#[test]
fn only_opt_in_creates_an_id_and_reset_never_opts_in() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut watcher = ConfigWatcher::new(path.clone());
    watcher.poll();
    assert_eq!(watcher.current().core.telemetry, Default::default());
    config::save(&path, SettingsChange::ResetTelemetryId).unwrap();
    assert!(!path.exists());
    config::save(&path, SettingsChange::Telemetry(true)).unwrap();
    watcher.poll();
    let first = watcher.current().core.telemetry.clone();
    assert!(first.enabled);
    assert!(install_id(first.install_id.as_deref().unwrap()).is_some());
    config::save(&path, SettingsChange::Sounds(false)).unwrap();
    assert_eq!(config::load(&path).unwrap().telemetry, first);
    config::save(&path, SettingsChange::ResetTelemetryId).unwrap();
    assert_ne!(config::load(&path).unwrap().telemetry, first);
    config::save(&path, SettingsChange::Telemetry(false)).unwrap();
    assert_eq!(config::load(&path).unwrap().telemetry, Default::default());
    assert!(
        !std::fs::read_to_string(&path)
            .unwrap()
            .contains("install_id")
    );
    std::fs::write(
        &path,
        "[telemetry]\nenabled = true\ninstall_id = 'private@example.invalid'\n",
    )
    .unwrap();
    watcher.poll();
    let persisted = config::load(&path).unwrap().telemetry;
    assert_eq!(watcher.current().core.telemetry, persisted);
    assert!(
        persisted
            .install_id
            .as_deref()
            .and_then(install_id)
            .is_some()
    );
    assert!(!std::fs::read_to_string(&path).unwrap().contains("private"));
}

#[test]
fn hard_limits_apply_even_to_the_longest_labels() {
    let event = Event {
        ts_ms: u64::MAX,
        flow: Flow::AlwaysOnHint,
        outcome: Outcome::Unconfirmed,
        reason: Some(ReplaceReason::SelectedTextMismatch),
        kind: Some(gram_core::logline::Kind::Platform(
            gram_core::platform::PlatformError::Unavailable,
        )),
        model_tier: ModelTier::Accurate,
        editor_kind: EditorKind::WebChromium,
        edit_count: u32::MAX,
        latency_ms: u32::MAX,
    };
    let id = Uuid::new_v4();
    assert!(encode(id, "65535.65535", &[event; 50]).is_some());
    assert!(encode(id, "1.0", &[event; 51]).is_none());
    assert!(encode(id, &"0".repeat(MAX_BYTES), &[event]).is_none());
}

#[test]
fn no_public_endpoint_in_a_test_build() {
    assert!(endpoint(None).is_none());
    assert!(endpoint(Some("https://example.invalid")).is_none());
    assert!(endpoint(Some("http://127.0.0.1:8080/api/telemetry")).is_some());
}

#[tokio::test]
async fn full_queue_drops_instead_of_waiting_for_space() {
    let view = Arc::new(Mutex::new(SettingsInfo::default()));
    let mut config = ValidatedConfig::default();
    config.core.telemetry.enabled = true;
    config.core.telemetry.install_id = Some(Uuid::new_v4().to_string());
    view.lock().unwrap().config = config.core.clone();
    let telemetry = Telemetry::default();
    telemetry.configure(Some(&config), &view);
    let recorder = telemetry.recorder();
    // Single-thread runtime. No worker can drain the queue inside this loop.
    for _ in 0..CAPACITY + 10 {
        recorder.start(Flow::Fix).finish(Outcome::Ok);
    }
    assert_eq!(
        telemetry
            .session
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .queue
            .capacity(),
        0
    );
}
