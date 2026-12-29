use std::{fs, path::PathBuf};

use gram::config::{self, ConfigWatcher, Update};
use gram_core::{Config, DEFAULT_BLOCKLIST, Pause, SurfaceTheme};
use gram_shell::SettingsChange;

fn dir(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn missing_keys_fall_back_to_the_defaults() {
    let config = config::parse("").unwrap();
    assert_eq!(config, config::ValidatedConfig::default().core);
    assert_eq!(config.launch_at_login, cfg!(target_os = "linux"));
}

const MACOS_BLOCKLIST_EXPANSION: [&str; 5] = [
    "com.1password.1password",
    "com.agilebits.onepassword7",
    "com.apple.Passwords",
    "com.apple.keychainaccess",
    "in.sinew.Enpass-Desktop",
];

#[test]
fn legacy_custom_only_blocklist_inherits_new_defaults_and_dictionary_is_lowercased() {
    let config = config::parse(
        r#"
        blocklist = ["Org.Example.Vault"]
        dictionary = ["Gram", "Hyprland"]
        "#,
    )
    .unwrap();

    assert_eq!(
        config.blocklist,
        MACOS_BLOCKLIST_EXPANSION
            .into_iter()
            .chain(["Org.Example.Vault"])
            .map(String::from)
            .collect()
    );
    assert_eq!(
        config.dictionary,
        ["gram".to_owned(), "hyprland".to_owned()].into()
    );
}

#[test]
fn old_blocklists_keep_inclusions_and_known_omissions() {
    let text = concat!(
        "blocklist = [\"KEEPASSXC\", \"org.keepassxc.keepassxc\", \"1password\", ",
        "\"com.onepassword.onepassword\", \"com.bitwarden.desktop\", \"Org.Example.Vault\"]",
    );
    let config = config::parse(text).unwrap();
    assert!(config.blocklist.contains("KEEPASSXC"));
    assert!(!config.blocklist.contains("keepassxc"));
    assert!(config.blocks("org.example.vault"));
    assert!(!config.blocks("bitwarden"));
    for id in MACOS_BLOCKLIST_EXPANSION {
        assert!(config.blocks(id), "{id}");
    }
}

#[test]
fn an_empty_legacy_list_inherits_only_new_unseen_defaults() {
    let legacy = config::parse("blocklist = []").unwrap();
    assert_eq!(
        legacy.blocklist,
        MACOS_BLOCKLIST_EXPANSION
            .into_iter()
            .map(String::from)
            .collect()
    );

    let chosen = config::parse(&format!(
        "blocklist = []\nblocklist_defaults = {DEFAULT_BLOCKLIST:?}"
    ))
    .unwrap();
    assert!(chosen.blocklist.is_empty());
}

#[test]
fn a_manual_opt_out_keeps_other_legacy_choices_on_each_load() {
    let path = dir("blocklist-explicit-opt-out").join("config.toml");
    let text = r#"
blocklist = ["Org.Example.Vault", "KEEPASSXC", "COM.APPLE.KEYCHAINACCESS"]
blocklist_defaults = ["COM.APPLE.PASSWORDS"]
"#;
    fs::write(&path, text).unwrap();
    let first = config::load_snapshot(&path).unwrap();
    assert!(!first.core.blocks("com.apple.Passwords"));
    assert!(!first.core.blocks("bitwarden"));
    assert!(first.core.blocks("keepassxc"));
    assert!(first.core.blocks("org.example.vault"));
    assert!(first.core.blocklist.contains("COM.APPLE.KEYCHAINACCESS"));
    assert!(!first.core.blocklist.contains("com.apple.keychainaccess"));
    assert!(first.core.blocks("in.sinew.Enpass-Desktop"));
    assert_eq!(config::load_snapshot(&path).unwrap(), first);
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
}

#[test]
fn unknown_keys_are_ignored() {
    let config = config::parse("api_key = \"secret\"\n[rewrite]\nmodel = \"x\"").unwrap();
    assert_eq!(config, config::ValidatedConfig::default().core);
}

#[test]
fn wrong_types_are_errors_that_do_not_echo_the_file() {
    let error = config::parse("dictionary = \"secretword\"").unwrap_err();
    assert!(!error.to_string().contains("secretword"), "{error}");
}

#[test]
fn saving_keeps_keys_gram_does_not_know() {
    let path = dir("save").join("config.toml");
    fs::write(&path, "[rewrite]\nmodel = \"x\"\n").unwrap();
    config::save(&path, SettingsChange::Pause(Pause::Ms1200)).unwrap();

    assert_eq!(config::load(&path).unwrap().pause, Pause::Ms1200);
    assert!(fs::read_to_string(&path).unwrap().contains("model = \"x\""));
}

#[test]
fn saving_creates_the_directory_and_writes_only_the_changed_key() {
    let path = dir("create").join("nested/config.toml");
    config::save(&path, SettingsChange::Sounds(false)).unwrap();
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "[general]\nsounds = false\n"
    );
}

#[test]
fn saving_sounds_preserves_a_new_hand_edit_and_its_comments() {
    let path = dir("hand-edit-before-save").join("config.toml");
    let displayed = config::load(&path).unwrap();
    fs::write(
        &path,
        "# My blocked apps\nblocklist = [\"a\"]\n[general]\nsounds = true # Keep this note\n",
    )
    .unwrap();
    config::save(&path, SettingsChange::Sounds(!displayed.sounds)).unwrap();

    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "# My blocked apps\nblocklist = [\"a\"]\n[general]\nsounds = false # Keep this note\n"
    );
}

#[test]
fn saving_sounds_rejects_an_invalid_pause() {
    let path = dir("invalid-before-save").join("config.toml");
    let invalid = "[always_on]\npause_ms = 600";
    fs::write(&path, invalid).unwrap();

    assert!(config::save(&path, SettingsChange::Sounds(false)).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), invalid);
}

#[test]
fn a_missing_file_loads_the_defaults() {
    let path = dir("missing").join("config.toml");
    assert_eq!(
        config::load(&path).unwrap(),
        config::ValidatedConfig::default().core
    );
}

