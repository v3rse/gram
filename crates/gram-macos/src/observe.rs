//! The native side of the focus watch: one thread that runs its own `CFRunLoop` and keeps
//! an `AXObserver` on the frontmost app.
//!
//! Every Accessibility object the watch creates is created, used and released on this
//! thread, and its callbacks run only while this thread turns its run loop, so a callback
//! can never outlive the context it points at. The thread turns the loop in short slices;
//! between them it checks the frontmost app through `NSWorkspace` (no Accessibility call)
//! and stops once every stream is closed. [`WatchHub`] holds the rules; this file only
//! translates notifications.

#![cfg(target_os = "macos")]

use std::{
    cell::Cell,
    ffi::c_void,
    ptr::{self, NonNull},
    thread,
    time::Duration,
};

use futures::StreamExt;
use gram_core::{
    Invalidation,
    platform::{EventStream, PlatformError, PlatformResult},
};
use objc2::rc::autoreleasepool;
use objc2_core_foundation::{
    CFRetained, CFRunLoop, CFRunLoopRunResult, CFRunLoopSource, CFString, CFType,
    kCFRunLoopDefaultMode,
};

use crate::{
    adapter::{AttrResult, AxBackend},
    sys::{AxElement, SysBackend},
    watch::{AxEvent, WatchHub},
};

/// How long one run-loop slice lasts. It bounds how late an app switch or a closed stream
/// is noticed.
const SLICE: Duration = Duration::from_millis(200);
/// Slices between attempts to observe an app that refused (no permission yet, or busy).
const RETRY_SLICES: u32 = 5;

const FOCUS_CHANGED: &str = "AXFocusedUIElementChanged";
const WINDOW_CHANGED: &str = "AXFocusedWindowChanged";
const VALUE_CHANGED: &str = "AXValueChanged";
const NOTIFICATIONS: [&str; 3] = [FOCUS_CHANGED, WINDOW_CHANGED, VALUE_CHANGED];

const K_AX_ERROR_SUCCESS: i32 = 0;

type AXObserverCallback = unsafe extern "C" fn(
    observer: *mut CFType,
    element: *const CFType,
    notification: *const CFString,
    refcon: *mut c_void,
);

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXObserverCreate(
        application: libc::pid_t,
        callback: AXObserverCallback,
        out_observer: *mut *mut CFType,
    ) -> i32;
    fn AXObserverAddNotification(
        observer: *const CFType,
        element: *const CFType,
        notification: *const CFString,
        refcon: *mut c_void,
    ) -> i32;
    fn AXObserverRemoveNotification(
        observer: *const CFType,
        element: *const CFType,
        notification: *const CFString,
    ) -> i32;
    fn AXObserverGetRunLoopSource(observer: *const CFType) -> *mut CFRunLoopSource;
}

/// Open a watch stream, starting the observer thread for the first one.
pub(crate) fn watch(hub: &WatchHub<AxElement>) -> PlatformResult<EventStream<Invalidation>> {
    let (stream, start) = hub.subscribe();
    if start {
        let thread_hub = hub.clone();
        let spawned = thread::Builder::new()
            .name("gram-ax-watch".into())
            .spawn(move || run(&thread_hub, SysBackend));
        if spawned.is_err() {
            hub.start_failed();
            return Err(PlatformError::Unavailable);
        }
    }
    Ok(stream.boxed())
}

fn run(hub: &WatchHub<AxElement>, backend: SysBackend) {
    let mut observed: Option<Observed> = None;
    // `None` until the first look; then the frontmost app's PID, if any.
    let mut looked: Option<Option<i32>> = None;
    let mut retry = 0;
    while !hub.should_stop() {
        let pid = backend
            .frontmost_app()
            .map(|app| app.pid)
            .filter(|pid| *pid > 0);
        let retry_due = observed.is_none() && pid.is_some() && retry == 0;
        if looked != Some(pid) || retry_due {
            // Stop the old observer before the new one counts.
            drop(observed.take());
            observed = pid.and_then(|pid| Observed::start(pid, hub, backend));
            if observed.is_none() {
                // Record the app even when it cannot be observed. A retry for the same app
                // starts a new generation and clears the tracked element, which is safe:
                // without an observer no notification can arrive, and a successful start
                // seeds the element again.
                hub.observe(pid, None);
            }
            looked = Some(pid);
            retry = RETRY_SLICES;
        }
        retry = retry.saturating_sub(1);
        // SAFETY: `kCFRunLoopDefaultMode` is an immutable framework constant.
        let mode = unsafe { kCFRunLoopDefaultMode };
        let result = autoreleasepool(|_| CFRunLoop::run_in_mode(mode, SLICE.as_secs_f64(), false));
        // With no observer the loop has no source and returns at once.
        if result == CFRunLoopRunResult::Finished {
            thread::sleep(SLICE);
        }
    }
    drop(observed);
}

/// What a callback needs. Read only through shared references on the observer thread.
struct Context {
    hub: WatchHub<AxElement>,
    backend: SysBackend,
    pid: i32,
    generation: Cell<u64>,
}

/// An `AXObserver` on one app, registered on this thread's run loop.
struct Observed {
    app: AxElement,
    observer: CFRetained<CFType>,
    source: CFRetained<CFRunLoopSource>,
    registered: Vec<&'static str>,
    /// The callbacks' `refcon`, from `Box::into_raw`. Freed in `Drop` after the source
    /// leaves the run loop.
    context: NonNull<Context>,
}

