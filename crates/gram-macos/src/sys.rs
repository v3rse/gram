//! Native macOS Accessibility (`ApplicationServices`), Secure Event Input (`Carbon`),
//! and application identity (`AppKit` / `NSWorkspace`) FFI backend.
//!
//! All CoreFoundation pointers returned by Apple's Create/Copy APIs are immediately
//! wrapped in [`CFRetained<CFType>`] so retain counts and `CFRelease` are managed by RAII.

#![cfg(target_os = "macos")]

use std::{
    ffi::c_void,
    ptr::{self, NonNull},
    sync::{Mutex, mpsc},
    time::Duration,
};

use dispatch2::DispatchQueue;
use gram_core::platform::{PlatformError, PlatformResult, ScreenRect};
use objc2::{MainThreadMarker, rc::autoreleasepool, runtime::ProtocolObject};
use objc2_app_kit::{
    NSApplicationActivationPolicy, NSEvent, NSEventModifierFlags, NSPasteboard, NSPasteboardItem,
    NSPasteboardWriting, NSRunningApplication, NSScreen, NSWorkspace,
};
use objc2_core_foundation::{
    CFBoolean, CFDictionary, CFGetTypeID, CFNumber, CFRange, CFRetained, CFString, CFType,
    CFTypeID, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{
    CGDirectDisplayID, CGDisplayBounds, CGEvent, CGEventFlags, CGGetActiveDisplayList,
    CGMainDisplayID, CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo,
    CGWindowListOption, kCGNullWindowID, kCGWindowBounds, kCGWindowLayer, kCGWindowOwnerPID,
};
use objc2_foundation::{NSArray, NSData, NSRect, NSString};

use crate::{
    adapter::{AttrResult, AxBackend, EditorAccess, EditorKey, RunningApp, Utf16Range},
    geometry::{AppKitScreen, Displays},
    pasteboard::{Item, Pasteboard},
};

impl EditorAccess {
    fn name(self) -> &'static str {
        match self {
            Self::Enhanced => "AXEnhancedUserInterface",
            Self::Manual => "AXManualAccessibility",
        }
    }
}

type AXError = i32;
type AXValueType = u32;

const K_AX_ERROR_SUCCESS: AXError = 0;
const K_AX_ERROR_ATTRIBUTE_UNSUPPORTED: AXError = -25205;
const K_AX_ERROR_NOT_IMPLEMENTED: AXError = -25208;
const K_AX_ERROR_API_DISABLED: AXError = -25211;
const K_AX_ERROR_NO_VALUE: AXError = -25212;
const K_AX_ERROR_PARAMETERIZED_ATTRIBUTE_UNSUPPORTED: AXError = -25213;

const K_AX_VALUE_TYPE_CG_POINT: AXValueType = 1;
const K_AX_VALUE_TYPE_CG_SIZE: AXValueType = 2;
const K_AX_VALUE_TYPE_CG_RECT: AXValueType = 3;
const K_AX_VALUE_TYPE_CF_RANGE: AXValueType = 4;

/// How long a lookup off the main thread waits for AppKit's screen list before it uses the
/// last one it saw, or Core Graphics' frames without the menu bar and the Dock.
const SCREENS_TIMEOUT: Duration = Duration::from_millis(250);

/// Bound per-element Accessibility IPC so a hung application cannot stall the daemon.
const AX_IPC_TIMEOUT_SECS: f32 = 1.0;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXUIElementGetTypeID() -> CFTypeID;
    fn AXUIElementCreateApplication(pid: libc::pid_t) -> *mut CFType;
    fn AXUIElementSetMessagingTimeout(element: *const CFType, timeout_in_seconds: f32) -> AXError;
    fn AXUIElementGetPid(element: *const CFType, pid: *mut libc::pid_t) -> AXError;
    fn AXUIElementCopyAttributeValue(
        element: *const CFType,
        attribute: *const CFString,
        value: *mut *mut CFType,
    ) -> AXError;
    fn AXUIElementIsAttributeSettable(
        element: *const CFType,
        attribute: *const CFString,
        settable: *mut u8,
    ) -> AXError;
    fn AXUIElementCopyParameterizedAttributeValue(
        element: *const CFType,
        attribute: *const CFString,
        parameter: *const CFType,
        value: *mut *mut CFType,
    ) -> AXError;
    fn AXUIElementSetAttributeValue(
        element: *const CFType,
        attribute: *const CFString,
        value: *const CFType,
    ) -> AXError;
    fn AXValueCreate(value_type: AXValueType, value_ptr: *const c_void) -> *mut CFType;
    fn AXValueGetTypeID() -> CFTypeID;
    fn AXValueGetType(value: *const CFType) -> AXValueType;
    fn AXValueGetValue(value: *const CFType, value_type: AXValueType, value_ptr: *mut c_void)
    -> u8;
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}

/// Owned, type-checked `AXUIElementRef` backed by [`CFRetained<CFType>`].
///
/// Cloning retains via `CFRetain`; dropping releases via `CFRelease`; equality uses `CFEqual`.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct AxElement(CFRetained<CFType>);