#[test]
fn the_watcher_reports_the_first_load_then_only_changes() {
    let path = dir("watch").join("config.toml");
    let mut watcher = ConfigWatcher::new(path.clone());

    assert_eq!(
        watcher.poll(),
        Some(Update::Changed(Box::new(
            config::ValidatedConfig::default().core
        )))
    );
    assert_eq!(watcher.poll(), None);

    fs::write(&path, "dictionary = [\"gram\"]").unwrap();
    let Some(Update::Changed(config)) = watcher.poll() else {
        panic!("expected a change");
    };
    assert!(config.dictionary.contains("gram"));
    assert_eq!(watcher.poll(), None);

    fs::remove_file(&path).unwrap();
    assert_eq!(
        watcher.poll(),
        Some(Update::Changed(Box::new(
            config::ValidatedConfig::default().core
        )))
    );
}

#[test]
fn the_watcher_keeps_the_last_good_config_while_the_file_is_invalid() {
    let path = dir("invalid").join("config.toml");
    let mut watcher = ConfigWatcher::new(path.clone());
    fs::write(&path, "blocklist = [\"a\"]").unwrap();
    assert!(matches!(watcher.poll(), Some(Update::Changed(_))));

    fs::write(&path, "blocklist = [").unwrap();
    assert!(matches!(watcher.poll(), Some(Update::Invalid(_))));
    assert_eq!(watcher.poll(), None, "reported once per bad content");

    fs::write(&path, "blocklist = [\"a\"]").unwrap();
    assert_eq!(
        watcher.poll(),
        Some(Update::Restored),
        "the file is valid again, so the error must go, though the config in force is the same"
    );
    assert_eq!(watcher.poll(), None);
}

#[test]
fn the_watcher_reports_unreadable_startup_config_and_clears_the_error_after_repair() {
    let path = dir("startup-unreadable").join("config.toml");
    fs::write(&path, [0xff]).unwrap();
    let mut watcher = ConfigWatcher::new(path.clone());

    let Some(Update::Invalid(error)) = watcher.poll() else {
        panic!("expected an error on the first read");
    };
    assert_eq!(error.to_string(), "config.toml cannot be read");
    assert_eq!(watcher.poll(), None);

    fs::write(&path, "").unwrap();
    assert_eq!(watcher.poll(), Some(Update::Restored));
    assert_eq!(watcher.poll(), None);
}

#[cfg(target_os = "macos")]
#[test]
fn the_default_path_ignores_xdg_config_home() {
    assert_eq!(
        config::path_from(Some("/x/cfg".into()), Some("/home/u".into())),
        Some(PathBuf::from("/home/u/.config/gram/config.toml"))
    );
    assert_eq!(
        config::path_from(Some("/x/cfg".into()), Some("relative/home".into())),
        None
    );
    assert_eq!(config::path_from(None, None), None);
}

#[cfg(target_os = "linux")]
#[test]
fn the_default_path_follows_xdg_config_home() {
    assert_eq!(
        config::path_from(Some("/x/cfg".into()), Some("/home/u".into())),
        Some(PathBuf::from("/x/cfg/gram/config.toml"))
    );
    assert_eq!(
        config::path_from(None, Some("/home/u".into())),
        Some(PathBuf::from("/home/u/.config/gram/config.toml"))
    );
    assert_eq!(
        config::path_from(Some("relative/cfg".into()), Some("/home/u".into())),
        Some(PathBuf::from("/home/u/.config/gram/config.toml"))
    );
    assert_eq!(
        config::path_from(Some("relative/cfg".into()), Some("relative/home".into())),
        None
    );
    assert_eq!(config::path_from(None, None), None);
}

#[test]
fn general_and_always_on_tables_are_read() {
    let config = config::parse(
        r#"
        [general]
        launch_at_login = true
        sounds = false
        update_check = false

        [always_on]
        enabled = true
        pause_ms = 500
        "#,
    )
    .unwrap();

    assert!(config.launch_at_login);
    assert!(!config.sounds);
    assert!(!config.update_check);
    assert!(config.always_on);
    assert_eq!(config.pause, Pause::Ms500);
}

#[test]
fn a_pause_settings_does_not_offer_is_an_error() {
    let error = config::parse("[always_on]\npause_ms = 600").unwrap_err();
    assert!(error.to_string().contains("500, 700 or 1200"), "{error}");
}

#[test]
fn a_partial_table_keeps_the_other_defaults() {
    let config = config::parse("[general]\nsounds = false").unwrap();
    assert_eq!(
        config,
        Config {
            sounds: false,
            ..config::ValidatedConfig::default().core
        }
    );
}

#[test]
fn saving_writes_the_tables_and_keeps_unknown_keys_inside_them() {
    let path = dir("tables").join("config.toml");
    fs::write(&path, "[general]\nfuture_flag = 3\n").unwrap();
    let config = Config {
        launch_at_login: true,
        ..Config::default()
    };

    config::save(&path, SettingsChange::LaunchAtLogin(true)).unwrap();

    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("future_flag = 3"), "{text}");
    assert_eq!(config::load(&path).unwrap(), config);
}

#[test]
fn saving_keeps_inline_and_dotted_tables() {
    let path = dir("table-formats").join("config.toml");
    for (before, after) in [
        (
            "general = { update_check = false } # note\n",
            "general = { update_check = false , sounds = false } # note\n",
        ),
        (
            "general.update_check = false\n",
            "general.update_check = false\ngeneral.sounds = false\n",
        ),
    ] {
        fs::write(&path, before).unwrap();
        config::save(&path, SettingsChange::Sounds(false)).unwrap();
        let written = fs::read_to_string(&path).unwrap();
        assert_eq!(written.replace(" ,", ","), after.replace(" ,", ","));
        let config = config::load(&path).unwrap();
        assert!(!config.sounds && !config.update_check);
    }
}

mod lists {
    use super::*;

    fn saved(name: &str, existing: Option<&str>, change: SettingsChange) -> (PathBuf, String) {
        let path = dir(name).join("config.toml");
        if let Some(existing) = existing {
            fs::write(&path, existing).unwrap();
        }
        config::save(&path, change).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        (path, text)
    }

    #[test]
    fn a_dictionary_word_is_saved_lowercase_and_keeps_the_rest_of_the_file() {
        let (path, text) = saved(
            "dictionary-add",
            Some("[general]\nsounds = false # quiet\n"),
            SettingsChange::AddDictionaryWord("  Hyprland ".into()),
        );
        assert_eq!(
            text,
            "dictionary = [\"hyprland\"]\n[general]\nsounds = false # quiet\n"
        );
        assert!(config::load(&path).unwrap().dictionary.contains("hyprland"));
    }

