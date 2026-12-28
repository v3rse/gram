use std::{
    ffi::c_void,
    ptr::{self, NonNull},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use futures::{StreamExt, channel::oneshot, stream};
use gram_core::{
    CaughtKey,
    platform::{EventStream, FieldId, PlatformError, PlatformResult},
};
use objc2::rc::autoreleasepool;
use objc2_app_kit::{NSEvent, NSEventModifierFlags};
use objc2_core_foundation::{
    CFMachPort, CFRetained, CFRunLoop, CFRunLoopRunResult, kCFRunLoopDefaultMode,
};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventTapOptions, CGEventTapPlacement, CGEventTapProxy, CGEventType,
};
use objc2_foundation::NSString;

use super::{Context, Guard, Lease};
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
    adapter: Arc<MacAdapter<SysBackend>>,
    field: FieldId,
    pid: i32,
    lease: Arc<Lease>,
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.lease.finish();
    }
}

impl Context for Capture {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn still_focused(&self) -> bool {
        self.adapter.target_for(&self.field).is_ok_and(|target| {
            target.pid == self.pid && self.adapter.verify_writable(&target).is_ok()
        })
    }
}

/// A retained port used only to invalidate the tap. Core Foundation synchronizes
/// invalidation with port delivery. The worker alone owns the callback context.
struct Removal(CFRetained<CFMachPort>);

// SAFETY: Retain/release and CFMachPortInvalidate can run off the port's run loop.
// Removal never accesses the callback context or runs the port's source.
unsafe impl Send for Removal {}

impl Removal {
    fn invalidate(self) {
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
    field: FieldId,
    keys: &[CaughtKey],
    deadline: Instant,
) -> PlatformResult<EventStream<CaughtKey>> {
    let pid = adapter.target_for(&field)?.pid;
    let (lease, events) = Lease::new(deadline, keys);
    let lease = Arc::new(lease);
    let guard = Guard(lease.clone());
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        let lease = Arc::downgrade(&lease);
        runtime.spawn(async move {
            tokio::time::sleep_until(deadline.into()).await;
            if let Some(lease) = lease.upgrade() {
                lease.close();
            }
        });
    }

    let (ready, result) = oneshot::channel();
    thread::Builder::new()
        .name("gram-key-tap".into())
        .spawn(move || {
            let capture = Capture {
                adapter,
                field,
                pid,
                lease,
            };
            run(&capture, ready);
        })
        .map_err(|_| PlatformError::Unavailable)?;
    result.await.map_err(|_| PlatformError::Unavailable)??;
    Ok(
        stream::unfold((events, guard), |(mut events, guard)| async move {
            let key = events.next().await?;
            Some((key, (events, guard)))
        })
        .boxed(),
    )
}

fn run(capture: &Capture, ready: oneshot::Sender<PlatformResult<()>>) {
    let port = match install(capture) {
        Ok(port) => port,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    if ready.send(Ok(())).is_err() {
        return;
    }

    // SAFETY: The default mode is a process-lifetime Core Foundation string.
    let mode = unsafe { kCFRunLoopDefaultMode };
    let mut next_focus_check = Instant::now() + FOCUS_POLL;
    while port.is_valid() && capture.lease.before_deadline(capture) {
        if Instant::now() >= next_focus_check {
            if !capture.lease.check_focus(capture) {
                break;
            }
            next_focus_check = Instant::now() + FOCUS_POLL;
        }
        let remaining = next_focus_check
            .min(capture.lease.deadline)
            .saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            continue;
        }
        let result = CFRunLoop::run_in_mode(mode, remaining.as_secs_f64(), true);
        capture.lease.returned();
        if matches!(
            result,
            CFRunLoopRunResult::Finished | CFRunLoopRunResult::Stopped
        ) {
            break;
        }
    }
}

fn install(capture: &Capture) -> PlatformResult<CFRetained<CFMachPort>> {
    if !SysBackend::is_process_trusted() {
        return Err(PlatformError::AccessDenied);
    }
    if !capture.lease.check_focus(capture) {
        return Err(PlatformError::Changed);
    }
    let run_loop = CFRunLoop::current().ok_or(PlatformError::Unavailable)?;
    let port = create_port(capture.pid, Some(capture)).ok_or(PlatformError::AccessDenied)?;
    if !CGEvent::tap_is_enabled(&port) {
        port.invalidate();
        return Err(PlatformError::Unavailable);
    }
    let stop = Removal(port.clone());
    if !capture.lease.set_removal(move || stop.invalidate()) {
        return Err(PlatformError::Changed);
    }
    let source =
        CFMachPort::new_run_loop_source(None, Some(&port), 0).ok_or(PlatformError::Unavailable)?;
    // SAFETY: The default mode is a process-lifetime Core Foundation string.
    run_loop.add_source(Some(&source), unsafe { kCFRunLoopDefaultMode });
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
        if event_type != CGEventType::KeyDown {
            // macOS can disable a tap. End the lease instead of re-enabling it.
            capture.lease.close();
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
        capture
            .lease
            .event(capture, code, flags, repeat, || command_z(event))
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
