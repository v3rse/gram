//! `gram report` builds a bundle the user reviews, then opens a pre-filled GitHub issue.
//!
//! The bundle has gram's version, the add-on version, `gram doctor` output, the focused
//! app's name and toolkit, and recent logs. It never includes typed text, API keys, the
//! config file, or a window title. Nothing is sent: agreeing only opens the issue. The
//! report leaves the machine when the user submits it in the browser.
//!
//! Log lines are kept only when they match [`gram_core::logline`], the format the daemon
//! logger writes. Every other line is dropped.

use std::{
    fs, io,
    io::{BufRead, Write},
    path::Path,
    process::{Command, Stdio},
};

use gram_core::friendly_app_name;
use gram_core::logline::{EventCode, accepted_line, looks_like_secret, parse_line, scrub_secrets};

use crate::daemon_log::log_path;

const ISSUE: &str = "https://github.com/v3rse/gram/issues/new";
const LOG_LINES: usize = 200;
const LOG_BYTES: usize = 12_000;
/// GitHub rejects a query string near 8 KB. Stay under that for the whole URL.
const URL_LIMIT: usize = 7_000;
const PASTE_BODY: &str = "Paste the report printed in the terminal";
const NO_LOG: &str = "(no daemon log file)";

/// What the report is built from. `config` and `window_title` are used only to keep
/// those words out of the bundle. They are not shown. `home` is an absolute directory
/// replaced with `~` in the doctor text. `logs` is `None` when the log file is absent.
pub struct Report {
    pub gram_version: String,
    pub addon_expected: String,
    pub addon_running: Option<String>,
    pub doctor: String,
    pub class: String,
    pub window_title: String,
    pub toolkit: String,
    pub config: String,
    pub home: String,
    pub logs: Option<String>,
}

impl Report {
    /// The text the user reviews. Typed text, keys, config, and the window title are gone.
    pub fn bundle(&self) -> String {
        let secrets = secrets_in(&self.config);
        let doctor = section(&scrub(
            &tilde_home(&self.doctor, &self.home),
            &secrets,
            &self.window_title,
        ));
        let raw_logs = present_logs(self.logs.as_deref(), &secrets, &self.window_title);
        let backends = recent_backends(&raw_logs);
        let logs = section(&raw_logs);
        let addon = match &self.addon_running {
            Some(running) => format!("add-on {} (running {running})", self.addon_expected),
            None => format!("add-on {} (not running)", self.addon_expected),
        };
        let backends_block = if backends.is_empty() {
            String::new()
        } else {
            format!("\nrecent backends:\n{backends}\n")
        };
        format!(
            "gram {version}\n{addon}\n\ngram doctor:\n{doctor}\nfocused app: {app}\ntoolkit: {toolkit}\n{backends_block}\nlogs:\n{logs}",
            version = self.gram_version,
            app = name_or_unavailable(&self.class),
            toolkit = shown_or_unavailable(&self.toolkit),
        )
    }
}

/// Reads the config file and the log. A missing log is `None`, so the report can say
/// the file is absent instead of showing no events. The path itself is not returned.
pub fn read_sources(config: &Path, log: &Path) -> (String, Option<String>) {
    read_optional_sources(Some(config), Some(log))
}

fn read_optional_sources(config: Option<&Path>, log: Option<&Path>) -> (String, Option<String>) {
    let config_text = config.map(read_text).unwrap_or_default();
    let logs = log.and_then(|path| path.is_file().then(|| read_text(path)));
    (config_text, logs)
}

/// Opens `url` in the user's browser. Tests pass a stand-in.
pub trait Opener {
    fn open(&mut self, url: &str) -> Result<(), String>;
}

