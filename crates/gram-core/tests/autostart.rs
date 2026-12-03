//! Launch at login follows the config through the platform adapter.

use futures::{FutureExt, stream};
use gram_core::testing::{FakeClock, FakeCorrector, FakeField, FakePlatformAdapter};
use gram_core::{Command, Config, Core, PlatformAdapter};

#[test]
fn launch_at_login_changes_the_user_unit_only_when_the_setting_changes() {
    let adapter = FakePlatformAdapter::new(FakeField::new("hello"));
    let mut core = Core::new(
        adapter.clone(),
        FakeCorrector::new(std::iter::empty()),
        FakeClock::default(),
    );

    apply(
        &mut core,
        Config {
            sounds: false,
            ..Config::default()
        },
    );
    assert!(
        !enabled(&adapter),
        "an unrelated edit leaves the unit alone"
    );
    assert_eq!(adapter.autostart_writes(), 0);

    apply(
        &mut core,
        Config {
            launch_at_login: false,
            sounds: false,
            ..Config::default()
        },
    );
    assert!(!enabled(&adapter), "the General toggle turns the unit off");
    assert_eq!(adapter.autostart_writes(), 1);

    apply(
        &mut core,
        Config {
            launch_at_login: true,
            sounds: false,
            ..Config::default()
        },
    );
    assert!(
        enabled(&adapter),
        "turning the toggle on enables the unit again"
    );
    assert_eq!(adapter.autostart_writes(), 2);

    apply(&mut core, Config::default());
    assert_eq!(
        adapter.autostart_writes(),
        2,
        "the same setting does not talk to the unit again"
    );
}

fn apply(core: &mut Core<FakePlatformAdapter, FakeCorrector, FakeClock>, config: Config) {
    let commands = stream::iter([Command::ConfigChanged(config)]);
    let run = core.run(commands, |_| {});
    assert!(run.now_or_never().is_some());
}

fn enabled(adapter: &FakePlatformAdapter) -> bool {
    adapter.autostart_enabled().now_or_never().unwrap().unwrap()
}
