use std::{env, path::PathBuf, time::Duration};

use gram_core::Chord;
use gram_core::platform::{AppIdentity, PlatformError, PlatformResult, ScreenRect};
use serde::Deserialize;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    time::timeout,
};

#[derive(Clone, Deserialize, PartialEq, Eq)]
pub(crate) struct Window {
    pub(crate) address: String,
    pub(crate) pid: u32,
    pub(crate) class: String,
}

/// The focused window as a bug report may use it. The title is kept so the report
/// can redact it. It is not part of [`Window`], which gram compares while editing.
#[derive(Deserialize)]
pub(crate) struct ReportWindow {
    pub(crate) class: String,
    pub(crate) pid: u32,
    #[serde(default)]
    pub(crate) title: String,
}

#[derive(Deserialize)]
struct ActiveWindow {
    #[serde(flatten)]
    window: Window,
    at: [f64; 2],
    size: [f64; 2],
    monitor: i64,
}

#[derive(Deserialize)]
struct Monitor {
    id: i64,
    #[serde(default)]
    focused: bool,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    scale: f64,
    transform: u8,
    reserved: [f64; 4],
}

impl Monitor {
    /// The output in logical pixels. Hyprland reports the mode size, which a
    /// quarter-turn transform swaps, and reserved areas are already logical.
    fn bounds(&self) -> ScreenRect {
        let (width, height) = if self.transform.is_multiple_of(2) {
            (self.width, self.height)
        } else {
            (self.height, self.width)
        };
        ScreenRect {
            x: self.x,
            y: self.y,
            width: width / self.scale,
            height: height / self.scale,
        }
    }

    fn output(&self) -> Output {
        let [left, top, right, bottom] = self.reserved;
        let bounds = self.bounds();
        Output {
            id: self.id,
            scale: self.scale,
            bounds,
            work_area: ScreenRect {
                x: bounds.x + left,
                y: bounds.y + top,
                width: bounds.width - left - right,
                height: bounds.height - top - bottom,
            },
        }
    }
}

/// One display, in the same logical coordinates as windows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Output {
    pub(crate) id: i64,
    pub(crate) scale: f64,
    pub(crate) bounds: ScreenRect,
    /// `bounds` without reserved areas such as a top bar.
    pub(crate) work_area: ScreenRect,
}

/// The display the surfaces belong on: the one whose work area holds most of the
/// anchor (the field, else the caret), or the window's own display without one.
/// A part of the field under a bar can't hold a surface, so it doesn't count.
pub(crate) fn output_for(
    outputs: &[Output],
    window_output: i64,
    anchor: Option<ScreenRect>,
) -> Option<Output> {
    let overlap = |output: &Output| {
        anchor
            .and_then(|anchor| anchor.intersection(output.work_area))
            .map_or(0.0, |part| part.width * part.height)
    };
    outputs
        .iter()
        .filter(|output| overlap(output) > 0.0)
        .max_by(|a, b| overlap(a).total_cmp(&overlap(b)))
        .or_else(|| outputs.iter().find(|output| output.id == window_output))
        .copied()
}

impl Window {
    pub(crate) fn app_identity(&self) -> PlatformResult<AppIdentity> {
        let class = self.class.trim();
        if class.is_empty() {
            return Err(PlatformError::AccessDenied);
        }
        Ok(AppIdentity {
            id: class.to_lowercase(),
            name: class.to_owned(),
        })
    }
}

/// One entry of Hyprland's window list.
#[derive(Deserialize)]
struct Client {
    #[serde(default)]
    class: String,
    #[serde(default = "mapped")]
    mapped: bool,
}

fn mapped() -> bool {
    true
}