/// Shows `bundle`, then opens the pre-filled issue only when the answer is yes.
pub fn conduct(
    bundle: &str,
    input: &mut impl BufRead,
    output: &mut impl Write,
    opener: &mut impl Opener,
) -> Result<(), String> {
    writeln!(output, "{bundle}").map_err(|_| "Could not show the report".to_owned())?;
    let link = issue_link(bundle);
    if link.shortened {
        writeln!(output, "The GitHub issue text will be: {PASTE_BODY}")
            .map_err(|_| "Could not show the report".to_owned())?;
    }
    writeln!(
        output,
        "Send this report? A pre-filled GitHub issue will open. Nothing is sent until you submit it there. [y/N]"
    )
    .map_err(|_| "Could not show the report".to_owned())?;
    output
        .flush()
        .map_err(|_| "Could not show the report".to_owned())?;

    let mut answer = String::new();
    input
        .read_line(&mut answer)
        .map_err(|_| "Could not read the answer".to_owned())?;
    if !agrees(&answer) {
        writeln!(output, "Report not sent.").map_err(|_| "Could not show the report".to_owned())?;
        return Ok(());
    }

    opener.open(&link.url)?;
    writeln!(
        output,
        "Opened a pre-filled GitHub issue. Submit it in the browser if you want to send this report."
    )
    .map_err(|_| "Could not show the report".to_owned())?;
    Ok(())
}

struct IssueLink {
    url: String,
    shortened: bool,
}

fn issue_link(bundle: &str) -> IssueLink {
    let full = issue_with_body(bundle);
    if full.len() <= URL_LIMIT {
        return IssueLink {
            url: full,
            shortened: false,
        };
    }
    IssueLink {
        url: issue_with_body(PASTE_BODY),
        shortened: true,
    }
}

fn issue_with_body(body: &str) -> String {
    format!(
        "{ISSUE}?title={}&body={}",
        encode("gram bug report"),
        encode(body)
    )
}

/// Builds the bundle from this machine and asks before opening the issue.
#[cfg(target_os = "linux")]
pub async fn run() -> Result<(), String> {
    show(&gather().await.bundle(), "xdg-open")
}

#[cfg(target_os = "macos")]
pub(crate) fn run_macos(doctor: String) -> Result<(), String> {
    let config_path = crate::config::default_path();
    let log = log_path();
    let (config, logs) = read_optional_sources(config_path.as_deref(), log.as_deref());
    let home = crate::host::paths::home()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();
    let bundle = macos_bundle(&doctor, &config, logs.as_deref(), &home);
    show(&bundle, "/usr/bin/open")
}

#[cfg(any(test, target_os = "macos"))]
fn macos_bundle(doctor: &str, config: &str, logs: Option<&str>, home: &str) -> String {
    let secrets = secrets_in(config);
    let doctor = section(&scrub(&tilde_home(doctor, home), &secrets, ""));
    let logs = section(&present_logs(logs, &secrets, ""));
    format!(
        "gram {} on macOS (Apple Silicon)\n\ngram doctor:\n{doctor}\nlogs:\n{logs}",
        env!("CARGO_PKG_VERSION")
    )
}

fn show(bundle: &str, browser: &str) -> Result<(), String> {
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let stdout = io::stdout();
    let mut output = stdout.lock();
    conduct(bundle, &mut input, &mut output, &mut Browser(browser))
}

#[cfg(target_os = "linux")]
async fn gather() -> Report {
    let config_path = crate::config::default_path();
    let log = log_path();
    let (config, logs) = read_optional_sources(config_path.as_deref(), log.as_deref());
    let doctor = match crate::setup::capture_quiet(gram_core::SetupMode::Check).await {
        Ok(check) => check.text,
        Err(error) => format!("doctor: {error}\n"),
    };
    let focus = gram_linux::focused_for_report().await;
    Report {
        gram_version: env!("CARGO_PKG_VERSION").to_owned(),
        addon_expected: gram_linux::expected_addon_version().to_owned(),
        addon_running: gram_linux::running_addon_version().await,
        doctor,
        class: focus
            .as_ref()
            .map(|focus| focus.class.clone())
            .unwrap_or_default(),
        window_title: focus
            .as_ref()
            .map(|focus| focus.window_title.clone())
            .unwrap_or_default(),
        toolkit: focus.and_then(|focus| focus.toolkit).unwrap_or_default(),
        config,
        home: crate::host::paths::home()
            .map(|h| h.to_string_lossy().into_owned())
            .unwrap_or_default(),
        logs,
    }
}