    #[test]
    fn dictionary_words_are_added_to_an_existing_list_once() {
        let existing = "dictionary = [\"gram\"] # my words\n";
        let (_, text) = saved(
            "dictionary-append",
            Some(existing),
            SettingsChange::AddDictionaryWord("Rune".into()),
        );
        assert_eq!(text, "dictionary = [\"gram\", \"rune\"] # my words\n");

        let (_, unchanged) = saved(
            "dictionary-duplicate",
            Some(existing),
            SettingsChange::AddDictionaryWord("GRAM".into()),
        );
        assert_eq!(
            unchanged, existing,
            "a word already there is not written again"
        );
    }

    #[test]
    fn a_dictionary_word_is_removed_whatever_its_case() {
        let (path, text) = saved(
            "dictionary-remove",
            Some("dictionary = [\"gram\", \"rune\"]\n"),
            SettingsChange::RemoveDictionaryWord("Gram".into()),
        );
        assert_eq!(text, "dictionary = [\"rune\"]\n");
        let config = config::load(&path).unwrap();
        assert!(!config.dictionary.contains("gram"));
        assert!(config.dictionary.contains("rune"));
    }

    #[test]
    fn a_dictionary_entry_is_one_word() {
        let path = dir("dictionary-invalid").join("config.toml");
        for word in [
            "",
            "   ",
            "two words",
            "tab\tbed",
            "line\nbreak",
            "c++",
            "node.js",
            "a_b",
            "-lead",
        ] {
            assert!(
                config::save(&path, SettingsChange::AddDictionaryWord(word.into())).is_err(),
                "{word:?}"
            );
        }
        assert!(!path.exists(), "nothing was written");
    }

    #[test]
    fn the_first_blocklist_change_writes_the_built_in_list_with_it() {
        let (path, _) = saved(
            "blocklist-first-add",
            None,
            SettingsChange::AddBlockedApp(" Org.Example.Vault ".into()),
        );
        let config = config::load(&path).unwrap();
        let mut expected = Config::default().blocklist;
        expected.insert("org.example.vault".into());
        assert_eq!(config.blocklist, expected);
    }

    #[test]
    fn a_hand_written_blocklist_gains_an_app_once() {
        let existing = "# apps I never want read\nblocklist = [\"vault\"]\n";
        let (path, text) = saved(
            "blocklist-append",
            Some(existing),
            SettingsChange::AddBlockedApp("Signal".into()),
        );
        assert!(text.starts_with("# apps I never want read\nblocklist = [\"vault\","));
        assert!(config::load(&path).unwrap().blocks("signal"));
        let (_, unchanged) = saved(
            "blocklist-duplicate",
            Some(existing),
            SettingsChange::AddBlockedApp("VAULT".into()),
        );
        assert_eq!(unchanged, existing);
    }

    #[test]
    fn removing_blocked_apps_matches_ignoring_case_and_can_empty_the_list() {
        let existing = format!(
            "blocklist = [\"Vault\", \"org.example.vault\", \"signal\"]\nblocklist_defaults = {DEFAULT_BLOCKLIST:?}\n"
        );
        let (path, _) = saved(
            "blocklist-remove",
            Some(&existing),
            SettingsChange::RemoveBlockedApps(vec!["vault".into(), "org.example.vault".into()]),
        );
        assert_eq!(
            config::load(&path).unwrap().blocklist,
            ["signal".to_owned()].into()
        );

        config::save(
            &path,
            SettingsChange::RemoveBlockedApps(vec!["signal".into()]),
        )
        .unwrap();
        assert!(config::load(&path).unwrap().blocklist.is_empty());
    }

    #[test]
    fn a_blocklist_save_keeps_the_effective_list_for_older_readers() {
        #[derive(serde::Deserialize)]
        struct OlderFile {
            blocklist: std::collections::HashSet<String>,
        }

        let original = concat!(
            "# Apps I blocked\nblocklist = [\"Org.Example.Vault\"] # Keep this note\n",
            "blocklist_defaults = [\"COM.APPLE.KEYCHAINACCESS\"] # Keep this too\n",
            "\n[general]\nsounds = true # Other setting\n",
        );
        let (path, _) = saved(
            "blocklist-rollback",
            Some(original),
            SettingsChange::AddBlockedApp("Org.Example.Editor".into()),
        );
        config::save(
            &path,
            SettingsChange::RemoveBlockedApps(vec!["COM.APPLE.PASSWORDS".into()]),
        )
        .unwrap();
        let updated = fs::read_to_string(&path).unwrap();
        let older = toml::from_str::<OlderFile>(&updated).unwrap();
        let latest = config::load_snapshot(&path).unwrap();
        assert_eq!(older.blocklist, latest.core.blocklist);
        assert!(older.blocklist.contains("Org.Example.Vault"));
        assert!(older.blocklist.contains("org.example.editor"));
        assert!(latest.core.blocks("in.sinew.Enpass-Desktop"));
        assert!(!latest.core.blocks("com.apple.Passwords"));
        assert!(!latest.core.blocks("com.apple.keychainaccess"));
        assert!(!latest.core.blocks("keepassxc"));
        for line in [
            "# Apps I blocked",
            "# Keep this note",
            "# Keep this too",
            "sounds = true # Other setting",
        ] {
            assert!(updated.contains(line), "missing {line}");
        }

        config::save(
            &path,
            SettingsChange::AddBlockedApp("Com.Apple.Passwords".into()),
        )
        .unwrap();
        assert!(config::load(&path).unwrap().blocks("com.apple.Passwords"));
    }

    #[test]
    fn removing_a_built_in_app_writes_the_rest_of_the_built_in_list() {
        let (path, _) = saved(
            "blocklist-remove-builtin",
            None,
            SettingsChange::RemoveBlockedApps(vec![
                "bitwarden".into(),
                "com.bitwarden.desktop".into(),
            ]),
        );
        let blocklist = config::load(&path).unwrap().blocklist;
        let expected = gram_core::DEFAULT_BLOCKLIST
            .into_iter()
            .filter(|id| !["bitwarden", "com.bitwarden.desktop"].contains(id))
            .map(String::from)
            .collect();
        assert_eq!(blocklist, expected);
    }