/// The apps that have a window open, each once, in the order Hyprland lists them. Windows that
/// are not shown yet and windows with no class are left out, like the focused-app lookup.
fn open_apps(clients: &[Client]) -> Vec<AppIdentity> {
    let mut apps: Vec<AppIdentity> = Vec::new();
    for client in clients.iter().filter(|client| client.mapped) {
        let class = client.class.trim();
        if class.is_empty()
            || apps
                .iter()
                .any(|app| gram_core::app_ids_match(&app.id, class))
        {
            continue;
        }
        apps.push(AppIdentity {
            id: class.to_lowercase(),
            name: class.to_owned(),
        });
    }
    apps
}

/// One entry of Hyprland's bind list. Lua binds show only a handle for their action, so a bind
/// is recognised by its description.
#[derive(Deserialize)]
struct Bind {
    modmask: u32,
    key: String,
    #[serde(default)]
    description: String,
}

/// The key of the bind with this description, written as `Super+Shift+.`.
fn bind_label(binds: &[Bind], description: &str) -> Option<String> {
    binds
        .iter()
        .find(|bind| bind.description == description)
        .map(label_of)
}

fn label_of(bind: &Bind) -> String {
    let mut label = String::new();
    for (bit, name) in [(64, "Super"), (4, "Ctrl"), (8, "Alt"), (1, "Shift")] {
        if bind.modmask & bit != 0 {
            label.push_str(name);
            label.push('+');
        }
    }
    label.push_str(&match bind.key.as_str() {
        "PERIOD" => ".".to_owned(),
        "COMMA" => ",".to_owned(),
        "SLASH" => "/".to_owned(),
        "SEMICOLON" => ";".to_owned(),
        "MINUS" => "-".to_owned(),
        "EQUAL" => "=".to_owned(),
        key if key.len() > 1 => {
            let (first, rest) = key.split_at(1);
            first.to_uppercase() + &rest.to_lowercase()
        }
        key => key.to_uppercase(),
    });
    // `hyprland.conf` binds keep the case the user typed, so write every label one way.
    Chord::parse(&label).map_or(label, |chord| chord.to_string())
}

/// `(description, label)` for every bind in `hyprctl binds -j`.
pub(crate) fn described_binds(json: &str) -> Result<Vec<(String, String)>, String> {
    let binds: Vec<Bind> =
        serde_json::from_str(json).map_err(|_| "Hyprland binds are not JSON".to_owned())?;
    Ok(binds
        .iter()
        .map(|bind| (bind.description.clone(), label_of(bind)))
        .collect())
}

#[derive(Clone)]
pub(crate) struct Hyprland {
    socket: PathBuf,
}

impl Hyprland {
    pub(crate) fn from_env() -> PlatformResult<Self> {
        let runtime = crate::absolute_env("XDG_RUNTIME_DIR").ok_or(PlatformError::Unavailable)?;
        let instance =
            env::var_os("HYPRLAND_INSTANCE_SIGNATURE").ok_or(PlatformError::Unavailable)?;
        Ok(Self {
            socket: runtime.join("hypr").join(instance).join(".socket.sock"),
        })
    }

    pub(crate) async fn active_window(&self) -> PlatformResult<Option<Window>> {
        self.active().await
    }

    /// Class, pid, and title. The title is not stored on [`Window`].
    pub(crate) async fn report_window(&self) -> PlatformResult<Option<ReportWindow>> {
        self.active().await
    }

    /// The window's rectangle, every output, and the id of the window's own output.
    pub(crate) async fn geometry(
        &self,
        window: &Window,
    ) -> PlatformResult<(ScreenRect, Vec<Output>, i64)> {
        let active = self
            .active::<ActiveWindow>()
            .await?
            .filter(|active| &active.window == window)
            .ok_or(PlatformError::Changed)?;
        self.window_geometry(active).await
    }

    /// Pointer position in global logical pixels.
    pub(crate) async fn pointer(&self) -> PlatformResult<[f64; 2]> {
        #[derive(Deserialize)]
        struct Pointer {
            x: f64,
            y: f64,
        }
        let Pointer { x, y } = self.query(b"j/cursorpos").await?;
        Ok([x, y])
    }

