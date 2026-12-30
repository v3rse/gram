//! The tray icon: what it shows and what its menu does, whatever protocol the desktop's tray
//! speaks. Clicks go to the [`ControlHandler`], so the menu runs the same code as the CLI.

use gram_core::logline::{DiagnosticLog, EventCode, Field, Level, Outcome, Step};
use gram_shell::{SYMBOLIC_ICON_NAME, SettingsInfo};

use super::control::ControlHandler;

#[cfg(target_os = "linux")]
mod sni;
#[cfg(target_os = "linux")]
pub use sni::serve;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
#[doc(hidden)]
pub use gram_macos::status_item::{
    MenuItemSnapshot, StatusItemSnapshot, activate_menu_item, inspect_active_item,
};
#[cfg(target_os = "macos")]
pub use macos::serve;

/// The settings the tray shows. It holds nothing about fields or their text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrayState {
    /// A Setup check is failing, as the dot in the Settings sidebar shows.
    pub needs_setup: bool,
    pub sounds: bool,
    pub always_on: bool,
    /// See [`SettingsInfo::always_on_sends_to`].
    pub always_on_sends_to: Option<&'static str>,
}

impl From<&SettingsInfo> for TrayState {
    fn from(info: &SettingsInfo) -> Self {
        Self {
            needs_setup: info.setup.attention,
            sounds: info.config.sounds,
            always_on: info.config.always_on,
            always_on_sends_to: info.always_on_sends_to(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayIcon {
    Active,
    Muted,
    NeedsSetup,
}

impl TrayIcon {
    /// The name of gram's symbolic icon for this state. Qt panels drop `-` parts from a name
    /// they cannot find, so no name starts with `gram-`: that would reach the app icon.
    pub fn name(self) -> &'static str {
        match self {
            Self::Active => SYMBOLIC_ICON_NAME,
            Self::Muted => "gram.tray-muted-symbolic",
            Self::NeedsSetup => "gram.tray-needs-setup-symbolic",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    OpenSettings,
    SendFeedback,
    ToggleAlwaysOn,
    ToggleSounds,
    Quit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuEntry {
    Item {
        label: String,
        action: TrayAction,
    },
    Check {
        label: String,
        checked: bool,
        action: TrayAction,
    },
    Separator,
}

impl TrayState {
    /// Setup comes first: until it is done, gram may not work at all.
    pub fn icon(&self) -> TrayIcon {
        if self.needs_setup {
            TrayIcon::NeedsSetup
        } else if self.sounds {
            TrayIcon::Active
        } else {
            TrayIcon::Muted
        }
    }

    /// One line for the tooltip.
    pub fn summary(&self) -> &'static str {
        match self.icon() {
            TrayIcon::NeedsSetup => "gram needs setup",
            TrayIcon::Muted => "gram is active, sounds muted",
            TrayIcon::Active => "gram is active",
        }
    }

    /// The entries never move. A panel drops a click on an open menu whose layout has changed,
    /// so a new state only changes labels and check marks.
    pub fn menu(&self) -> [MenuEntry; 6] {
        let item = |label: &str, action| MenuEntry::Item {
            label: label.into(),
            action,
        };
        [
            item(
                // Settings opens on Help & Troubleshooting while a check is failing.
                if self.needs_setup {
                    "Open Settings (setup needed)"
                } else {
                    "Open Settings"
                },
                TrayAction::OpenSettings,
            ),
            MenuEntry::Check {
                label: match self.always_on_sends_to {
                    Some(service) => format!("Quiet hints (sends text to {service})"),
                    None => "Quiet hints".into(),
                },
                checked: self.always_on,
                action: TrayAction::ToggleAlwaysOn,
            },
            item(
                if self.sounds {
                    "Mute sounds"
                } else {
                    "Unmute sounds"
                },
                TrayAction::ToggleSounds,
            ),
            item("Send Feedback", TrayAction::SendFeedback),
            MenuEntry::Separator,
            item("Quit gram", TrayAction::Quit),
        ]
    }
}

/// Do what a click asked. A tray has nowhere to print an error, so a change that could not be
/// saved opens Settings, which says what is wrong with the file.
pub async fn perform(action: TrayAction, handler: &impl ControlHandler) {
    let (saved, _) = match action {
        TrayAction::ToggleAlwaysOn => handler.toggle_always_on().await,
        TrayAction::ToggleSounds => handler.mute().await,
        TrayAction::OpenSettings => {
            handler.open_settings().await;
            return;
        }
        TrayAction::SendFeedback => {
            handler.open_feedback().await;
            return;
        }
        TrayAction::Quit => {
            handler.quit().await;
            return;
        }
    };
    if !saved {
        handler.open_settings().await;
    }
}

/// Run the tray in its own task. Log failures and macOS startup confirmation.
pub async fn serve_logged(
    states: tokio::sync::watch::Receiver<TrayState>,
    handler: impl ControlHandler,
    log: DiagnosticLog,
) {
    #[cfg(target_os = "linux")]
    let result = serve(states, handler).await;
    #[cfg(target_os = "macos")]
    let result = serve(states, handler, || {
        log.record(
            Level::Info,
            EventCode::Setup,
            &[Field::step(Step::Tray), Field::result(Outcome::Ok)],
        );
    })
    .await;

    if result.is_err() {
        log.record(
            Level::Warn,
            EventCode::Error,
            &[Field::step(Step::Tray), Field::result(Outcome::Failed)],
        );
    }
}

/// Stop the tray before the desktop event loop exits.
pub async fn stop(task: tokio::task::JoinHandle<()>) {
    task.abort();
    let _ = task.await;
    #[cfg(target_os = "macos")]
    gram_macos::status_item::wait_for_removals().await;
}
