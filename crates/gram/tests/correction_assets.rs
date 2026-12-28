#![cfg(target_os = "linux")]

use std::{fs, path::Path, process::Command};

const MODEL: &str = "gram/corrections/proofbird/1b999f25dd798388efa517dd0ab7c8746b90b75c";
const RUNTIME: &str = "lib/libonnxruntime.so.1.32.0";

fn daemon_error(data: &Path) -> String {
    let runtime = data.join("runtime");
    fs::create_dir_all(&runtime).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_gram"))
        .arg("daemon")
        .env("XDG_DATA_HOME", data)
        .env("XDG_STATE_HOME", data.join("state"))
        .env("XDG_RUNTIME_DIR", &runtime)
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            "unix:path=/nonexistent/gram-test-bus",
        )
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    String::from_utf8(output.stderr).unwrap()
}

#[test]
fn daemon_starts_in_degraded_mode_when_correction_assets_are_missing_or_corrupt() {
    let data = tempfile::tempdir().unwrap();
    let model = data.path().join(MODEL);
    let missing = daemon_error(data.path());
    assert!(!missing.contains("config.json"), "{missing}");
    assert!(!missing.contains("No such file"), "{missing}");
    assert!(
        missing.contains("Cannot connect to the session bus") || missing.contains("event loop"),
        "{missing}"
    );

    fs::create_dir_all(&model).unwrap();
    fs::write(model.join("config.json"), vec![0; 31_089]).unwrap();
    let corrupt = daemon_error(data.path());
    assert!(!corrupt.contains("config.json"), "{corrupt}");
    assert!(!corrupt.contains("SHA-256 mismatch"), "{corrupt}");
    assert!(
        corrupt.contains("Cannot connect to the session bus") || corrupt.contains("event loop"),
        "{corrupt}"
    );
    let log = fs::read_to_string(data.path().join("state/gram/gram.log")).unwrap();
    assert_eq!(
        log.lines()
            .filter(|line| line.ends_with("ERROR error step=correction_assets result=failed"))
            .count(),
        2
    );
    assert!(log.lines().all(|line| {
        gram_core::logline::parse_line(line).is_some()
            && (line.ends_with("ERROR error step=correction_assets result=failed")
                || line.ends_with("ERROR error step=startup result=failed"))
    }));
}

#[test]
fn installer_rejects_missing_or_corrupt_runtime_before_provisioning() {
    let binary = Path::new(env!("CARGO_BIN_EXE_gram"));
    let release = tempfile::tempdir_in(binary.parent().unwrap()).unwrap();
    let executable = release.path().join("gram");
    fs::hard_link(binary, &executable).unwrap();
    let data = release.path().join("data");
    let install = || {
        let output = Command::new(&executable)
            .args(["install-correction-assets", "unused-model.onnx"])
            .env("XDG_DATA_HOME", &data)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(!data.exists());
        String::from_utf8(output.stderr).unwrap()
    };

    let missing = install();
    assert!(missing.contains(RUNTIME), "{missing}");
    assert!(missing.contains("No such file"), "{missing}");

    let runtime = release.path().join(RUNTIME);
    fs::create_dir(runtime.parent().unwrap()).unwrap();
    fs::File::create(runtime)
        .unwrap()
        .set_len(34_824_680)
        .unwrap();
    let corrupt = install();
    assert!(corrupt.contains(RUNTIME), "{corrupt}");
    assert!(corrupt.contains("SHA-256 mismatch"), "{corrupt}");
}

