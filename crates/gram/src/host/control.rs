//! Requests the running daemon handles for the CLI and the tray, independent of the transport.

use std::future::Future;

#[cfg(target_os = "linux")]
mod dbus;
#[cfg(target_os = "linux")]
pub use dbus::{
    fix, mute, open_session, open_settings, register, review, rewrite, wait_for_daemon,
};
#[cfg(target_os = "macos")]
mod unavailable;
#[cfg(target_os = "macos")]
pub use unavailable::{fix, mute, open_settings, review, rewrite, wait_for_daemon};

pub trait ControlHandler: Send + Sync + 'static {
    fn fix(&self) -> impl Future<Output = (bool, String)> + Send;
    fn review(&self) -> impl Future<Output = bool> + Send;
    fn rewrite(&self) -> impl Future<Output = bool> + Send;
    fn open_settings(&self) -> impl Future<Output = bool> + Send;
    fn mute(&self) -> impl Future<Output = (bool, String)> + Send;
    /// Only the tray asks for this and for `quit`; neither is on the D-Bus interface.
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