// SAFETY: `AxElement` always holds a valid `AXUIElementRef` (verified via
// `CFGetTypeID == AXUIElementGetTypeID()` at construction). Apple's client-side
// `AXUIElementRef` handle is a Mach-port-backed CoreFoundation object safe to send and
// share across threads, and `AXUIElementSetMessagingTimeout` is called only once on a
// freshly owned handle before it is shared.
unsafe impl Send for AxElement {}
unsafe impl Sync for AxElement {}

impl AxElement {
    fn as_ptr(&self) -> *const CFType {
        CFRetained::as_ptr(&self.0).as_ptr()
    }

    fn for_application(pid: libc::pid_t) -> Option<Self> {
        // SAFETY: `AXUIElementCreateApplication` follows the CoreFoundation Create rule
        // and returns a +1 retained `AXUIElementRef` (or null on allocation failure).
        let raw = unsafe { AXUIElementCreateApplication(pid) };
        let nn = NonNull::new(raw)?;
        // SAFETY: `nn` is non-null and owned with +1 retain count from
        // `AXUIElementCreateApplication`; `CFRetained::from_raw` takes ownership and
        // releases it with `CFRelease` on drop.
        let cf = unsafe { CFRetained::from_raw(nn) };
        Self::from_cf_retained(cf)
    }

    fn from_cf_retained(cf: CFRetained<CFType>) -> Option<Self> {
        // SAFETY: `AXUIElementGetTypeID` is a pure runtime type-ID lookup with no preconditions.
        let expected_type_id = unsafe { AXUIElementGetTypeID() };
        if CFGetTypeID(Some(&cf)) != expected_type_id {
            return None;
        }
        // SAFETY: `cf` has been verified to be a valid, uniquely owned `AXUIElementRef`.
        let _ = unsafe {
            AXUIElementSetMessagingTimeout(CFRetained::as_ptr(&cf).as_ptr(), AX_IPC_TIMEOUT_SECS)
        };
        Some(Self(cf))
    }

    /// Wrap an element that Accessibility lends to a callback. The handle is shared with
    /// the framework, so its messaging timeout is left alone; the watch only compares it.
    pub(crate) fn from_borrowed(raw: *const CFType) -> Option<Self> {
        let nn = NonNull::new(raw.cast_mut())?;
        // SAFETY: `nn` is a live `CFTypeRef` lent for the duration of the callback;
        // `CFRetained::retain` adds the +1 that this wrapper releases on drop.
        let cf = unsafe { CFRetained::retain(nn) };
        // SAFETY: `AXUIElementGetTypeID` is a pure runtime type-ID lookup with no preconditions.
        let expected_type_id = unsafe { AXUIElementGetTypeID() };
        (CFGetTypeID(Some(&cf)) == expected_type_id).then_some(Self(cf))
    }

    pub(crate) fn application(pid: libc::pid_t) -> Option<Self> {
        Self::for_application(pid)
    }

    pub(crate) fn as_raw(&self) -> *const CFType {
        self.as_ptr()
    }

    fn copy_attribute(&self, name: &'static str) -> AttrResult<CFRetained<CFType>> {
        let attr = CFString::from_static_str(name);
        let mut raw: *mut CFType = ptr::null_mut();
        // SAFETY: `self.as_ptr()` is a valid retained `AXUIElementRef`, `attr` stays alive
        // for the entire call, and `raw` is an initialized stack out-pointer.
        let err = unsafe {
            AXUIElementCopyAttributeValue(
                self.as_ptr(),
                CFRetained::as_ptr(&attr).as_ptr(),
                &mut raw,
            )
        };
        match err {
            K_AX_ERROR_SUCCESS => {
                let Some(nn) = NonNull::new(raw) else {
                    return AttrResult::Missing;
                };
                // SAFETY: Per the CoreFoundation Copy rule, `AXUIElementCopyAttributeValue`
                // transfers +1 ownership of a non-null `CFTypeRef` on `kAXErrorSuccess`.
                // `CFRetained::from_raw` takes ownership and calls `CFRelease` on drop.
                AttrResult::Value(unsafe { CFRetained::from_raw(nn) })
            }
            K_AX_ERROR_API_DISABLED => AttrResult::Denied,
            K_AX_ERROR_NO_VALUE | K_AX_ERROR_ATTRIBUTE_UNSUPPORTED | K_AX_ERROR_NOT_IMPLEMENTED => {
                AttrResult::Missing
            }
            _ => AttrResult::Error,
        }
    }
    fn copy_parameterized(
        &self,
        name: &'static str,
        parameter: &CFType,
    ) -> AttrResult<CFRetained<CFType>> {
        let attr = CFString::from_static_str(name);
        let mut raw: *mut CFType = ptr::null_mut();
        // SAFETY: `self.as_ptr()` is a valid retained `AXUIElementRef`, `attr` and
        // `parameter` stay alive for the entire call, and `raw` is an initialized stack
        // out-pointer. The parameter is borrowed, not consumed.
        let err = unsafe {
            AXUIElementCopyParameterizedAttributeValue(
                self.as_ptr(),
                CFRetained::as_ptr(&attr).as_ptr(),
                ptr::from_ref(parameter),
                &mut raw,
            )
        };
        match err {
            K_AX_ERROR_SUCCESS => match NonNull::new(raw) {
                // SAFETY: Copy rule: +1 ownership of a non-null `CFTypeRef` on success.
                Some(nn) => AttrResult::Value(unsafe { CFRetained::from_raw(nn) }),
                None => AttrResult::Missing,
            },
            K_AX_ERROR_API_DISABLED => AttrResult::Denied,
            K_AX_ERROR_NO_VALUE
            | K_AX_ERROR_ATTRIBUTE_UNSUPPORTED
            | K_AX_ERROR_PARAMETERIZED_ATTRIBUTE_UNSUPPORTED
            | K_AX_ERROR_NOT_IMPLEMENTED => AttrResult::Missing,
            _ => AttrResult::Error,
        }
    }

