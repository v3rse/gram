pub mod apps;
pub mod config;
pub mod feedback;
pub mod host;
mod intake;
pub mod keys;
pub mod sounds;
pub mod telemetry;

use std::time::Instant;

use futures::future::BoxFuture;
use futures_timer::Delay;
use gram_core::Clock;
pub mod provider;
pub mod rewrite_page;

pub mod daemon_log;
pub mod first_run;
pub mod public_key;
pub mod release_key;
pub mod spelling;
pub mod updates;

pub mod report;

// Only the Linux host uses Omarchy Setup and reset.
#[cfg(target_os = "linux")]
pub mod reset;
#[cfg(target_os = "linux")]
pub mod setup;
#[cfg(target_os = "linux")]
pub mod setup_ui;

/// The daemon's clock uses a timer outside the core.
#[derive(Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn sleep_until(&self, deadline: Instant) -> impl Future<Output = ()> + Send {
        Delay::new(deadline.saturating_duration_since(self.now()))
    }

    fn notify_at(&self, deadline: Instant) -> BoxFuture<'static, ()> {
        let wait = deadline.saturating_duration_since(self.now());
        Box::pin(async move {
            Delay::new(wait).await;
        })
    }
}