impl Observed {
    /// Observe `pid`, tell the hub, and seed the hub with the app's focused element.
    fn start(pid: i32, hub: &WatchHub<AxElement>, backend: SysBackend) -> Option<Self> {
        if !backend.is_trusted() {
            return None;
        }
        let app = AxElement::application(pid)?;
        let mut raw: *mut CFType = ptr::null_mut();
        // SAFETY: `on_notification` matches `AXObserverCallback` and `raw` is a writable
        // out-pointer. On success the observer is returned +1 (Create rule).
        let error = unsafe { AXObserverCreate(pid, on_notification, &mut raw) };
        if error != K_AX_ERROR_SUCCESS {
            return None;
        }
        // SAFETY: non-null and owned +1 by the Create rule; released on drop.
        let observer = unsafe { CFRetained::from_raw(NonNull::new(raw)?) };
        // SAFETY: `observer` is a live `AXObserverRef`. The source follows the Get rule, so
        // retain it for as long as it stays on the run loop.
        let source = unsafe { AXObserverGetRunLoopSource(CFRetained::as_ptr(&observer).as_ptr()) };
        // SAFETY: a non-null source is live while `observer` is; `retain` adds our own +1.
        let source = unsafe { CFRetained::retain(NonNull::new(source)?) };

        let context = NonNull::from(Box::leak(Box::new(Context {
            hub: hub.clone(),
            backend,
            pid,
            generation: Cell::new(0),
        })));
        let refcon = context.as_ptr().cast::<c_void>();
        let mut observed = Self {
            app,
            observer,
            source,
            registered: Vec::new(),
            context,
        };
        for name in NOTIFICATIONS {
            let notification = CFString::from_static_str(name);
            // SAFETY: the observer and the app element are live, the string outlives the
            // call, and `refcon` points at the boxed context, which outlives the
            // registration (see `Drop`).
            let error = unsafe {
                AXObserverAddNotification(
                    CFRetained::as_ptr(&observed.observer).as_ptr(),
                    observed.app.as_raw(),
                    CFRetained::as_ptr(&notification).as_ptr(),
                    refcon,
                )
            };
            if error == K_AX_ERROR_SUCCESS {
                observed.registered.push(name);
            }
        }
        if observed.registered.is_empty() {
            return None;
        }
        // SAFETY: `kCFRunLoopDefaultMode` is an immutable framework constant.
        let mode = unsafe { kCFRunLoopDefaultMode };
        CFRunLoop::current()?.add_source(Some(&observed.source), mode);

        // Callbacks run only inside `run_in_mode`, so none sees the generation before this.
        let focused = focused_element(backend, pid);
        let generation = hub.observe(Some(pid), focused);
        // SAFETY: `context` is live until `Drop`, and only shared references exist.
        unsafe { observed.context.as_ref() }
            .generation
            .set(generation);
        Some(observed)
    }
}

impl Drop for Observed {
    fn drop(&mut self) {
        for name in &self.registered {
            let notification = CFString::from_static_str(name);
            // SAFETY: all three objects are live; removing a registration this observer
            // made is always valid, and a failure (the app quit) needs no action.
            let _ = unsafe {
                AXObserverRemoveNotification(
                    CFRetained::as_ptr(&self.observer).as_ptr(),
                    self.app.as_raw(),
                    CFRetained::as_ptr(&notification).as_ptr(),
                )
            };
        }
        // SAFETY: `kCFRunLoopDefaultMode` is an immutable framework constant.
        let mode = unsafe { kCFRunLoopDefaultMode };
        // Without this thread's run loop the source cannot be removed, so leak the context
        // rather than free memory a callback could still reach.
        if let Some(run_loop) = CFRunLoop::current() {
            run_loop.remove_source(Some(&self.source), mode);
            // SAFETY: `context` came from `Box::leak` and is freed once. The source is off
            // the run loop and callbacks run only on this thread while it turns, so no
            // callback can reach it any more.
            drop(unsafe { Box::from_raw(self.context.as_ptr()) });
        }
    }
}

fn focused_element(backend: SysBackend, pid: i32) -> Option<AxElement> {
    match backend.focused_element(pid) {
        AttrResult::Value(element) => Some(element),
        AttrResult::Missing | AttrResult::Denied | AttrResult::Error => None,
    }
}

/// Turn one notification into an [`AxEvent`]. Reads no attribute but `AXFocusedUIElement`
/// and never any text.
unsafe extern "C" fn on_notification(
    _observer: *mut CFType,
    element: *const CFType,
    notification: *const CFString,
    refcon: *mut c_void,
) {
    // SAFETY: `refcon` is the boxed `Context` registered with this observer, alive until
    // the source leaves the run loop (see `Observed`'s `Drop`).
    let Some(context) = (unsafe { refcon.cast::<Context>().as_ref() }) else {
        return;
    };
    // SAFETY: Accessibility passes a live notification name for the callback's duration.
    let Some(name) = (unsafe { notification.as_ref() }) else {
        return;
    };
    let generation = context.generation.get();
    let name = name.to_string();
    let event = match name.as_str() {
        // Ask the app what holds focus now, instead of trusting the element a window
        // change reports. When the app does not answer, a focus change falls back to its
        // element; a window change is dropped, since a busy app has not shown that focus
        // moved, and `focus()` heals the element later if it did.
        FOCUS_CHANGED | WINDOW_CHANGED => {
            let focused = match context.backend.focused_element(context.pid) {
                AttrResult::Value(focused) => Some(focused),
                AttrResult::Missing => None,
                AttrResult::Denied | AttrResult::Error if name == FOCUS_CHANGED => {
                    AxElement::from_borrowed(element)
                }
                AttrResult::Denied | AttrResult::Error => return,
            };
            AxEvent::Focused {
                generation,
                element: focused,
            }
        }
        VALUE_CHANGED => match AxElement::from_borrowed(element) {
            Some(element) => AxEvent::ValueChanged {
                generation,
                element,
            },
            None => return,
        },
        _ => return,
    };
    context.hub.dispatch(event, |a, b| a == b);
}