    fn is_attribute_settable(&self, name: &'static str) -> AttrResult<bool> {
        let attr = CFString::from_static_str(name);
        let mut settable: u8 = 0;
        // SAFETY: `self.as_ptr()` is a valid retained `AXUIElementRef`, `attr` stays
        // alive across the call, and `&mut settable` is a valid writable `Boolean` out-pointer.
        let err = unsafe {
            AXUIElementIsAttributeSettable(
                self.as_ptr(),
                CFRetained::as_ptr(&attr).as_ptr(),
                &mut settable,
            )
        };
        match err {
            K_AX_ERROR_SUCCESS => AttrResult::Value(settable != 0),
            K_AX_ERROR_API_DISABLED => AttrResult::Denied,
            K_AX_ERROR_NO_VALUE | K_AX_ERROR_ATTRIBUTE_UNSUPPORTED | K_AX_ERROR_NOT_IMPLEMENTED => {
                AttrResult::Missing
            }
            _ => AttrResult::Error,
        }
    }

    fn set_attribute(&self, name: &'static str, value: &CFType) -> AttrResult<()> {
        let attr = CFString::from_static_str(name);
        // SAFETY: `self.as_ptr()` is a valid retained `AXUIElementRef`, `attr` stays alive
        // for the entire call, and `value` is a valid borrowed `CFTypeRef`. Per Apple's
        // CoreFoundation ownership rules, `AXUIElementSetAttributeValue` does not take
        // ownership of any argument.
        let err = unsafe {
            AXUIElementSetAttributeValue(
                self.as_ptr(),
                CFRetained::as_ptr(&attr).as_ptr(),
                ptr::from_ref(value),
            )
        };
        match err {
            K_AX_ERROR_SUCCESS => AttrResult::Value(()),
            K_AX_ERROR_API_DISABLED => AttrResult::Denied,
            K_AX_ERROR_NO_VALUE | K_AX_ERROR_ATTRIBUTE_UNSUPPORTED | K_AX_ERROR_NOT_IMPLEMENTED => {
                AttrResult::Missing
            }
            _ => AttrResult::Error,
        }
    }
}

/// Read a typed `AXValue` (`CGPoint`, `CGSize`, `CGRect`, `CFRange`) into `out`.
fn ax_value<T>(cf: &CFType, value_type: AXValueType, mut out: T) -> Option<T> {
    // SAFETY: `AXValueGetTypeID` is a pure runtime type-ID lookup.
    if CFGetTypeID(Some(cf)) != unsafe { AXValueGetTypeID() } {
        return None;
    }
    let ptr = ptr::from_ref(cf);
    // SAFETY: `cf` is a verified `AXValueRef`.
    if unsafe { AXValueGetType(ptr) } != value_type {
        return None;
    }
    // SAFETY: `ptr` is an `AXValueRef` of `value_type`, and every caller passes the C type
    // that `value_type` names, so `out` is properly sized, aligned and writable.
    let ok = unsafe { AXValueGetValue(ptr, value_type, ptr::from_mut(&mut out).cast()) };
    (ok != 0).then_some(out)
}

fn ax_range(range: Utf16Range) -> Option<CFRetained<CFType>> {
    if range.location < 0 || range.length < 0 || range.location.checked_add(range.length).is_none()
    {
        return None;
    }
    let cf_range = CFRange {
        location: range.location,
        length: range.length,
    };
    // SAFETY: `AXValueCreate` reads `sizeof(CFRange)` bytes from `&cf_range` for
    // `kAXValueTypeCFRange` and follows the CoreFoundation Create rule, returning a +1
    // owned `AXValueRef` (or null on allocation failure).
    let raw = unsafe {
        AXValueCreate(
            K_AX_VALUE_TYPE_CF_RANGE,
            ptr::from_ref(&cf_range).cast::<c_void>(),
        )
    };
    let nn = NonNull::new(raw)?;
    // SAFETY: `nn` is non-null and owned with +1 retain count from `AXValueCreate`;
    // `CFRetained::from_raw` takes ownership and releases it with `CFRelease` on drop.
    Some(unsafe { CFRetained::from_raw(nn) })
}

fn attr_string(result: AttrResult<CFRetained<CFType>>) -> AttrResult<String> {
    match result {
        AttrResult::Value(cf) => match cf.downcast_ref::<CFString>() {
            Some(s) => AttrResult::Value(s.to_string()),
            None => AttrResult::Error,
        },
        AttrResult::Missing => AttrResult::Missing,
        AttrResult::Denied => AttrResult::Denied,
        AttrResult::Error => AttrResult::Error,
    }
}