/// Needs a staged release: `GRAM_STAGED_RELEASE` names a folder holding `gram`, `lib/` and
/// `data/` (the Correction assets installed with `XDG_DATA_HOME` pointing there).
/// See docs/correction-assets.md.
#[test]
#[ignore = "needs the staged release described in docs/correction-assets.md"]
fn daemon_loads_the_engines_without_creating_an_onnx_runtime_telemetry_cache() {
    let release = std::path::PathBuf::from(std::env::var_os("GRAM_STAGED_RELEASE").unwrap());
    let cache = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    // The daemon loads the engines first, then stops because no desktop is available.
    let output = Command::new(release.join("gram"))
        .arg("daemon")
        .env("XDG_DATA_HOME", release.join("data"))
        .env("XDG_CACHE_HOME", cache.path())
        .env("XDG_STATE_HOME", state.path())
        .env_remove("ORT_DISABLE_TELEMETRY")
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            "unix:path=/nonexistent/gram-test-bus",
        )
        .output()
        .unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        !stderr.contains("Correction assets are unavailable"),
        "{stderr}"
    );
    assert!(!stderr.contains("Cannot load Proofbird"), "{stderr}");
    let log = fs::read_to_string(state.path().join("gram/gram.log")).unwrap();
    assert!(
        log.lines()
            .any(|line| line.ends_with("INFO setup step=correction_assets result=ok"))
    );
    assert_eq!(fs::read_dir(cache.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn clean_offline_profile_fixes_and_undoes_practice_sentence_without_grammar_files() {
    use gram::SystemClock;
    use gram::correction_assets::{CorrectionAssets, fix_practice_text};
    use gram_core::{Dictionary, PRACTICE_FIXED, PRACTICE_TEXT};

    let empty = tempfile::tempdir().unwrap();
    let assets = CorrectionAssets::for_target(
        "x86_64-unknown-linux-gnu",
        empty.path(),
        &empty.path().join("bin/gram"),
    )
    .unwrap();
    assert!(assets.load().is_err());

    let mut setup = gram_core::OnboardingFlow::new(true, false);
    setup.advance(0);
    setup.skip();
    assert_eq!(setup.step(), gram_core::OnboardingStep::Practice);
    let fixed = fix_practice_text(&Dictionary::default(), &SystemClock, &setup.practice().text)
        .await
        .unwrap()
        .expect("built-in spelling must fix the practice sentence without grammar files");
    assert_eq!(fixed.text, PRACTICE_FIXED);
    assert_eq!(fixed.changes.len(), 2);
    assert_eq!(fixed.undo.apply(&fixed.text), Ok(PRACTICE_TEXT.to_owned()));
}

#[tokio::test]
async fn live_practice_spelling_uses_the_local_engine_and_the_dictionary() {
    use gram::SystemClock;
    use gram::correction_assets::spell_practice_text;
    use gram_core::Dictionary;

    let text = "Keep teh dog runing";
    let found = spell_practice_text(&Dictionary::default(), &SystemClock, text)
        .await
        .unwrap();
    let words: Vec<_> = found
        .iter()
        .map(|c| (&text[c.range.clone()], c.replacement.as_str()))
        .collect();
    assert_eq!(words, [("teh", "the"), ("runing", "running")]);

    // Clean text asks for nothing.
    let clean = spell_practice_text(&Dictionary::default(), &SystemClock, "Keep the dog")
        .await
        .unwrap();
    assert!(clean.is_empty());

    // A Dictionary word is Protected text, so live spelling leaves it alone.
    let dictionary = Dictionary::default();
    dictionary.replace(["teh".to_owned()]);
    let found = spell_practice_text(&dictionary, &SystemClock, text)
        .await
        .unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(&text[found[0].range.clone()], "runing");

    // A literal path keeps its typo-like segment; the same word in prose is still fixed.
    let text = "Set PATH=/opt/teh/bin then I sent teh file";
    let found = spell_practice_text(&Dictionary::default(), &SystemClock, text)
        .await
        .unwrap();
    let words: Vec<_> = found
        .iter()
        .map(|c| (c.range.start, c.replacement.as_str()))
        .collect();
    assert_eq!(words, [(text.rfind("teh").unwrap(), "the")]);

    // A finished inline code span is Protected text: Accept's fresh check finds nothing.
    let found = spell_practice_text(&Dictionary::default(), &SystemClock, "Type `teh words`")
        .await
        .unwrap();
    assert!(found.is_empty());
}

#[tokio::test]
async fn live_practice_spelling_undoes_and_keeps_quoted_words_with_the_real_engine() {
    use gram::SystemClock;
    use gram::correction_assets::spell_practice_text;
    use gram_core::{Dictionary, LiveSpelling, apply_corrections_to_text};

    let dictionary = Dictionary::default();
    for typed in [
        "Keep 'teh' ",
        "Keep \u{2018}teh\u{2019} ",
        "Keep \"teh\" ",
        "Keep 2teh ",
        "I sent teh file ",
    ] {
        for keep in [false, true] {
            let mut live = LiveSpelling::new("");
            for ch in typed.chars() {
                let next = format!("{}{ch}", live.text());
                if let Some(request) = live.edit(&next) {
                    let found = spell_practice_text(&dictionary, &SystemClock, &request.text).await;
                    live.answer(&request, found);
                }
            }
            let offer = live
                .offer()
                .cloned()
                .unwrap_or_else(|| panic!("no offer: {typed}"));
            assert_eq!(
                (offer.original.as_str(), offer.replacement.as_str()),
                ("teh", "the")
            );
            if keep {
                assert!(live.keep());
                let found = spell_practice_text(&dictionary, &SystemClock, live.text())
                    .await
                    .unwrap();
                let fix = apply_corrections_to_text(live.text(), found).unwrap();
                let left = fix.map(|fix| live.without_kept(fix).unwrap());
                assert!(
                    left.flatten().is_none_or(|fix| !fix.text.contains("the")),
                    "Keep held for {typed}"
                );
            } else {
                let fresh = spell_practice_text(&dictionary, &SystemClock, live.text()).await;
                assert!(live.confirm(fresh), "{typed}");
                let fixed = live.accept().unwrap();
                assert_eq!(fixed, typed.replacen("teh", "the", 1));
                assert_eq!(live.undoable(), Some(("teh", "the")), "{typed}");
                assert_eq!(live.undo().as_deref(), Some(typed));
            }
        }
    }
}

#[tokio::test]
async fn live_practice_spelling_asks_once_per_unchanged_occurrence_with_the_real_engine() {
    use gram::SystemClock;
    use gram::correction_assets::spell_practice_text;
    use gram_core::{Dictionary, LiveSpelling};

    let dictionary = Dictionary::default();
    for typed in [
        "Keep 'teh' ",
        "Keep \u{2018}teh\u{2019} ",
        "Keep 2teh ",
        "Keep teh ",
    ] {
        let mut live = LiveSpelling::new("");
        let mut asked = 0;
        for ch in typed.chars() {
            let next = format!("{}{ch}", live.text());
            if let Some(request) = live.edit(&next) {
                asked += 1;
                let found = spell_practice_text(&dictionary, &SystemClock, &request.text).await;
                live.answer(&request, found);
            }
        }
        assert_eq!(asked, 2, "{typed}");
        let fresh = spell_practice_text(&dictionary, &SystemClock, live.text()).await;
        assert!(live.confirm(fresh));
        live.accept().unwrap();
        let restored = live.undo().unwrap();
        // Retyping only the trailing space asks nothing.
        assert!(live.edit(&restored[..restored.len() - 1]).is_none());
        assert!(live.edit(&restored).is_none(), "{typed}");
        // A prefix before the checked word, then a space, asks nothing either.
        let start = restored.find("teh").unwrap();
        let mut prefixed = restored.clone();
        prefixed.insert(start, '2');
        if !restored.contains("2teh") {
            assert!(live.edit_at(&prefixed, start + 1).is_none());
            assert!(live.edit(&format!("{prefixed} ")).is_none(), "{typed}");
        }
    }
}