    #[test]
    fn a_blocked_app_is_one_line_and_may_hold_spaces() {
        let path = dir("blocklist-invalid").join("config.toml");
        for app in ["", " ", "two\nlines"] {
            assert!(config::save(&path, SettingsChange::AddBlockedApp(app.into())).is_err());
        }
        assert!(!path.exists());

        let (path, _) = saved(
            "blocklist-spaces",
            None,
            SettingsChange::AddBlockedApp("Visual Studio Code".into()),
        );
        assert!(config::load(&path).unwrap().blocks("visual studio code"));
    }

    #[test]
    fn a_saved_app_is_found_by_the_check_in_any_script() {
        let (path, _) = saved(
            "blocklist-unicode",
            None,
            SettingsChange::AddBlockedApp("Éditeur".into()),
        );
        let config = config::load(&path).unwrap();
        assert!(config.blocklist.contains("éditeur"));
        assert!(config.blocks("Éditeur") && config.blocks("éditeur"));

        config::save(
            &path,
            SettingsChange::RemoveBlockedApps(vec!["Éditeur".into()]),
        )
        .unwrap();
        assert!(!config::load(&path).unwrap().blocks("Éditeur"));
    }

    #[test]
    fn removing_one_app_keeps_another_with_the_same_last_word() {
        let (path, _) = saved(
            "blocklist-same-word",
            Some("blocklist = [\"org.alpha.editor\", \"org.beta.editor\"]\n"),
            SettingsChange::RemoveBlockedApps(vec!["org.alpha.editor".into()]),
        );
        let config = config::load(&path).unwrap();
        assert!(!config.blocks("org.alpha.editor"));
        assert!(config.blocks("org.beta.editor"));
    }

    #[test]
    fn list_edits_refuse_an_invalid_file_and_a_key_of_the_wrong_kind() {
        let path = dir("lists-invalid").join("config.toml");
        fs::write(&path, "dictionary = [").unwrap();
        assert!(config::save(&path, SettingsChange::AddDictionaryWord("a".into())).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "dictionary = [");
    }

    #[cfg(not(feature = "local-only"))]
    #[test]
    fn rewrite_settings_change_one_key_and_a_config_key_is_not_a_credential() {
        let path = dir("rewrite").join("config.toml");
        fs::write(&path, "[rewrite]\napi_key = \"do-not-use-this\"\n").unwrap();
        config::save(
            &path,
            SettingsChange::RewriteProvider(gram_shell::RewriteChoice::OpenAi),
        )
        .unwrap();
        config::save(&path, SettingsChange::IdleMinutes(2)).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("provider = \"openai\""));
        assert!(text.contains("idle_minutes = 2"));
        // An unknown key is kept, and it is not what gram uses.
        assert!(text.contains("do-not-use-this"));
        let fields = config::rewrite_from(&text).unwrap();
        assert_eq!(fields.provider, gram_shell::RewriteChoice::OpenAi);
        assert_eq!(fields.idle_minutes, 2);
        assert!(!format!("{fields:?}").contains("do-not-use-this"));
        let error = config::save(
            &path,
            SettingsChange::StoreApiKey(
                gram_shell::RewriteChoice::OpenAi,
                "sk-from-the-page".into(),
            ),
        )
        .unwrap_err();
        assert!(!error.to_string().contains("sk-from-the-page"));
        assert!(
            !fs::read_to_string(&path)
                .unwrap()
                .contains("sk-from-the-page")
        );
    }
}

#[test]
fn toggling_sounds_writes_the_new_state_and_keeps_the_rest_of_the_file() {
    let path = dir("mute").join("config.toml");
    fs::write(
        &path,
        "# My blocked apps\nblocklist = [\"a\"]\n[general]\nsounds = true # Keep this note\n",
    )
    .unwrap();

    assert!(!config::toggle_sounds(&path).unwrap());
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "# My blocked apps\nblocklist = [\"a\"]\n[general]\nsounds = false # Keep this note\n"
    );
    assert!(!config::load(&path).unwrap().sounds);

    assert!(config::toggle_sounds(&path).unwrap());
    assert!(config::load(&path).unwrap().sounds);
}

#[test]
fn toggling_sounds_without_a_file_mutes_because_sounds_start_on() {
    let path = dir("mute-new").join("config.toml");

    assert!(!config::toggle_sounds(&path).unwrap());
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "[general]\nsounds = false\n"
    );
}

#[test]
fn toggling_sounds_refuses_an_invalid_file_and_leaves_it_alone() {
    let path = dir("mute-invalid").join("config.toml");
    fs::write(&path, "dictionary = \"secretword\"").unwrap();

    let error = config::toggle_sounds(&path).unwrap_err();

    assert!(!error.to_string().contains("secretword"), "{error}");
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "dictionary = \"secretword\""
    );
}

#[test]
fn a_hand_edit_to_sounds_is_a_config_change_the_core_can_apply() {
    // `gram mute` and the Settings toggle both end as a file edit that the watcher reports.
    let path = dir("mute-watch").join("config.toml");
    let mut watcher = ConfigWatcher::new(path.clone());
    assert!(matches!(watcher.poll(), Some(Update::Changed(config)) if config.sounds));

    config::toggle_sounds(&path).unwrap();

    assert!(matches!(watcher.poll(), Some(Update::Changed(config)) if !config.sounds));
}

#[test]
fn toggling_sounds_at_once_loses_no_flip() {
    let path = dir("toggle-race").join("config.toml");
    let threads = 8;
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(threads));
    let flips: Vec<_> = (0..threads)
        .map(|_| {
            let (path, barrier) = (path.clone(), barrier.clone());
            std::thread::spawn(move || {
                barrier.wait();
                config::toggle_sounds(&path).unwrap()
            })
        })
        .collect();
    let on: Vec<bool> = flips.into_iter().map(|flip| flip.join().unwrap()).collect();

    // Each flip saw the result of the one before: half muted, half on, back where it began.
    assert_eq!(on.iter().filter(|on| **on).count(), threads / 2, "{on:?}");
    assert!(config::load(&path).unwrap().sounds);
}