fn attr_value<T>(
    result: AttrResult<CFRetained<CFType>>,
    value_type: AXValueType,
    zero: T,
) -> AttrResult<T> {
    match result {
        AttrResult::Value(cf) => match ax_value(&cf, value_type, zero) {
            Some(value) => AttrResult::Value(value),
            None => AttrResult::Error,
        },
        AttrResult::Missing => AttrResult::Missing,
        AttrResult::Denied => AttrResult::Denied,
        AttrResult::Error => AttrResult::Error,
    }
}

fn screen_rect(rect: CGRect) -> ScreenRect {
    ScreenRect {
        x: rect.origin.x,
        y: rect.origin.y,
        width: rect.size.width,
        height: rect.size.height,
    }
}

fn zero_rect() -> CGRect {
    CGRect {
        origin: CGPoint { x: 0.0, y: 0.0 },
        size: CGSize {
            width: 0.0,
            height: 0.0,
        },
    }
}

/// A number from a window-server dictionary.
///
/// # Safety
///
/// `dict` must be a dictionary from `CGWindowListCopyWindowInfo`.
unsafe fn dict_number(dict: &CFDictionary, key: &CFString) -> Option<i64> {
    // SAFETY: the window list's dictionaries map `CFString` keys to CF objects; the value
    // is borrowed (Get rule) and only used while `dict` is alive.
    let value = unsafe { dict.value(ptr::from_ref(key).cast()) }.cast::<CFType>();
    // SAFETY: a non-null value from the dictionary is a live `CFTypeRef`.
    let value = unsafe { value.as_ref() }?;
    value.downcast_ref::<CFNumber>()?.as_i64()
}

/// The first normal (layer 0) on-screen window of `pid`, front to back.
fn window_server_bounds(pid: i32) -> Option<ScreenRect> {
    let options =
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let windows = CGWindowListCopyWindowInfo(options, kCGNullWindowID)?;
    // SAFETY: the `kCGWindow*` keys are immutable framework constants.
    let (owner_key, layer_key, bounds_key) =
        unsafe { (kCGWindowOwnerPID, kCGWindowLayer, kCGWindowBounds) };
    (0..windows.count()).find_map(|index| {
        // SAFETY: `index` is below the array's count. Each value is a `CFDictionary`
        // borrowed from `windows`, which outlives this closure.
        let dict = unsafe { windows.value_at_index(index) }.cast::<CFType>();
        // SAFETY: a non-null array value is a live `CFTypeRef`.
        let dict = unsafe { dict.as_ref() }?.downcast_ref::<CFDictionary>()?;
        // SAFETY: `dict` comes from `CGWindowListCopyWindowInfo`.
        let owner = unsafe { dict_number(dict, owner_key) }?;
        // SAFETY: as above.
        let layer = unsafe { dict_number(dict, layer_key) }?;
        if owner != i64::from(pid) || layer != 0 {
            return None;
        }
        // SAFETY: `kCGWindowBounds` maps to a borrowed `CFDictionary` describing a rect.
        let bounds = unsafe { dict.value(ptr::from_ref(bounds_key).cast()) }.cast::<CFType>();
        // SAFETY: a non-null value is a live `CFTypeRef`.
        let bounds = unsafe { bounds.as_ref() }?.downcast_ref::<CFDictionary>()?;
        let mut rect = zero_rect();
        // SAFETY: `bounds` is a rect dictionary and `rect` is writable `CGRect` storage.
        unsafe { CGRectMakeWithDictionaryRepresentation(Some(bounds), &mut rect) }
            .then(|| screen_rect(rect))
    })
}

fn appkit_rect(rect: NSRect) -> [f64; 4] {
    [
        rect.origin.x,
        rect.origin.y,
        rect.size.width,
        rect.size.height,
    ]
}

/// `NSScreen.screens` and the index of `NSScreen.mainScreen`. AppKit, so main thread only.
fn appkit_screens(mtm: MainThreadMarker) -> Option<Displays> {
    autoreleasepool(|_| {
        let screens = NSScreen::screens(mtm);
        let main = NSScreen::mainScreen(mtm).map(|main| main.frame());
        let raw: Vec<AppKitScreen> = screens
            .iter()
            .map(|screen| AppKitScreen {
                frame: appkit_rect(screen.frame()),
                visible_frame: appkit_rect(screen.visibleFrame()),
            })
            .collect();
        let focused = main.and_then(|main| {
            screens
                .iter()
                .position(|screen| appkit_rect(screen.frame()) == appkit_rect(main))
        });
        Displays::from_appkit(&raw, focused)
    })
}

/// Core Graphics frames, main display first. Thread-safe, but blind to the menu bar and
/// the Dock.
fn core_graphics_screens() -> Option<Displays> {
    let mut ids: [CGDirectDisplayID; 16] = [0; 16];
    let mut count: u32 = 0;
    // SAFETY: `ids` holds 16 writable display IDs and `count` is a writable `u32`.
    let error = unsafe { CGGetActiveDisplayList(16, ids.as_mut_ptr(), &mut count) };
    if error.0 != 0 {
        return None;
    }
    let main = CGMainDisplayID();
    let mut ids = ids[..(count as usize).min(16)].to_vec();
    ids.sort_by_key(|id| *id != main);
    let frames: Vec<ScreenRect> = ids
        .into_iter()
        .map(|id| screen_rect(CGDisplayBounds(id)))
        .collect();
    Displays::from_frames(&frames)
}