    /// The focused window and its work area, or the focused output's work area
    /// for both when no window has focus.
    pub(crate) async fn notice_anchor(&self) -> PlatformResult<(ScreenRect, ScreenRect)> {
        if let Some(active) = self.active::<ActiveWindow>().await? {
            let (window, outputs, window_output) = self.window_geometry(active).await?;
            let output = output_for(&outputs, window_output, Some(window))
                .ok_or(PlatformError::Unavailable)?;
            return Ok((window, output.work_area));
        }
        let monitors: Vec<Monitor> = self.query(b"j/monitors").await?;
        let area = monitors
            .iter()
            .find(|monitor| monitor.focused && monitor.scale > 0.0)
            .ok_or(PlatformError::Unavailable)?
            .output()
            .work_area;
        Ok((area, area))
    }

    async fn window_geometry(
        &self,
        active: ActiveWindow,
    ) -> PlatformResult<(ScreenRect, Vec<Output>, i64)> {
        let monitors: Vec<Monitor> = self.query(b"j/monitors").await?;
        let outputs: Vec<_> = monitors
            .iter()
            .filter(|monitor| monitor.scale > 0.0)
            .map(Monitor::output)
            .collect();
        let [x, y] = active.at;
        let [width, height] = active.size;
        Ok((
            ScreenRect {
                x,
                y,
                width,
                height,
            },
            outputs,
            active.monitor,
        ))
    }

    /// The apps with an open window. Window metadata only.
    pub(crate) async fn open_apps(&self) -> PlatformResult<Vec<AppIdentity>> {
        let clients: Vec<Client> = self.query_up_to(b"j/clients", 1024 * 1024).await?;
        Ok(open_apps(&clients))
    }

    /// The key bound to the bind with this description, if Hyprland has one.
    pub(crate) async fn bind_label(&self, description: &str) -> PlatformResult<String> {
        // Omarchy has hundreds of binds: more than the usual reply limit.
        let binds: Vec<Bind> = self.query_up_to(b"j/binds", 4 * 1024 * 1024).await?;
        bind_label(&binds, description).ok_or(PlatformError::Unavailable)
    }

    /// The key bound to each of these descriptions, from one read of the bind list.
    pub(crate) async fn bind_labels<const N: usize>(
        &self,
        descriptions: [&str; N],
    ) -> PlatformResult<[Option<String>; N]> {
        let binds: Vec<Bind> = self.query_up_to(b"j/binds", 4 * 1024 * 1024).await?;
        Ok(descriptions.map(|description| bind_label(&binds, description)))
    }

    /// Raise and focus this process's own window (Settings) on Hyprland.
    ///
    /// Hyprland 0.57+ treats self-issued `xdg_activation_v1` tokens from an unfocused
    /// client as urgent-only, so `gram settings` focuses its own PID directly over IPC.
    pub(crate) async fn focus_own_window(&self, pid: u32) {
        let lua = format!("dispatch hl.dsp.focus({{ window = \"pid:{pid}\" }})");
        if self.send(lua.as_bytes(), 1024).await.as_deref() == Ok(b"ok") {
            return;
        }
        let legacy = format!("dispatch focuswindow pid:{pid}");
        let _ = self.send(legacy.as_bytes(), 1024).await;
    }

    async fn active<T: serde::de::DeserializeOwned>(&self) -> PlatformResult<Option<T>> {
        let response: serde_json::Value = self.query(b"j/activewindow").await?;
        if response.as_object().is_some_and(|object| object.is_empty()) {
            return Ok(None);
        }
        serde_json::from_value(response)
            .map(Some)
            .map_err(|_| PlatformError::Unavailable)
    }

    async fn query<T: serde::de::DeserializeOwned>(&self, request: &[u8]) -> PlatformResult<T> {
        self.query_up_to(request, 64 * 1024).await
    }

