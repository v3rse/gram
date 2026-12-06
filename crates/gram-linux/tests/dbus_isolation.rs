//! The suite must never reach the real session bus: a test that does could read
//! or clear the user's keyring. zbus falls back to $XDG_RUNTIME_DIR/bus when
//! DBUS_SESSION_BUS_ADDRESS is unset, so both ways in are checked. The canary
//! fails only where the danger is real: a reachable bus inside a logged-in
//! desktop session. CI runners have no display, so they stay green either way.

#![cfg(target_os = "linux")]

use std::{env, path::Path};

fn reachable_session_bus() -> Option<String> {
    if let Ok(address) = env::var("DBUS_SESSION_BUS_ADDRESS") {
        // Session buses are unix:path= sockets. Anything else (abstract, tcp) is
        // somebody's deliberate private bus, not the machine's session bus.
        if let Some(path) = address.strip_prefix("unix:path=")
            && Path::new(path).exists()
        {
            return Some(address);
        }
        return None;
    }
    env::var_os("XDG_RUNTIME_DIR")
        .filter(|runtime| Path::new(runtime).join("bus").exists())
        .map(|runtime| format!("zbus fallback: {}/bus", runtime.to_string_lossy()))
}

#[test]
fn the_suite_runs_with_no_reachable_session_bus() {
    let Some(bus) = reachable_session_bus() else {
        return;
    };
    let desktop = env::var_os("WAYLAND_DISPLAY").is_some() || env::var_os("DISPLAY").is_some();
    assert!(
        !desktop,
        "cargo test can reach the real session bus ({bus}). \
Run it isolated, from the repo root:
  scratch=$PWD/target/isolated && mkdir -p $scratch/run && \
DBUS_SESSION_BUS_ADDRESS=unix:path=$scratch/nobus XDG_RUNTIME_DIR=$scratch/run cargo test"
    );
}
