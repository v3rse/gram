//! Present the shared tray state in the macOS menu bar and route clicks to the daemon.

use gram_macos::status_item::{
    Icon, MenuEntry as NativeEntry, Presentation, StatusItem, TrayError,
};
use tokio::sync::{mpsc, watch};

use super::{MenuEntry, TrayAction, TrayIcon, TrayState, perform};
use crate::host::control::ControlHandler;

const ACTIONS: [TrayAction; 5] = [
    TrayAction::OpenSettings,
    TrayAction::ToggleAlwaysOn,
    TrayAction::ToggleSounds,
    TrayAction::SendFeedback,
    TrayAction::Quit,
];

fn action_tag(action: TrayAction) -> isize {
    ACTIONS.iter().position(|&entry| entry == action).unwrap() as isize
}

fn presentation(state: &TrayState) -> Presentation {
    let menu = state
        .menu()
        .into_iter()
        .map(|entry| match entry {
            MenuEntry::Item { label, action } => NativeEntry::Item {
                tag: action_tag(action),
                label,
                checked: None,
            },
            MenuEntry::Check {
                label,
                checked,
                action,
            } => NativeEntry::Item {
                tag: action_tag(action),
                label,
                checked: Some(checked),
            },
            MenuEntry::Separator => NativeEntry::Separator,
        })
        .collect();
    Presentation {
        icon: match state.icon() {
            TrayIcon::Active => Icon::Active,
            TrayIcon::Muted => Icon::Muted,
            TrayIcon::NeedsSetup => Icon::NeedsSetup,
        },
        tooltip: state.summary(),
        menu,
    }
}

/// Show the menu bar item until the tray state channel closes or the task is aborted.
/// Call `on_ready` after AppKit creates the item and installs its menu.
pub async fn serve(
    mut states: watch::Receiver<TrayState>,
    handler: impl ControlHandler,
    on_ready: impl FnOnce(),
) -> Result<(), TrayError> {
    let initial = presentation(&states.borrow_and_update());
    let (clicks, mut clicked) = mpsc::unbounded_channel();
    let item = StatusItem::show(initial, move |tag| {
        if let Some(&action) = ACTIONS.get(tag as usize) {
            let _ = clicks.send(action);
        }
    })
    .await?;
    on_ready();

    loop {
        tokio::select! {
            changed = states.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
                item.update(presentation(&states.borrow_and_update()));
            }
            Some(action) = clicked.recv() => perform(action, &handler).await,
        }
    }
}