struct Browser<'a>(&'a str);

impl Opener for Browser<'_> {
    fn open(&mut self, url: &str) -> Result<(), String> {
        match Command::new(self.0)
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
        {
            Ok(status) if status.success() => Ok(()),
            _ => Err("Could not open a browser. The report was not sent.".into()),
        }
    }
}

fn agrees(answer: &str) -> bool {
    let answer = answer.trim();
    answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes")
}

fn name_or_unavailable(value: &str) -> String {
    let value = value.trim();
    if value.is_empty() {
        "unavailable".to_owned()
    } else {
        friendly_app_name(value)
    }
}

fn shown_or_unavailable(value: &str) -> String {
    let value = value.trim();
    if value.is_empty() {
        "unavailable".to_owned()
    } else {
        value.to_owned()
    }
}

fn section(text: &str) -> String {
    let text = text.trim();
    if text.is_empty() {
        "(none)\n".to_owned()
    } else {
        format!("{text}\n")
    }
}

fn read_text(path: &Path) -> String {
    fs::read(path)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_default()
}

/// Extract up to the last 10 accepted `provider` events from the already-scrubbed log tail
/// so users and issue readers can immediately verify which engine/provider handled recent runs.
fn recent_backends(scrubbed_logs: &str) -> String {
    const MAX_BACKENDS: usize = 10;
    let lines: Vec<&str> = scrubbed_logs
        .lines()
        .filter(|line| parse_line(line).is_some_and(|event| event.code == EventCode::Provider))
        .collect();
    let start = lines.len().saturating_sub(MAX_BACKENDS);
    lines[start..].join("\n")
}

fn present_logs(logs: Option<&str>, secrets: &[String], title: &str) -> String {
    let Some(text) = logs else {
        return NO_LOG.to_owned();
    };
    let mut kept = Vec::new();
    let mut dropped = 0usize;
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        match accepted_line(line) {
            Some(line) => kept.push(line),
            None => dropped += 1,
        }
    }
    let body = scrub(&recent_kept(&kept), secrets, title);
    let body = body.trim();
    if dropped == 0 {
        return body.to_owned();
    }
    let notice = drop_notice(dropped);
    if body.is_empty() {
        notice
    } else {
        format!("{notice}\n{body}")
    }
}

fn drop_notice(dropped: usize) -> String {
    if dropped == 1 {
        "(dropped 1 line that did not match the gram log format)".to_owned()
    } else {
        format!("(dropped {dropped} lines that did not match the gram log format)")
    }
}

fn recent_kept(lines: &[String]) -> String {
    let start = lines.len().saturating_sub(LOG_LINES);
    let mut tail = lines[start..].join("\n");
    if !tail.is_empty() {
        tail.push('\n');
    }
    recent(&tail)
}

fn recent(text: &str) -> String {
    let mut lines: Vec<&str> = text.lines().collect();
    if lines.len() > LOG_LINES {
        lines.drain(..lines.len() - LOG_LINES);
    }
    let mut tail = lines.join("\n");
    if text.ends_with('\n') && !tail.is_empty() {
        tail.push('\n');
    }
    if tail.len() <= LOG_BYTES {
        return tail;
    }
    let mut cut = tail.len() - LOG_BYTES;
    while cut < tail.len() && !tail.is_char_boundary(cut) {
        cut += 1;
    }
    if let Some(newline) = tail[cut..].find('\n') {
        cut += newline + 1;
    }
    format!("(earlier logs omitted)\n{}", &tail[cut..])
}

fn secrets_in(config: &str) -> Vec<String> {
    let mut secrets = Vec::new();
    if let Ok(value) = toml::from_str::<toml::Value>(config) {
        collect(&value, None, &mut secrets);
    }
    secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
    secrets.dedup();
    secrets
}

fn collect(value: &toml::Value, key: Option<&str>, secrets: &mut Vec<String>) {
    match value {
        toml::Value::String(text) => {
            if is_secret(key, text) {
                secrets.push(text.clone());
            }
        }
        toml::Value::Table(table) => {
            for (key, value) in table {
                collect(value, Some(key), secrets);
            }
        }
        toml::Value::Array(items) => {
            for item in items {
                collect(item, key, secrets);
            }
        }
        _ => {}
    }
}

