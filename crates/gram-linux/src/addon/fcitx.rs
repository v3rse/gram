//! The real add-on, loaded by a real fcitx5 on a private bus.
//!
//! No compositor and no desktop: fcitx5 runs with its Wayland and X11 parts off, and
//! the test plays the application through fcitx5's own D-Bus input-context API. It
//! skips when `dbus-daemon`, `fcitx5` or the built add-on is missing. Build the
//! add-on first: `cmake -S addon -B target/addon -G Ninja && cmake --build target/addon`
//! (or point `GRAM_ADDON_BUILD` at another build folder).

use std::{
    fs,
    ops::Range,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use futures::StreamExt;
use gram_core::{CaughtKey, platform::PlatformError};
use zbus::{Connection, Proxy};

use super::{Addon, tests::PrivateBus};
use crate::chromium::{CommitRequest, Delivery};

const PREEDIT: u64 = 1 << 1;
const PASSWORD: u64 = 1 << 3;
const SURROUNDING_TEXT: u64 = 1 << 6;

struct Fcitx {
    child: Child,
    scratch: PathBuf,
}

impl Fcitx {
    fn start(bus: &PrivateBus) -> Option<Self> {
        let build = std::env::var_os("GRAM_ADDON_BUILD")
            .map(PathBuf::from)
            .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/addon"));
        let descriptor = fs::read_to_string(build.join("gram.conf")).ok()?;
        let library = build.join("libgramaddon.so");
        if !library.exists() {
            return None;
        }
        refuse_a_stale_build(&library);
        // `gram.conf` holds the absolute path of the library as it was built. A build
        // folder that was copied (a seeded `target/`) would then load another tree's
        // library, so load the one checked above.
        let descriptor = point_at_library(&descriptor, &library.with_extension(""));
        static NEXT_SCRATCH: AtomicU64 = AtomicU64::new(0);
        let scratch = std::env::temp_dir().join(format!(
            "g.fcitx.{}.{}",
            std::process::id(),
            NEXT_SCRATCH.fetch_add(1, Ordering::Relaxed)
        ));
        for dir in ["run", "data/fcitx5/addon", "config/fcitx5", "cache"] {
            fs::create_dir_all(scratch.join(dir)).ok()?;
        }
        fs::set_permissions(
            scratch.join("run"),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .ok()?;
        fs::write(scratch.join("data/fcitx5/addon/gram.conf"), descriptor).ok()?;
        fs::write(
            scratch.join("config/fcitx5/profile"),
            "[Groups/0]\nName=Default\nDefault Layout=us\nDefaultIM=pinyin\n\n\
             [Groups/0/Items/0]\nName=keyboard-us\n\n[Groups/0/Items/1]\nName=pinyin\n",
        )
        .ok()?;
        // Nothing here may reach a desktop: no Wayland or X11 variable, a private
        // runtime directory and a private bus.
        let child = Command::new("fcitx5")
            .args([
                "--disable",
                "clipboard,notificationitem,superwhisper,wayland,waylandim,xcb,xim,kimpanel",
            ])
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("WAYLAND_SOCKET")
            .env_remove("DISPLAY")
            .env_remove("FCITX_ADDON_DIRS")
            .env("DBUS_SESSION_BUS_ADDRESS", &bus.address)
            .env("XDG_RUNTIME_DIR", scratch.join("run"))
            .env("XDG_DATA_HOME", scratch.join("data"))
            .env("XDG_CONFIG_HOME", scratch.join("config"))
            .env("XDG_CACHE_HOME", scratch.join("cache"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        Some(Self { child, scratch })
    }
}

/// Swap the `Library=` line of an add-on descriptor.
fn point_at_library(descriptor: &str, library: &Path) -> String {
    descriptor
        .lines()
        .map(|line| {
            if line.starts_with("Library=") {
                format!("Library={}", library.display())
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

/// The version number does not change with every add-on edit, so a library built
/// from older sources can pass the version check and still behave differently. Fail
/// with the fix instead of with a confusing assertion. Only the inputs of the module
/// itself count: `gram.conf.in` and `CMakeLists.txt` change the descriptor and the
/// build, not the library, so touching them would leave this red after a rebuild.
fn refuse_a_stale_build(library: &Path) {
    let built = fs::metadata(library).and_then(|meta| meta.modified()).ok();
    let sources = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../addon");
    for source in ["gram.cpp", "VERSION"] {
        let edited = fs::metadata(sources.join(source)).and_then(|meta| meta.modified());
        if let (Some(built), Ok(edited)) = (built, edited) {
            assert!(
                built >= edited,
                "{} is older than addon/{source}: rebuild the add-on with \
                 `cmake -S addon -B target/addon -G Ninja && cmake --build target/addon`",
                library.display()
            );
        }
    }
}

impl Drop for Fcitx {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.scratch);
    }
}

/// An application's input context, as fcitx5's D-Bus frontend offers it.
struct Context<'a> {
    proxy: Proxy<'a>,
}

impl<'a> Context<'a> {
    async fn open(app: &'a Connection) -> Context<'a> {
        let method = Proxy::new(
            app,
            "org.fcitx.Fcitx5",
            "/org/freedesktop/portal/inputmethod",
            "org.fcitx.Fcitx.InputMethod1",
        )
        .await
        .unwrap();
        let (path, _uuid): (zbus::zvariant::OwnedObjectPath, Vec<u8>) = method
            .call("CreateInputContext", &(vec![("program", "gram-test")],))
            .await
            .unwrap();
        let proxy = Proxy::new(
            app,
            "org.fcitx.Fcitx5",
            path,
            "org.fcitx.Fcitx.InputContext1",
        )
        .await
        .unwrap();
        proxy.call::<_, _, ()>("FocusIn", &()).await.unwrap();
        Context { proxy }
    }

    async fn key(&self, key: char) -> bool {
        self.press(u32::from(key), 0).await
    }

    async fn press(&self, keysym: u32, modifiers: u32) -> bool {
        self.proxy
            .call("ProcessKeyEvent", &(keysym, 0_u32, modifiers, false, 0_u32))
            .await
            .unwrap()
    }

    /// What the app tells the input method: its capabilities and its text around the
    /// cursor, with the selection between `cursor` and `anchor` (characters).
    async fn show(&self, capability: u64, text: &str, cursor: u32, anchor: u32) {
        self.proxy
            .call::<_, _, ()>("SetCapability", &(capability,))
            .await
            .unwrap();
        self.proxy
            .call::<_, _, ()>("SetSurroundingText", &(text, cursor, anchor))
            .await
            .unwrap();
    }
}

async fn until<T>(mut check: impl AsyncFnMut() -> Option<T>) -> T {
    for _ in 0..200 {
        if let Some(found) = check().await {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("condition not reached");
}

/// A private bus with fcitx5 and gram's add-on on it, and a connection that owns
/// `org.gram.Gram` as the daemon does. `None` when the tools are missing.
struct Session {
    daemon: Connection,
    app: Connection,
    _fcitx: Fcitx,
    _bus: PrivateBus,
}

async fn session() -> Option<Session> {
    let bus = PrivateBus::start()?;
    let fcitx = Fcitx::start(&bus)?;
    let daemon = bus.slow_connection().await;
    daemon.request_name("org.gram.Gram").await.unwrap();
    let app = bus.slow_connection().await;
    let addon = Addon::connect(&daemon).await.unwrap();
    until(async || {
        // fcitx5 starts the add-on a moment after the bus name appears.
        let version = addon.version().await;
        version.map(|version| assert_eq!(version, super::expected_version()))
    })
    .await;
    Some(Session {
        daemon,
        app,
        _fcitx: fcitx,
        _bus: bus,
    })
}

/// Whether the add-on says that it sent the edit.
async fn send(addon: &Addon, request: &CommitRequest<'_>) -> Result<bool, PlatformError> {
    match addon.try_commit(request).await? {
        Delivery::Sent => Ok(true),
        Delivery::Pending => Ok(false),
        Delivery::Unknown(error) => panic!("the add-on did not reply: {error}"),
    }
}

async fn try_commit(
    addon: &Addon,
    token: u64,
    min_revision: u64,
    text: &str,
    range: Range<usize>,
    replacement: &str,
) -> Result<bool, PlatformError> {
    send(
        addon,
        &CommitRequest {
            token,
            min_revision,
            count: text.chars().count(),
            start: 0,
            range,
            expected: text,
            replacement,
        },
    )
    .await
}

async fn no_commit(commits: &mut zbus::proxy::SignalStream<'_>) {
    assert!(
        tokio::time::timeout(Duration::from_millis(100), commits.next())
            .await
            .is_err(),
        "the add-on committed text"
    );
}

#[tokio::test]
async fn the_add_on_replaces_the_selection_with_one_commit() {
    let Some(session) = session().await else {
        return;
    };
    let context = Context::open(&session.app).await;
    let mut commits = context.proxy.receive_signal("CommitString").await.unwrap();
    context.show(SURROUNDING_TEXT, "teh dog", 3, 0).await;
    let addon = Addon::connect(&session.daemon).await.unwrap();
    let token = addon.begin_write().await.unwrap();

    assert!(
        try_commit(&addon, token, 1, "teh dog", 0..3, "the")
            .await
            .unwrap()
    );

    let commit = commits.next().await.unwrap();
    assert_eq!(commit.body().deserialize::<String>().unwrap(), "the");
    no_commit(&mut commits).await;
}

#[tokio::test]
async fn deletion_uses_one_delete_surrounding_text_request() {
    let Some(session) = session().await else {
        return;
    };
    let context = Context::open(&session.app).await;
    let mut deletions = context
        .proxy
        .receive_signal("DeleteSurroundingText")
        .await
        .unwrap();
    let mut commits = context.proxy.receive_signal("CommitString").await.unwrap();
    context.show(SURROUNDING_TEXT, "aé🐶b", 3, 3).await;
    let addon = Addon::connect(&session.daemon).await.unwrap();
    let token = addon.begin_write().await.unwrap();

    assert!(
        try_commit(&addon, token, 1, "aé🐶b", 1..3, "")
            .await
            .unwrap()
    );

    let signal = tokio::time::timeout(Duration::from_secs(1), deletions.next())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(signal.body().deserialize::<(i32, u32)>().unwrap(), (-2, 2));
    assert!(
        tokio::time::timeout(Duration::from_millis(100), deletions.next())
            .await
            .is_err()
    );
    no_commit(&mut commits).await;
}

#[tokio::test]
async fn an_insertion_requires_the_right_collapsed_caret_and_text() {
    let Some(session) = session().await else {
        return;
    };
    let context = Context::open(&session.app).await;
    let mut commits = context.proxy.receive_signal("CommitString").await.unwrap();
    context.show(SURROUNDING_TEXT, "ab", 1, 1).await;
    let addon = Addon::connect(&session.daemon).await.unwrap();
    let token = addon.begin_write().await.unwrap();

    assert!(!try_commit(&addon, token, 1, "ab", 2..2, "c").await.unwrap());
    context.show(SURROUNDING_TEXT, "ax", 2, 2).await;
    assert!(!try_commit(&addon, token, 1, "ab", 2..2, "c").await.unwrap());
    no_commit(&mut commits).await;

    context.show(SURROUNDING_TEXT, "ab", 2, 2).await;
    assert!(try_commit(&addon, token, 1, "ab", 2..2, "c").await.unwrap());
    let commit = commits.next().await.unwrap();
    assert_eq!(commit.body().deserialize::<String>().unwrap(), "c");
}

#[tokio::test]
async fn a_clipped_surrounding_window_can_confirm_a_deletion() {
    let Some(session) = session().await else {
        return;
    };
    let context = Context::open(&session.app).await;
    let mut deletions = context
        .proxy
        .receive_signal("DeleteSurroundingText")
        .await
        .unwrap();
    // Field: "xxx text é🐶 yyy". The frontend sent only the middle.
    context.show(SURROUNDING_TEXT, "text é🐶", 7, 7).await;
    let addon = Addon::connect(&session.daemon).await.unwrap();
    let token = addon.begin_write().await.unwrap();

    assert!(
        send(
            &addon,
            &CommitRequest {
                token,
                min_revision: 1,
                count: 15,
                start: 8,
                range: 9..11,
                expected: " é🐶 yyy",
                replacement: "",
            }
        )
        .await
        .unwrap()
    );

    let signal = tokio::time::timeout(Duration::from_secs(1), deletions.next())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(signal.body().deserialize::<(i32, u32)>().unwrap(), (-2, 2));
}

#[tokio::test]
async fn a_selection_requires_a_fresh_surrounding_text_event() {
    let Some(session) = session().await else {
        return;
    };
    let context = Context::open(&session.app).await;
    let mut commits = context.proxy.receive_signal("CommitString").await.unwrap();
    context.show(SURROUNDING_TEXT, "teh dog", 3, 0).await;
    let addon = Addon::connect(&session.daemon).await.unwrap();
    let token = addon.begin_write().await.unwrap();
    let revision = addon.write_revision(token).await.unwrap();

    assert!(
        !try_commit(&addon, token, revision + 1, "teh dog", 0..3, "the")
            .await
            .unwrap()
    );
    context.show(SURROUNDING_TEXT, "teh dog", 7, 4).await;
    assert!(
        !try_commit(&addon, token, revision + 1, "teh dog", 0..3, "the")
            .await
            .unwrap()
    );
    no_commit(&mut commits).await;

    context.show(SURROUNDING_TEXT, "teh dog", 3, 0).await;
    assert!(
        try_commit(&addon, token, revision + 1, "teh dog", 0..3, "the")
            .await
            .unwrap()
    );
    let signal = commits.next().await.unwrap();
    assert_eq!(signal.body().deserialize::<String>().unwrap(), "the");
}

#[tokio::test]
async fn a_focus_change_cancels_the_write_even_when_the_new_field_matches() {
    let Some(session) = session().await else {
        return;
    };
    let first = Context::open(&session.app).await;
    first.show(SURROUNDING_TEXT, "ab", 2, 2).await;
    let addon = Addon::connect(&session.daemon).await.unwrap();
    let token = addon.begin_write().await.unwrap();

    let other = Context::open(&session.app).await;
    other.show(SURROUNDING_TEXT, "ab", 2, 2).await;
    let mut commits = other.proxy.receive_signal("CommitString").await.unwrap();
    assert_eq!(
        try_commit(&addon, token, 1, "ab", 2..2, "c").await,
        Err(PlatformError::Changed)
    );
    no_commit(&mut commits).await;

    first.proxy.call::<_, _, ()>("FocusIn", &()).await.unwrap();
    let mut commits = first.proxy.receive_signal("CommitString").await.unwrap();
    assert_eq!(
        try_commit(&addon, token, 1, "ab", 2..2, "c").await,
        Err(PlatformError::Changed)
    );
    no_commit(&mut commits).await;
}

#[tokio::test]
async fn a_key_press_cancels_the_write_before_the_app_reports_the_new_text() {
    let Some(session) = session().await else {
        return;
    };
    let context = Context::open(&session.app).await;
    context.show(SURROUNDING_TEXT, "ab", 2, 2).await;
    let addon = Addon::connect(&session.daemon).await.unwrap();
    let token = addon.begin_write().await.unwrap();
    context.key('x').await;

    let mut commits = context.proxy.receive_signal("CommitString").await.unwrap();
    assert_eq!(
        try_commit(&addon, token, 1, "ab", 2..2, "c").await,
        Err(PlatformError::Changed)
    );
    no_commit(&mut commits).await;
}

#[tokio::test]
async fn both_inline_and_panel_composition_prevent_beginning_a_write() {
    let Some(session) = session().await else {
        return;
    };
    let controller = Proxy::new(
        &session.app,
        "org.fcitx.Fcitx5",
        "/controller",
        "org.fcitx.Fcitx.Controller1",
    )
    .await
    .unwrap();
    type InputMethod = (String, String, String, String, String, String, bool);
    let methods: Vec<InputMethod> = controller.call("AvailableInputMethods", &()).await.unwrap();
    if !methods.iter().any(|method| method.0 == "pinyin") {
        eprintln!("fcitx5 Pinyin is missing: composition test skipped");
        return;
    }
    let addon = Addon::connect(&session.daemon).await.unwrap();
    for capability in [SURROUNDING_TEXT | PREEDIT, SURROUNDING_TEXT] {
        let context = Context::open(&session.app).await;
        context.show(capability, "ab", 2, 2).await;
        controller.call::<_, _, ()>("Activate", &()).await.unwrap();
        controller
            .call::<_, _, ()>("SetCurrentIM", &("pinyin",))
            .await
            .unwrap();
        let method: String = controller.call("CurrentInputMethod", &()).await.unwrap();
        assert_eq!(method, "pinyin");
        let token = addon.begin_write().await.unwrap();
        assert!(
            context.key('n').await,
            "Pinyin must consume the composition key"
        );
        assert_eq!(addon.begin_write().await, Err(PlatformError::Changed));
        assert_eq!(
            try_commit(&addon, token, 1, "ab", 2..2, "c").await,
            Err(PlatformError::Changed)
        );
        context.proxy.call::<_, _, ()>("Reset", &()).await.unwrap();
        assert!(
            addon.begin_write().await.is_ok(),
            "reset clears the preedit"
        );
    }
}

#[tokio::test]
async fn a_password_field_is_never_written() {
    let Some(session) = session().await else {
        return;
    };
    let context = Context::open(&session.app).await;
    context
        .show(SURROUNDING_TEXT | PASSWORD, "teh dog", 3, 0)
        .await;
    let addon = Addon::connect(&session.daemon).await.unwrap();

    assert_eq!(addon.begin_write().await, Err(PlatformError::AccessDenied));
}

#[tokio::test]
async fn only_the_daemon_may_commit() {
    let Some(session) = session().await else {
        return;
    };
    let context = Context::open(&session.app).await;
    context.show(SURROUNDING_TEXT, "teh dog", 3, 0).await;
    let addon = Addon::connect(&session.daemon).await.unwrap();
    let token = addon.begin_write().await.unwrap();

    let stranger = Addon::connect(&session.app).await.unwrap();
    assert_eq!(
        stranger.begin_write().await,
        Err(PlatformError::Unsupported)
    );
    assert_eq!(
        try_commit(&stranger, token, 1, "teh dog", 0..3, "the").await,
        Err(PlatformError::Unsupported)
    );
}

#[tokio::test]
async fn rewrite_keeps_the_first_tab_across_preview_completion() {
    use CaughtKey::{Enter, Escape, ShiftEnter, Tab};
    const TAB: u32 = 0xff09;
    const RETURN: u32 = 0xff0d;
    const ESCAPE: u32 = 0xff1b;
    const SHIFT: u32 = 1;
    let Some(session) = session().await else {
        return;
    };
    let editor = Context::open(&session.app).await;
    let addon = Addon::connect(&session.daemon).await.unwrap();
    let id = addon.focused_id().await.unwrap();
    assert!(!editor.press(TAB, 0).await);
    let mut streaming = addon.catch(&id, &[Enter, Tab, Escape], None).await.unwrap();
    assert!(editor.press(TAB, 0).await);
    assert_eq!(streaming.next().await, Some(Tab));
    // The provider finishes while the first key is on the bus. Core polls
    // only the renewed stream.
    assert!(editor.press(TAB, 0).await);
    assert!(editor.press(RETURN, 0).await);
    let mut ready = addon
        .catch(&id, &[Enter, Tab, Escape, ShiftEnter], None)
        .await
        .unwrap();
    drop(streaming);
    assert!(editor.press(ESCAPE, 0).await);
    assert_eq!(ready.next().await, Some(Tab));
    assert_eq!(ready.next().await, Some(Enter));
    assert_eq!(ready.next().await, Some(Escape));
    // Closing discards queued actions, even if the same editor reopens.
    assert!(editor.press(TAB, 0).await);
    drop(ready);
    until(async || (!editor.press(TAB, 0).await).then_some(())).await;
    let mut reopened = addon.catch(&id, &[Enter, Tab, Escape], None).await.unwrap();
    assert!(editor.press(ESCAPE, 0).await);
    assert_eq!(reopened.next().await, Some(Escape));
    editor
        .proxy
        .call::<_, _, ()>("FocusOut", &())
        .await
        .unwrap();
    assert!(!editor.press(TAB, 0).await);
    assert_eq!(reopened.next().await, None);
    let other = Context::open(&session.app).await;
    assert!(!other.press(TAB, 0).await);
    let id = addon.focused_id().await.unwrap();
    let mut review = addon
        .catch(&id, &[Enter, ShiftEnter, Escape], None)
        .await
        .unwrap();
    assert!(!other.press(TAB, 0).await);
    assert!(other.press(RETURN, SHIFT).await);
    assert_eq!(review.next().await, Some(ShiftEnter));
}

#[tokio::test]
async fn only_the_context_the_daemon_checked_is_armed() {
    const CTRL: u32 = 1 << 2;
    let Some(session) = session().await else {
        return;
    };
    let first = Context::open(&session.app).await;
    let addon = Addon::connect(&session.daemon).await.unwrap();
    let checked = addon.focused_id().await.unwrap();
    first.proxy.call::<_, _, ()>("FocusOut", &()).await.unwrap();
    let second = Context::open(&session.app).await;

    assert!(matches!(
        addon.catch(&checked, &[CaughtKey::Undo], None).await,
        Err(PlatformError::Unsupported)
    ));
    let stranger = Addon::connect(&session.app).await.unwrap();
    assert_eq!(stranger.focused_id().await, Err(PlatformError::Unsupported));

    let now = addon.focused_id().await.unwrap();
    assert_ne!(now, checked);
    let mut keys = addon.catch(&now, &[CaughtKey::Undo], None).await.unwrap();
    let kept: bool = second
        .proxy
        .call(
            "ProcessKeyEvent",
            &(u32::from('z'), 0_u32, CTRL, false, 0_u32),
        )
        .await
        .unwrap();
    assert!(kept, "the add-on keeps Ctrl+Z from the app");
    assert_eq!(keys.next().await, Some(CaughtKey::Undo));
}

#[tokio::test]
async fn rich_contenteditable_embedded_objects_match_surrounding_text_by_segment() {
    let Some(session) = session().await else {
        return;
    };
    let context = Context::open(&session.app).await;
    // AT-SPI represents `<strong>dog</strong>` as U+FFFC (20 chars), while
    // SurroundingText sends the flattened plain text `"teh dog and recieve it"` (22 chars).
    context
        .show(SURROUNDING_TEXT, "teh dog and recieve it", 3, 0)
        .await;
    let addon = Addon::connect(&session.daemon).await.unwrap();
    let token = addon.begin_write().await.unwrap();
    let mut commits = context.proxy.receive_signal("CommitString").await.unwrap();
    let mut deletes = context
        .proxy
        .receive_signal("DeleteSurroundingText")
        .await
        .unwrap();

    // Edit before U+FFFC: AT-SPI 0..3 ("teh"), SurroundingText 0..3 ("teh").
    assert!(
        try_commit(&addon, token, 1, "teh \u{fffc} and recieve it", 0..3, "The")
            .await
            .unwrap()
    );
    let signal = commits.next().await.unwrap();
    assert_eq!(signal.body().deserialize::<String>().unwrap(), "The");

    // Edit after U+FFFC: AT-SPI 13..15 ("ie"), SurroundingText 15..17 ("ie").
    let rev = addon.write_revision(token).await.unwrap();
    context
        .show(SURROUNDING_TEXT, "The dog and recieve it", 17, 15)
        .await;
    assert!(
        try_commit(
            &addon,
            token,
            rev + 1,
            "The \u{fffc} and recieve it",
            13..15,
            "ei"
        )
        .await
        .unwrap()
    );
    let signal = commits.next().await.unwrap();
    assert_eq!(signal.body().deserialize::<String>().unwrap(), "ei");

    // Deletion after U+FFFC: AT-SPI 5..9 (" and"), SurroundingText caret at 11.
    let rev = addon.write_revision(token).await.unwrap();
    context
        .show(SURROUNDING_TEXT, "The dog and receive it", 11, 11)
        .await;
    assert!(
        try_commit(
            &addon,
            token,
            rev + 1,
            "The \u{fffc} and receive it",
            5..9,
            ""
        )
        .await
        .unwrap()
    );
    let signal = deletes.next().await.unwrap();
    assert_eq!(signal.body().deserialize::<(i32, u32)>().unwrap(), (-4, 4));

    // Refuses to overwrite U+FFFC itself.
    let rev = addon.write_revision(token).await.unwrap();
    context
        .show(SURROUNDING_TEXT, "The dog and receive it", 5, 4)
        .await;
    assert!(
        !try_commit(
            &addon,
            token,
            rev + 1,
            "The \u{fffc} and receive it",
            4..5,
            "cat"
        )
        .await
        .unwrap()
    );
    no_commit(&mut commits).await;

    // Refuses when the active non-U+FFFC segment does not match SurroundingText.
    let rev = addon.write_revision(token).await.unwrap();
    context
        .show(SURROUNDING_TEXT, "The dog and altered it", 17, 15)
        .await;
    assert!(
        !try_commit(
            &addon,
            token,
            rev + 1,
            "The \u{fffc} and recieve it",
            13..15,
            "ei"
        )
        .await
        .unwrap()
    );
    no_commit(&mut commits).await;

    // Allows an insertion directly next to U+FFFC when the adjacent plain segment matches.
    let rev = addon.write_revision(token).await.unwrap();
    context
        .show(SURROUNDING_TEXT, "The dog and receive it", 4, 4)
        .await;
    assert!(
        try_commit(
            &addon,
            token,
            rev + 1,
            "The \u{fffc} and receive it",
            4..4,
            "big "
        )
        .await
        .unwrap()
    );
    let signal = commits.next().await.unwrap();
    assert_eq!(signal.body().deserialize::<String>().unwrap(), "big ");
}

#[tokio::test]
async fn multi_block_rich_contenteditable_matches_active_paragraph_on_newline_boundaries() {
    let Some(session) = session().await else {
        return;
    };
    let context = Context::open(&session.app).await;
    // SurroundingText sends the whole multi-paragraph editor while AT-SPI exposes
    // only the active `<p>` node `"We was waiting here."` (20 chars).
    let whole = "teh dog and recieve it\n\nWe was waiting here.";
    context.show(SURROUNDING_TEXT, whole, 30, 27).await;
    let addon = Addon::connect(&session.daemon).await.unwrap();
    let token = addon.begin_write().await.unwrap();
    let mut commits = context.proxy.receive_signal("CommitString").await.unwrap();

    // Active second paragraph: AT-SPI 3..6 ("was"), SurroundingText 27..30 ("was").
    assert!(
        try_commit(&addon, token, 1, "We was waiting here.", 3..6, "were")
            .await
            .unwrap()
    );
    let signal = commits.next().await.unwrap();
    assert_eq!(signal.body().deserialize::<String>().unwrap(), "were");

    // Active first paragraph followed by `\n\n` and a second paragraph.
    let rev = addon.write_revision(token).await.unwrap();
    context
        .show(
            SURROUNDING_TEXT,
            "teh dog and recieve it\n\nWe were waiting here.",
            3,
            0,
        )
        .await;
    assert!(
        try_commit(
            &addon,
            token,
            rev + 1,
            "teh dog and recieve it",
            0..3,
            "The"
        )
        .await
        .unwrap()
    );
    let signal = commits.next().await.unwrap();
    assert_eq!(signal.body().deserialize::<String>().unwrap(), "The");

    // Single `<div>` block with trailing newline in SurroundingText.
    let rev = addon.write_revision(token).await.unwrap();
    context.show(SURROUNDING_TEXT, "teh dog\n", 3, 0).await;
    assert!(
        try_commit(&addon, token, rev + 1, "teh dog", 0..3, "The")
            .await
            .unwrap()
    );
    let signal = commits.next().await.unwrap();
    assert_eq!(signal.body().deserialize::<String>().unwrap(), "The");

    // Refuses a non-newline boundary (prevents matching a repeated phrase inside one block).
    let rev = addon.write_revision(token).await.unwrap();
    context
        .show(SURROUNDING_TEXT, "prefix We was waiting here.", 13, 10)
        .await;
    assert!(
        !try_commit(&addon, token, rev + 1, "We was waiting here.", 3..6, "were")
            .await
            .unwrap()
    );
    no_commit(&mut commits).await;

    // Refuses matching a single multiline field at the wrong line even when separated by `\n`.
    let rev = addon.write_revision(token).await.unwrap();
    context.show(SURROUNDING_TEXT, "teh\nteh", 7, 4).await;
    assert!(
        !try_commit(&addon, token, rev + 1, "teh\nteh", 0..3, "the")
            .await
            .unwrap()
    );
    no_commit(&mut commits).await;

    // Clipped multi-block SurroundingText (>= 3500 bytes) matches the active block.
    let rev = addon.write_revision(token).await.unwrap();
    let prefix = "a".repeat(3600);
    let clipped = format!("{prefix}\nWe was waiting here.");
    let sel_start = (prefix.len() + 1 + 3) as u32;
    context
        .show(SURROUNDING_TEXT, &clipped, sel_start + 3, sel_start)
        .await;
    assert!(
        try_commit(&addon, token, rev + 1, "We was waiting here.", 3..6, "were")
            .await
            .unwrap()
    );
    let signal = commits.next().await.unwrap();
    assert_eq!(signal.body().deserialize::<String>().unwrap(), "were");

    // Truncated AT-SPI window (start > 0) inside a multi-block SurroundingText.
    let rev = addon.write_revision(token).await.unwrap();
    let long_block_whole = "header\n0123456789 We was waiting here.\nfooter";
    context
        .show(SURROUNDING_TEXT, long_block_whole, 24, 21)
        .await;
    assert!(
        send(
            &addon,
            &CommitRequest {
                token,
                min_revision: rev + 1,
                count: 31,
                start: 11,
                range: 14..17,
                expected: "We was waiting here.",
                replacement: "were",
            }
        )
        .await
        .unwrap()
    );
    let signal = commits.next().await.unwrap();
    assert_eq!(signal.body().deserialize::<String>().unwrap(), "were");
}

async fn cold_context(session: &Session) -> Context<'_> {
    let context = Context::open(&session.app).await;
    context
        .proxy
        .call::<_, _, ()>("SetCapability", &(SURROUNDING_TEXT,))
        .await
        .unwrap();
    context
}

#[tokio::test]
async fn the_first_selection_can_supply_the_first_surrounding_text() {
    let Some(session) = session().await else {
        return;
    };
    let context = cold_context(&session).await;
    let mut commits = context.proxy.receive_signal("CommitString").await.unwrap();
    let addon = Addon::connect(&session.daemon).await.unwrap();
    let token = addon.begin_write().await.unwrap();
    let revision = addon.write_revision(token).await.unwrap();
    let first = "Teh peoples jumps evertime their workin were they are staying.";

    // Nothing to compare yet, even if the caller asks for the current revision.
    assert!(
        !try_commit(&addon, token, revision, first, 1..3, "he")
            .await
            .unwrap()
    );
    for (text, caret, anchor) in [("Ten", 3, 1), (first, 3, 3), (first, 4, 2)] {
        context.show(SURROUNDING_TEXT, text, caret, anchor).await;
        assert!(
            !try_commit(&addon, token, revision + 1, first, 1..3, "he")
                .await
                .unwrap()
        );
    }
    no_commit(&mut commits).await;

    let draft = format!("{first}\n\ni’ve been thinging about christmas allday");
    context.show(SURROUNDING_TEXT, &draft, 3, 1).await;
    assert!(
        try_commit(&addon, token, revision + 1, first, 1..3, "he")
            .await
            .unwrap()
    );
    let signal = commits.next().await.unwrap();
    assert_eq!(signal.body().deserialize::<String>().unwrap(), "he");
}

#[tokio::test]
async fn a_cold_deletion_needs_fresh_text_even_without_a_caret_move() {
    let Some(session) = session().await else {
        return;
    };
    let context = cold_context(&session).await;
    let mut deletions = context
        .proxy
        .receive_signal("DeleteSurroundingText")
        .await
        .unwrap();
    let addon = Addon::connect(&session.daemon).await.unwrap();
    let token = addon.begin_write().await.unwrap();
    let revision = addon.write_revision(token).await.unwrap();
    let delete = || try_commit(&addon, token, revision, "cats", 3..4, "");
    assert!(!delete().await.unwrap());
    context.show(SURROUNDING_TEXT, "cars", 4, 4).await;
    assert!(!delete().await.unwrap());
    context.show(SURROUNDING_TEXT, "cats", 3, 3).await;
    assert!(!delete().await.unwrap());
    no_commit(&mut deletions).await;
    context.show(SURROUNDING_TEXT, "cats", 4, 4).await;
    assert!(delete().await.unwrap());
    let signal = deletions.next().await.unwrap();
    assert_eq!(signal.body().deserialize::<(i32, u32)>().unwrap(), (-1, 1));
}

#[tokio::test]
async fn typing_or_losing_focus_before_the_first_update_cancels_the_write() {
    let Some(session) = session().await else {
        return;
    };
    let addon = Addon::connect(&session.daemon).await.unwrap();
    for typed in [true, false] {
        let context = cold_context(&session).await;
        let mut commits = context.proxy.receive_signal("CommitString").await.unwrap();
        let token = addon.begin_write().await.unwrap();
        if typed {
            context.key('x').await;
        } else {
            context
                .proxy
                .call::<_, _, ()>("FocusOut", &())
                .await
                .unwrap();
            context
                .proxy
                .call::<_, _, ()>("FocusIn", &())
                .await
                .unwrap();
        }
        context.show(SURROUNDING_TEXT, "teh", 3, 0).await;
        assert_eq!(
            try_commit(&addon, token, 1, "teh", 0..3, "the").await,
            Err(PlatformError::Changed)
        );
        no_commit(&mut commits).await;
    }
}

#[tokio::test]
async fn text_with_no_surrounding_text_is_never_written() {
    let Some(session) = session().await else {
        return;
    };
    let context = Context::open(&session.app).await;
    context
        .proxy
        .call::<_, _, ()>("SetCapability", &(0_u64,))
        .await
        .unwrap();
    let addon = Addon::connect(&session.daemon).await.unwrap();

    assert_eq!(addon.begin_write().await, Err(PlatformError::Changed));
}

/// Only the descriptor rewrite. That the rewritten path is the library that really
/// loads is shown by every test above: they check the version of the add-on they
/// built and refuse a stale one.
#[test]
fn the_descriptor_is_pointed_at_the_checked_library() {
    let descriptor =
        "[Addon]\nName=gram\nLibrary=/elsewhere/target/addon/libgramaddon\nEnabled=True\n";
    let rewritten = point_at_library(descriptor, Path::new("/here/target/addon/libgramaddon"));
    assert_eq!(
        rewritten,
        "[Addon]\nName=gram\nLibrary=/here/target/addon/libgramaddon\nEnabled=True\n"
    );
}
