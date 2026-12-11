//! The macOS menu bar item (`NSStatusItem`): shows gram's active, muted, or needs-setup
//! template icon and exposes the shared menu entries through [`ControlHandler`].

use std::{
    cell::RefCell,
    collections::HashMap,
    fmt,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use dispatch2::DispatchQueue;
use objc2::{
    AnyThread as _, DefinedClass, MainThreadMarker, MainThreadOnly, define_class,
    ffi::NSInteger,
    msg_send,
    rc::{Retained, autoreleasepool},
    runtime::{AnyObject, NSObject, NSObjectProtocol},
    sel,
};
use objc2_app_kit::{
    NSBitmapImageRep, NSControlStateValueOff, NSControlStateValueOn, NSImage, NSMenu, NSMenuItem,
    NSStatusBar, NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{NSData, NSSize, NSString};
use tokio::sync::{mpsc, oneshot, watch};

use super::{MenuEntry, TrayAction, TrayIcon, TrayState, perform};
use crate::host::control::ControlHandler;

const ICON_POINT_SIZE: f64 = 16.0;
const INIT_TIMEOUT: Duration = Duration::from_secs(5);

const ACTIVE_1X_PNG: &[u8] = include_bytes!("../../../../assets/icon/macos/gram.tray-symbolic.png");
const ACTIVE_2X_PNG: &[u8] =
    include_bytes!("../../../../assets/icon/macos/gram.tray-symbolic@2x.png");
const MUTED_1X_PNG: &[u8] =
    include_bytes!("../../../../assets/icon/macos/gram.tray-muted-symbolic.png");
const MUTED_2X_PNG: &[u8] =
    include_bytes!("../../../../assets/icon/macos/gram.tray-muted-symbolic@2x.png");
const NEEDS_SETUP_1X_PNG: &[u8] =
    include_bytes!("../../../../assets/icon/macos/gram.tray-needs-setup-symbolic.png");
const NEEDS_SETUP_2X_PNG: &[u8] =
    include_bytes!("../../../../assets/icon/macos/gram.tray-needs-setup-symbolic@2x.png");

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

thread_local! {
    /// Live `NSStatusItem` controllers on the AppKit main thread, keyed by session ID.
    static ITEMS: RefCell<HashMap<u64, StatusBarItem>> = RefCell::new(HashMap::new());
}

#[derive(Debug)]
pub struct TrayError(&'static str);

impl fmt::Display for TrayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for TrayError {}

struct TargetIvars {
    clicks: mpsc::UnboundedSender<TrayAction>,
}

define_class!(
    // SAFETY:
    // - `NSObject` has no subclassing requirements.
    // - `MenuTarget` does not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TargetIvars]
    struct MenuTarget;

    impl MenuTarget {
        #[unsafe(method(onMenuItem:))]
        fn on_menu_item(&self, sender: &NSMenuItem) {
            if let Some(action) = action_for_tag(sender.tag()) {
                let _ = self.ivars().clicks.send(action);
            }
        }
    }

    unsafe impl NSObjectProtocol for MenuTarget {}
);

impl MenuTarget {
    fn new(mtm: MainThreadMarker, clicks: mpsc::UnboundedSender<TrayAction>) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(TargetIvars { clicks });
        // SAFETY: `NSObject`'s `init` initializes a freshly allocated `MenuTarget` subclass.
        unsafe { msg_send![super(this), init] }
    }
}

const fn tag_for_action(action: TrayAction) -> NSInteger {
    match action {
        TrayAction::OpenSettings => 1,
        TrayAction::ToggleAlwaysOn => 2,
        TrayAction::ToggleSounds => 3,
        TrayAction::Quit => 4,
    }
}

const fn action_for_tag(tag: NSInteger) -> Option<TrayAction> {
    match tag {
        1 => Some(TrayAction::OpenSettings),
        2 => Some(TrayAction::ToggleAlwaysOn),
        3 => Some(TrayAction::ToggleSounds),
        4 => Some(TrayAction::Quit),
        _ => None,
    }
}

struct TrayImages {
    active: Retained<NSImage>,
    muted: Retained<NSImage>,
    needs_setup: Retained<NSImage>,
}

impl TrayImages {
    fn load() -> Result<Self, TrayError> {
        Ok(Self {
            active: template_image(ACTIVE_1X_PNG, ACTIVE_2X_PNG, "gram is active")?,
            muted: template_image(MUTED_1X_PNG, MUTED_2X_PNG, "gram is active, sounds muted")?,
            needs_setup: template_image(
                NEEDS_SETUP_1X_PNG,
                NEEDS_SETUP_2X_PNG,
                "gram needs setup",
            )?,
        })
    }

    fn for_icon(&self, icon: TrayIcon) -> &NSImage {
        match icon {
            TrayIcon::Active => &self.active,
            TrayIcon::Muted => &self.muted,
            TrayIcon::NeedsSetup => &self.needs_setup,
        }
    }
}

fn template_image(
    png_1x: &[u8],
    png_2x: &[u8],
    description: &str,
) -> Result<Retained<NSImage>, TrayError> {
    let point_size = NSSize::new(ICON_POINT_SIZE, ICON_POINT_SIZE);
    let image = NSImage::initWithSize(NSImage::alloc(), point_size);
    for bytes in [png_1x, png_2x] {
        let data = NSData::with_bytes(bytes);
        let rep = NSBitmapImageRep::initWithData(NSBitmapImageRep::alloc(), &data)
            .ok_or(TrayError("Failed to decode macOS menu bar icon PNG"))?;
        rep.setSize(point_size);
        image.addRepresentation(&rep);
    }
    image.setTemplate(true);
    image.setAccessibilityDescription(Some(&NSString::from_str(description)));
    Ok(image)
}

struct StatusBarItem {
    status_item: Retained<NSStatusItem>,
    menu: Retained<NSMenu>,
    target: Retained<MenuTarget>,
    items: Vec<Retained<NSMenuItem>>,
    images: TrayImages,
}

fn build_menu_item(
    mtm: MainThreadMarker,
    label: &str,
    action: TrayAction,
    checked: Option<bool>,
    target: &AnyObject,
) -> Retained<NSMenuItem> {
    let title = NSString::from_str(label);
    // SAFETY: `onMenuItem:` is implemented by `MenuTarget` and `target` stays
    // retained in `StatusBarItem` until `teardown` clears `setTarget(None)`.
    let item = unsafe {
        let item = NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc(),
            &title,
            Some(sel!(onMenuItem:)),
            &NSString::new(),
        );
        item.setTarget(Some(target));
        item
    };
    item.setTag(tag_for_action(action));
    if let Some(checked) = checked {
        item.setState(if checked {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
    }
    item.setEnabled(true);
    item
}

impl StatusBarItem {
    fn new(
        mtm: MainThreadMarker,
        initial: &TrayState,
        clicks: mpsc::UnboundedSender<TrayAction>,
    ) -> Result<Self, TrayError> {
        let images = TrayImages::load()?;
        let status_item =
            NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        let target = MenuTarget::new(mtm, clicks);
        let target_ns: &NSObject = &target;
        let target_any: &AnyObject = target_ns;

        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);

        let mut items = Vec::with_capacity(5);
        for entry in initial.menu() {
            let item = match entry {
                MenuEntry::Item { label, action } => {
                    build_menu_item(mtm, &label, action, None, target_any)
                }
                MenuEntry::Check {
                    label,
                    checked,
                    action,
                } => build_menu_item(mtm, &label, action, Some(checked), target_any),
                MenuEntry::Separator => NSMenuItem::separatorItem(mtm),
            };
            menu.addItem(&item);
            items.push(item);
        }

        status_item.setMenu(Some(&menu));
        status_item.setVisible(true);

        let controller = Self {
            status_item,
            menu,
            target,
            items,
            images,
        };
        controller.apply(initial, mtm);
        Ok(controller)
    }

    fn apply(&self, state: &TrayState, mtm: MainThreadMarker) {
        if let Some(button) = self.status_item.button(mtm) {
            button.setImage(Some(self.images.for_icon(state.icon())));
            button.setToolTip(Some(&NSString::from_str(state.summary())));
        }
        for (item, entry) in self.items.iter().zip(state.menu()) {
            match entry {
                MenuEntry::Item { label, .. } => {
                    item.setTitle(&NSString::from_str(&label));
                }
                MenuEntry::Check { label, checked, .. } => {
                    item.setTitle(&NSString::from_str(&label));
                    item.setState(if checked {
                        NSControlStateValueOn
                    } else {
                        NSControlStateValueOff
                    });
                }
                MenuEntry::Separator => {}
            }
        }
    }

    fn teardown(&self) {
        self.status_item.setMenu(None);
        for item in &self.items {
            if !item.isSeparatorItem() {
                // SAFETY: clearing the weak `target` pointer before dropping `self.target`
                // prevents any dangling reference during menu teardown.
                unsafe { item.setTarget(None) };
            }
        }
        NSStatusBar::systemStatusBar().removeStatusItem(&self.status_item);
        // Keep `target` referenced until after all targets on `menu` are cleared.
        let _ = &self.target;
    }
}

fn init_item(
    id: u64,
    initial: &TrayState,
    clicks: mpsc::UnboundedSender<TrayAction>,
    mtm: MainThreadMarker,
) -> Result<(), TrayError> {
    autoreleasepool(|_| {
        let controller = StatusBarItem::new(mtm, initial, clicks)?;
        ITEMS.with(|items| {
            items.borrow_mut().insert(id, controller);
        });
        Ok(())
    })
}

fn update_item(id: u64, state: &TrayState, mtm: MainThreadMarker) {
    autoreleasepool(|_| {
        ITEMS.with(|items| {
            if let Some(controller) = items.borrow().get(&id) {
                controller.apply(state, mtm);
            }
        });
    });
}

fn remove_item(id: u64) {
    autoreleasepool(|_| {
        let removed = ITEMS.with(|items| items.borrow_mut().remove(&id));
        if let Some(controller) = removed {
            controller.teardown();
        }
    });
}

struct StatusBarGuard {
    id: u64,
}

impl Drop for StatusBarGuard {
    fn drop(&mut self) {
        let id = self.id;
        if MainThreadMarker::new().is_some() {
            remove_item(id);
        } else {
            DispatchQueue::main().exec_async(move || {
                if MainThreadMarker::new().is_some() {
                    remove_item(id);
                }
            });
        }
    }
}

/// Show the menu bar status item and dispatch menu clicks until `states` closes or the task is
/// aborted.
pub async fn serve(
    mut states: watch::Receiver<TrayState>,
    handler: impl ControlHandler,
) -> Result<(), TrayError> {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let (clicks, mut clicked) = mpsc::unbounded_channel();
    let initial = states.borrow_and_update().clone();

    let (init_tx, init_rx) = oneshot::channel();
    if let Some(mtm) = MainThreadMarker::new() {
        let _ = init_tx.send(init_item(id, &initial, clicks, mtm));
    } else {
        let initial = initial.clone();
        DispatchQueue::main().exec_async(move || {
            let result = match MainThreadMarker::new() {
                Some(mtm) => init_item(id, &initial, clicks, mtm),
                None => Err(TrayError("macOS menu bar item requires the main thread")),
            };
            let _ = init_tx.send(result);
        });
    }

    match tokio::time::timeout(INIT_TIMEOUT, init_rx).await {
        Ok(Ok(Ok(()))) => {}
        Ok(Ok(Err(err))) => return Err(err),
        Ok(Err(_)) => return Err(TrayError("macOS menu bar initialization was cancelled")),
        Err(_) => {
            DispatchQueue::main().exec_async(move || {
                if MainThreadMarker::new().is_some() {
                    remove_item(id);
                }
            });
            return Err(TrayError("Timed out initializing macOS menu bar item"));
        }
    }

    let _guard = StatusBarGuard { id };

    loop {
        tokio::select! {
            changed = states.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
                let next = states.borrow_and_update().clone();
                if let Some(mtm) = MainThreadMarker::new() {
                    update_item(id, &next, mtm);
                } else {
                    DispatchQueue::main().exec_async(move || {
                        if let Some(mtm) = MainThreadMarker::new() {
                            update_item(id, &next, mtm);
                        }
                    });
                }
            }
            Some(action) = clicked.recv() => perform(action, &handler).await,
        }
    }
}

#[doc(hidden)]
#[derive(Debug, PartialEq)]
pub struct StatusItemSnapshot {
    pub visible: bool,
    pub tooltip: Option<String>,
    pub image_is_template: bool,
    pub image_size: (f64, f64),
    pub image_reps: Vec<(isize, isize, f64, f64)>,
    pub image_accessibility_description: Option<String>,
    pub menu_items: Vec<MenuItemSnapshot>,
}

#[doc(hidden)]
#[derive(Debug, PartialEq, Eq)]
pub struct MenuItemSnapshot {
    pub title: String,
    pub is_separator: bool,
    pub checked: bool,
    pub enabled: bool,
    pub has_target_and_action: bool,
}

#[doc(hidden)]
pub fn inspect_active_item(mtm: MainThreadMarker) -> Option<StatusItemSnapshot> {
    autoreleasepool(|_| {
        ITEMS.with(|items| {
            let items = items.borrow();
            let controller = items.values().next()?;
            let visible = controller.status_item.isVisible();
            let button = controller.status_item.button(mtm)?;
            let tooltip = button.toolTip().map(|tip| tip.to_string());
            let image = button.image()?;
            let image_is_template = image.isTemplate();
            let size = image.size();
            let image_reps = image
                .representations()
                .iter()
                .map(|rep| {
                    let rep_size = rep.size();
                    (
                        rep.pixelsWide(),
                        rep.pixelsHigh(),
                        rep_size.width,
                        rep_size.height,
                    )
                })
                .collect();
            let image_accessibility_description = image
                .accessibilityDescription()
                .map(|desc| desc.to_string());
            let menu_items = controller
                .menu
                .itemArray()
                .iter()
                .map(|item| MenuItemSnapshot {
                    title: item.title().to_string(),
                    is_separator: item.isSeparatorItem(),
                    checked: item.state() == NSControlStateValueOn,
                    enabled: item.isEnabled(),
                    has_target_and_action: item.target().is_some() && item.action().is_some(),
                })
                .collect();
            Some(StatusItemSnapshot {
                visible,
                tooltip,
                image_is_template,
                image_size: (size.width, size.height),
                image_reps,
                image_accessibility_description,
                menu_items,
            })
        })
    })
}

#[doc(hidden)]
pub fn activate_menu_item(mtm: MainThreadMarker, index: isize) -> bool {
    let _ = mtm;
    autoreleasepool(|_| {
        ITEMS.with(|items| {
            let items = items.borrow();
            let Some(controller) = items.values().next() else {
                return false;
            };
            if index < 0 || index >= controller.menu.numberOfItems() {
                return false;
            }
            controller.menu.performActionForItemAtIndex(index);
            true
        })
    })
}
