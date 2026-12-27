//! Carbon announces keyboard input source changes through the distributed center.
//! Install and remove the single daemon observer on Rune's main thread.

use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    ptr,
    sync::Weak,
    time::Duration,
};

use dispatch2::{DispatchQueue, DispatchTime};

use core_foundation_sys::{
    dictionary::CFDictionaryRef,
    notification_center::{
        CFNotificationCenterAddObserver, CFNotificationCenterGetDistributedCenter,
        CFNotificationCenterRef, CFNotificationCenterRemoveObserver, CFNotificationName,
        CFNotificationSuspensionBehaviorDeliverImmediately,
    },
};

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    static kTISNotifySelectedKeyboardInputSourceChanged: CFNotificationName;
}

// The center only needs a stable identity. No Rust object crosses the FFI boundary.
static TOKEN: u8 = 0;
thread_local! {
    static REFRESH: RefCell<Option<Box<dyn FnMut()>>> = const { RefCell::new(None) };
    static PENDING: Cell<bool> = const { Cell::new(false) };
}

extern "C" fn changed(
    _: CFNotificationCenterRef,
    _: *mut c_void,
    _: CFNotificationName,
    _: *const c_void,
    _: CFDictionaryRef,
) {
    // The distributed center delivers on the main run loop. Never unwind into Carbon.
    let _ = std::panic::catch_unwind(refresh);
}

fn refresh() {
    REFRESH.with(|slot| {
        let Ok(mut slot) = slot.try_borrow_mut() else {
            // A nested notification needs one more pass over the latest layout.
            PENDING.set(true);
            return;
        };
        if let Some(update) = slot.as_mut() {
            loop {
                PENDING.set(false);
                update();
                if !PENDING.get() {
                    break;
                }
            }
        }
    });
}

pub(crate) fn schedule_retry(delay: Duration, token: Weak<()>) {
    let when = DispatchTime::try_from(delay).expect("retry delays are at most five seconds");
    DispatchQueue::main()
        .after(when, move || {
            if token.upgrade().is_some() {
                // Read the current layout again even if its notification is still queued.
                let _ = std::panic::catch_unwind(refresh);
            }
        })
        .expect("schedule a shortcut release on the main queue");
}

pub(crate) fn start(update: impl FnMut() + 'static) {
    REFRESH.with(|slot| *slot.borrow_mut() = Some(Box::new(update)));
    // SAFETY: The system owns the center and the notification name. TOKEN and the
    // callback live for the process. Subscribe before reading the initial layout.
    unsafe {
        CFNotificationCenterAddObserver(
            CFNotificationCenterGetDistributedCenter(),
            ptr::from_ref(&TOKEN).cast(),
            changed,
            kTISNotifySelectedKeyboardInputSourceChanged,
            ptr::null(),
            CFNotificationSuspensionBehaviorDeliverImmediately,
        );
    }
    refresh();
}

pub(crate) fn stop() {
    if REFRESH.with(|slot| slot.borrow_mut().take()).is_some() {
        // SAFETY: Match the center, token, name and object passed to AddObserver.
        unsafe {
            CFNotificationCenterRemoveObserver(
                CFNotificationCenterGetDistributedCenter(),
                ptr::from_ref(&TOKEN).cast(),
                kTISNotifySelectedKeyboardInputSourceChanged,
                ptr::null(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    #[test]
    fn nested_notifications_refresh_once_more_without_reentering() {
        let calls = Rc::new(Cell::new(0));
        let count = calls.clone();
        REFRESH.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move || {
                count.set(count.get() + 1);
                if count.get() == 1 {
                    refresh();
                    refresh();
                    assert_eq!(count.get(), 1);
                }
            }));
        });
        refresh();
        REFRESH.with(|slot| slot.borrow_mut().take());
        refresh();
        assert_eq!(calls.get(), 2);
    }
}