    async fn send(&self, request: &[u8], limit: u64) -> PlatformResult<Vec<u8>> {
        timeout(Duration::from_secs(1), async {
            let mut socket = UnixStream::connect(&self.socket).await?;
            socket.write_all(request).await?;
            let mut data = Vec::new();
            socket.take(limit).read_to_end(&mut data).await?;
            Ok::<_, std::io::Error>(data)
        })
        .await
        .map_err(|_| PlatformError::Unavailable)?
        .map_err(|_| PlatformError::Unavailable)
    }

    async fn query_up_to<T: serde::de::DeserializeOwned>(
        &self,
        request: &[u8],
        limit: u64,
    ) -> PlatformResult<T> {
        let data = self.send(request, limit).await?;
        serde_json::from_slice(&data).map_err(|_| PlatformError::Unavailable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BINDS: &str = r#"[
        {"modmask":68,"submap":"","key":"PERIOD","description":"Transcode","dispatcher":"__lua","arg":"348"},
        {"modmask":64,"submap":"","key":"PERIOD","description":"gram fix","dispatcher":"__lua","arg":"500"},
        {"modmask":65,"submap":"","key":"PERIOD","description":"gram review","dispatcher":"__lua","arg":"501"},
        {"modmask":72,"submap":"","key":"PERIOD","description":"gram rewrite","dispatcher":"__lua","arg":"502"},
        {"modmask":64,"submap":"","key":"F","dispatcher":"__lua","arg":"3"}
    ]"#;

    #[test]
    fn the_focused_window_keeps_the_class_and_drops_the_title() {
        let json = r#"{"address":"0xabc","pid":9,"class":"firefox","title":"Quarterly plan — secret window title"}"#;
        let window: Window = serde_json::from_str(json).unwrap();
        let app = window.app_identity().unwrap();
        assert_eq!(app.name, "firefox");
        assert!(!app.name.contains("Quarterly"));
        assert!(!app.id.contains("secret window title"));
        let report: ReportWindow = serde_json::from_str(json).unwrap();
        assert_eq!(report.class, "firefox");
        assert_eq!(report.title, "Quarterly plan — secret window title");
        assert_ne!(report.title, app.name);
    }

    #[test]
    fn app_identity_rejects_empty_class_and_lowercases_id() {
        for empty in ["", "   "] {
            let window = Window {
                address: "0xabc".into(),
                pid: 9,
                class: empty.into(),
            };
            assert_eq!(window.app_identity(), Err(PlatformError::AccessDenied));
        }

        let mixed = Window {
            address: "0xabc".into(),
            pid: 9,
            class: "  org.keepassxc.KeePassXC  ".into(),
        };
        let app = mixed.app_identity().unwrap();
        assert_eq!(app.id, "org.keepassxc.keepassxc");
        assert_eq!(app.name, "org.keepassxc.KeePassXC");
    }

    #[test]
    fn gram_keys_are_read_back_from_the_bind_list() {
        let binds: Vec<Bind> = serde_json::from_str(BINDS).unwrap();
        assert_eq!(bind_label(&binds, "gram fix").as_deref(), Some("Super+."));
        assert_eq!(
            bind_label(&binds, "gram review").as_deref(),
            Some("Super+Shift+.")
        );
        assert_eq!(
            bind_label(&binds, "gram rewrite").as_deref(),
            Some("Super+Alt+.")
        );
    }

    #[test]
    fn a_key_that_is_not_bound_has_no_label() {
        let binds: Vec<Bind> = serde_json::from_str(BINDS).unwrap();
        assert_eq!(bind_label(&binds, "gram dictate"), None);
        assert_eq!(bind_label(&[], "gram fix"), None);
    }

    #[test]
    fn named_keys_and_letters_read_naturally() {
        let binds: Vec<Bind> = serde_json::from_str(
            r#"[{"modmask":68,"key":"RETURN","description":"a"},{"modmask":64,"key":"F","description":"b"}]"#,
        )
        .unwrap();
        assert_eq!(
            bind_label(&binds, "a").as_deref(),
            Some("Super+Ctrl+Return")
        );
        assert_eq!(bind_label(&binds, "b").as_deref(), Some("Super+F"));
    }

    #[test]
    fn open_apps_lists_each_shown_app_once() {
        let clients: Vec<Client> = serde_json::from_str(
            r#"[
                {"address":"0x1","class":"org.keepassxc.KeePassXC","mapped":true},
                {"address":"0x2","class":"firefox","mapped":true},
                {"address":"0x3","class":"Firefox","mapped":true},
                {"address":"0x4","class":"kitty","mapped":false},
                {"address":"0x5","class":"  ","mapped":true},
                {"address":"0x6","mapped":true}
            ]"#,
        )
        .unwrap();
        let apps = open_apps(&clients);
        assert_eq!(
            apps,
            [
                AppIdentity {
                    id: "org.keepassxc.keepassxc".into(),
                    name: "org.keepassxc.KeePassXC".into()
                },
                AppIdentity {
                    id: "firefox".into(),
                    name: "firefox".into()
                },
            ]
        );
    }

