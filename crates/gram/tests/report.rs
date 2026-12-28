#![cfg(target_os = "linux")]

use std::{
    fs,
    io::Cursor,
    path::{Path, PathBuf},
};

use gram::report::{Opener, Report, conduct};

const TYPED: &str = "Yesterday I wrote to the bank about the missing transfer";
const KEY: &str = "sk-live-REPORTKEY9f3a2b1c0d";
const TITLE: &str = "Quarterly plan — secret window title";

fn dir(name: &str) -> PathBuf {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn report_does_not_connect_to_a_hyprland_socket_in_a_relative_runtime_dir() {
    use std::{
        os::unix::net::UnixListener,
        process::{Command, Stdio},
    };

    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("run/hypr/test/.socket.sock");
    fs::create_dir_all(socket.parent().unwrap()).unwrap();
    let listener = UnixListener::bind(socket).unwrap();
    listener.set_nonblocking(true).unwrap();

    let result = Command::new(env!("CARGO_BIN_EXE_gram"))
        .arg("report")
        .current_dir(root.path())
        .env("HOME", root.path())
        .env("GRAM_OMARCHY", root.path().join("no-omarchy"))
        .env("XDG_CONFIG_HOME", root.path().join("config"))
        .env("XDG_DATA_HOME", root.path().join("data"))
        .env("XDG_STATE_HOME", root.path().join("state"))
        .env("XDG_RUNTIME_DIR", "run")
        .env("HYPRLAND_INSTANCE_SIGNATURE", "test")
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path={}", root.path().join("no-bus").display()),
        )
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(result.status.success(), "{:?}", result);
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

const VALID_LOG: &str = "2026-12-02T18:04:00Z INFO trigger flow=fix app=firefox";

fn seeded(root: &Path) -> Report {
    let config = root.join("config.toml");
    let log = root.join("gram.log");
    fs::write(
        &config,
        format!("report_marker = \"zz\"\napi_key = \"{KEY}\"\n"),
    )
    .unwrap();
    fs::write(
        &log,
        format!(
            "{VALID_LOG}\nuser text: {TYPED}\napi_key={KEY}\nwindow: {TITLE}\n2026-12-02T18:04:00Z INFO error app=AIzaSyD-ReportKey1234567890\nGRAM_OPENAI_API_KEY={KEY}\n"
        ),
    )
    .unwrap();
    let (config, logs) = gram::report::read_sources(&config, &log);
    Report {
        gram_version: "0.1.0".into(),
        addon_expected: "0.4.2".into(),
        addon_running: Some("0.4.2".into()),
        doctor: format!(
            "Accessibility: ✓\nInput method: The gram add-on did not answer. Restart fcitx5 after installing it\nstored {KEY}\n"
        ),
        class: "firefox".into(),
        window_title: TITLE.into(),
        toolkit: "gtk".into(),
        config,
        home: String::new(),
        logs,
    }
}

struct Stub {
    urls: Vec<String>,
}

impl Opener for Stub {
    fn open(&mut self, url: &str) -> Result<(), String> {
        self.urls.push(url.to_owned());
        Ok(())
    }
}

#[test]
fn the_bundle_has_versions_doctor_output_the_app_the_toolkit_and_recent_logs() {
    let report = seeded(&dir("gram-report-bundle"));
    let bundle = report.bundle();

    assert!(bundle.contains("gram 0.1.0\n"), "{bundle}");
    assert!(
        bundle.contains("add-on 0.4.2 (running 0.4.2)\n"),
        "{bundle}"
    );
    assert!(bundle.contains("Accessibility: ✓\n"), "{bundle}");
    assert!(
        bundle.contains(
            "Input method: The gram add-on did not answer. Restart fcitx5 after installing it\n"
        ),
        "{bundle}"
    );
    assert!(bundle.contains("focused app: firefox\n"), "{bundle}");
    assert!(bundle.contains("toolkit: gtk\n"), "{bundle}");
    assert!(bundle.contains(&format!("{VALID_LOG}\n")), "{bundle}");
}

#[test]
fn the_bundle_leaves_out_typed_text_keys_config_and_the_window_title() {
    let root = dir("gram-report-private");
    let report = seeded(&root);
    let config = fs::read_to_string(root.join("config.toml")).unwrap();
    assert!(
        !config.contains(TYPED),
        "typed text must not be planted in the config"
    );
    let bundle = report.bundle();

    assert!(!bundle.contains(TYPED), "{bundle}");
    assert!(!bundle.contains(KEY), "{bundle}");
    assert!(!bundle.contains("AIza"), "{bundle}");
    assert!(!bundle.contains("GRAM_OPENAI_API_KEY"), "{bundle}");
    assert!(!bundle.contains("report_marker"), "{bundle}");
    assert!(!bundle.contains("Quarterly"), "{bundle}");
    assert!(!bundle.contains("secret window title"), "{bundle}");
    assert!(bundle.contains("[redacted]"), "{bundle}");
    assert!(
        bundle.contains("(dropped 5 lines that did not match the gram log format)"),
        "{bundle}"
    );
    assert!(bundle.contains(&format!("{VALID_LOG}\n")), "{bundle}");
}

#[test]
fn a_missing_log_and_a_stopped_add_on_are_said_plainly() {
    let report = Report {
        gram_version: "0.1.0".into(),
        addon_expected: "0.4.2".into(),
        addon_running: None,
        doctor: "Keys: ✓\n".into(),
        class: String::new(),
        window_title: String::new(),
        toolkit: String::new(),
        config: String::new(),
        home: String::new(),
        logs: None,
    };
    let bundle = report.bundle();

    assert!(bundle.contains("add-on 0.4.2 (not running)\n"), "{bundle}");
    assert!(bundle.contains("focused app: unavailable\n"), "{bundle}");
    assert!(bundle.contains("toolkit: unavailable\n"), "{bundle}");
    assert!(bundle.contains("logs:\n(no daemon log file)\n"), "{bundle}");
    assert!(!bundle.contains("logs:\n(none)\n"), "{bundle}");

    let empty = Report {
        logs: Some(String::new()),
        ..report
    };
    assert!(empty.bundle().contains("logs:\n(none)\n"));
}

#[test]
fn the_user_sees_the_bundle_and_nothing_opens_until_they_agree() {
    let bundle = seeded(&dir("gram-report-review")).bundle();
    let mut shown = Vec::new();
    let mut opener = Stub { urls: Vec::new() };

    conduct(&bundle, &mut Cursor::new("n\n"), &mut shown, &mut opener).unwrap();

    let shown = String::from_utf8(shown).unwrap();
    assert!(shown.starts_with(&bundle), "{shown}");
    assert!(shown.contains("Send this report?"), "{shown}");
    assert!(opener.urls.is_empty());
    assert!(!shown.contains(TYPED), "{shown}");
    assert!(!shown.contains(KEY), "{shown}");
}

#[test]
fn agreeing_opens_a_prefilled_gram_issue_without_secrets() {
    let bundle = seeded(&dir("gram-report-open")).bundle();
    let mut shown = Vec::new();
    let mut opener = Stub { urls: Vec::new() };

    conduct(&bundle, &mut Cursor::new("y\n"), &mut shown, &mut opener).unwrap();

    assert_eq!(opener.urls.len(), 1, "{:?}", opener.urls);
    let url = &opener.urls[0];
    assert!(
        url.starts_with("https://github.com/v3rse/gram/issues/new?"),
        "{url}"
    );
    assert!(url.contains("title=gram%20bug%20report"), "{url}");
    assert!(url.contains("Accessibility"), "{url}");
    assert!(url.contains("flow%3Dfix"), "{url}");
    assert!(url.contains("app%3Dfirefox"), "{url}");
    assert!(url.contains("focused%20app%3A%20firefox"), "{url}");
    assert!(!url.contains(KEY), "{url}");
    assert!(!url.contains("Yesterday"), "{url}");
    assert!(!url.contains("Quarterly"), "{url}");
    assert!(!url.contains("report_marker"), "{url}");
    assert!(String::from_utf8(shown).unwrap().contains(&bundle));
}

#[test]
fn only_an_explicit_yes_opens_the_issue() {
    let bundle = "gram 0.1.0\n".to_owned();
    for answer in ["\n", "no\n", "yes\n", "Y\n"] {
        let mut opener = Stub { urls: Vec::new() };
        conduct(
            &bundle,
            &mut Cursor::new(answer),
            &mut Vec::new(),
            &mut opener,
        )
        .unwrap();
        let opens = matches!(answer, "yes\n" | "Y\n");
        assert_eq!(opener.urls.len(), usize::from(opens), "{answer}");
    }
}

#[test]
fn doctor_text_hides_the_home_directory_and_a_short_window_title() {
    let home = "/home/ada";
    let report = Report {
        gram_version: "0.1.0".into(),
        addon_expected: "0.4.2".into(),
        addon_running: None,
        doctor: format!(
            "Keys: open {home}/.config/gram/config.toml and /home/bea/.config\nSee SLACK for the draft\n"
        ),
        class: "firefox".into(),
        window_title: "Slack".into(),
        toolkit: "gtk".into(),
        config: String::new(),
        home: home.into(),
        logs: Some(String::new()),
    };
    let bundle = report.bundle();

    assert!(
        bundle.contains("Keys: open ~/.config/gram/config.toml and /home/bea/.config\n"),
        "{bundle}"
    );
    assert!(!bundle.contains("/home/ada"), "{bundle}");
    assert!(!bundle.contains("ada"), "{bundle}");
    assert!(!bundle.contains("Slack"), "{bundle}");
    assert!(!bundle.contains("SLACK"), "{bundle}");
    assert!(bundle.contains("[redacted]"), "{bundle}");

    let partial = Report {
        doctor: "The Quarterly notes stayed\n".into(),
        window_title: TITLE.into(),
        home: String::new(),
        ..report
    };
    let bundle = partial.bundle();
    assert!(!bundle.contains("Quarterly"), "{bundle}");
    assert!(bundle.contains("notes stayed"), "{bundle}");
}

#[test]
fn a_long_report_opens_a_short_issue_and_shows_that_text() {
    let report = Report {
        gram_version: "0.1.0".into(),
        addon_expected: "0.4.2".into(),
        addon_running: None,
        doctor: "alpha ".repeat(3000),
        class: "firefox".into(),
        window_title: String::new(),
        toolkit: "gtk".into(),
        config: String::new(),
        home: String::new(),
        logs: Some(String::new()),
    };
    let bundle = report.bundle();
    let mut shown = Vec::new();
    let mut opener = Stub { urls: Vec::new() };

    conduct(&bundle, &mut Cursor::new("y\n"), &mut shown, &mut opener).unwrap();

    let shown = String::from_utf8(shown).unwrap();
    let paste = "Paste the report printed in the terminal";
    let note = shown.find(paste).expect(&shown);
    let ask = shown.find("Send this report?").expect(&shown);
    assert!(shown.starts_with(&bundle), "{shown}");
    assert!(note < ask, "{shown}");
    assert_eq!(opener.urls.len(), 1, "{:?}", opener.urls);
    let url = &opener.urls[0];
    assert!(url.len() <= 7_000, "{}", url.len());
    assert!(
        url.ends_with(&format!("body={}", paste.replace(' ', "%20"))),
        "{url}"
    );
    assert!(!url.contains("alpha"), "{url}");
}

#[test]
fn report_redacts_all_shared_secret_formats_in_config_and_doctor_text() {
    let report = Report {
        gram_version: "0.1.0".into(),
        addon_expected: "0.4.2".into(),
        addon_running: None,
        doctor: "provider error gsk_1234567890abcdef and ghp_1234567890abcdefghij.\n".into(),
        class: "firefox".into(),
        window_title: String::new(),
        toolkit: "gtk".into(),
        config: "custom = \"AIzaSyD-ReportKey1234567890\"\nalt = \"sk_test_known_key\"\n".into(),
        home: String::new(),
        logs: Some(String::new()),
    };
    let mut doctor_with_config_leak = report;
    doctor_with_config_leak
        .doctor
        .push_str("saw AIzaSyD-ReportKey1234567890 and sk_test_known_key\n");
    let bundle = doctor_with_config_leak.bundle();

    assert!(!bundle.contains("gsk_"), "{bundle}");
    assert!(!bundle.contains("ghp_"), "{bundle}");
    assert!(!bundle.contains("AIzaSyD"), "{bundle}");
    assert!(!bundle.contains("sk_test_known_key"), "{bundle}");
    assert!(bundle.contains("[redacted]"), "{bundle}");
}

#[test]
fn report_surfaces_recent_backends_from_provider_events() {
    let report = Report {
        gram_version: "0.1.0".into(),
        addon_expected: "0.4.2".into(),
        addon_running: Some("0.4.2".into()),
        doctor: "ok\n".into(),
        class: "firefox".into(),
        window_title: String::new(),
        toolkit: "gtk".into(),
        config: String::new(),
        home: String::new(),
        logs: Some(concat!(
            "2026-12-04T20:00:00Z INFO trigger flow=fix result=started\n",
            "2026-12-04T20:00:01Z INFO provider flow=fix engine=local_llm provider=local result=started\n",
            "2026-12-04T20:00:02Z INFO provider flow=rewrite provider=opencode result=started\n",
            "2026-12-04T20:00:03Z INFO provider flow=review engine=local_llm provider=local result=started\n",
        )
        .into()),
    };
    let bundle = report.bundle();
    if cfg!(feature = "local-only") {
        assert!(!bundle.contains("provider"), "{bundle}");
        assert!(!bundle.contains("opencode"), "{bundle}");
        return;
    }
    assert!(bundle.contains("recent backends:\n"), "{bundle}");
    assert!(
        bundle.contains("INFO provider flow=fix engine=local_llm provider=local result=started"),
        "{bundle}"
    );
    assert!(
        bundle.contains("INFO provider flow=rewrite provider=opencode result=started"),
        "{bundle}"
    );
    assert!(
        bundle.contains("INFO provider flow=review engine=local_llm provider=local result=started"),
        "{bundle}"
    );
}
