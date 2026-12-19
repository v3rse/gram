//! AppKit status item with a fixed menu. All native objects stay on the main thread.

use std::{
    cell::RefCell,
    collections::HashMap,
    fmt,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use dispatch2::DispatchQueue;
use objc2::{
    AnyThread as _, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::{Retained, autoreleasepool},
    runtime::{AnyObject, NSObject, NSObjectProtocol},
    sel,
};
use objc2_app_kit::{
    NSBitmapImageRep, NSControlStateValueOff, NSControlStateValueOn, NSImage, NSMenu, NSMenuItem,
    NSStatusBar, NSStatusBarButton, NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{NSData, NSSize, NSString};
use tokio::sync::oneshot;

/// The template PNG pair to use for the status item.
#[derive(Clone, Copy)]
pub enum Icon {
    Active,
    Muted,
    NeedsSetup,
}

/// One entry in a fixed menu. The tag is sent back when the entry is selected.
pub enum MenuEntry {
    Item {
        tag: isize,
        label: String,
        checked: Option<bool>,
    },
    Separator,
}

/// An update keeps the menu's entry order and action tags fixed.
pub struct Presentation {
    pub icon: Icon,
    pub tooltip: &'static str,
    pub menu: Vec<MenuEntry>,
}

const ICON_POINT_SIZE: f64 = 16.0;
const INIT_TIMEOUT: Duration = Duration::from_secs(5);

const ACTIVE_1X_PNG: &[u8] = include_bytes!("../../../assets/icon/macos/gram.tray-symbolic.png");
const ACTIVE_2X_PNG: &[u8] = include_bytes!("../../../assets/icon/macos/gram.tray-symbolic@2x.png");
const MUTED_1X_PNG: &[u8] =
    include_bytes!("../../../assets/icon/macos/gram.tray-muted-symbolic.png");
const MUTED_2X_PNG: &[u8] =
    include_bytes!("../../../assets/icon/macos/gram.tray-muted-symbolic@2x.png");
const NEEDS_SETUP_1X_PNG: &[u8] =
    include_bytes!("../../../assets/icon/macos/gram.tray-needs-setup-symbolic.png");
const NEEDS_SETUP_2X_PNG: &[u8] =
    include_bytes!("../../../assets/icon/macos/gram.tray-needs-setup-symbolic@2x.png");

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
    on_click: Box<dyn Fn(isize) + Send>,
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
            (self.ivars().on_click)(sender.tag());
        }
    }

    unsafe impl NSObjectProtocol for MenuTarget {}
);

impl MenuTarget {
    fn new(mtm: MainThreadMarker, on_click: Box<dyn Fn(isize) + Send>) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(TargetIvars { on_click });
        // SAFETY: `NSObject`'s `init` initializes a freshly allocated `MenuTarget` subclass.
        unsafe { msg_send![super(this), init] }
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