#[test]
fn a_settings_save_and_a_toggle_do_not_overwrite_each_other() {
    let path = dir("toggle-and-save").join("config.toml");
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let toggle = {
        let (path, barrier) = (path.clone(), barrier.clone());
        std::thread::spawn(move || {
            barrier.wait();
            config::toggle_sounds(&path).unwrap()
        })
    };
    barrier.wait();
    config::save(&path, SettingsChange::Pause(Pause::Ms1200)).unwrap();
    let on = toggle.join().unwrap();

    let config = config::load(&path).unwrap();
    assert_eq!((config.sounds, config.pause), (on, Pause::Ms1200));
}

#[test]
fn legacy_fast_and_new_profiles_use_local_ai_without_changing_the_model_tier() {
    use gram_core::{CorrectionEngine, LocalModelTier};

    assert_eq!(CorrectionEngine::default(), CorrectionEngine::LocalLlm);
    assert_eq!(
        config::parse("").unwrap().correction_engine,
        CorrectionEngine::LocalLlm
    );
    let path = dir("legacy-engine").join("config.toml");
    fs::write(
        &path,
        "[corrections]\nengine = 'fast'\n[rewrite]\nlocal_model = 'balanced' # keep\n",
    )
    .unwrap();
    let migrated = config::load_snapshot(&path).unwrap();
    assert_eq!(migrated.core.correction_engine, CorrectionEngine::LocalLlm);
    assert_eq!(migrated.rewrite.local_model, LocalModelTier::Balanced);
    config::save(
        &path,
        SettingsChange::CorrectionEngine(migrated.core.correction_engine),
    )
    .unwrap();
    let saved = fs::read_to_string(&path).unwrap();
    assert!(saved.contains("engine = \"local_llm\""), "{saved}");
    assert!(saved.contains("local_model = 'balanced' # keep"));
    assert_eq!(config::load_snapshot(&path).unwrap(), migrated);
}

#[cfg(not(feature = "local-only"))]
#[test]
fn correction_engine_is_parsed_validated_and_saved() {
    use gram_core::CorrectionEngine;

    assert_eq!(
        config::parse("").unwrap().correction_engine,
        CorrectionEngine::LocalLlm
    );
    assert_eq!(
        config::parse("[corrections]\nengine = \"local_llm\"\n")
            .unwrap()
            .correction_engine,
        CorrectionEngine::LocalLlm
    );
    assert_eq!(
        config::parse("[corrections]\nengine = \"provider\"\n")
            .unwrap()
            .correction_engine,
        CorrectionEngine::Provider
    );
    assert!(config::parse("[corrections]\nengine = \"bogus\"\n").is_err());

    let path = dir("correction-engine").join("config.toml");
    fs::write(&path, "# keep me\n[general]\nsounds = false\n").unwrap();
    config::save(
        &path,
        SettingsChange::CorrectionEngine(CorrectionEngine::Provider),
    )
    .unwrap();
    let written = fs::read_to_string(&path).unwrap();
    assert!(written.contains("# keep me"), "{written}");
    assert!(written.contains("engine = \"provider\""), "{written}");
    assert_eq!(
        config::load(&path).unwrap().correction_engine,
        CorrectionEngine::Provider
    );
}

#[test]
fn unknown_correction_engine_is_rejected() {
    let result = config::parse("[corrections]\nengine = \"hex\"\n");
    assert!(result.is_err());
    assert!(
        !gram_core::CorrectionEngine::ALL
            .iter()
            .any(|engine| engine.id() == "hex")
    );
}

mod hotkeys {
    use gram::config::hotkey_policy;
    use gram_core::{Chord, Hotkeys, Trigger};

    use super::*;

    fn chord(text: &str) -> Chord {
        Chord::parse(text).unwrap()
    }

    /// The shortcuts `text` binds.
    fn bound(text: &str) -> Hotkeys {
        config::bound_hotkeys(&config::parse(text).unwrap())
    }

    fn loaded(path: &std::path::Path) -> Hotkeys {
        config::bound_hotkeys(&config::load(path).unwrap())
    }

    fn defaults() -> Hotkeys {
        hotkey_policy().defaults()
    }

    fn error_of(text: &str) -> String {
        config::parse(text).unwrap_err().to_string()
    }

    #[test]
    fn missing_table_or_keys_mean_the_defaults() {
        assert_eq!(bound(""), defaults());
        assert_eq!(bound("[hotkeys]"), defaults());
        assert_eq!(
            bound("[hotkeys]\nfix = \"Super+Alt+f\"\n").get(Trigger::Review),
            defaults().get(Trigger::Review)
        );
    }

    #[test]
    fn custom_values_load_into_the_config() {
        let keys = bound(
            "[hotkeys]\nfix = \"Super+Alt+f\"\nreview = \"Super+Alt+r\"\nrewrite = \"Super+Alt+w\"\n",
        );

        assert_eq!(keys.get(Trigger::Fix), &chord("Super+Alt+F"));
        assert_eq!(keys.get(Trigger::Review), &chord("Super+Alt+R"));
        assert_eq!(keys.get(Trigger::Rewrite), &chord("Super+Alt+W"));
    }

    #[test]
    fn loose_spelling_loads() {
        let keys = bound("[hotkeys]\nfix = \"super+ctrl+period\"\n");
        assert_eq!(keys.get(Trigger::Fix).to_string(), "Super+Ctrl+.");
    }

    #[test]
    fn a_modifier_alone_is_rejected() {
        let error = error_of("[hotkeys]\nfix = \"Super\"\n");
        assert!(error.starts_with("hotkeys"), "{error}");
    }

