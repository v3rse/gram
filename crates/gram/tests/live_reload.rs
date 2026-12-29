//! Editing `config.toml` changes what the running core does, without a restart.

use std::{fs, path::PathBuf, pin::pin, time::Duration};

use futures::{FutureExt, channel::mpsc};
use gram::config::{ConfigWatcher, Update};
use gram_core::{
    Command, Core, Correction, Notice, Pause, SurfaceState, Trigger,
    testing::{FakeClock, FakeCorrector, FakeField, FakePlatformAdapter},
};
use gram_shell::SettingsChange;

#[test]
fn a_blocklist_edit_applies_to_the_next_fix() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("live-reload");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("config.toml");
    let mut watcher = ConfigWatcher::new(path.clone());

    let field = FakeField::new("teh fixture");
    let app = field.app.id.clone();
    let adapter = FakePlatformAdapter::new(field);
    let mut core = Core::new(
        adapter.clone(),
        FakeCorrector::new([Correction::new(0..3, "the")]),
        FakeClock::default(),
    );
    let (commands, inbox) = mpsc::unbounded();
    let mut surfaces = Vec::new();
    {
        let mut run = pin!(core.run(inbox, |state| surfaces.push(state)));
        let apply = |watcher: &mut ConfigWatcher| {
            if let Some(Update::Changed(config)) = watcher.poll() {
                commands
                    .unbounded_send(Command::ConfigChanged(*config))
                    .unwrap();
            }
        };

        apply(&mut watcher);
        fs::write(&path, format!("blocklist = [\"{app}\"]")).unwrap();
        apply(&mut watcher);
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());
    }

    assert_eq!(adapter.read_count(), 0, "the edited Blocklist is honoured");
    assert!(matches!(
        surfaces.as_slice(),
        [SurfaceState::Notice {
            notice: Notice::OffIn(_),
            ..
        }]
    ));
}

#[test]
fn settings_edits_change_the_running_always_on_check_and_pause() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("settings-save");
    let _ = fs::remove_dir_all(&dir);
    let path = dir.join("config.toml");
    let mut watcher = ConfigWatcher::new(path.clone());
    assert!(matches!(watcher.poll(), Some(Update::Changed(_))));

    let adapter = FakePlatformAdapter::new(FakeField::new("teh fixture"));
    let clock = FakeClock::default();
    let mut core = Core::new(
        adapter.clone(),
        FakeCorrector::new([Correction::new(0..3, "the")]),
        clock.clone(),
    );
    let (commands, inbox) = mpsc::unbounded();
    let mut surfaces = Vec::new();
    let mut write_setting = |change| {
        gram::config::save(&path, change).unwrap();
        let Some(Update::Changed(config)) = watcher.poll() else {
            panic!("expected the setting to change");
        };
        commands
            .unbounded_send(Command::ConfigChanged(*config))
            .unwrap();
    };

    {
        let mut run = pin!(core.run(inbox, |state| surfaces.push(state)));
        write_setting(SettingsChange::AlwaysOn(true));
        assert!(run.as_mut().now_or_never().is_none());
        adapter.set_field_text("teh example");
        assert!(run.as_mut().now_or_never().is_none());
        clock.advance(Duration::from_millis(500));

        write_setting(SettingsChange::Pause(Pause::Ms1200));
        assert!(run.as_mut().now_or_never().is_none());
        clock.advance(Duration::from_millis(200));
        assert!(run.as_mut().now_or_never().is_none());
        assert_eq!(adapter.read_count(), 0, "the old pause no longer applies");

        clock.advance(Duration::from_millis(500));
        assert!(run.as_mut().now_or_never().is_none());
        assert_eq!(adapter.read_count(), 1);
        write_setting(SettingsChange::AlwaysOn(false));
        assert!(run.as_mut().now_or_never().is_none());
        adapter.set_field_text("teh next example");
        assert!(run.as_mut().now_or_never().is_none());
        clock.advance(Duration::from_millis(1200));
        assert!(run.as_mut().now_or_never().is_none());
    }

    assert_eq!(
        adapter.read_count(),
        1,
        "disabling Always-on stops the checks"
    );
    assert!(matches!(
        surfaces.as_slice(),
        [SurfaceState::ToFix { count: 1, .. }, SurfaceState::Idle]
    ));
}

mod file_events {
    use std::{
        fs,
        path::{Path, PathBuf},
        time::Duration,
    };