    fn for_icon(&self, icon: Icon) -> &NSImage {
        match icon {
            Icon::Active => &self.active,
            Icon::Muted => &self.muted,
            Icon::NeedsSetup => &self.needs_setup,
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
    button: Retained<NSStatusBarButton>,
    menu: Retained<NSMenu>,
    _target: Retained<MenuTarget>,
    items: Vec<Retained<NSMenuItem>>,
    images: TrayImages,
}

fn build_menu_item(
    mtm: MainThreadMarker,
    label: &str,
    tag: isize,
    target: &AnyObject,
) -> Retained<NSMenuItem> {
    let title = NSString::from_str(label);
    // SAFETY: `onMenuItem:` is implemented by `MenuTarget` and `target` stays
    // retained in `StatusBarItem` until drop clears `setTarget(None)`.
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
    item.setTag(tag);
    item.setEnabled(true);
    item
}

impl StatusBarItem {
    fn new(
        mtm: MainThreadMarker,
        initial: &Presentation,
        on_click: Box<dyn Fn(isize) + Send>,
    ) -> Result<Self, TrayError> {
        let images = TrayImages::load()?;
        let status_bar = NSStatusBar::systemStatusBar();
        let status_item = status_bar.statusItemWithLength(NSVariableStatusItemLength);
        let Some(button) = status_item.button(mtm) else {
            status_bar.removeStatusItem(&status_item);
            return Err(TrayError("macOS menu bar item has no status button"));
        };
        let target = MenuTarget::new(mtm, on_click);
        let target_ns: &NSObject = &target;
        let target_any: &AnyObject = target_ns;

        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);

        let mut items = Vec::with_capacity(initial.menu.len());
        for entry in &initial.menu {
            let item = match entry {
                MenuEntry::Item { tag, label, .. } => build_menu_item(mtm, label, *tag, target_any),
                MenuEntry::Separator => NSMenuItem::separatorItem(mtm),
            };
            menu.addItem(&item);
            items.push(item);
        }

        status_item.setMenu(Some(&menu));
        status_item.setVisible(true);

        let controller = Self {
            status_item,
            button,
            menu,
            _target: target,
            items,
            images,
        };
        controller.apply(initial);
        Ok(controller)
    }

    fn apply(&self, state: &Presentation) {
        self.button.setImage(Some(self.images.for_icon(state.icon)));
        self.button
            .setToolTip(Some(&NSString::from_str(state.tooltip)));
        for (item, entry) in self.items.iter().zip(&state.menu) {
            if let MenuEntry::Item { label, checked, .. } = entry {
                item.setTitle(&NSString::from_str(label));
                if let Some(checked) = checked {
                    item.setState(if *checked {
                        NSControlStateValueOn
                    } else {
                        NSControlStateValueOff
                    });
                }
            }
        }
    }
}

impl Drop for StatusBarItem {
    fn drop(&mut self) {
        self.status_item.setMenu(None);
        for item in &self.items {
            if !item.isSeparatorItem() {
                // SAFETY: clearing the weak `target` pointer before dropping the retained target
                // prevents any dangling reference during menu teardown.
                unsafe { item.setTarget(None) };
            }
        }
        NSStatusBar::systemStatusBar().removeStatusItem(&self.status_item);
    }
}

fn on_main(work: impl FnOnce(MainThreadMarker) + Send + 'static) {
    if let Some(mtm) = MainThreadMarker::new() {
        autoreleasepool(|_| work(mtm));
    } else {
        DispatchQueue::main().exec_async(move || {
            let mtm =
                MainThreadMarker::new().expect("the AppKit main queue runs on the main thread");
            autoreleasepool(|_| work(mtm));
        });
    }
}

/// A handle to the status item. Dropping it schedules removal on the AppKit main thread.
pub struct StatusItem {
    id: u64,
}

impl StatusItem {
    pub async fn show(
        initial: Presentation,
        on_click: impl Fn(isize) + Send + 'static,
    ) -> Result<Self, TrayError> {
        let (ready, result) = oneshot::channel();
        on_main(move |mtm| {
            if ready.is_closed() {
                return;
            }
            let created = StatusBarItem::new(mtm, &initial, Box::new(on_click)).map(|controller| {
                let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
                ITEMS.with(|items| items.borrow_mut().insert(id, controller));
                Self { id }
            });
            // The reply owns the handle until the task takes it. If the task stopped during
            // creation, the failed send drops the handle here and removes the item immediately.
            let _ = ready.send(created);
        });

        match tokio::time::timeout(INIT_TIMEOUT, result).await {
            Ok(Ok(created)) => created,
            Ok(Err(_)) => Err(TrayError("macOS menu bar initialization was cancelled")),
            Err(_) => Err(TrayError("Timed out initializing macOS menu bar item")),
        }
    }

    pub fn update(&self, state: Presentation) {
        let id = self.id;
        on_main(move |_| {
            ITEMS.with(|items| {
                if let Some(controller) = items.borrow().get(&id) {
                    controller.apply(&state);
                }
            });
        });
    }
}

impl Drop for StatusItem {
    fn drop(&mut self) {
        let id = self.id;
        on_main(move |_| {
            let removed = ITEMS.with(|items| items.borrow_mut().remove(&id));
            drop(removed);
        });
    }
}

/// Wait for removals already queued by dropped handles before AppKit exits.
/// Return false if the main queue does not respond within one second.
pub async fn wait_for_removals() -> bool {
    let (ready, result) = oneshot::channel();
    DispatchQueue::main().exec_async(move || {
        let _ = ready.send(());
    });
    matches!(
        tokio::time::timeout(Duration::from_secs(1), result).await,
        Ok(Ok(()))
    )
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
pub fn inspect_active_item(_mtm: MainThreadMarker) -> Option<StatusItemSnapshot> {
    autoreleasepool(|_| {
        ITEMS.with(|items| {
            let items = items.borrow();
            let controller = items.values().next()?;
            assert_eq!(items.len(), 1, "more than one macOS menu bar item");
            let visible = controller.status_item.isVisible();
            let button = &controller.button;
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
pub fn activate_menu_item(_mtm: MainThreadMarker, index: isize) -> bool {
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
