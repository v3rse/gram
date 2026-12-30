use std::{
    cell::OnceCell,
    ffi::c_void,
    ptr::{self, NonNull},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use futures::channel::oneshot;
use gram_core::{
    CaughtKey,
    platform::{EventStream, FieldId, PlatformError, PlatformResult},
};
use objc2::rc::autoreleasepool;
use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSWorkspace};
use objc2_core_foundation::{
    CFMachPort, CFRetained, CFRunLoop, CFRunLoopRunResult, kCFRunLoopDefaultMode,
};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventTapOptions, CGEventTapPlacement, CGEventTapProxy, CGEventType,
};
use objc2_foundation::NSString;

use super::{Context, Guard, Lease, RewriteTap, Tap};
use crate::{adapter::MacAdapter, sys::SysBackend};

const FOCUS_POLL: Duration = Duration::from_millis(40);

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    // The disabled notifications can have a null event. Use a raw event pointer for
    // the callback rather than the binding's NonNull<CGEvent>.
    fn CGEventTapCreateForPid(
        pid: libc::pid_t,
        place: CGEventTapPlacement,
        options: CGEventTapOptions,
        mask: u64,
        callback: unsafe extern "C" fn(
            CGEventTapProxy,
            CGEventType,
            *mut CGEvent,
            *mut c_void,
        ) -> *mut CGEvent,
        info: *mut c_void,
    ) -> Option<NonNull<CFMachPort>>;
}

struct Capture {
    focus: Arc<Focus>,
    port: OnceCell<CFRetained<CFMachPort>>,
}

struct Focus {
    adapter: Arc<MacAdapter<SysBackend>>,
    field: FieldId,
    pid: i32,
    lease: Arc<Lease>,
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.focus.lease.finish();
    }
}

fn frontmost(pid: i32) -> bool {
    autoreleasepool(|_| {
        NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .is_some_and(|app| app.processIdentifier() == pid)
    })
}

impl Context for Focus {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn can_capture(&self) -> bool {
        !SysBackend::is_secure_event_input_enabled()
            && frontmost(self.pid)
            && self
                .adapter
                .target_for(&self.field)
                .is_ok_and(|target| target.pid == self.pid && !target.is_password)
    }

    fn verify_field(&self) -> PlatformResult<()> {
        let target = self.adapter.target_for(&self.field)?;
        if target.pid != self.pid {
            return Err(PlatformError::Changed);
        }
        self.adapter.verify_writable(&target).map(|_| ())
    }
}

/// The run loop alone owns the callback context.
struct ProcessTap(CFRetained<CFMachPort>);

// SAFETY: Port status, invalidation and release can run off the port's run
// loop. ProcessTap never accesses the callback context or runs its source.
unsafe impl Send for ProcessTap {}

impl Tap for ProcessTap {
    fn enabled(&self) -> bool {
        self.0.is_valid() && CGEvent::tap_is_enabled(&self.0)
    }
}

impl Drop for ProcessTap {
    fn drop(&mut self) {
        self.0.invalidate();
    }
}

/// Probe the actual process tap. Accessibility trust alone does not guarantee
/// that the system will let us install one. Never schedule the probe for delivery.
pub(crate) fn can_catch(adapter: &MacAdapter<SysBackend>, field: &FieldId) -> PlatformResult<bool> {
    let target = adapter.target_for(field)?;
    match adapter.verify_writable(&target) {
        Ok(_) => {}
        Err(PlatformError::AccessDenied | PlatformError::Unavailable) => return Ok(false),
        Err(error) => return Err(error),
    }
    let Some(port) = create_port(target.pid, None) else {
        return Ok(false);
    };
    let enabled = CGEvent::tap_is_enabled(&port);
    port.invalidate();
    Ok(enabled)
}

pub(crate) async fn catch(
    adapter: Arc<MacAdapter<SysBackend>>,
    rewrite_tap: &RewriteTap,
    field: FieldId,
    keys: &[CaughtKey],
    deadline: Instant,
) -> PlatformResult<EventStream<CaughtKey>> {
    let target = adapter.target_for(&field)?;
    if target.is_password || SysBackend::is_secure_event_input_enabled() {
        return Err(PlatformError::AccessDenied);
    }
    if !frontmost(target.pid) {
        return Err(PlatformError::Changed);
    }
    if let Some(stream) = rewrite_tap.renew(&field, keys, deadline, Instant::now) {
        return Ok(stream);
    }
    let (lease, events) = Lease::new(deadline, keys);
    let lease = Arc::new(lease);
    let guard = Guard::new(field.clone(), lease.clone(), events);
    let focus = Arc::new(Focus {
        adapter,
        field,
        pid: target.pid,
        lease,
    });
    let (ready, result) = oneshot::channel();
    thread::Builder::new()
        .name("gram-key-tap".into())
        .spawn(move || {
            let capture = Capture {
                focus,
                port: OnceCell::new(),
            };
            run(&capture, ready);
        })
        .map_err(|_| PlatformError::Unavailable)?;
    result.await.map_err(|_| PlatformError::Unavailable)??;
    Ok(rewrite_tap.subscribe(guard))
}

