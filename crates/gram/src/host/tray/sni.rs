//! The tray over StatusNotifierItem, the D-Bus protocol Linux panels such as Waybar read.

use ksni::{
    MenuItem, Status, ToolTip, TrayMethods,
    menu::{CheckmarkItem, StandardItem},
};
use tokio::sync::{mpsc, watch};

use super::{MenuEntry, TrayAction, TrayIcon, TrayState, perform};
use crate::host::control::ControlHandler;

struct Item {
    state: TrayState,
    icon_theme_path: String,
    /// ksni calls back while it holds the item, so a click is only queued.
    clicks: mpsc::UnboundedSender<TrayAction>,
}

impl Item {
    fn click(&self, action: TrayAction) {
        let _ = self.clicks.send(action);
    }
}

impl ksni::Tray for Item {
    fn id(&self) -> String {
        "gram".into()
    }

    fn title(&self) -> String {
        "gram".into()
    }

    fn status(&self) -> Status {
        match self.state.icon() {
            TrayIcon::NeedsSetup => Status::NeedsAttention,
            TrayIcon::Active | TrayIcon::Muted => Status::Active,
        }
    }

    fn icon_name(&self) -> String {
        self.state.icon().name().into()
    }

    fn icon_theme_path(&self) -> String {
        self.icon_theme_path.clone()
    }

    /// Panels that swap icons on [`Status::NeedsAttention`] read this one.
    fn attention_icon_name(&self) -> String {
        TrayIcon::NeedsSetup.name().into()
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: self.state.summary().into(),
            ..ToolTip::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.click(TrayAction::OpenSettings);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        self.state
            .menu()
            .into_iter()
            .map(|entry| match entry {
                MenuEntry::Item { label, action } => StandardItem {
                    label,
                    activate: Box::new(move |item: &mut Self| item.click(action)),
                    ..StandardItem::default()
                }
                .into(),
                MenuEntry::Check {
                    label,
                    checked,
                    action,
                } => CheckmarkItem {
                    label,
                    checked,
                    activate: Box::new(move |item: &mut Self| item.click(action)),
                    ..CheckmarkItem::default()
                }
                .into(),
                MenuEntry::Separator => MenuItem::Separator,
            })
            .collect()
    }
}

/// Show the tray on the session bus and run its clicks until `states` closes. With no panel
/// running it waits for one, and it registers again when the panel restarts.
pub async fn serve(
    mut states: watch::Receiver<TrayState>,
    handler: impl ControlHandler,
) -> Result<(), ksni::Error> {
    let (clicks, mut clicked) = mpsc::unbounded_channel();
    let state = states.borrow_and_update().clone();
    // An in-app update swaps the version directory. Panels can find the new
    // icons in that bundle before install.sh has copied them to the user theme.
    // Quickshell also loads `<this path>/<icon name>` when its theme lookup
    // misses, so the bundle keeps a copy of each tray SVG there with no extension.
    let icon_theme_path = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("share/icons")))
        .filter(|dir| dir.join("hicolor/symbolic/apps").is_dir())
        .and_then(|dir| dir.into_os_string().into_string().ok())
        .unwrap_or_default();
    let handle = Item {
        state,
        icon_theme_path,
        clicks,
    }
    .assume_sni_available(true)
    .spawn()
    .await?;
    loop {
        tokio::select! {
            changed = states.changed() => {
                if changed.is_err() {
                    handle.shutdown().await;
                    return Ok(());
                }
                let state = states.borrow_and_update().clone();
                handle.update(|item| item.state = state).await;
            }
            Some(action) = clicked.recv() => perform(action, &handler).await,
        }
    }
}