    fn work_area(json: &str) -> ScreenRect {
        serde_json::from_str::<Monitor>(json)
            .unwrap()
            .output()
            .work_area
    }

    fn output(id: i64, x: f64, y: f64, width: f64, height: f64) -> Output {
        let bounds = ScreenRect {
            x,
            y,
            width,
            height,
        };
        Output {
            id,
            scale: 1.0,
            bounds,
            work_area: bounds,
        }
    }

    fn rect(x: f64, y: f64, width: f64, height: f64) -> ScreenRect {
        ScreenRect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn work_area_starts_below_the_reserved_top_bar() {
        let area = work_area(
            r#"{"id":0,"x":2942,"y":1440,"width":1920,"height":1080,"scale":1.0,
                "transform":0,"reserved":[0,26,0,0],"name":"eDP-1"}"#,
        );
        assert_eq!(
            (area.x, area.y, area.width, area.height),
            (2942.0, 1466.0, 1920.0, 1054.0)
        );
    }

    #[test]
    fn work_area_is_in_logical_pixels_and_follows_rotation() {
        let scaled = work_area(
            r#"{"id":1,"x":0,"y":0,"width":2560,"height":1440,"scale":2.0,
                "transform":0,"reserved":[0,26,0,0]}"#,
        );
        assert_eq!((scaled.width, scaled.height), (1280.0, 694.0));