    use futures::{StreamExt, executor::block_on, future::Either, stream::Stream};
    use futures_timer::Delay;
    use gram::config::{ConfigWatcher, Update, file_events};
    use gram_shell::SettingsChange;

    fn folder(name: &str) -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Whether a wake arrives within `wait`.
    fn wakes(events: &mut (impl Stream<Item = ()> + Unpin), wait: Duration) -> bool {
        block_on(async {
            matches!(
                futures::future::select(events.next(), Delay::new(wait)).await,
                Either::Left((Some(()), _))
            )
        })
    }

    const SOON: Duration = Duration::from_secs(3);
    const QUIET: Duration = Duration::from_millis(400);

    fn start_watching(path: &Path) -> impl Stream<Item = ()> + Unpin {
        let mut events = file_events(path);
        assert!(
            wakes(&mut events, SOON),
            "the initial read wakes the reader"
        );
        assert!(wakes(&mut events, SOON), "the watch is installed");
        events
    }

    fn watch_new_file(path: &Path) -> impl Stream<Item = ()> + Unpin {
        let mut events = start_watching(path);
        // FSEvents can report a setup write late. Create the empty config after registration
        // and consume its creation wake before testing what the next filesystem change does.
        drop(fs::File::create_new(path).unwrap());
        assert!(
            wakes(&mut events, SOON),
            "creating the config wakes the reader"
        );
        events
    }

    #[test]
    fn a_hand_edit_wakes_the_reader() {
        let dir = folder("watch-edit");
        let path = dir.join("config.toml");
        let mut events = watch_new_file(&path);

        fs::write(&path, "[always_on]\nenabled = true\n").unwrap();

        assert!(wakes(&mut events, SOON));
    }

    #[test]
    fn an_editor_that_replaces_the_file_wakes_the_reader() {
        let attempts = if cfg!(target_os = "macos") { 8 } else { 1 };
        for attempt in 1..=attempts {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("config.toml");
            let swap = dir.path().join(".config.toml.swp");
            let mut events = watch_new_file(&path);

            fs::write(&swap, "sounds = false\n").unwrap();
            assert!(
                !wakes(&mut events, QUIET),
                "other files do not wake it (attempt {attempt})"
            );

            fs::rename(&swap, &path).unwrap();
            assert!(
                wakes(&mut events, SOON),
                "replacement wakes the reader (attempt {attempt})"
            );
        }
    }

    #[test]
    fn a_missing_folder_is_made_and_watched() {
        let dir = folder("watch-missing").join("gram");
        let path = dir.join("config.toml");
        let mut events = start_watching(&path);

        fs::write(&path, "[always_on]\nenabled = true\n").unwrap();

        assert!(wakes(&mut events, SOON));
    }

    #[test]
    fn removing_the_file_wakes_the_reader() {
        let dir = folder("watch-remove");
        let path = dir.join("config.toml");
        let mut events = watch_new_file(&path);

        fs::remove_file(&path).unwrap();

        assert!(wakes(&mut events, SOON));
    }

    #[test]
    fn a_folder_that_is_moved_away_is_made_and_watched_again() {
        let root = folder("watch-moved");
        let dir = root.join("gram");
        let path = dir.join("config.toml");
        let mut events = start_watching(&path);

        fs::rename(&dir, root.join("old")).unwrap();
        assert!(wakes(&mut events, SOON), "the old folder was lost");
        assert!(wakes(&mut events, SOON), "the new folder is watched");
        fs::write(&path, "[always_on]\nenabled = true\n").unwrap();

        assert!(wakes(&mut events, SOON));
    }

    #[test]
    fn a_save_is_read_by_the_watching_reader() {
        let path = folder("watch-reload").join("config.toml");
        let mut events = start_watching(&path);
        let mut watcher = ConfigWatcher::new(path.clone());
        assert!(matches!(watcher.poll(), Some(Update::Changed(_))));

        // Settings saves by renaming a new file over the old one.
        gram::config::save(&path, SettingsChange::Sounds(false)).unwrap();

        assert!(wakes(&mut events, SOON));
        assert!(matches!(
            watcher.poll(),
            Some(Update::Changed(config)) if !config.sounds
        ));
    }

    #[test]
    fn a_quiet_folder_does_not_wake_the_reader() {
        let dir = folder("watch-quiet");
        let path = dir.join("config.toml");
        let mut events = start_watching(&path);

        assert!(!wakes(&mut events, Duration::from_secs(1)));
    }
}