/// The last AppKit screen list, for lookups made while the main thread is busy.
static LAST_SCREENS: Mutex<Option<Displays>> = Mutex::new(None);

/// AppKit's screens, read on the main thread. Off it, ask the main queue and wait up to
/// [`SCREENS_TIMEOUT`], so a busy or absent main run loop (a headless test) never hangs
/// the caller; then use the last list seen, then Core Graphics.
fn current_screens() -> Option<Displays> {
    let remember = |displays: Option<Displays>| {
        if let Some(displays) = &displays {
            *LAST_SCREENS.lock().unwrap_or_else(|e| e.into_inner()) = Some(displays.clone());
        }
        displays
    };
    if let Some(mtm) = MainThreadMarker::new() {
        return remember(appkit_screens(mtm)).or_else(core_graphics_screens);
    }
    let (sender, receiver) = mpsc::sync_channel(1);
    DispatchQueue::main().exec_async(move || {
        if let Some(mtm) = MainThreadMarker::new() {
            // The caller may have given up; a closed channel is fine.
            let _ = sender.send(appkit_screens(mtm));
        }
    });
    match receiver.recv_timeout(SCREENS_TIMEOUT) {
        Ok(Some(displays)) => remember(Some(displays)),
        Ok(None) | Err(_) => LAST_SCREENS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .or_else(core_graphics_screens),
    }
}

fn running_app_info(app: &NSRunningApplication) -> RunningApp {
    let pid = app.processIdentifier();
    let bundle_id = app.bundleIdentifier().map(|s| s.to_string());
    let localized_name = app.localizedName().map(|s| s.to_string());
    let executable_name = app
        .executableURL()
        .and_then(|url| url.lastPathComponent())
        .map(|s| s.to_string());
    let regular = app.activationPolicy() == NSApplicationActivationPolicy::Regular;
    RunningApp {
        pid,
        bundle_id,
        localized_name,
        executable_name,
        regular,
    }
}

/// Real macOS Accessibility and AppKit workspace backend.
#[derive(Clone, Copy, Default)]
pub struct SysBackend;

impl SysBackend {
    pub fn is_process_trusted() -> bool {
        // SAFETY: `AXIsProcessTrusted` takes no arguments and has no memory preconditions.
        unsafe { AXIsProcessTrusted() != 0 }
    }

    pub fn is_secure_event_input_enabled() -> bool {
        // SAFETY: `IsSecureEventInputEnabled` takes no arguments and has no memory preconditions.
        unsafe { IsSecureEventInputEnabled() != 0 }
    }
}

impl Pasteboard for SysBackend {
    fn change_count(&self) -> isize {
        autoreleasepool(|_| NSPasteboard::generalPasteboard().changeCount())
    }

    fn items(&self) -> PlatformResult<Vec<Item>> {
        autoreleasepool(|_| {
            let board = NSPasteboard::generalPasteboard();
            // An inaccessible board is not evidence that the user copied nothing.
            let items = board.pasteboardItems().ok_or(PlatformError::Unavailable)?;
            let mut saved = Vec::with_capacity(items.len());
            for item in items.iter() {
                let mut representations = Vec::new();
                for ty in item.types().iter() {
                    let bytes = item.dataForType(&ty).ok_or(PlatformError::Unavailable)?;
                    representations.push((ty.to_string(), bytes.to_vec()));
                }
                if representations.is_empty() {
                    return Err(PlatformError::Unavailable);
                }
                saved.push(representations);
            }
            Ok(saved)
        })
    }

    fn clear(&self) -> isize {
        autoreleasepool(|_| NSPasteboard::generalPasteboard().clearContents())
    }

    fn write(&self, owner: isize, items: &[Item]) -> PlatformResult<()> {
        autoreleasepool(|_| {
            let mut objects = Vec::with_capacity(items.len());
            for representations in items {
                let item = NSPasteboardItem::new();
                for (ty, bytes) in representations {
                    if !item.setData_forType(&NSData::with_bytes(bytes), &NSString::from_str(ty)) {
                        return Err(PlatformError::Unavailable);
                    }
                }
                objects.push(ProtocolObject::<dyn NSPasteboardWriting>::from_retained(
                    item,
                ));
            }
            let objects = NSArray::from_retained_slice(&objects);
            let board = NSPasteboard::generalPasteboard();
            if board.changeCount() != owner || !board.writeObjects(&objects) {
                return Err(PlatformError::Unavailable);
            }
            Ok(())
        })
    }
}