fn is_secret(key: Option<&str>, text: &str) -> bool {
    let text = text.trim();
    if text.chars().count() < 4 {
        return false;
    }
    if key.is_some_and(secret_key) || looks_like_secret(text) {
        return true;
    }
    text.chars().count() >= 16 && text.contains(char::is_whitespace)
}

fn secret_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase().replace('-', "_");
    [
        "api_key",
        "apikey",
        "token",
        "secret",
        "password",
        "credential",
        "authorization",
    ]
    .iter()
    .any(|name| key.contains(name))
}

/// Second layer, after the log allow-list. Secrets from config must match exactly.
/// A window title of 4 or more characters is removed even inside a longer sentence,
/// and so is each of its words of 8 or more characters, ignoring ASCII case. Shorter
/// titles are too common to strip out of doctor text.
fn scrub(text: &str, secrets: &[String], title: &str) -> String {
    let mut needles: Vec<&str> = secrets.iter().map(String::as_str).collect();
    needles.sort_by_key(|needle| std::cmp::Reverse(needle.len()));
    needles.dedup();
    let mut text = text.to_owned();
    for needle in needles {
        text = text.replace(needle, "[redacted]");
    }
    scrub_secrets(&scrub_title(&text, title))
}

fn scrub_title(text: &str, title: &str) -> String {
    let title = title.trim();
    let mut needles: Vec<&str> = Vec::new();
    if title.chars().count() >= 4 {
        needles.push(title);
    }
    for word in title.split_whitespace() {
        let word = word.trim_matches(|c: char| !c.is_alphanumeric());
        if word.chars().count() >= 8 && !needles.contains(&word) {
            needles.push(word);
        }
    }
    needles.sort_by_key(|needle| std::cmp::Reverse(needle.chars().count()));
    let mut text = text.to_owned();
    for needle in needles {
        text = replace_ignore_ascii_case(&text, needle, "[redacted]");
    }
    text
}

fn replace_ignore_ascii_case(text: &str, needle: &str, with: &str) -> String {
    if needle.is_empty() {
        return text.to_owned();
    }
    let needle: Vec<char> = needle.chars().collect();
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < chars.len() {
        let end = index + needle.len();
        let matched = end <= chars.len()
            && chars[index..end]
                .iter()
                .zip(&needle)
                .all(|(got, want)| got.eq_ignore_ascii_case(want));
        if matched {
            out.push_str(with);
            index = end;
        } else {
            out.push(chars[index]);
            index += 1;
        }
    }
    out
}

fn tilde_home(text: &str, home: &str) -> String {
    let home = home.trim().trim_end_matches('/');
    if !home.starts_with('/') || home.len() < 2 {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = rest.find(home) {
        let next = index + home.len();
        let before_ok = index == 0
            || rest[..index]
                .chars()
                .next_back()
                .is_some_and(|c| !c.is_ascii_alphanumeric() && c != '_' && c != '.' && c != '-');
        let after_ok = rest[next..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_' && c != '.' && c != '-');
        if before_ok && after_ok {
            out.push_str(&rest[..index]);
            out.push('~');
            rest = &rest[next..];
        } else {
            out.push_str(&rest[..next]);
            rest = &rest[next..];
        }
    }
    out.push_str(rest);
    out
}

fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod macos_tests {
    use super::*;

    #[test]
    fn macos_report_uses_the_log_allowlist_and_redacts_paths_and_keys() {
        let home = "/Users/example";
        let key = "test-provider-key";
        let report = macos_bundle(
            &format!("A check at {home}/Library printed {key}."),
            &format!("[rewrite]\napi_key = '{key}'\n"),
            Some("Keep teh dog runing today.\n"),
            home,
        );
        assert!(report.contains("macOS"));
        assert!(report.contains("~/Library"));
        for private in [home, key, "Keep teh dog runing", "api_key"] {
            assert!(!report.contains(private), "{report}");
        }
    }
}