fn run(capture: &Capture, ready: oneshot::Sender<PlatformResult<()>>) {
    let port = match install(capture) {
        Ok(port) => port,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    // A slow editor must never hold up the run loop, even between events.
    let monitor = capture.focus.clone();
    if thread::Builder::new()
        .name("gram-key-focus".into())
        .spawn(move || {
            loop {
                thread::sleep(FOCUS_POLL);
                if !monitor.lease.check_focus(monitor.as_ref()) {
                    break;
                }
            }
        })
        .is_err()
    {
        let _ = ready.send(Err(PlatformError::Unavailable));
        return;
    }
    let focus = capture.focus.as_ref();
    let _ = capture.port.set(port);
    if !focus.lease.running(focus) || ready.send(Ok(())).is_err() {
        return;
    }

    // SAFETY: The default mode is a process-lifetime Core Foundation string.
    let mode = unsafe { kCFRunLoopDefaultMode };
    loop {
        // Re-read the deadline after each slice. A renewal can shorten it, and
        // an old timer must never close a renewed stream.
        let remaining = focus
            .lease
            .state
            .lock()
            .unwrap()
            .deadline
            .saturating_duration_since(Instant::now())
            .min(FOCUS_POLL);
        if remaining.is_zero() {
            break;
        }
        let result = CFRunLoop::run_in_mode(mode, remaining.as_secs_f64(), true);
        focus.lease.returned();
        if matches!(
            result,
            CFRunLoopRunResult::Finished | CFRunLoopRunResult::Stopped
        ) || !focus.lease.running(focus)
        {
            break;
        }
    }
}

fn install(capture: &Capture) -> PlatformResult<CFRetained<CFMachPort>> {
    if !SysBackend::is_process_trusted() {
        return Err(PlatformError::AccessDenied);
    }
    let focus = capture.focus.as_ref();
    if !focus.lease.check_focus(focus) {
        return Err(PlatformError::Changed);
    }
    let run_loop = CFRunLoop::current().ok_or(PlatformError::Unavailable)?;
    let port = create_port(focus.pid, Some(capture)).ok_or(PlatformError::AccessDenied)?;
    if !CGEvent::tap_is_enabled(&port) {
        port.invalidate();
        return Err(PlatformError::Unavailable);
    }
    if !focus.lease.set_tap(ProcessTap(port.clone())) {
        return Err(PlatformError::Changed);
    }
    let source =
        CFMachPort::new_run_loop_source(None, Some(&port), 0).ok_or(PlatformError::Unavailable)?;
    // SAFETY: The default mode is a process-lifetime Core Foundation string.
    let mode = unsafe { kCFRunLoopDefaultMode };
    run_loop.add_source(Some(&source), mode);
    if !run_loop.contains_source(Some(&source), mode) {
        return Err(PlatformError::Unavailable);
    }
    Ok(port)
}

fn create_port(pid: i32, capture: Option<&Capture>) -> Option<CFRetained<CFMachPort>> {
    // SAFETY: Only this thread runs the source. Capture's destructor invalidates the
    // tap before the context storage is freed. Core Graphics owns the callback event.
    let raw = unsafe {
        CGEventTapCreateForPid(
            pid,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::Default,
            1 << CGEventType::KeyDown.0,
            handle_event,
            capture.map_or(ptr::null_mut(), |capture| {
                ptr::from_ref(capture).cast_mut().cast()
            }),
        )
    }?;
    // SAFETY: The Create function returns an owned (+1) port.
    Some(unsafe { CFRetained::from_raw(raw) })
}

unsafe extern "C" fn handle_event(
    _: CGEventTapProxy,
    event_type: CGEventType,
    event: *mut CGEvent,
    info: *mut c_void,
) -> *mut CGEvent {
    // SAFETY: install() supplies a Capture that lives until the tap is invalidated and
    // the worker's run loop returns. Only borrow the Core Graphics event for this call.
    let Some(capture) = (unsafe { info.cast::<Capture>().as_ref() }) else {
        return event;
    };
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let focus = capture.focus.as_ref();
        if matches!(
            event_type,
            CGEventType::TapDisabledByTimeout | CGEventType::TapDisabledByUserInput
        ) {
            // Respect user disable. A timeout can resume only this exact live
            // port. Failure closes the stream so Core withdraws the hints.
            focus.lease.disabled(
                focus,
                event_type == CGEventType::TapDisabledByTimeout,
                || {
                    capture.port.get().is_some_and(|port| {
                        if !port.is_valid() {
                            return false;
                        }
                        CGEvent::tap_enable(port, true);
                        CGEvent::tap_is_enabled(port)
                    })
                },
            );
            return false;
        }
        if event_type != CGEventType::KeyDown {
            return false;
        }
        // SAFETY: The event is valid for this call, unless Core Graphics passed null.
        let Some(event) = (unsafe { event.as_ref() }) else {
            return false;
        };
        let code = CGEvent::integer_value_field(Some(event), CGEventField::KeyboardEventKeycode);
        let flags = CGEvent::flags(Some(event)).0;
        let repeat =
            CGEvent::integer_value_field(Some(event), CGEventField::KeyboardEventAutorepeat) != 0;
        focus
            .lease
            .event(focus, code, flags, repeat, || command_z(event))
    }));
    if caught.unwrap_or(false) {
        ptr::null_mut()
    } else {
        event
    }
}

fn command_z(event: &CGEvent) -> bool {
    // Ask AppKit for the key equivalent under Command in the active layout. A fixed
    // ANSI key code could turn Cmd+Y into Undo on layouts such as QWERTZ.
    autoreleasepool(|_| {
        NSEvent::eventWithCGEvent(event)
            .and_then(|event| event.charactersByApplyingModifiers(NSEventModifierFlags::Command))
            .is_some_and(|key| *key == *NSString::from_str("z") || *key == *NSString::from_str("Z"))
    })
}