// As for Cmd+Z capture, use the active layout's Command equivalent. Resolve
// once so a layout switch cannot give the two halves different keycodes.
fn paste_keycode() -> u16 {
    autoreleasepool(|_| {
        let v = NSString::from_str("v");
        let upper = NSString::from_str("V");
        crate::pasteboard::resolve_paste_key(|&code| {
            let Some(event) = CGEvent::new_keyboard_event(None, code, true) else {
                return false;
            };
            CGEvent::set_flags(Some(&event), CGEventFlags::MaskCommand);
            NSEvent::eventWithCGEvent(&event)
                .and_then(|event| {
                    event.charactersByApplyingModifiers(NSEventModifierFlags::Command)
                })
                .is_some_and(|key| *key == *v || *key == *upper)
        })
    })
}

fn editor_key(
    key: EditorKey<'_>,
    down: bool,
    paste_code: u16,
) -> PlatformResult<CFRetained<CGEvent>> {
    // Never send plain Return. In a chat composer it can submit the draft.
    let (code, flags) = match key {
        EditorKey::ShiftLeft => (0x7b, CGEventFlags::MaskShift),
        EditorKey::ShiftRight => (0x7c, CGEventFlags::MaskShift),
        EditorKey::ShiftOptionUp => (0x7e, CGEventFlags::MaskShift | CGEventFlags::MaskAlternate),
        EditorKey::Paste(_) => (paste_code, CGEventFlags::MaskCommand),
        EditorKey::Backspace => (0x33, CGEventFlags::empty()),
        EditorKey::Text(_) => (0, CGEventFlags::empty()),
    };
    let event = CGEvent::new_keyboard_event(None, code, down).ok_or(PlatformError::Unavailable)?;
    CGEvent::set_flags(Some(&event), flags);
    if CGEvent::flags(Some(&event)) != flags {
        return Err(PlatformError::Unavailable);
    }
    if let EditorKey::Text(units) = key {
        // SAFETY: units is a live slice with exactly the supplied UTF-16 length.
        unsafe {
            CGEvent::keyboard_set_unicode_string(Some(&event), units.len() as _, units.as_ptr())
        };
    }
    Ok(event)
}

impl AxBackend for SysBackend {
    type Element = AxElement;

    fn is_trusted(&self) -> bool {
        Self::is_process_trusted()
    }

    fn is_secure_input_enabled(&self) -> bool {
        Self::is_secure_event_input_enabled()
    }

    fn frontmost_app(&self) -> Option<RunningApp> {
        autoreleasepool(|_| {
            let workspace = NSWorkspace::sharedWorkspace();
            workspace
                .frontmostApplication()
                .map(|app| running_app_info(&app))
        })
    }

    fn running_apps(&self) -> Vec<RunningApp> {
        autoreleasepool(|_| {
            let workspace = NSWorkspace::sharedWorkspace();
            workspace
                .runningApplications()
                .iter()
                .map(|app| running_app_info(&app))
                .collect()
        })
    }

    fn focused_element(&self, pid: i32) -> AttrResult<AxElement> {
        let Some(app_element) = AxElement::for_application(pid) else {
            return AttrResult::Error;
        };
        match app_element.copy_attribute("AXFocusedUIElement") {
            AttrResult::Value(cf) => match AxElement::from_cf_retained(cf) {
                Some(element) => AttrResult::Value(element),
                None => AttrResult::Error,
            },
            AttrResult::Missing => AttrResult::Missing,
            AttrResult::Denied => AttrResult::Denied,
            AttrResult::Error => AttrResult::Error,
        }
    }

    fn application_element(&self, pid: i32) -> Option<AxElement> {
        AxElement::application(pid)
    }

    fn editor_access(&self, app: &AxElement, attribute: EditorAccess) -> AttrResult<bool> {
        match app.copy_attribute(attribute.name()) {
            AttrResult::Value(cf) => match cf.downcast_ref::<CFBoolean>() {
                Some(flag) => AttrResult::Value(flag.as_bool()),
                None => AttrResult::Error,
            },
            AttrResult::Missing => AttrResult::Missing,
            AttrResult::Denied => AttrResult::Denied,
            AttrResult::Error => AttrResult::Error,
        }
    }

    fn set_editor_access(
        &self,
        app: &AxElement,
        attribute: EditorAccess,
        enabled: bool,
    ) -> AttrResult<()> {
        app.set_attribute(attribute.name(), CFBoolean::new(enabled).as_ref())
    }

    fn pasteboard(&self) -> PlatformResult<&dyn Pasteboard> {
        Ok(self)
    }

    fn post_editor_key(
        &self,
        pid: i32,
        element: &AxElement,
        key: EditorKey<'_>,
    ) -> PlatformResult<()> {
        let paste_code = if matches!(key, EditorKey::Paste(_)) {
            paste_keycode()
        } else {
            0
        };
        let down = editor_key(key, true, paste_code)?;
        let up = editor_key(key, false, paste_code)?;

        if !matches!(self.focused_element(pid), AttrResult::Value(focused) if focused == *element)
            || !self.frontmost_app().is_some_and(|app| app.pid == pid)
        {
            return Err(PlatformError::Changed);
        }
        if self.is_secure_input_enabled() || !self.is_trusted() {
            return Err(PlatformError::AccessDenied);
        }
        if let EditorKey::Paste(owner) = key
            && self.change_count() != owner
        {
            return Err(PlatformError::Unavailable);
        }
        CGEvent::post_to_pid(pid, Some(&down));
        CGEvent::post_to_pid(pid, Some(&up));
        Ok(())
    }

