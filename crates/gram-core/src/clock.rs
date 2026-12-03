use std::time::{Duration, Instant};

use futures::future::BoxFuture;

/// Monotonic time for flow and surface timing.
pub trait Clock: Send + Sync {
    fn now(&self) -> Instant;

    /// Resolve when the deadline is reached. Dropping the future cancels the wait.
    fn sleep_until(&self, deadline: Instant) -> impl Future<Output = ()> + Send;

    fn sleep(&self, duration: Duration) -> impl Future<Output = ()> + Send {
        self.sleep_until(self.now() + duration)
    }

    /// A wait that owns its clock, so the caller can store it next to other state.
    /// Fires at `deadline`, or at once when that moment has already passed.
    fn notify_at(&self, deadline: Instant) -> BoxFuture<'static, ()>;
}
