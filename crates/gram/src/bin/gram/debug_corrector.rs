use std::{env, time::Duration};

use futures::{StreamExt, stream};
use futures_timer::Delay;
use gram_core::{CorrectionRequest, CorrectionStream, Corrector, PassageStart, logline::Flow};

/// Debug-build hook for the private GTK flow-guard check.
pub(crate) struct DebugCorrector<C> {
    inner: C,
    delay: Option<Duration>,
}

impl<C> DebugCorrector<C> {
    pub(crate) fn new(inner: C) -> Self {
        let delay = env::var("GRAM_TEST_FIX_DELAY_MS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|&millis| millis > 0)
            .map(Duration::from_millis);
        Self { inner, delay }
    }
}

impl<C: Corrector> Corrector for DebugCorrector<C> {
    fn source(&self) -> String {
        self.inner.source()
    }

    fn correct<'a>(&'a self, text: &'a str) -> CorrectionStream<'a> {
        self.inner.correct(text)
    }

    fn prepare(&self, text: String, flow: Flow) -> CorrectionRequest<'_> {
        self.prepare_with_start(text, flow, PassageStart::Standalone)
    }

    fn prepare_with_start(
        &self,
        text: String,
        flow: Flow,
        start: PassageStart,
    ) -> CorrectionRequest<'_> {
        let request = self.inner.prepare_with_start(text, flow, start);
        let Some(delay) = self.delay else {
            return request;
        };
        let parts = stream::once(async move {
            eprintln!("gram test: Fix snapshot ready");
            Delay::new(delay).await;
            request.parts
        })
        .flatten()
        .boxed();
        CorrectionRequest {
            source: request.source,
            parts,
        }
    }
}
