#![cfg(target_os = "linux")]

use std::{fs, path::PathBuf, process::Command};

fn run_mute(config_home: &PathBuf) -> (bool, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_gram"))
        .arg("mute")
        .env("XDG_CONFIG_HOME", config_home)
        // No daemon: the command must never reach one that is running on this machine.
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            "unix:path=/nonexistent/gram-test-bus",
        )
        .output()
        .unwrap();
    (
        output.status.success(),
        String::from_utf8(output.stdout).unwrap().trim().to_owned(),
    )
}

#[test]
fn gram_mute_toggles_sounds_in_config_toml_and_says_the_new_state() {
    let home = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gram-mute-command");
    let _ = fs::remove_dir_all(&home);
    let file = home.join("gram/config.toml");

    assert_eq!(run_mute(&home), (true, "Sounds muted".into()));
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "[general]\nsounds = false\n"
    );
    assert_eq!(run_mute(&home), (true, "Sounds on".into()));
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "[general]\nsounds = true\n"
    );
}

#[test]
fn gram_mute_fails_with_a_message_when_the_file_is_not_valid() {
    let home = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gram-mute-invalid");
    let _ = fs::remove_dir_all(&home);
    fs::create_dir_all(home.join("gram")).unwrap();
    fs::write(home.join("gram/config.toml"), "dictionary = 3").unwrap();

    let (ok, stdout) = run_mute(&home);

    assert!(!ok);
    assert_eq!(stdout, "");
}

#[test]
fn two_gram_mute_commands_at_once_each_flip_once() {
    let home = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gram-mute-race");
    let _ = fs::remove_dir_all(&home);

    let runs: Vec<_> = (0..4)
        .map(|_| {
            let home = home.clone();
            std::thread::spawn(move || run_mute(&home))
        })
        .collect();
    let said: Vec<_> = runs.into_iter().map(|run| run.join().unwrap().1).collect();

    // Four flips from "on" end on "on", and two of them said so.
    assert_eq!(
        said.iter().filter(|said| *said == "Sounds muted").count(),
        2,
        "{said:?}"
    );
    assert_eq!(
        said.iter().filter(|said| *said == "Sounds on").count(),
        2,
        "{said:?}"
    );
    assert_eq!(
        fs::read_to_string(home.join("gram/config.toml")).unwrap(),
        "[general]\nsounds = true\n"
    );
}