    fn element_pid(&self, element: &AxElement) -> AttrResult<i32> {
        let mut pid: libc::pid_t = 0;
        // SAFETY: `element.as_ptr()` is a valid retained `AXUIElementRef` and `&mut pid`
        // points to valid writable stack memory.
        let err = unsafe { AXUIElementGetPid(element.as_ptr(), &mut pid) };
        match err {
            K_AX_ERROR_SUCCESS => AttrResult::Value(pid),
            K_AX_ERROR_API_DISABLED => AttrResult::Denied,
            K_AX_ERROR_NO_VALUE | K_AX_ERROR_ATTRIBUTE_UNSUPPORTED | K_AX_ERROR_NOT_IMPLEMENTED => {
                AttrResult::Missing
            }
            _ => AttrResult::Error,
        }
    }

    fn elements_equal(&self, a: &AxElement, b: &AxElement) -> bool {
        a == b
    }

    fn role(&self, element: &AxElement) -> AttrResult<String> {
        match element.copy_attribute("AXRole") {
            AttrResult::Value(cf) => match cf.downcast_ref::<CFString>() {
                Some(s) => AttrResult::Value(s.to_string()),
                None => AttrResult::Error,
            },
            AttrResult::Missing => AttrResult::Missing,
            AttrResult::Denied => AttrResult::Denied,
            AttrResult::Error => AttrResult::Error,
        }
    }

    fn subrole(&self, element: &AxElement) -> AttrResult<String> {
        match element.copy_attribute("AXSubrole") {
            AttrResult::Value(cf) => match cf.downcast_ref::<CFString>() {
                Some(s) => AttrResult::Value(s.to_string()),
                None => AttrResult::Error,
            },
            AttrResult::Missing => AttrResult::Missing,
            AttrResult::Denied => AttrResult::Denied,
            AttrResult::Error => AttrResult::Error,
        }
    }

    fn parent(&self, element: &AxElement) -> AttrResult<AxElement> {
        match element.copy_attribute("AXParent") {
            AttrResult::Value(cf) => match AxElement::from_cf_retained(cf) {
                Some(parent) => AttrResult::Value(parent),
                None => AttrResult::Error,
            },
            AttrResult::Missing => AttrResult::Missing,
            AttrResult::Denied => AttrResult::Denied,
            AttrResult::Error => AttrResult::Error,
        }
    }

    fn enabled(&self, element: &AxElement) -> AttrResult<bool> {
        match element.copy_attribute("AXEnabled") {
            AttrResult::Value(cf) => match cf.downcast_ref::<CFBoolean>() {
                Some(flag) => AttrResult::Value(flag.as_bool()),
                None => AttrResult::Error,
            },
            AttrResult::Missing => AttrResult::Missing,
            AttrResult::Denied => AttrResult::Denied,
            AttrResult::Error => AttrResult::Error,
        }
    }

    fn is_value_settable(&self, element: &AxElement) -> AttrResult<bool> {
        element.is_attribute_settable("AXValue")
    }

    fn is_selected_text_range_settable(&self, element: &AxElement) -> AttrResult<bool> {
        element.is_attribute_settable("AXSelectedTextRange")
    }

    fn is_selected_text_settable(&self, element: &AxElement) -> AttrResult<bool> {
        element.is_attribute_settable("AXSelectedText")
    }

    fn value_string(&self, element: &AxElement) -> AttrResult<String> {
        attr_string(element.copy_attribute("AXValue"))
    }

    fn selected_text(&self, element: &AxElement) -> AttrResult<String> {
        attr_string(element.copy_attribute("AXSelectedText"))
    }

    fn string_for_range(&self, element: &AxElement, range: Utf16Range) -> AttrResult<String> {
        let Some(parameter) = ax_range(range) else {
            return AttrResult::Error;
        };
        attr_string(element.copy_parameterized("AXStringForRange", &parameter))
    }

    fn selected_text_range(&self, element: &AxElement) -> AttrResult<Utf16Range> {
        match element.copy_attribute("AXSelectedTextRange") {
            AttrResult::Value(cf) => {
                // SAFETY: `AXValueGetTypeID` is a pure runtime type-ID lookup.
                let ax_value_type_id = unsafe { AXValueGetTypeID() };
                if CFGetTypeID(Some(&cf)) != ax_value_type_id {
                    return AttrResult::Error;
                }
                let ptr = CFRetained::as_ptr(&cf).as_ptr();
                // SAFETY: `cf` has been verified to have type ID `AXValueGetTypeID()`.
                if unsafe { AXValueGetType(ptr) } != K_AX_VALUE_TYPE_CF_RANGE {
                    return AttrResult::Error;
                }
                let mut range = CFRange {
                    location: 0,
                    length: 0,
                };
                // SAFETY: `ptr` is a verified `AXValueRef` of type `kAXValueTypeCFRange`,
                // and `&mut range` points to properly aligned, writable `CFRange` storage.
                let ok = unsafe {
                    AXValueGetValue(
                        ptr,
                        K_AX_VALUE_TYPE_CF_RANGE,
                        (&mut range as *mut CFRange).cast::<c_void>(),
                    )
                };
                if ok != 0 {
                    AttrResult::Value(Utf16Range {
                        location: range.location,
                        length: range.length,
                    })
                } else {
                    AttrResult::Error
                }
            }
            AttrResult::Missing => AttrResult::Missing,
            AttrResult::Denied => AttrResult::Denied,
            AttrResult::Error => AttrResult::Error,
        }
    }