        let rotated = work_area(
            r#"{"id":2,"x":0,"y":0,"width":1920,"height":1080,"scale":1.0,
                "transform":1,"reserved":[0,0,0,0]}"#,
        );
        assert_eq!((rotated.width, rotated.height), (1080.0, 1920.0));
    }

    #[test]
    fn fractional_scale_gives_logical_output_bounds() {
        let monitor: Monitor = serde_json::from_str(
            r#"{"id":0,"x":0,"y":0,"width":1920,"height":1080,"scale":1.25,
                "transform":0,"reserved":[0,26,0,0]}"#,
        )
        .unwrap();
        let output = monitor.output();
        assert_eq!(output.bounds, rect(0.0, 0.0, 1536.0, 864.0));
        assert_eq!(output.work_area, rect(0.0, 26.0, 1536.0, 838.0));

        let monitor: Monitor = serde_json::from_str(
            r#"{"id":1,"x":1536,"y":0,"width":2560,"height":1440,"scale":1.5,
                "transform":0,"reserved":[0,26,0,0]}"#,
        )
        .unwrap();
        let output = monitor.output();
        assert_eq!(output.bounds.width, 2560.0 / 1.5);
        assert_eq!(output.work_area.height, 960.0 - 26.0);
    }

    #[test]
    fn a_rotated_output_swaps_its_mode_size_before_scaling() {
        let monitor: Monitor = serde_json::from_str(
            r#"{"id":2,"x":1536,"y":0,"width":1920,"height":1080,"scale":1.5,
                "transform":3,"reserved":[0,0,0,0]}"#,
        )
        .unwrap();
        assert_eq!(monitor.output().bounds, rect(1536.0, 0.0, 720.0, 1280.0));
    }

    #[test]
    fn the_display_with_most_of_the_field_gets_the_surfaces() {
        let outputs = [
            output(0, 0.0, 0.0, 1536.0, 864.0),
            output(1, 1536.0, 0.0, 1280.0, 720.0),
        ];
        // A field straddling the seam: 60 px on the first, 140 px on the second.
        let field = rect(1476.0, 100.0, 200.0, 20.0);
        assert_eq!(output_for(&outputs, 0, Some(field)).unwrap().id, 1);
        // The window's own display decides when there is nothing to anchor on.
        assert_eq!(output_for(&outputs, 0, None).unwrap().id, 0);
        assert_eq!(output_for(&outputs, 1, None).unwrap().id, 1);
    }

    #[test]
    fn a_field_under_a_bar_does_not_pick_the_display_the_bar_is_on() {
        let mut first = output(0, 0.0, 0.0, 1536.0, 864.0);
        first.work_area = rect(0.0, 26.0, 1536.0, 838.0);
        let second = output(1, 1536.0, 0.0, 1280.0, 720.0);
        // 120 px of the field sit under the first display's bar, 100 px on the second.
        let field = rect(1416.0, 0.0, 220.0, 20.0);
        assert_eq!(output_for(&[first, second], 0, Some(field)).unwrap().id, 1);
        // Entirely under the bar: nothing to rank, so the window's own display wins.
        let under_bar = rect(100.0, 0.0, 200.0, 20.0);
        assert_eq!(
            output_for(&[first, second], 1, Some(under_bar)).unwrap().id,
            1
        );
    }

    #[test]
    fn an_anchor_off_every_display_falls_back_to_the_windows_display() {
        let outputs = [output(0, 0.0, 0.0, 1536.0, 864.0)];
        let off_screen = rect(5000.0, 5000.0, 10.0, 10.0);
        assert_eq!(output_for(&outputs, 0, Some(off_screen)).unwrap().id, 0);
        assert_eq!(output_for(&[], 0, None), None);
    }

    #[tokio::test]
    async fn focus_own_window_uses_lua_dispatch_and_falls_back_to_legacy() {
        use tokio::net::UnixListener;

        let dir = std::env::temp_dir().join(format!(
            "gram-hypr-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join(".socket.sock");
        let listener = UnixListener::bind(&socket).unwrap();

        let server = tokio::spawn(async move {
            let mut seen = Vec::new();
            // 1. Hyprland 0.57+ accepts Lua dispatch on the first try.
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 256];
            let n = stream.read(&mut buf).await.unwrap();
            seen.push(String::from_utf8(buf[..n].to_vec()).unwrap());
            stream.write_all(b"ok").await.unwrap();
            drop(stream);

            // 2. Older Hyprland rejects Lua dispatch, so focus_own_window falls back.
            for reply in [b"Invalid dispatcher".as_slice(), b"ok".as_slice()] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let n = stream.read(&mut buf).await.unwrap();
                seen.push(String::from_utf8(buf[..n].to_vec()).unwrap());
                stream.write_all(reply).await.unwrap();
            }
            seen
        });

        let hyprland = Hyprland {
            socket: socket.clone(),
        };
        hyprland.focus_own_window(4242).await;
        hyprland.focus_own_window(4242).await;

        let seen = server.await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            seen,
            [
                r#"dispatch hl.dsp.focus({ window = "pid:4242" })"#,
                r#"dispatch hl.dsp.focus({ window = "pid:4242" })"#,
                "dispatch focuswindow pid:4242",
            ]
        );
    }
}
