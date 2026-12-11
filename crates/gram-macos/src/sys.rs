//! Native macOS Accessibility (`ApplicationServices`), Secure Event Input (`Carbon`),
//! and application identity (`AppKit` / `NSWorkspace`) FFI backend.
//!
//! All CoreFoundation pointers returned by Apple's Create/Copy APIs are immediately
//! wrapped in [`CFRetained<CFType>`] so retain counts and `CFRelease` are managed by RAII.

#![cfg(target_os = "macos")]

use std::{
    ffi::c_void,
    ptr::{self, NonNull},
};

use objc2::rc::autoreleasepool;
use objc2_app_kit::{NSApplicationActivationPolicy, NSRunningApplication, NSWorkspace};
use objc2_core_foundation::{
    CFBoolean, CFGetTypeID, CFRange, CFRetained, CFString, CFType, CFTypeID,
};

use crate::adapter::{AttrResult, AxBackend, RunningApp, Utf16Range};

type AXError = i32;
type AXValueType = u32;

const K_AX_ERROR_SUCCESS: AXError = 0;
const K_AX_ERROR_ATTRIBUTE_UNSUPPORTED: AXError = -25205;
const K_AX_ERROR_NOT_IMPLEMENTED: AXError = -25208;
const K_AX_ERROR_API_DISABLED: AXError = -25211;
const K_AX_ERROR_NO_VALUE: AXError = -25212;

const K_AX_VALUE_TYPE_CF_RANGE: AXValueType = 4;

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
        match element.copy_attribute("AXValue") {
            AttrResult::Value(cf) => match cf.downcast_ref::<CFString>() {
                Some(s) => AttrResult::Value(s.to_string()),
                None => AttrResult::Error,
            },
            AttrResult::Missing => AttrResult::Missing,
            AttrResult::Denied => AttrResult::Denied,
            AttrResult::Error => AttrResult::Error,
        }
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
        if range.location < 0
            || range.length < 0
            || range.location.checked_add(range.length).is_none()
        {
            return AttrResult::Error;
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
        let Some(nn) = NonNull::new(raw) else {
            return AttrResult::Error;
        };
        // SAFETY: `nn` is non-null and owned with +1 retain count from `AXValueCreate`;
        // `CFRetained::from_raw` takes ownership and releases it with `CFRelease` on drop.
        let ax_value = unsafe { CFRetained::from_raw(nn) };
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
}
