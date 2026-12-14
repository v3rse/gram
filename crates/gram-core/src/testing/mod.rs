//! In-memory adapters and tool doubles for tests at gram's core seam.

mod platform;

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use futures::{FutureExt, StreamExt, TryStreamExt, channel::oneshot, future::BoxFuture, stream};

use crate::{
    Clock, Correction, CorrectionError, CorrectionPart, CorrectionStream, Corrector, PartStream,
    logline::Flow,
};

pub use platform::{FakeField, FakePlatformAdapter, ScriptedSetupStep};

#[derive(Clone)]
pub struct FakeClock(Arc<Mutex<ClockState>>);

struct ClockState {
    now: Instant,
    waiters: Vec<(Instant, oneshot::Sender<()>)>,
}

impl Default for FakeClock {
    fn default() -> Self {
        Self::new(Instant::now())
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Instant {
        self.0.lock().unwrap().now
    }

    async fn sleep_until(&self, deadline: Instant) {
        let receiver = {
            let mut state = self.0.lock().unwrap();
            if state.now >= deadline {
                return;
            }
            state.waiters.retain(|(_, sender)| !sender.is_canceled());
            let (sender, receiver) = oneshot::channel();
            state.waiters.push((deadline, sender));
            receiver
        };
        let _ = receiver.await;
    }

    fn notify_at(&self, deadline: Instant) -> BoxFuture<'static, ()> {
        let clock = self.clone();
        async move {
            clock.sleep_until(deadline).await;
        }
        .boxed()
    }
}

impl FakeClock {
    pub fn new(now: Instant) -> Self {
        Self(Arc::new(Mutex::new(ClockState {
            now,
            waiters: Vec::new(),
        })))
    }

    /// Advance time for every clone and wake requests that are due.
    pub fn advance(&self, elapsed: Duration) {
        let due = {
            let mut state = self.0.lock().unwrap();
            state.now += elapsed;
            let now = state.now;
            state
                .waiters
                .extract_if(.., |(deadline, sender)| {
                    *deadline <= now || sender.is_canceled()
                })
                .collect::<Vec<_>>()
        };
        for (_, sender) in due {
            let _ = sender.send(());
        }
    }
}

#[derive(Clone, Debug)]
pub struct TimedCorrection {
    /// Time after the start of the request or the preceding item in the script.
    pub after: Duration,
    pub result: Result<Correction, CorrectionError>,
}

/// How long one part takes after the part before it, and what it gives.
pub type TimedPart = (Duration, CorrectionPart);

#[derive(Clone)]
pub struct FakeCorrector {
    clock: FakeClock,
    steps: Arc<[TimedCorrection]>,
    /// Answer in finished parts instead of `steps`.
    parts: Option<Arc<[TimedPart]>>,
    requests: Arc<Mutex<Vec<CorrectionRequest>>>,
}

#[derive(Clone)]
pub struct CorrectionRequest {
    pub text: String,
    /// True if the caller dropped the stream before completion or an error.
    pub cancelled: bool,
}

impl FakeCorrector {
    /// Yield these Corrections immediately on every request.
    pub fn new(corrections: impl IntoIterator<Item = Correction>) -> Self {
        Self::scripted(
            FakeClock::default(),
            corrections.into_iter().map(|correction| TimedCorrection {
                after: Duration::ZERO,
                result: Ok(correction),
            }),
        )
    }

    /// Replay the same timed script on every request. Advance the clock to release delayed items.
    pub fn scripted(clock: FakeClock, steps: impl IntoIterator<Item = TimedCorrection>) -> Self {
        Self {
            clock,
            steps: steps.into_iter().collect(),
            parts: None,
            requests: Arc::default(),
        }
    }

    /// Finish the passage in these parts on every request, as a Corrector that checks one
    /// sentence at a time does.
    pub fn in_parts(clock: FakeClock, parts: impl IntoIterator<Item = TimedPart>) -> Self {
        Self {
            parts: Some(parts.into_iter().collect()),
            ..Self::scripted(clock, [])
        }
    }

    fn record(&self, text: &str) -> RequestGuard<'_> {
        let mut requests = self.requests.lock().unwrap();
        requests.push(CorrectionRequest {
            text: text.to_owned(),
            cancelled: false,
        });
        RequestGuard {
            requests: &self.requests,
            index: requests.len() - 1,
            finished: false,
        }
    }

    /// Requests in the order received, shared by every clone.
    pub fn requests(&self) -> Vec<CorrectionRequest> {
        self.requests.lock().unwrap().clone()
    }
}

impl Corrector for FakeCorrector {
    fn correct<'a>(&'a self, text: &'a str) -> CorrectionStream<'a> {
        let request = self.record(text);
        stream::unfold(
            (self.steps.iter(), self.clock.now(), request),
            move |(mut steps, due, mut request)| async move {
                let Some(step) = steps.next() else {
                    request.finished = true;
                    drop(request);
                    return None;
                };
                let due = due + step.after;
                self.clock.sleep_until(due).await;
                if step.result.is_err() {
                    request.finished = true;
                }
                Some((step.result.clone(), (steps, due, request)))
            },
        )
        .boxed()
    }

    fn prepare(&self, text: String, _flow: Flow) -> crate::CorrectionRequest<'_> {
        let parts: PartStream<'_> = match &self.parts {
            None => stream::once(async move { self.correct(&text).try_collect().await }).boxed(),
            Some(parts) => stream::unfold(
                (parts.iter(), self.record(&text)),
                move |(mut parts, mut request)| async move {
                    let Some((after, part)) = parts.next() else {
                        request.finished = true;
                        drop(request);
                        return None;
                    };
                    self.clock.sleep(*after).await;
                    Some((part.clone(), (parts, request)))
                },
            )
            .boxed(),
        };
        crate::CorrectionRequest {
            source: self.source(),
            parts,
        }
    }
}

struct RequestGuard<'a> {
    requests: &'a Mutex<Vec<CorrectionRequest>>,
    index: usize,
    finished: bool,
}

impl Drop for RequestGuard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.requests.lock().unwrap()[self.index].cancelled = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use futures::executor::block_on;

    use super::*;

    #[test]
    fn corrector_records_input_and_stream_cancellation() {
        let clock = FakeClock::default();
        let corrector = FakeCorrector::scripted(
            clock.clone(),
            [TimedCorrection {
                after: Duration::from_secs(1),
                result: Ok(Correction::new(0..3, "the")),
            }],
        );

        let mut first = corrector.correct("teh cat");
        assert!(first.next().now_or_never().is_none());
        drop(first);

        let mut second = corrector.correct("teh dog");
        assert!(second.next().now_or_never().is_none());
        clock.advance(Duration::from_secs(1));
        assert_eq!(block_on(second.try_collect::<Vec<_>>()).unwrap().len(), 1);

        let requests = corrector.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].text, "teh cat");
        assert!(requests[0].cancelled);
        assert_eq!(requests[1].text, "teh dog");
        assert!(!requests[1].cancelled);
    }
}