mod settings_lists {
    //! Dictionary words and Blocklist apps added in Settings take effect in the running core.

    use futures::executor::block_on;
    use gram::apps::list_open_apps;
    use gram_core::{CorrectionPipeline, platform::AppIdentity};

    use super::*;

    /// A config.toml saved by Settings, watched and applied as the daemon applies it.
    struct Daemon {
        path: PathBuf,
        watcher: ConfigWatcher,
    }

    impl Daemon {
        fn new(name: &str) -> Self {
            let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            let path = dir.join("config.toml");
            let mut watcher = ConfigWatcher::new(path.clone());
            assert!(matches!(watcher.poll(), Some(Update::Changed(_))));
            Self { path, watcher }
        }

        /// Save a Settings change and return the config the watcher then reports.
        fn settings(&mut self, change: SettingsChange) -> gram_core::Config {
            gram::config::save(&self.path, change).unwrap();
            match self.watcher.poll() {
                Some(Update::Changed(config)) => *config,
                other => panic!("expected the change to be seen, got {other:?}"),
            }
        }
    }

    fn fix<C: gram_core::Corrector>(
        core: &mut Core<FakePlatformAdapter, C, FakeClock>,
        commands: Vec<Command>,
    ) {
        let (sender, inbox) = mpsc::unbounded();
        for command in commands {
            sender.unbounded_send(command).unwrap();
        }
        let mut run = pin!(core.run(inbox, |_| {}));
        assert!(run.as_mut().now_or_never().is_none());
    }

    #[test]
    fn a_dictionary_word_added_in_settings_stops_the_next_fix_changing_it() {
        let mut daemon = Daemon::new("settings-dictionary");
        let adapter = FakePlatformAdapter::new(FakeField::new("teh gram"));
        let pipeline =
            CorrectionPipeline::spelling_only(FakeCorrector::new([Correction::new(0..3, "the")]));
        let dictionary = pipeline.dictionary();
        let mut core = Core::new(adapter.clone(), pipeline, FakeClock::default());

        let config = daemon.settings(SettingsChange::AddDictionaryWord("Teh".into()));
        dictionary.replace(config.dictionary.iter().cloned());
        fix(
            &mut core,
            vec![
                Command::ConfigChanged(config),
                Command::Trigger(Trigger::Fix),
            ],
        );
        assert_eq!(
            adapter.field_text().as_deref(),
            Some("teh gram"),
            "the word is protected"
        );

        let config = daemon.settings(SettingsChange::RemoveDictionaryWord("teh".into()));
        dictionary.replace(config.dictionary.iter().cloned());
        fix(
            &mut core,
            vec![
                Command::ConfigChanged(config),
                Command::Trigger(Trigger::Fix),
            ],
        );
        assert_eq!(
            adapter.field_text().as_deref(),
            Some("the gram"),
            "removing it lifts the protection"
        );
    }

    #[test]
    fn an_app_picked_from_the_open_windows_is_not_read_on_the_next_fix() {
        let mut daemon = Daemon::new("settings-picker");
        let field = FakeField::new("teh fixture");
        let editor = field.app.clone();
        let adapter = FakePlatformAdapter::new(field);
        adapter.set_open_apps([
            AppIdentity {
                id: "kitty".into(),
                name: "kitty".into(),
            },
            editor.clone(),
        ]);
        let mut core = Core::new(
            adapter.clone(),
            FakeCorrector::new([Correction::new(0..3, "the")]),
            FakeClock::default(),
        );

        let listed = block_on(list_open_apps(&adapter)).unwrap();
        let picked = listed
            .iter()
            .find(|app| app.name == "Fake Editor")
            .expect("the editor is listed");
        let config = daemon.settings(SettingsChange::AddBlockedApp(picked.id.clone()));
        fix(
            &mut core,
            vec![
                Command::ConfigChanged(config),
                Command::Trigger(Trigger::Fix),
            ],
        );

        assert_eq!(adapter.read_count(), 0, "a blocked app is never read");
        assert_eq!(adapter.field_text().as_deref(), Some("teh fixture"));
    }

