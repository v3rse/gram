//! Custom shortcuts through setup: what gets written, applied, refused and reset.

#![cfg(target_os = "linux")]

use std::{
    fs,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use gram_core::{AppRestart, Chord, Hotkeys, Trigger, platform::SetupStatus};
use gram_linux::hotkey_policy;
use gram_linux::{
    ChangeKind, Consent, LiveBind, OmarchySetup, PlannedChange, SetupDirs, SetupHost,
};

type DuringLookup = (u64, Box<dyn FnOnce() + Send>);

#[derive(Default)]
struct Session {
    binds: Mutex<Vec<LiveBind>>,
    reloads: AtomicU64,
    reload_fails: Mutex<bool>,
    binds_fail: Mutex<bool>,
    lookups: AtomicU64,
    /// Runs once, during the bind lookup with this number.
    during_lookup: Mutex<Option<DuringLookup>>,
}

/// A Hyprland that loads gram's binds from `gram.lua` when it reloads.
struct Hyprland {
    session: Arc<Session>,
    gram_lua: PathBuf,
}

fn loaded(lua: &str) -> Vec<LiveBind> {
    lua.lines()
        .filter_map(|line| {
            let chord = line.strip_prefix("hl.bind(\"")?.split('"').next()?;
            let description = line.split("description = \"").nth(1)?.split('"').next()?;
            Some(bind(description, &chord.replace(' ', "")))
        })
        .collect()
}

fn bind(description: &str, chord: &str) -> LiveBind {
    LiveBind {
        description: description.into(),
        label: Chord::parse(chord).unwrap().to_string(),
    }
}

impl SetupHost for Hyprland {
    async fn accessibility_enabled(&self) -> Result<bool, String> {
        Ok(true)
    }

    async fn enable_accessibility(&self) -> Result<(), String> {
        Ok(())
    }

    async fn addon_version(&self) -> Option<String> {
        None
    }

    async fn restart_input_method(&self) -> Result<(), String> {
        Ok(())
    }

    async fn reload_keys(&self) -> Result<(), String> {
        if *self.session.reload_fails.lock().unwrap() {
            return Err("hyprctl failed".into());
        }
        self.session.reloads.fetch_add(1, Ordering::Relaxed);
        let mut binds = self.session.binds.lock().unwrap();
        binds.retain(|bind| !bind.description.starts_with("gram "));
        binds.extend(loaded(
            &fs::read_to_string(&self.gram_lua).unwrap_or_default(),
        ));
        Ok(())
    }

    async fn daemon_reload(&self) -> Result<(), String> {
        Ok(())
    }

    async fn live_binds(&self) -> Result<Vec<LiveBind>, String> {
        let lookup = self.session.lookups.fetch_add(1, Ordering::Relaxed) + 1;
        let due = self
            .session
            .during_lookup
            .lock()
            .unwrap()
            .take_if(|(number, _)| *number == lookup);
        if let Some((_, change)) = due {
            change();
        }
        if *self.session.binds_fail.lock().unwrap() {
            return Err("hyprctl failed".into());
        }
        Ok(self.session.binds.lock().unwrap().clone())
    }

    async fn apply_session_environment(&self) -> Result<(), String> {
        Ok(())
    }

    async fn clear_session_environment(&self) -> Result<(), String> {
        Ok(())
    }

    async fn stop_daemon(&self) -> Result<(), String> {
        Ok(())
    }

    async fn restart_apps(&self, _: Vec<String>) -> Result<Vec<AppRestart>, String> {
        Ok(Vec::new())
    }
}

const USER_LUA: &str = "-- mine\n";

struct Home {
    root: PathBuf,
    session: Arc<Session>,
    configured: Arc<Mutex<Result<Hotkeys, String>>>,
    setup: OmarchySetup<Hyprland>,
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl Home {
    fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "gram-hotkeys-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("config/hypr")).unwrap();
        fs::create_dir_all(root.join("omarchy")).unwrap();
        fs::write(root.join("config/hypr/hyprland.lua"), USER_LUA).unwrap();
        let session = Arc::new(Session::default());
        let configured = Arc::new(Mutex::new(Ok(hotkey_policy().defaults())));
        let source = configured.clone();
        let setup = OmarchySetup::new(
            SetupDirs {
                home: root.join("home"),
                config: root.join("config"),
                data: root.join("data"),
                system_applications: root.join("applications"),
                omarchy: root.join("omarchy"),
            },
            Hyprland {
                session: session.clone(),
                gram_lua: root.join("config/hypr/gram.lua"),
            },
        )
        .with_hotkeys(Arc::new(move || source.lock().unwrap().clone()));
        Self {
            root,
            session,
            configured,
            setup,
        }
    }

    /// A home where `gram setup` has already added the default keys.
    async fn set_up() -> Self {
        let home = Self::new();
        home.setup.fix("keys", &mut |_| true).await.unwrap();
        home
    }

    fn choose(&self, trigger: Trigger, chord: &str) -> Hotkeys {
        let mut configured = self.configured.lock().unwrap();
        let hotkeys = configured.as_mut().unwrap();
        hotkeys.set(trigger, Chord::parse(chord).unwrap());
        hotkeys.clone()
    }

    fn gram_lua(&self) -> String {
        fs::read_to_string(self.root.join("config/hypr/gram.lua")).unwrap_or_default()
    }

    fn hyprland_lua(&self) -> String {
        fs::read_to_string(self.root.join("config/hypr/hyprland.lua")).unwrap_or_default()
    }

    fn live(&self, description: &str) -> Option<String> {
        self.session
            .binds
            .lock()
            .unwrap()
            .iter()
            .find(|bind| bind.description == description)
            .map(|bind| bind.label.clone())
    }

    /// Choose another shortcut while the `number`th bind lookup from now is in flight.
    fn choose_during_lookup(&self, number: u64, trigger: Trigger, chord: &str) {
        let configured = self.configured.clone();
        let chord = Chord::parse(chord).unwrap();
        let due = self.session.lookups.load(Ordering::Relaxed) + number;
        *self.session.during_lookup.lock().unwrap() = Some((
            due,
            Box::new(move || {
                configured
                    .lock()
                    .unwrap()
                    .as_mut()
                    .unwrap()
                    .set(trigger, chord);
            }),
        ));
    }

    fn record_path(&self) -> PathBuf {
        self.root.join("data/gram/hypr-gram.lua.written")
    }

    fn gram_lua_path(&self) -> PathBuf {
        self.root.join("config/hypr/gram.lua")
    }

    fn reloads(&self) -> u64 {
        self.session.reloads.load(Ordering::Relaxed)
    }
}

#[tokio::test]
async fn setup_writes_the_configured_shortcuts_and_then_finds_them_live() {
    let home = Home::new();
    home.choose(Trigger::Fix, "Ctrl+Alt+F");

    home.setup.fix("keys", &mut |_| true).await.unwrap();

    assert!(home.gram_lua().contains("hl.bind(\"CTRL + ALT + F\""));
    assert!(home.gram_lua().contains("SUPER + SHIFT + PERIOD"));
    assert!(matches!(
        home.setup.check("keys").await.unwrap(),
        SetupStatus::Ready { warning: None }
    ));
}

#[tokio::test]
async fn applying_rebinds_live_without_touching_the_users_files() {
    let home = Home::set_up().await;
    let user_lua = home.hyprland_lua();
    let chosen = home.choose(Trigger::Rewrite, "Super+Alt+W");
    assert!(matches!(
        home.setup.check("keys").await.unwrap(),
        SetupStatus::NeedsFix { .. }
    ));
    let asked = Arc::new(Mutex::new(Vec::new()));
    let record = asked.clone();

    home.setup
        .apply_hotkeys(&chosen, &mut move |change: PlannedChange| {
            record.lock().unwrap().push(change.kind);
            true
        })
        .await
        .unwrap();

    assert_eq!(home.live("gram rewrite").as_deref(), Some("Super+Alt+W"));
    assert_eq!(home.live("gram fix").as_deref(), Some("Super+."));
    assert_eq!(home.hyprland_lua(), user_lua);
    assert_eq!(
        *asked.lock().unwrap(),
        [ChangeKind::Own, ChangeKind::Session]
    );
    let keys = home.setup.bound_keys().await.unwrap();
    assert!(
        keys.iter()
            .all(|key| key.live == Ok(Some(key.configured.to_string())))
    );
}

#[tokio::test]
async fn applying_a_set_the_user_did_not_see_changes_nothing() {
    let home = Home::set_up().await;
    let before = home.gram_lua();
    let shown = home.choose(Trigger::Fix, "Super+Alt+F");
    home.choose(Trigger::Fix, "Super+Alt+G");

    let error = home
        .setup
        .apply_hotkeys(&shown, &mut |_| true)
        .await
        .unwrap_err();

    assert!(error.contains("changed"), "{error}");
    assert_eq!(home.gram_lua(), before);
}

#[tokio::test]
async fn a_shortcut_another_bind_holds_is_not_applied() {
    let home = Home::set_up().await;
    let before = home.gram_lua();
    home.session
        .binds
        .lock()
        .unwrap()
        .push(bind("close window", "Super+W"));
    let chosen = home.choose(Trigger::Fix, "Super+W");

    let error = home
        .setup
        .apply_hotkeys(&chosen, &mut |_| true)
        .await
        .unwrap_err();

    assert_eq!(
        error,
        "Super+W is already bound to close window. Choose another shortcut."
    );
    assert_eq!(home.gram_lua(), before);
    assert_eq!(home.live("gram fix").as_deref(), Some("Super+."));
}

#[tokio::test]
async fn a_clash_on_a_shortcut_that_already_works_does_not_block_other_changes() {
    let home = Home::set_up().await;
    home.session
        .binds
        .lock()
        .unwrap()
        .push(bind("emojis", "Super+."));
    let chosen = home.choose(Trigger::Review, "Super+Alt+R");

    home.setup
        .apply_hotkeys(&chosen, &mut |_| true)
        .await
        .unwrap();

    assert_eq!(home.live("gram review").as_deref(), Some("Super+Alt+R"));
}

#[tokio::test]
async fn applying_needs_setup_first() {
    let home = Home::new();
    let chosen = home.choose(Trigger::Fix, "Super+Alt+F");

    let error = home
        .setup
        .apply_hotkeys(&chosen, &mut |_| true)
        .await
        .unwrap_err();

    assert!(error.contains("Help & Troubleshooting"), "{error}");
    assert_eq!(home.gram_lua(), "");
    assert_eq!(home.hyprland_lua(), USER_LUA);
    assert_eq!(home.reloads(), 0);
}

#[tokio::test]
async fn an_unmanaged_hyprland_conf_is_left_alone_and_gets_the_new_lines() {
    let home = Home::new();
    fs::remove_file(home.root.join("config/hypr/hyprland.lua")).unwrap();
    let conf = home.root.join("config/hypr/hyprland.conf");
    fs::write(&conf, "bind = SUPER, Q, killactive,\n").unwrap();
    let chosen = home.choose(Trigger::Fix, "Ctrl+Alt+PageDown");

    let SetupStatus::Manual { guidance } = home.setup.check("keys").await.unwrap() else {
        panic!("hyprland.conf is manual");
    };
    assert!(
        guidance.contains("bindd = CTRL ALT, page_down, gram fix, exec, "),
        "{guidance}"
    );
    assert!(
        home.setup
            .apply_hotkeys(&chosen, &mut |_| true)
            .await
            .is_err()
    );
    assert_eq!(
        fs::read_to_string(&conf).unwrap(),
        "bind = SUPER, Q, killactive,\n"
    );
    assert_eq!(home.gram_lua(), "");
}

#[tokio::test]
async fn a_reload_that_fails_or_is_declined_is_reported() {
    let home = Home::set_up().await;
    let chosen = home.choose(Trigger::Fix, "Super+Alt+F");

    let declined = home
        .setup
        .apply_hotkeys(&chosen, &mut |change: PlannedChange| {
            change.kind != ChangeKind::Session
        })
        .await
        .unwrap_err();
    assert!(declined.contains("did not take"), "{declined}");

    *home.session.reload_fails.lock().unwrap() = true;
    let failed = home
        .setup
        .apply_hotkeys(&chosen, &mut |_| true)
        .await
        .unwrap_err();
    assert_eq!(failed, "hyprctl failed");

    // Trying again once Hyprland answers finishes the job.
    *home.session.reload_fails.lock().unwrap() = false;
    home.setup
        .apply_hotkeys(&chosen, &mut |_| true)
        .await
        .unwrap();
    assert_eq!(home.live("gram fix").as_deref(), Some("Super+Alt+F"));
}

#[tokio::test]
async fn shortcuts_that_cannot_be_read_are_never_replaced_with_the_defaults() {
    let home = Home::new();
    home.choose(Trigger::Fix, "Super+Alt+F");
    home.setup.fix("keys", &mut |_| true).await.unwrap();
    let before = home.gram_lua();
    *home.configured.lock().unwrap() = Err("config.toml is not valid (line 2)".into());

    assert_eq!(
        home.setup.check("keys").await.unwrap(),
        SetupStatus::NeedsFix {
            guidance: "config.toml is not valid (line 2)".into()
        }
    );
    assert!(home.setup.fix("keys", &mut |_| true).await.is_err());
    assert_eq!(home.gram_lua(), before);
}

#[tokio::test]
async fn reset_removes_custom_binds() {
    let home = Home::new();
    home.choose(Trigger::Fix, "Super+Alt+F");
    home.setup.fix("keys", &mut |_| true).await.unwrap();

    home.setup.reset("keys", &mut |_| true).await.unwrap();

    assert_eq!(home.gram_lua(), "");
    assert_eq!(home.hyprland_lua(), USER_LUA);
    assert_eq!(home.live("gram fix"), None);
}

const REFUSAL: &str = "hypr/gram.lua has edits gram did not make, so gram will not change it. Move your own binds to hyprland.lua, delete hypr/gram.lua, then run Fix on Keys.";

/// Ways a user edits gram's file: their own bind, a changed command, a commented-out
/// line, a second copy of a bind, only a shortcut, and more or fewer layer rules.
fn hand_edits(generated: &str) -> [String; 7] {
    let first = generated.lines().next().unwrap();
    let rule = generated.lines().last().unwrap();
    [
        format!("{generated}hl.bind(\"SUPER + E\", hl.dsp.exec_cmd(\"nautilus\"))\n"),
        generated.replacen("trigger fix", "trigger fix && notify-send done", 1),
        generated.replacen("hl.bind", "-- hl.bind", 1),
        format!("{generated}{first}\n"),
        generated.replacen("SUPER + PERIOD", "SUPER + ALT + E", 1),
        format!("{generated}{rule}\n"),
        generated.replacen(&format!("{rule}\n"), "", 1),
    ]
}

#[tokio::test]
async fn a_hand_edited_gram_lua_is_never_overwritten() {
    let home = Home::set_up().await;
    let path = home.gram_lua_path();
    let generated = home.gram_lua();
    let chosen = home.choose(Trigger::Fix, "Super+Alt+F");

    for edited in hand_edits(&generated) {
        assert_ne!(edited, generated);
        fs::write(&path, &edited).unwrap();

        // The check says so before anyone clicks Fix.
        let refused = SetupStatus::Manual {
            guidance: REFUSAL.into(),
        };
        assert_eq!(home.setup.check("keys").await.unwrap(), refused, "{edited}");
        let applied = home.setup.apply_hotkeys(&chosen, &mut |_| true).await;
        assert_eq!(applied, Err(REFUSAL.into()), "{edited}");
        let fixed = home.setup.fix("keys", &mut |_| true).await;
        assert_eq!(fixed, Err(REFUSAL.into()), "{edited}");
        assert_eq!(home.gram_lua(), edited);
        // A failed Fix does not bring the button back.
        assert_eq!(home.setup.check("keys").await.unwrap(), refused);
    }

    // The bytes gram wrote, put back, are gram's again.
    fs::write(&path, &generated).unwrap();
    home.setup
        .apply_hotkeys(&chosen, &mut |_| true)
        .await
        .unwrap();
    assert_eq!(home.live("gram fix").as_deref(), Some("Super+Alt+F"));
}

#[tokio::test]
async fn deleting_an_edited_gram_lua_lets_fix_write_a_new_one() {
    let home = Home::set_up().await;
    fs::write(home.gram_lua_path(), "-- mine now\n").unwrap();
    assert!(home.setup.fix("keys", &mut |_| true).await.is_err());
    fs::remove_file(home.gram_lua_path()).unwrap();

    home.setup.fix("keys", &mut |_| true).await.unwrap();

    assert!(matches!(
        home.setup.check("keys").await.unwrap(),
        SetupStatus::Ready { warning: None }
    ));
}

#[tokio::test]
async fn an_install_from_before_the_record_migrates_only_from_the_exact_default() {
    // The default file, as an earlier gram left it with no record beside it.
    let earlier = Home::set_up().await;
    let default = earlier.gram_lua();
    let record = earlier.root.join("data/gram/hypr-gram.lua.written");
    assert_eq!(fs::read_to_string(&record).unwrap(), default);
    fs::remove_file(&record).unwrap();
    let chosen = earlier.choose(Trigger::Fix, "Super+Alt+F");

    earlier
        .setup
        .apply_hotkeys(&chosen, &mut |_| true)
        .await
        .unwrap();

    assert_eq!(fs::read_to_string(&record).unwrap(), earlier.gram_lua());
    // Without a record, anything else is the user's.
    fs::remove_file(&record).unwrap();
    let before = earlier.gram_lua();
    let again = earlier.choose(Trigger::Fix, "Super+Alt+G");
    let applied = earlier.setup.apply_hotkeys(&again, &mut |_| true).await;
    assert_eq!(applied, Err(REFUSAL.into()));
    assert_eq!(earlier.gram_lua(), before);
}

#[tokio::test]
async fn a_shortcut_changed_during_the_bind_lookup_is_not_applied() {
    let home = Home::set_up().await;
    let before = home.gram_lua();
    let shown = home.choose(Trigger::Fix, "Super+Alt+F");
    home.choose_during_lookup(1, Trigger::Fix, "Super+Alt+G");

    let error = home
        .setup
        .apply_hotkeys(&shown, &mut |_| true)
        .await
        .unwrap_err();

    assert!(error.contains("changed"), "{error}");
    assert_eq!(home.gram_lua(), before);
    assert_eq!(home.reloads(), 1, "only setup's own reload");
}

#[tokio::test]
async fn what_the_user_approved_is_what_gets_bound_and_verified() {
    let home = Home::set_up().await;
    let shown = home.choose(Trigger::Fix, "Super+Alt+F");
    // After the approval is confirmed, while setup checks whether a reload is needed.
    home.choose_during_lookup(2, Trigger::Fix, "Super+Alt+G");

    home.setup
        .apply_hotkeys(&shown, &mut |_| true)
        .await
        .unwrap();

    assert!(home.gram_lua().contains("SUPER + ALT + F"));
    assert_eq!(home.live("gram fix").as_deref(), Some("Super+Alt+F"));
}

#[tokio::test]
async fn reset_keeps_a_hand_edited_gram_lua_and_says_why() {
    let home = Home::set_up().await;
    let edited = hand_edits(&home.gram_lua())[4].clone();
    fs::write(home.gram_lua_path(), &edited).unwrap();
    let mut consent = Notes::default();

    home.setup.reset("keys", &mut consent).await.unwrap();

    assert_eq!(home.gram_lua(), edited);
    assert_eq!(home.hyprland_lua(), USER_LUA);
    assert!(
        consent
            .asked
            .iter()
            .any(|preview| preview.contains("stops loading the binds in it on the next reload")),
        "{:?}",
        consent.asked
    );
    assert!(
        consent
            .told
            .iter()
            .any(|note| note.contains("gram.lua") && note.contains("edits gram did not make")),
        "{:?}",
        consent.told
    );
}

/// Check, Apply, Fix Keys and reset all leave the file in `gram.lua` to the user.
async fn assert_kept_as_the_users(home: &Home, shown: &Hotkeys) {
    let theirs = home.gram_lua();
    let record = fs::read_to_string(home.record_path()).ok();
    assert_eq!(
        home.setup.check("keys").await.unwrap(),
        SetupStatus::Manual {
            guidance: REFUSAL.into()
        }
    );
    let applied = home.setup.apply_hotkeys(shown, &mut |_| true).await;
    assert_eq!(applied, Err(REFUSAL.into()));
    let fixed = home.setup.fix("keys", &mut |_| true).await;
    assert_eq!(fixed, Err(REFUSAL.into()));

    home.setup.reset("keys", &mut |_| true).await.unwrap();

    assert_eq!(home.gram_lua(), theirs);
    assert_eq!(fs::read_to_string(home.record_path()).ok(), record);
}

#[tokio::test]
async fn a_file_identical_to_grams_output_without_a_record_is_the_users() {
    let home = Home::set_up().await;
    let chosen = home.choose(Trigger::Fix, "Super+Alt+F");
    home.setup
        .apply_hotkeys(&chosen, &mut |_| true)
        .await
        .unwrap();
    // The same bytes gram would write, but nothing says gram wrote them.
    fs::remove_file(home.record_path()).unwrap();

    assert_kept_as_the_users(&home, &chosen).await;
}

#[tokio::test]
async fn the_old_default_file_is_the_users_once_a_record_says_otherwise() {
    let home = Home::set_up().await;
    let default = home.gram_lua();
    let chosen = home.choose(Trigger::Fix, "Super+Alt+F");
    home.setup
        .apply_hotkeys(&chosen, &mut |_| true)
        .await
        .unwrap();
    fs::write(home.gram_lua_path(), &default).unwrap();

    assert_kept_as_the_users(&home, &chosen).await;
}

/// Says yes to everything, and edits `path` while the question about it is open.
struct EditsWhileAsked {
    path: PathBuf,
    edit: &'static str,
    told: Vec<String>,
}

impl Consent for EditsWhileAsked {
    fn approve(&mut self, change: PlannedChange) -> bool {
        if change.path.as_deref() == Some(self.path.as_path()) {
            fs::write(&self.path, self.edit).unwrap();
        }
        true
    }

    fn notify(&mut self, message: &str) {
        self.told.push(message.to_owned());
    }
}

const LATE_EDIT: &str = "-- written while gram was asking\n";

#[tokio::test]
async fn reset_keeps_a_gram_lua_edited_while_the_prompt_is_open() {
    let home = Home::set_up().await;
    let record = fs::read_to_string(home.record_path()).unwrap();
    let mut consent = EditsWhileAsked {
        path: home.gram_lua_path(),
        edit: LATE_EDIT,
        told: Vec::new(),
    };

    home.setup.reset("keys", &mut consent).await.unwrap();

    assert_eq!(home.gram_lua(), LATE_EDIT);
    assert_eq!(fs::read_to_string(home.record_path()).unwrap(), record);
    assert!(
        consent
            .told
            .iter()
            .any(|note| note.contains("gram.lua") && note.contains("changed while gram was asking")),
        "{:?}",
        consent.told
    );
}

#[tokio::test]
async fn fix_keys_does_not_replace_a_gram_lua_edited_while_the_prompt_is_open() {
    let home = Home::set_up().await;
    home.choose(Trigger::Fix, "Super+Alt+F");
    let mut consent = EditsWhileAsked {
        path: home.gram_lua_path(),
        edit: LATE_EDIT,
        told: Vec::new(),
    };

    let error = home.setup.fix("keys", &mut consent).await.unwrap_err();

    assert!(error.contains("changed while gram was asking"), "{error}");
    assert_eq!(home.gram_lua(), LATE_EDIT);
}

#[tokio::test]
async fn binds_that_cannot_be_read_are_not_reported_as_missing() {
    let home = Home::set_up().await;
    *home.session.binds_fail.lock().unwrap() = true;

    let keys = home.setup.bound_keys().await.unwrap();

    assert_eq!(keys.len(), 3);
    assert!(keys.iter().all(|key| key.live.is_err()));
}

#[derive(Default)]
struct Notes {
    asked: Vec<String>,
    told: Vec<String>,
}

impl Consent for Notes {
    fn approve(&mut self, change: PlannedChange) -> bool {
        self.asked.push(change.preview);
        true
    }

    fn notify(&mut self, message: &str) {
        self.told.push(message.to_owned());
    }
}