    #[test]
    fn an_unknown_key_is_rejected() {
        let error = error_of("[hotkeys]\nfix = \"Super+Frobnicate\"\n");
        assert!(error.starts_with("hotkeys"), "{error}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_reserved_shortcut_is_rejected() {
        let error = error_of("[hotkeys]\nfix = \"Ctrl+C\"\n");
        assert!(error.starts_with("hotkeys"), "{error}");
        assert!(error.contains("reserved"), "{error}");
    }

    #[test]
    fn two_actions_sharing_a_chord_are_rejected() {
        let error = error_of("[hotkeys]\nfix = \"Super+Alt+k\"\nreview = \"super+alt+K\"\n");
        assert!(error.starts_with("hotkeys"), "{error}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_custom_value_that_collides_with_another_default_is_rejected() {
        let review = defaults().get(Trigger::Review).to_string();
        let error = error_of(&format!("[hotkeys]\nfix = \"{review}\"\n"));
        assert!(error.starts_with("hotkeys"), "{error}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_startup_rejects_cancel_instead_of_registering_defaults() {
        let path = dir("hotkey-cancel").join("config.toml");
        let source = config::hotkey_source(Some(path.clone()));
        fs::write(&path, "[hotkeys]\nfix = \"Cmd+.\"\n").unwrap();
        assert!(source().is_err());
        fs::write(&path, "[hotkeys]\nfix = \"Ctrl+R\"\n").unwrap();
        assert_eq!(source().unwrap().get(Trigger::Fix), &chord("Ctrl+R"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_saved_override_keeps_working_when_a_new_default_would_take_its_chord() {
        let path = dir("hotkey-upgrade").join("config.toml");
        let original = "[general]\nsounds = false\n[hotkeys]\nreview = \"Control+Period\"\n";
        fs::write(&path, original).unwrap();
        let source = config::hotkey_source(Some(path.clone()));
        let keys = source().unwrap();
        assert_eq!(keys.get(Trigger::Fix), &chord("Ctrl+Option+."));
        assert_eq!(keys.get(Trigger::Review), &chord("Ctrl+."));
        assert_eq!(keys.get(Trigger::Rewrite), &chord("Ctrl+,"));
        assert!(!config::load(&path).unwrap().sounds);
        assert_eq!(fs::read_to_string(&path).unwrap(), original);

        config::save(
            &path,
            SettingsChange::Hotkey(Trigger::Review, chord("Ctrl+R")),
        )
        .unwrap();
        assert_eq!(source().unwrap().get(Trigger::Fix), &chord("Ctrl+."));
        assert!(config::parse("[hotkeys]\nfix = \"Cmd+.\"").is_err());
        assert!(
            config::parse("[hotkeys]\nreview = \"Ctrl+.\"\nrewrite = \"Ctrl+Option+.\"").is_err()
        );
    }

    #[test]
    fn saving_a_hotkey_writes_its_key_and_keeps_the_rest_of_the_file() {
        let path = dir("hotkey-save").join("config.toml");
        fs::write(
            &path,
            "# keep me\n[general]\nsounds = false\n[rewrite]\nmodel = \"x\"\n",
        )
        .unwrap();

        config::save(
            &path,
            SettingsChange::Hotkey(Trigger::Review, chord("Super+Alt+r")),
        )
        .unwrap();

        let written = fs::read_to_string(&path).unwrap();
        assert!(written.contains("# keep me"), "{written}");
        assert!(written.contains("sounds = false"), "{written}");
        assert!(written.contains("model = \"x\""), "{written}");
        assert!(written.contains("[hotkeys]"), "{written}");
        assert!(written.contains("review = \"Super+Alt+R\""), "{written}");
    }

    #[test]
    fn saved_hotkeys_round_trip_through_load() {
        let path = dir("hotkey-round-trip").join("config.toml");
        config::save(
            &path,
            SettingsChange::Hotkey(Trigger::Fix, chord("Super+Alt+f")),
        )
        .unwrap();
        config::save(
            &path,
            SettingsChange::Hotkey(Trigger::Review, chord("Super+Alt+r")),
        )
        .unwrap();
        config::save(
            &path,
            SettingsChange::Hotkey(Trigger::Rewrite, chord("Super+Alt+w")),
        )
        .unwrap();

        let keys = loaded(&path);
        assert_eq!(keys.get(Trigger::Fix), &chord("Super+Alt+F"));
        assert_eq!(keys.get(Trigger::Review), &chord("Super+Alt+R"));
        assert_eq!(keys.get(Trigger::Rewrite), &chord("Super+Alt+W"));
    }

    #[test]
    fn a_duplicate_hotkey_is_refused_and_the_file_is_unchanged() {
        let path = dir("hotkey-duplicate").join("config.toml");
        let original = "# keep me\n[hotkeys]\nfix = \"Super+Alt+f\"\n";
        fs::write(&path, original).unwrap();

        let error = config::save(
            &path,
            SettingsChange::Hotkey(Trigger::Review, chord("Super+Alt+F")),
        )
        .unwrap_err();

        assert!(error.to_string().starts_with("hotkeys"), "{error}");
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
    }

    #[test]
    fn a_hotkey_that_collides_with_another_default_is_refused_and_no_file_is_made() {
        let path = dir("hotkey-default-collision").join("config.toml");

        let error = config::save(
            &path,
            SettingsChange::Hotkey(Trigger::Rewrite, defaults().get(Trigger::Fix).clone()),
        )
        .unwrap_err();

        assert!(error.to_string().starts_with("hotkeys"), "{error}");
        assert!(!path.exists());
    }

    #[test]
    fn reset_removes_the_hotkeys_table_and_keeps_everything_else() {
        let path = dir("hotkey-reset").join("config.toml");
        fs::write(
            &path,
            "# keep me\n[general]\nsounds = false\n[hotkeys]\nfix = \"Super+Alt+f\"\n[rewrite]\nmodel = \"x\"\n",
        )
        .unwrap();

        config::save(&path, SettingsChange::ResetHotkeys).unwrap();

        let written = fs::read_to_string(&path).unwrap();
        assert!(!written.contains("hotkeys"), "{written}");
        assert!(written.contains("# keep me"), "{written}");
        assert!(written.contains("sounds = false"), "{written}");
        assert!(written.contains("model = \"x\""), "{written}");
        assert_eq!(loaded(&path), defaults());
    }

    #[test]
    fn reset_works_when_the_hotkeys_are_invalid() {
        let path = dir("hotkey-reset-invalid").join("config.toml");
        fs::write(
            &path,
            "[hotkeys]\nfix = \"Super+Alt+k\"\nreview = \"Super+Alt+k\"\n[general]\nsounds = false\n",
        )
        .unwrap();

        assert!(config::load(&path).is_err());

        config::save(&path, SettingsChange::ResetHotkeys).unwrap();

        let written = fs::read_to_string(&path).unwrap();
        assert!(!written.contains("hotkeys"), "{written}");
        assert!(written.contains("sounds = false"), "{written}");
        assert_eq!(loaded(&path), defaults());
    }

    #[test]
    fn the_watcher_checks_shortcuts_against_the_policy_it_is_given() {
        let path = dir("hotkey-watcher-policy").join("config.toml");
        fs::write(&path, "[hotkeys]\nfix = \"Super+Alt+f\"\n").unwrap();
        let strict = gram_core::HotkeyPolicy {
            reserved: |chord| (chord.to_string() == "Super+Alt+F").then_some("this test"),
            ..hotkey_policy()
        };

        let update = config::ConfigWatcher::new(path)
            .with_hotkey_policy(strict)
            .poll();

        assert!(
            matches!(&update, Some(config::Update::Invalid(error)) if error.to_string().contains("reserved for this test")),
            "{update:?}"
        );
    }

    #[test]
    fn the_hotkey_source_reports_an_invalid_file_and_returns_the_configured_keys() {
        let path = dir("hotkey-source").join("config.toml");

        // Invalid on every host: two actions share a chord.
        fs::write(
            &path,
            "[hotkeys]\nfix = \"Super+Alt+k\"\nreview = \"Super+Alt+k\"\n",
        )
        .unwrap();
        let source = config::hotkey_source(Some(path.clone()));
        let error = source().unwrap_err();
        assert!(error.starts_with("hotkeys"), "{error}");

        fs::write(&path, "[hotkeys]\nfix = \"Super+Alt+f\"\n").unwrap();
        let hotkeys = config::hotkey_source(Some(path.clone()))().unwrap();
        assert_eq!(hotkeys.get(Trigger::Fix), &chord("Super+Alt+F"));
        assert_eq!(
            hotkeys.get(Trigger::Review),
            defaults().get(Trigger::Review)
        );
    }
}

#[test]
fn live_spelling_in_practice_is_off_unless_saved_on() {
    // Fresh and existing profiles keep it off.
    assert!(!config::parse("").unwrap().live_spelling_practice);
    assert!(
        !config::parse("[always_on]\nenabled = true\n")
            .unwrap()
            .live_spelling_practice
    );
    assert!(
        !config::parse("[live_spelling]\n")
            .unwrap()
            .live_spelling_practice
    );
    assert!(config::parse("[live_spelling]\npractice = \"yes\"\n").is_err());

    let path = dir("live-spelling").join("config.toml");
    fs::write(&path, "[always_on]\nenabled = true\n").unwrap();
    config::save(&path, SettingsChange::LiveSpellingPractice(true)).unwrap();
    let saved = config::load(&path).unwrap();
    assert!(saved.live_spelling_practice);
    assert!(saved.always_on, "other keys stay as they were");
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains("[live_spelling]\npractice = true\n")
    );
    config::save(&path, SettingsChange::LiveSpellingPractice(false)).unwrap();
    assert!(!config::load(&path).unwrap().live_spelling_practice);
}

#[test]
#[cfg(target_os = "linux")]
fn spelling_in_other_apps_is_a_separate_opt_in() {
    let path = dir("other-apps").join("config.toml");
    assert!(!config::load(&path).unwrap().live_spelling_other_apps);
    fs::write(
        &path,
        "[live_spelling]\npractice = true\n[always_on]\nenabled = true\npause_ms = 1200\n",
    )
    .unwrap();
    let before = config::load(&path).unwrap();
    assert!(!before.live_spelling_other_apps);
    config::save(&path, SettingsChange::LiveSpellingOtherApps(true)).unwrap();
    let on = config::load(&path).unwrap();
    assert!(on.live_spelling_other_apps && on.live_spelling_practice && on.always_on);
    config::save(&path, SettingsChange::LiveSpellingOtherApps(false)).unwrap();
    assert_eq!(config::load(&path).unwrap(), before);
}

#[test]
fn local_model_accepts_only_catalog_ids() {
    for invalid in ["'custom.gguf'", "'Fast'", "42"] {
        assert!(config::parse_snapshot(&format!("[rewrite]\nlocal_model = {invalid}\n")).is_err());
    }
}

#[test]
fn local_model_defaults_to_fast_and_round_trips_independently_of_the_provider() {
    use gram_core::LocalModelTier;
    let path = dir("local-model").join("config.toml");
    let original = "[rewrite]\nmodel = 'custom' # keep\nidle_minutes = 2\n";
    fs::write(&path, original).unwrap();
    assert_eq!(
        config::load_snapshot(&path).unwrap().rewrite.local_model,
        LocalModelTier::Fast
    );
    for (id, tier) in [
        ("balanced", LocalModelTier::Balanced),
        ("accurate", LocalModelTier::Accurate),
        ("fast", LocalModelTier::Fast),
    ] {
        config::save(&path, SettingsChange::LocalModel(tier)).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains(original));
        assert!(text.contains(&format!("local_model = \"{id}\"")));
        let snapshot = config::load_snapshot(&path).unwrap();
        assert_eq!(snapshot.rewrite.local_model, tier);
        assert_eq!(
            snapshot.core.correction_engine,
            gram_core::CorrectionEngine::LocalLlm
        );
    }
}

#[test]
fn the_appearance_theme_changes_the_loaded_snapshot() {
    for profile in ["", "[appearance]", "[general]\nsounds = false"] {
        assert_eq!(config::parse(profile).unwrap().theme, SurfaceTheme::Cobalt);
    }
    let path = dir("appearance").join("config.toml");
    fs::write(&path, "[appearance]\n# keep this\nother = 42\n").unwrap();
    let mut watcher = ConfigWatcher::new(path.clone());
    watcher.poll();
    for (theme, name) in [
        (SurfaceTheme::Graphite, "graphite"),
        (SurfaceTheme::Ember, "ember"),
        (SurfaceTheme::Cobalt, "cobalt"),
    ] {
        config::save(&path, SettingsChange::Theme(theme)).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains(&format!("theme = \"{name}\"")));
        assert!(text.contains("# keep this\nother = 42"));
        assert_eq!(config::load(&path).unwrap().theme, theme);
        assert!(matches!(watcher.poll(), Some(Update::Changed(c)) if c.theme == theme));
        assert_eq!(watcher.poll(), None);
    }
    for bad in ["42", "'private-value'"] {
        let error = config::parse(&format!("[appearance]\ntheme = {bad}")).unwrap_err();
        assert!(!error.to_string().contains("private-value"));
    }
}

#[test]
fn labs_peek_before_fix_is_an_independent_opt_in() {
    let path = dir("labs").join("config.toml");
    assert!(!config::load(&path).unwrap().peek_before_fix);
    assert!(!config::parse("[labs]").unwrap().peek_before_fix);
    assert!(config::parse("[labs]\npeek_before_fix = 'yes'").is_err());
    fs::write(&path, "[general]\nsounds = false\n[labs]\nother = true\n").unwrap();
    let before = config::load(&path).unwrap();
    config::save(&path, SettingsChange::PeekBeforeFix(true)).unwrap();
    let saved = config::load(&path).unwrap();
    assert!(saved.peek_before_fix && !saved.sounds);
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("peek_before_fix = true") && text.contains("other = true"));
    config::save(&path, SettingsChange::PeekBeforeFix(false)).unwrap();
    assert_eq!(config::load(&path).unwrap(), before);
}

#[test]
fn instant_spelling_only_fix_reloads_without_changing_live_spelling_or_the_engine() {
    let path = dir("instant-spelling").join("config.toml");
    assert!(!config::load(&path).unwrap().instant_spelling_only_fix);
    assert!(config::parse("[labs]\ninstant_spelling_only_fix = 'yes'").is_err());
    fs::write(&path, "[live_spelling]\nother_apps = true # keep\npractice = true\n[labs]\npeek_before_fix = true\n").unwrap();
    let mut expected = config::load(&path).unwrap();
    assert_eq!(expected.live_spelling_other_apps, cfg!(target_os = "linux"));
    assert!(!expected.instant_spelling_only_fix);
    let mut watcher = ConfigWatcher::new(path.clone());
    watcher.poll();
    for enabled in [true, false] {
        config::save(&path, SettingsChange::InstantSpellingOnlyFix(enabled)).unwrap();
        expected.instant_spelling_only_fix = enabled;
        assert_eq!(config::load(&path).unwrap(), expected);
        assert!(matches!(watcher.poll(), Some(Update::Changed(c)) if *c == expected));
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains("other_apps = true # keep")
        );
    }
}

#[test]
fn labs_homophones_are_off_by_default_and_reload_independently() {
    let path = dir("homophones").join("config.toml");
    let defaults = config::load(&path).unwrap();
    assert!(!defaults.catch_homophones);
    assert_eq!(config::parse("[labs]").unwrap(), defaults);
    assert_eq!(
        config::parse("[labs]\ncatch_homophones = false").unwrap(),
        defaults
    );
    assert!(config::parse("[labs]\ncatch_homophones = 'yes'").is_err());
    fs::write(&path, "[labs]\npeek_before_fix = true\n").unwrap();
    let mut watcher = ConfigWatcher::new(path.clone());
    watcher.poll();
    for enabled in [true, false] {
        config::save(&path, SettingsChange::CatchHomophones(enabled)).unwrap();
        let saved = config::load(&path).unwrap();
        assert_eq!(saved.catch_homophones, enabled);
        assert!(saved.peek_before_fix);
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains(&format!("catch_homophones = {enabled}"))
        );
        assert!(
            matches!(watcher.poll(), Some(Update::Changed(c)) if c.catch_homophones == enabled)
        );
    }
}

