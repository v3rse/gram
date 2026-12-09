//! The launch-at-login toggle talks to systemd's user instance, never root.

#![cfg(target_os = "linux")]

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

use gram_linux::{set_user_unit, start_user_unit, user_unit_enabled};

const SYSTEMCTL: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$(dirname "$0")/log"
user=0
cmd=
for arg in "$@"; do
    case $arg in
        --user) user=1 ;;
        enable|disable|is-enabled|start) cmd=$arg ;;
    esac
done
[ "$user" -eq 1 ] || exit 2
state=$(dirname "$0")/enabled
case $cmd in
    enable) : > "$state" ;;
    disable) rm -f "$state" ;;
    is-enabled) [ -f "$state" ] ;;
    start) [ ! -e "$(dirname "$0")/fail-start" ] ;;
    *) exit 2 ;;
esac
"#;

#[test]
fn the_toggle_enables_and_disables_the_user_unit_without_stopping_it() {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "autostart-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let program = dir.join("systemctl");
    fs::write(&program, SYSTEMCTL).unwrap();
    let mut permissions = fs::metadata(&program).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&program, permissions).unwrap();

    assert!(!user_unit_enabled(&program).unwrap());
    set_user_unit(&program, true).unwrap();
    assert!(user_unit_enabled(&program).unwrap());
    set_user_unit(&program, false).unwrap();
    assert!(!user_unit_enabled(&program).unwrap());

    let log = fs::read_to_string(dir.join("log")).unwrap();
    assert!(log.contains("--user enable gram.service\n"), "{log}");
    assert!(log.contains("--user disable gram.service\n"), "{log}");
    assert!(!log.contains("sudo"), "{log}");
    assert!(!log.contains("--now"), "{log}");
    assert!(!log.contains("stop"), "{log}");
    assert!(!log.contains("start"), "{log}");
}

#[test]
fn starting_the_user_unit_runs_start_without_changing_login_autostart() {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "autostart-start-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let program = dir.join("systemctl");
    fs::write(&program, SYSTEMCTL).unwrap();
    let mut permissions = fs::metadata(&program).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&program, permissions).unwrap();

    start_user_unit(&program).unwrap();
    assert!(!user_unit_enabled(&program).unwrap());

    fs::write(dir.join("fail-start"), "").unwrap();
    assert!(start_user_unit(&program).is_err());

    let log = fs::read_to_string(dir.join("log")).unwrap();
    assert!(log.contains("--user start gram.service\n"), "{log}");
    assert!(!log.contains("enable gram.service"), "{log}");
    assert!(!log.contains("--now"), "{log}");
}
