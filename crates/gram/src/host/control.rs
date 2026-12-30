//! Requests the running daemon handles for the CLI and the tray, independent of the transport.

use std::{future::Future, time::Duration};

const REPLY_TIMEOUT: Duration = Duration::from_secs(5);
/// Fix replies after the last write. Allow the full run plus the normal transport margin.
const FIX_REPLY_TIMEOUT: Duration = gram_core::CORRECTION_DEADLINE.saturating_add(REPLY_TIMEOUT);

#[cfg(target_os = "linux")]
mod dbus;
#[cfg(target_os = "linux")]
pub use dbus::{
    fix, mute, open_session, open_settings, register, review, rewrite, wait_for_daemon,
};
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(target_os = "macos", test))]
mod socket;
#[cfg(target_os = "macos")]
pub use macos::{
    directory, doctor, fix, mute, open_settings, open_setup, quit, review, rewrite, wait_for_daemon,
};
#[cfg(target_os = "macos")]
pub use socket::{Server, serve};

pub trait ControlHandler: Send + Sync + 'static {
    fn fix(&self) -> impl Future<Output = (bool, String)> + Send;
    fn review(&self) -> impl Future<Output = bool> + Send;
    fn rewrite(&self) -> impl Future<Output = bool> + Send;
    fn open_settings(&self) -> impl Future<Output = bool> + Send;
    fn mute(&self) -> impl Future<Output = (bool, String)> + Send;
    fn open_feedback(&self) -> impl Future<Output = bool> + Send {
        self.open_settings()
    }
    fn open_setup(&self) -> impl Future<Output = bool> + Send {
        self.open_settings()
    }
    fn doctor(&self) -> impl Future<Output = (bool, String)> + Send {
        std::future::ready((false, String::new()))
    }
    /// Only the tray asks for this.
    fn toggle_always_on(&self) -> impl Future<Output = (bool, String)> + Send;
    fn quit(&self) -> impl Future<Output = bool> + Send;
}

#[derive(Debug, PartialEq, Eq)]
pub enum ControlError {
    /// There is no daemon to handle the call. A local fallback may safely run.
    NoDaemon,
    /// A reply did not arrive. The daemon might have handled the call.
    NoReply,
}

// Linux opens Setup from Settings or the install marker.
#[cfg(target_os = "linux")]
pub async fn open_setup() -> Result<bool, ControlError> {
    open_settings().await
}