#[test]
fn labs_local_options_require_booleans() {
    for key in ["warm_up_on_startup", "speculative_decoding"] {
        assert!(config::parse(&format!("[labs]\n{key} = 'yes'")).is_err());
    }
}

#[test]
fn labs_local_options_default_off_and_reload_independently() {
    let path = dir("labs-local").join("config.toml");
    let defaults = config::load(&path).unwrap();
    assert!(!defaults.warm_up_on_startup && !defaults.speculative_decoding);
    fs::write(&path, "[labs]\npeek_before_fix = true # keep\n").unwrap();
    let mut watcher = ConfigWatcher::new(path.clone());
    watcher.poll();
    for (change, warm, speculate) in [
        (SettingsChange::WarmUpOnStartup(true), true, false),
        (SettingsChange::SpeculativeDecoding(true), true, true),
        (SettingsChange::WarmUpOnStartup(false), false, true),
        (SettingsChange::SpeculativeDecoding(false), false, false),
    ] {
        config::save(&path, change).unwrap();
        let saved = config::load(&path).unwrap();
        assert_eq!(saved.warm_up_on_startup, warm);
        assert_eq!(saved.speculative_decoding, speculate);
        assert!(saved.peek_before_fix);
        assert!(matches!(watcher.poll(), Some(Update::Changed(c)) if *c == saved));
        assert_eq!(watcher.poll(), None);
    }
    let text = fs::read_to_string(path).unwrap();
    assert!(text.contains("peek_before_fix = true # keep"));
    assert!(text.contains("warm_up_on_startup = false"));
    assert!(text.contains("speculative_decoding = false"));
}