    #[test]
    fn an_app_typed_by_class_is_blocked_whatever_its_case() {
        let mut daemon = Daemon::new("settings-typed-class");
        let field = FakeField::new("teh fixture");
        let adapter = FakePlatformAdapter::new(field);
        let mut core = Core::new(
            adapter.clone(),
            FakeCorrector::new([Correction::new(0..3, "the")]),
            FakeClock::default(),
        );

        let config = daemon.settings(SettingsChange::AddBlockedApp(" Fake-Editor ".into()));
        fix(
            &mut core,
            vec![
                Command::ConfigChanged(config),
                Command::Trigger(Trigger::Fix),
            ],
        );
        assert_eq!(adapter.read_count(), 0);

        let config = daemon.settings(SettingsChange::RemoveBlockedApps(vec![
            "FAKE-EDITOR".into(),
        ]));
        fix(
            &mut core,
            vec![
                Command::ConfigChanged(config),
                Command::Trigger(Trigger::Fix),
            ],
        );
        assert_eq!(
            adapter.field_text().as_deref(),
            Some("the fixture"),
            "unblocked again"
        );
    }

    #[test]
    fn the_picker_lists_each_open_app_once_by_name() {
        let adapter = FakePlatformAdapter::new(FakeField::new("x"));
        adapter.set_open_apps([
            AppIdentity {
                id: "org.keepassxc.keepassxc".into(),
                name: "org.keepassxc.KeePassXC".into(),
            },
            AppIdentity {
                id: "firefox".into(),
                name: "firefox".into(),
            },
            AppIdentity {
                id: "firefox".into(),
                name: "firefox".into(),
            },
        ]);

        let listed = block_on(list_open_apps(&adapter)).unwrap();

        let names: Vec<_> = listed
            .iter()
            .map(|app| (app.name.as_str(), app.id.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("firefox", "firefox"),
                ("KeePassXC", "org.keepassxc.keepassxc")
            ]
        );
    }

    #[test]
    fn the_picker_says_so_when_the_windows_cannot_be_listed() {
        let adapter = FakePlatformAdapter::new(FakeField::new("x"));
        adapter.fail_open_apps(gram_core::platform::PlatformError::Unavailable);

        assert_eq!(
            block_on(list_open_apps(&adapter)),
            Err("Cannot list your open windows.".into())
        );
    }
}

#[test]
fn labs_save_changes_the_next_fix_without_a_restart() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("labs-reload");
    let _ = fs::remove_dir_all(&dir);
    let path = dir.join("config.toml");
    let mut watcher = ConfigWatcher::new(path.clone());
    assert!(matches!(watcher.poll(), Some(Update::Changed(_))));
    // No geometry. Peek must report the missing space and leave the field alone.
    let adapter = FakePlatformAdapter::new(FakeField::new("teh fixture"));
    let mut core = Core::new(
        adapter.clone(),
        FakeCorrector::new([Correction::new(0..3, "the")]),
        FakeClock::default(),
    );
    let (commands, inbox) = mpsc::unbounded();
    let mut surfaces = Vec::new();
    {
        let mut run = pin!(core.run(inbox, |state| surfaces.push(state)));
        for enabled in [true, false] {
            gram::config::save(&path, SettingsChange::PeekBeforeFix(enabled)).unwrap();
            let Some(Update::Changed(config)) = watcher.poll() else {
                panic!("missing reload")
            };
            commands
                .unbounded_send(Command::ConfigChanged(*config))
                .unwrap();
            commands
                .unbounded_send(Command::Trigger(Trigger::Fix))
                .unwrap();
            assert!(run.as_mut().now_or_never().is_none());
            assert_eq!(adapter.replace_count(), usize::from(!enabled));
        }
    }
    assert!(surfaces.iter().any(|state| matches!(
        state,
        SurfaceState::Notice {
            notice: Notice::NoPeekCard,
            ..
        }
    )));
    assert_eq!(adapter.field_text().unwrap(), "the fixture");
}

#[test]
fn change_card_switches_reload_independently_without_restarting() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut watcher = ConfigWatcher::new(path.clone());
    assert!(matches!(watcher.poll(), Some(Update::Changed(_))));
    for (change, expected) in [
        (SettingsChange::PreCheckedChecklist(true), (true, false)),
        (SettingsChange::ClickToRevert(true), (true, true)),
        (SettingsChange::PreCheckedChecklist(false), (false, true)),
        (SettingsChange::ClickToRevert(false), (false, false)),
    ] {
        gram::config::save(&path, change).unwrap();
        let Some(Update::Changed(config)) = watcher.poll() else {
            panic!("missing reload")
        };
        assert_eq!(
            (config.pre_checked_checklist, config.click_to_revert),
            expected
        );
        assert!(!config.peek_before_fix);
    }
}
