use std::{pin::pin, time::Duration};

use futures::{FutureExt, StreamExt, channel::mpsc, stream};
use gram_core::testing::{
    FakeClock, FakeCorrector, FakeField, FakePlatformAdapter, TimedCorrection,
};
use gram_core::{Command, Config, Core, Correction, Notice, SurfaceState, Trigger};

fn fix(field: FakeField, config: Option<Config>) -> (FakePlatformAdapter, Vec<SurfaceState>) {
    let adapter = FakePlatformAdapter::new(field);
    let mut core = Core::new(
        adapter.clone(),
        FakeCorrector::new([Correction::new(0..3, "the")]),
        FakeClock::default(),
    );
    let commands = config
        .map(Command::ConfigChanged)
        .into_iter()
        .chain([Command::Trigger(Trigger::Fix)]);
    let mut surfaces = Vec::new();
    let run = core.run(stream::iter(commands).chain(stream::pending()), |state| {
        surfaces.push(state);
    });
    assert!(run.now_or_never().is_none());
    (adapter, surfaces)
}

#[test]
fn default_blocklist_refuses_to_read_password_managers() {
    for (id, name) in [
        ("KeePassXC", "KeePassXC"),
        ("org.keepassxc.KeePassXC", "KeePassXC"),
        ("1password", "1Password"),
        ("com.onepassword.OnePassword", "1Password"),
        ("bitwarden", "Bitwarden"),
        ("com.bitwarden.desktop", "Bitwarden"),
        ("COM.1PASSWORD.1PASSWORD", "1Password"),
        ("com.agilebits.onepassword7", "1Password"),
        ("com.apple.Passwords", "Apple Passwords"),
        ("com.apple.keychainaccess", "Keychain Access"),
        ("in.sinew.Enpass-Desktop", "Enpass"),
    ] {
        let mut field = FakeField::new("teh fixture");
        field.app.id = id.into();
        field.app.name = name.into();

        let (adapter, surfaces) = fix(field, None);

        assert_eq!(adapter.read_count(), 0, "{id}");
        assert_eq!(
            surfaces,
            [SurfaceState::Notice {
                notice: Notice::OffIn(name.into()),
                placement: None
            }]
        );
        assert_eq!(
            surfaces[0].label().as_deref(),
            Some(format!("off in {name}").as_str())
        );
    }
}

#[test]
fn default_blocklist_matches_whole_bundle_ids() {
    let config = Config::default();
    assert!(config.blocks("COM.BITWARDEN.DESKTOP"));
    assert!(!config.blocks("com.bitwarden.desktop.helper"));
}

#[test]
fn configured_app_class_is_matched_case_insensitively() {
    let field = FakeField::new("teh fixture");
    let config = Config {
        blocklist: ["Fake-Editor".into()].into(),
        ..Config::default()
    };
    let (adapter, surfaces) = fix(field, Some(config));

    assert_eq!(adapter.read_count(), 0);
    assert_eq!(
        surfaces,
        [SurfaceState::Notice {
            notice: Notice::OffIn("Fake Editor".into()),
            placement: None
        }]
    );
}

#[test]
fn password_field_is_never_read_even_with_an_empty_blocklist() {
    let mut field = FakeField::new("teh fixture");
    field.is_password = true;

    let (adapter, surfaces) = fix(
        field,
        Some(Config {
            blocklist: Default::default(),
            ..Config::default()
        }),
    );

    assert_eq!(adapter.read_count(), 0);
    assert_eq!(surfaces, [SurfaceState::Idle]);
}

#[test]
fn blocking_an_app_cancels_its_pending_fix() {
    let field = FakeField::new("teh fixture");
    let config = Config {
        blocklist: [field.app.id.clone()].into(),
        ..Config::default()
    };
    let adapter = FakePlatformAdapter::new(field);
    let clock = FakeClock::default();
    let delay = Duration::from_secs(1);
    let corrector = FakeCorrector::scripted(
        clock.clone(),
        [TimedCorrection {
            after: delay,
            result: Ok(Correction::new(0..3, "the")),
        }],
    );
    let mut core = Core::new(adapter.clone(), corrector, clock.clone());
    let (commands, inbox) = mpsc::unbounded();
    let mut surfaces = Vec::new();
    {
        let mut run = pin!(core.run(inbox, |state| surfaces.push(state)));
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());

        commands
            .unbounded_send(Command::ConfigChanged(config))
            .unwrap();
        clock.advance(delay);
        assert!(run.as_mut().now_or_never().is_none());
    }

    assert_eq!(adapter.field_text().as_deref(), Some("teh fixture"));
    assert_eq!(
        surfaces,
        [SurfaceState::Busy { placement: None }, SurfaceState::Idle]
    );
}

#[test]
fn surface_diagnostics_omit_original_and_corrected_text() {
    let correction = Correction::new(0..3, "the");
    let (adapter, surfaces) = fix(FakeField::new("teh fixture"), None);

    assert_eq!(adapter.read_count(), 1);
    assert_eq!(adapter.field_text().as_deref(), Some("the fixture"));
    assert!(matches!(
        surfaces.as_slice(),
        [
            SurfaceState::Busy { placement: None },
            SurfaceState::Applied { .. }
        ]
    ));
    assert_eq!(
        surfaces[1].capsule_label().as_deref(),
        // This field has no surface, so gram holds no undo key to offer.
        Some("1 fixed")
    );
    let diagnostics = format!("{correction:?} {surfaces:?}");
    assert!(!diagnostics.contains("teh"));
    assert!(!diagnostics.contains("the"));
    assert!(!diagnostics.contains("fixture"));
}

#[test]
fn changing_only_the_dictionary_keeps_a_pending_fix() {
    let field = FakeField::new("teh fixture");
    let config = Config {
        dictionary: ["gram".into()].into(),
        ..Config::default()
    };
    let adapter = FakePlatformAdapter::new(field);
    let clock = FakeClock::default();
    let delay = Duration::from_secs(1);
    let corrector = FakeCorrector::scripted(
        clock.clone(),
        [TimedCorrection {
            after: delay,
            result: Ok(Correction::new(0..3, "the")),
        }],
    );
    let mut core = Core::new(adapter.clone(), corrector, clock.clone());
    let (commands, inbox) = mpsc::unbounded();
    let mut surfaces = Vec::new();
    {
        let mut run = pin!(core.run(inbox, |state| surfaces.push(state)));
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());

        commands
            .unbounded_send(Command::ConfigChanged(config))
            .unwrap();
        clock.advance(delay);
        assert!(run.as_mut().now_or_never().is_none());
    }

    assert_eq!(adapter.field_text().as_deref(), Some("the fixture"));
    assert!(matches!(
        surfaces.last(),
        Some(SurfaceState::Applied { .. })
    ));
}