#[test]
fn labs_change_card_experiments_are_independent_opt_ins() {
    let defaults = config::parse("[labs]").unwrap();
    assert!(!defaults.click_to_revert && !defaults.pre_checked_checklist);
    let path = dir("change-card-labs").join("config.toml");
    fs::write(&path, "[labs]\npeek_before_fix = true # keep\n").unwrap();
    config::save(&path, SettingsChange::PreCheckedChecklist(true)).unwrap();
    config::save(&path, SettingsChange::ClickToRevert(true)).unwrap();
    let saved = config::load(&path).unwrap();
    assert!(saved.click_to_revert && saved.pre_checked_checklist && saved.peek_before_fix);
    config::save(&path, SettingsChange::ClickToRevert(false)).unwrap();
    let saved = config::load(&path).unwrap();
    assert!(!saved.click_to_revert && saved.pre_checked_checklist);
    assert!(
        fs::read_to_string(path)
            .unwrap()
            .contains("peek_before_fix = true # keep")
    );
    for key in ["click_to_revert", "pre_checked_checklist"] {
        assert_eq!(
            config::parse(&format!("[labs]\n{key} = false")).unwrap(),
            defaults
        );
        assert_ne!(
            config::parse(&format!("[labs]\n{key} = true")).unwrap(),
            defaults
        );
        assert!(config::parse(&format!("[labs]\n{key} = 1")).is_err());
    }
}