    fn set_selected_text_range(&self, element: &AxElement, range: Utf16Range) -> AttrResult<()> {
        let Some(ax_value) = ax_range(range) else {
            return AttrResult::Error;
        };
        element.set_attribute("AXSelectedTextRange", &ax_value)
    }

    fn set_selected_text(&self, element: &AxElement, text: &str) -> AttrResult<()> {
        let value = CFString::from_str(text);
        element.set_attribute("AXSelectedText", value.as_ref())
    }

    fn set_value_string(&self, element: &AxElement, text: &str) -> AttrResult<()> {
        let value = CFString::from_str(text);
        element.set_attribute("AXValue", value.as_ref())
    }

    fn frame(&self, element: &AxElement) -> AttrResult<ScreenRect> {
        let origin = attr_value(
            element.copy_attribute("AXPosition"),
            K_AX_VALUE_TYPE_CG_POINT,
            CGPoint { x: 0.0, y: 0.0 },
        );
        let size = attr_value(
            element.copy_attribute("AXSize"),
            K_AX_VALUE_TYPE_CG_SIZE,
            CGSize {
                width: 0.0,
                height: 0.0,
            },
        );
        match (origin, size) {
            (AttrResult::Value(origin), AttrResult::Value(size)) => {
                AttrResult::Value(screen_rect(CGRect { origin, size }))
            }
            (AttrResult::Denied, _) | (_, AttrResult::Denied) => AttrResult::Denied,
            (AttrResult::Error, _) | (_, AttrResult::Error) => AttrResult::Error,
            _ => AttrResult::Missing,
        }
    }

    fn window(&self, element: &AxElement) -> AttrResult<AxElement> {
        match element.copy_attribute("AXWindow") {
            AttrResult::Value(cf) => match AxElement::from_cf_retained(cf) {
                Some(window) => AttrResult::Value(window),
                None => AttrResult::Error,
            },
            AttrResult::Missing => AttrResult::Missing,
            AttrResult::Denied => AttrResult::Denied,
            AttrResult::Error => AttrResult::Error,
        }
    }

    fn bounds_for_range(&self, element: &AxElement, range: Utf16Range) -> AttrResult<ScreenRect> {
        let Some(parameter) = ax_range(range) else {
            return AttrResult::Error;
        };
        match attr_value(
            element.copy_parameterized("AXBoundsForRange", &parameter),
            K_AX_VALUE_TYPE_CG_RECT,
            zero_rect(),
        ) {
            AttrResult::Value(rect) => AttrResult::Value(screen_rect(rect)),
            AttrResult::Missing => AttrResult::Missing,
            AttrResult::Denied => AttrResult::Denied,
            AttrResult::Error => AttrResult::Error,
        }
    }

    fn front_window_bounds(&self, pid: i32) -> Option<ScreenRect> {
        window_server_bounds(pid)
    }

    fn displays(&self) -> Option<Displays> {
        current_screens()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_navigation_and_paste_have_exact_modifiers_on_both_events() {
        use objc2_core_graphics::CGEventField;

        for (key, code, flags) in [
            (EditorKey::Paste(1), 0x0b, CGEventFlags::MaskCommand),
            (EditorKey::ShiftLeft, 0x7b, CGEventFlags::MaskShift),
            (EditorKey::ShiftRight, 0x7c, CGEventFlags::MaskShift),
            (
                EditorKey::ShiftOptionUp,
                0x7e,
                CGEventFlags::MaskShift | CGEventFlags::MaskAlternate,
            ),
        ] {
            for down in [true, false] {
                let event = editor_key(key, down, 0x0b).unwrap();
                assert_eq!(
                    CGEvent::integer_value_field(Some(&event), CGEventField::KeyboardEventKeycode),
                    code
                );
                assert_eq!(CGEvent::flags(Some(&event)), flags);
            }
        }
    }

    #[test]
    fn editor_key_pairs_carry_exact_unicode_without_modifiers() {
        // Inspect local events only. Never post to the desktop.
        for text in [
            "I",
            "'",
            "’",
            "😀",
            "I've",
            "I’ve",
            "working",
            "every time",
            "abcdefghijklmnopqr😀",
        ] {
            let units: Vec<_> = text.encode_utf16().collect();
            for down in [true, false] {
                let event = editor_key(EditorKey::Text(&units), down, 0).unwrap();
                assert!(CGEvent::flags(Some(&event)).is_empty());
                let mut actual = [0; crate::write::MAX_KEY_UNITS];
                let mut len = 0;
                // SAFETY: Both out pointers are valid for the supplied capacity.
                unsafe {
                    CGEvent::keyboard_get_unicode_string(
                        Some(&event),
                        actual.len() as _,
                        &mut len,
                        actual.as_mut_ptr(),
                    );
                }
                assert_eq!(&actual[..len as usize], units.as_slice());
            }
        }
    }
}
