//! The Correctors the core calls: the Fast pipeline, which Setup can reload, and the router
//! that picks Fast or an LLM tier from the live config.

use std::{
    collections::HashSet,
    panic::AssertUnwindSafe,
    sync::{Arc, RwLock},
    task::Poll,
};

use futures::{StreamExt, stream};
use gram::{
    config::{self, SharedConfig},
    provider::ConfiguredRewriter,
};
use gram_core::{
    CORRECTION_INSTRUCTIONS, Correction, CorrectionEngine, CorrectionError, CorrectionPipeline,
    CorrectionRequest, CorrectionStream, Corrector, Dictionary, RewriteError, RewriteStream,
    diff_llm_corrections, hold_back_unwanted,
    logline::{DiagnosticLog, EventCode, Field, Flow, Level, Outcome, ProviderId},
};

/// Hot-swappable handle to the Correction pipeline so Setup can repair and reload
/// Correction assets after starting in degraded mode.
#[derive(Clone)]
pub(crate) struct SharedCorrector {
    pipeline: Arc<RwLock<Arc<CorrectionPipeline>>>,
    dictionary: Dictionary,
}

impl SharedCorrector {
    pub(crate) fn new(pipeline: CorrectionPipeline) -> Self {
        let dictionary = pipeline.dictionary();
        Self {
            pipeline: Arc::new(RwLock::new(Arc::new(pipeline))),
            dictionary,
        }
    }

    pub(crate) fn unavailable() -> Self {
        Self::new(CorrectionPipeline::unavailable())
    }

    pub(crate) fn current(&self) -> Arc<CorrectionPipeline> {
        self.pipeline
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    pub(crate) fn replace(&self, pipeline: CorrectionPipeline) {
        let next = Arc::new(pipeline.share_dictionary(self.dictionary.clone()));
        *self
            .pipeline
            .write()
            .unwrap_or_else(|error| error.into_inner()) = next;
    }

    pub(crate) fn dictionary(&self) -> Dictionary {
        self.dictionary.clone()
    }
}

impl Corrector for SharedCorrector {
    fn correct<'a>(&'a self, text: &'a str) -> CorrectionStream<'a> {
        let pipeline = self.current();
        // Keep inference inside the returned stream so canceling a check releases
        // the engine future and its session lock.
        let corrections = async_stream::stream! {
            let mut stream = pipeline.correct(text);
            while let Some(item) = stream.next().await {
                yield item;
            }
        };
        Box::pin(
            AssertUnwindSafe(corrections)
                .catch_unwind()
                .map(|result| result.unwrap_or(Err(CorrectionError::Unavailable))),
        )
    }
}

/// Routes Corrections to either the fast offline tagger+spelling pipeline or a diff-guarded
/// LLM tier (local `llama-server` or the configured Rewrite provider) based on live config.
#[derive(Clone)]
pub(crate) struct RoutedCorrector {
    fast: SharedCorrector,
    config: SharedConfig,
    rewriter: ConfiguredRewriter,
    log: DiagnosticLog,
    #[cfg(feature = "hex-spike")]
    hex: Arc<tokio::sync::OnceCell<gram_core::engines::hex_typing::TypingLm>>,
}

impl RoutedCorrector {
    pub(crate) fn new(
        fast: SharedCorrector,
        config: SharedConfig,
        rewriter: ConfiguredRewriter,
    ) -> Self {
        Self {
            fast,
            config,
            rewriter,
            log: DiagnosticLog::default(),
            #[cfg(feature = "hex-spike")]
            hex: Arc::default(),
        }
    }

    pub(crate) fn with_log(mut self, log: DiagnosticLog) -> Self {
        self.log = log;
        self
    }
}

fn map_rewrite_error(error: RewriteError) -> CorrectionError {
    match error {
        RewriteError::Timeout => CorrectionError::Timeout,
        RewriteError::BadOutput => CorrectionError::InvalidOutput,
        RewriteError::RateLimited => CorrectionError::RateLimited,
        RewriteError::Unavailable | RewriteError::Auth | RewriteError::KeyStore(_) => {
            CorrectionError::Unavailable
        }
    }
}

/// Matches Rewrite's 4,000-byte input ceiling so an LLM Correction tier never sends an
/// unbounded passage to a local or remote provider.
const LLM_CORRECTION_INPUT_LIMIT: usize = 4_000;

/// The engine, and for the Rewrite provider tier the Provider, model and endpoint.
fn correction_source(config: &config::ValidatedConfig) -> String {
    let engine = config.core.correction_engine;
    if engine != CorrectionEngine::Provider {
        return format!("{engine:?}");
    }
    let rewrite = &config.rewrite;
    format!(
        "{engine:?} {:?} {:?} {:?}",
        rewrite.provider, rewrite.model, rewrite.endpoint
    )
}

/// The edits in a model's `answer` that may reach the field. The local model also changes
/// punctuation and casual words unasked, so those edits are held back. A Provider keeps them,
/// because the rules were measured on local models only.
fn checked_edits(
    engine: CorrectionEngine,
    text: &str,
    answer: &str,
    dictionary: &HashSet<String>,
) -> Result<Vec<Correction>, CorrectionError> {
    let edits = diff_llm_corrections(text, answer, dictionary)?;
    Ok(match engine {
        CorrectionEngine::LocalLlm => hold_back_unwanted(text, edits).apply,
        _ => edits,
    })
}

/// Polling a request is what hands the passage over. Once the config in force names another
/// destination, fail without polling again, which drops the request.
fn while_in_force(
    mut chunks: RewriteStream<'_>,
    shared: SharedConfig,
    source: String,
) -> RewriteStream<'_> {
    Box::pin(stream::poll_fn(move |context| {
        if correction_source(&shared.get()) != source {
            return Poll::Ready(Some(Err(RewriteError::Unavailable)));
        }
        chunks.poll_next_unpin(context)
    }))
}

impl Corrector for RoutedCorrector {
    fn source(&self) -> String {
        correction_source(&self.config.get())
    }

    fn correct<'a>(&'a self, text: &'a str) -> CorrectionStream<'a> {
        self.correct_for(text, Flow::Fix)
    }

    fn correct_for<'a>(&'a self, text: &'a str, flow: Flow) -> CorrectionStream<'a> {
        self.prepare(text, flow).corrections
    }

    fn prepare<'a>(&'a self, text: &'a str, flow: Flow) -> CorrectionRequest<'a> {
        let config = self.config.get();
        CorrectionRequest {
            source: correction_source(&config),
            corrections: self.answer(config, text, flow),
        }
    }
}

impl RoutedCorrector {
    #[cfg(feature = "hex-spike")]
    pub(crate) async fn hex(
        &self,
    ) -> Result<&gram_core::engines::hex_typing::TypingLm, CorrectionError> {
        self.hex
            .get_or_try_init(|| async {
                tokio::task::spawn_blocking(|| {
                    use gram_core::engines::hex_typing::TypingLm;
                    let folder = std::env::var_os("GRAM_HEX_SPIKE_DIR")
                        .ok_or(CorrectionError::Unavailable)?;
                    let runtime = std::env::var_os("GRAM_ONNX_RUNTIME")
                        .ok_or(CorrectionError::Unavailable)?;
                    let threads =
                        std::thread::available_parallelism().map_or(2, |count| count.get().min(6));
                    TypingLm::load(
                        std::path::Path::new(&folder),
                        std::path::Path::new(&runtime),
                        threads,
                    )
                })
                .await
                .map_err(|_| CorrectionError::Unavailable)?
            })
            .await
    }

    /// Corrections from the engine and Rewrite settings in this one reading of the config.
    fn answer<'a>(
        &'a self,
        config: config::ValidatedConfig,
        text: &'a str,
        flow: Flow,
    ) -> CorrectionStream<'a> {
        let engine = config.core.correction_engine;
        match engine {
            #[cfg(feature = "hex-spike")]
            CorrectionEngine::Hex => Box::pin(async_stream::try_stream! {
                let hex = self.hex().await?;
                let mut corrections = self.fast.correct(text);
                while let Some(edit) = corrections.next().await {
                    let edit = edit?;
                    if hex.keeps(text, &edit).await? {
                        yield edit;
                    }
                }
            }),
            CorrectionEngine::Fast => {
                let level = if flow == Flow::AlwaysOn {
                    Level::Debug
                } else {
                    Level::Info
                };
                self.log.record(
                    level,
                    EventCode::Provider,
                    &[
                        Field::flow(flow),
                        Field::engine(CorrectionEngine::Fast),
                        Field::provider(ProviderId::Fast),
                        Field::result(Outcome::Started),
                    ],
                );
                self.fast.correct(text)
            }
            CorrectionEngine::LocalLlm | CorrectionEngine::Provider => {
                if text.len() > LLM_CORRECTION_INPUT_LIMIT {
                    return Box::pin(stream::iter([Err(CorrectionError::InvalidOutput)]));
                }
                let rewriter = self.rewriter.clone();
                let dictionary = self.fast.dictionary();
                let input = text.to_owned();
                // Always-on runs unasked, so it may only send where Settings and the tray say.
                let named = (flow == Flow::AlwaysOn)
                    .then(|| (self.config.clone(), correction_source(&config)));
                let corrections = async_stream::stream! {
                    let mut chunks = rewriter.correction(
                        engine,
                        config.rewrite,
                        flow,
                        input.clone(),
                        CORRECTION_INSTRUCTIONS.into(),
                    );
                    if let Some((shared, source)) = named {
                        chunks = while_in_force(chunks, shared, source);
                    }
                    let mut output = String::new();
                    while let Some(chunk) = chunks.next().await {
                        match chunk {
                            Ok(part) => {
                                if output.len() + part.len() > 16_000 {
                                    yield Err(CorrectionError::InvalidOutput);
                                    return;
                                }
                                output.push_str(&part);
                            }
                            Err(error) => {
                                yield Err(map_rewrite_error(error));
                                return;
                            }
                        }
                    }
                    let words = dictionary.snapshot();
                    match checked_edits(engine, &input, &output, &words) {
                        Ok(edits) => {
                            for edit in edits {
                                yield Ok(edit);
                            }
                        }
                        Err(error) => yield Err(error),
                    }
                };
                Box::pin(
                    AssertUnwindSafe(corrections)
                        .catch_unwind()
                        .map(|result| result.unwrap_or(Err(CorrectionError::Unavailable))),
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    #[tokio::test]
    async fn shared_corrector_recovers_on_reload_and_keeps_dictionary() {
        use futures::TryStreamExt;
        use gram_core::{Correction, CorrectionError};

        struct Stub(bool);
        impl Corrector for Stub {
            fn correct<'a>(&'a self, _text: &'a str) -> CorrectionStream<'a> {
                if self.0 {
                    Box::pin(stream::iter([Ok(Correction::new(0..3, "the"))]))
                } else {
                    Box::pin(stream::empty())
                }
            }
        }

        let shared = SharedCorrector::unavailable();
        shared.dictionary().replace(["teh".to_owned()]);
        let err = shared
            .correct("teh cat")
            .try_collect::<Vec<_>>()
            .await
            .unwrap_err();
        assert_eq!(err, CorrectionError::Unavailable);

        shared.replace(CorrectionPipeline::proofbird_only(Stub(true)));
        let skipped = shared
            .correct("teh cat")
            .try_collect::<Vec<_>>()
            .await
            .unwrap();
        assert!(skipped.is_empty());

        shared.dictionary().replace(std::iter::empty());
        let fixed = shared
            .correct("teh cat")
            .try_collect::<Vec<_>>()
            .await
            .unwrap();
        assert_eq!(fixed, vec![Correction::new(0..3, "the")]);
    }

    #[tokio::test]
    async fn dropping_shared_correction_cancels_the_engine_future() {
        use std::{
            future,
            task::{Context, Poll, Waker},
        };

        struct PendingEngine(Arc<()>);
        impl Corrector for PendingEngine {
            fn correct<'a>(&'a self, _: &'a str) -> CorrectionStream<'a> {
                let in_flight = Arc::clone(&self.0);
                Box::pin(stream::once(async move {
                    future::pending::<()>().await;
                    drop(in_flight);
                    Err(gram_core::CorrectionError::Unavailable)
                }))
            }
        }

        let in_flight = Arc::new(());
        let shared = SharedCorrector::new(CorrectionPipeline::proofbird_only(PendingEngine(
            Arc::clone(&in_flight),
        )));
        let mut corrections = shared.correct("text");
        assert_eq!(
            corrections
                .as_mut()
                .poll_next(&mut Context::from_waker(Waker::noop())),
            Poll::Pending
        );
        tokio::task::yield_now().await;
        assert_eq!(Arc::strong_count(&in_flight), 3);
        drop(corrections);
        assert_eq!(Arc::strong_count(&in_flight), 2);
    }

    #[tokio::test]
    async fn shared_correction_reports_engine_panics_as_errors() {
        struct PanickingEngine;
        impl Corrector for PanickingEngine {
            fn correct<'a>(&'a self, _: &'a str) -> CorrectionStream<'a> {
                panic!("engine failed");
            }
        }

        let shared = SharedCorrector::new(CorrectionPipeline::proofbird_only(PanickingEngine));
        let mut corrections = shared.correct("text");
        assert_eq!(
            corrections.next().await,
            Some(Err(gram_core::CorrectionError::Unavailable))
        );
        assert_eq!(corrections.next().await, None);
    }

    #[test]
    fn provider_rate_limit_remains_distinct_for_corrections() {
        assert_eq!(
            map_rewrite_error(RewriteError::RateLimited),
            CorrectionError::RateLimited
        );
    }

    #[test]
    fn only_the_local_model_leaves_punctuation_and_casual_words_alone() {
        let text = "im gonna leave tommorow";
        let written = |engine| {
            let answer = "I'm going to leave tomorrow.";
            let edits = checked_edits(engine, text, answer, &HashSet::new()).unwrap();
            let mut written = text.to_owned();
            for edit in edits.into_iter().rev() {
                written.replace_range(edit.range, &edit.replacement);
            }
            written
        };
        assert_eq!(
            written(CorrectionEngine::LocalLlm),
            "I'm gonna leave tomorrow"
        );
        assert_eq!(
            written(CorrectionEngine::Provider),
            "I'm going to leave tomorrow."
        );
    }

    #[tokio::test]
    async fn a_prepared_correction_is_answered_by_the_settings_its_source_names() {
        use futures::TryStreamExt;
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
        };

        struct Unused;
        impl Corrector for Unused {
            fn correct<'a>(&'a self, _: &'a str) -> CorrectionStream<'a> {
                panic!("the fast engine is not chosen");
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 8192];
            let _ = socket.read(&mut request).await.unwrap();
            socket
                .write_all(
                    b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
        });

        let mut snap = config::ValidatedConfig::default();
        snap.core.correction_engine = CorrectionEngine::Provider;
        snap.rewrite.provider = gram_shell::RewriteChoice::LlamaCpp;
        snap.rewrite.endpoint = format!("http://{addr}/v1");
        snap.rewrite.model = "first-model".into();
        let shared = SharedConfig::new(snap);
        let rewriter = ConfiguredRewriter::from_snapshot(shared.clone(), None);
        let fast = SharedCorrector::new(CorrectionPipeline::proofbird_only(Unused));
        let routed = RoutedCorrector::new(fast, shared.clone(), rewriter);

        let request = routed.prepare("teh dog", Flow::Fix);
        assert_eq!(request.source, routed.source());

        // The user picks another Provider before the request leaves. A Fix they asked for
        // still goes where it was prepared to go.
        let mut next = shared.get();
        next.rewrite.provider = gram_shell::RewriteChoice::Local;
        shared.set(next);
        assert_ne!(request.source, routed.source());

        let error = request.corrections.try_collect::<Vec<_>>().await;
        assert_eq!(error, Err(CorrectionError::RateLimited));
    }

    /// A Rewrite provider tier pointed at `listener`, with its config open to change.
    fn routed_to(
        addr: std::net::SocketAddr,
        keys: impl Fn(&SharedConfig) + Send + Sync + 'static,
    ) -> (RoutedCorrector, SharedConfig) {
        let mut snap = config::ValidatedConfig::default();
        snap.core.correction_engine = CorrectionEngine::Provider;
        snap.rewrite.provider = gram_shell::RewriteChoice::LlamaCpp;
        snap.rewrite.endpoint = format!("http://{addr}/v1");
        snap.rewrite.model = "first-model".into();
        let shared = SharedConfig::new(snap);
        let seen = shared.clone();
        let rewriter =
            ConfiguredRewriter::from_snapshot(shared.clone(), None).with_keys(move |_| {
                keys(&seen);
                None
            });
        let fast = SharedCorrector::new(CorrectionPipeline::unavailable());
        (RoutedCorrector::new(fast, shared.clone(), rewriter), shared)
    }

    fn choose_local(shared: &SharedConfig) {
        let mut next = shared.get();
        next.rewrite.provider = gram_shell::RewriteChoice::Local;
        shared.set(next);
    }

    /// Run one request and report whether anything connected to the server.
    async fn sends(
        listener: tokio::net::TcpListener,
        corrections: CorrectionStream<'_>,
    ) -> (bool, Option<CorrectionError>) {
        use futures::TryStreamExt;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let server = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 8192];
            let _ = socket.read(&mut request).await.unwrap();
            socket
                .write_all(
                    b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
        };
        let answer = corrections.try_collect::<Vec<_>>();
        tokio::pin!(server, answer);
        let mut sent = false;
        loop {
            tokio::select! {
                () = &mut server, if !sent => sent = true,
                answer = &mut answer => return (sent, answer.err()),
            }
        }
    }

    #[tokio::test]
    async fn always_on_sends_to_the_provider_still_in_force() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (routed, _) = routed_to(listener.local_addr().unwrap(), |_| {});
        let request = routed.prepare("teh dog", Flow::AlwaysOn);
        assert_eq!(
            sends(listener, request.corrections).await,
            (true, Some(CorrectionError::RateLimited))
        );
    }

    #[tokio::test]
    async fn always_on_sends_nothing_once_the_provider_changed() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (routed, shared) = routed_to(listener.local_addr().unwrap(), |_| {});
        let request = routed.prepare("teh dog", Flow::AlwaysOn);
        choose_local(&shared);
        assert_eq!(
            sends(listener, request.corrections).await,
            (false, Some(CorrectionError::Unavailable))
        );
    }

    #[tokio::test]
    async fn always_on_sends_nothing_if_the_provider_changes_while_its_key_is_read() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (routed, _) = routed_to(listener.local_addr().unwrap(), choose_local);
        let request = routed.prepare("teh dog", Flow::AlwaysOn);
        assert_eq!(
            sends(listener, request.corrections).await,
            (false, Some(CorrectionError::Unavailable))
        );
    }

    #[tokio::test]
    async fn routed_corrector_switches_between_fast_local_llm_and_provider() {
        use futures::TryStreamExt;
        use gram_core::Correction;
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
        };

        struct FastStub;
        impl Corrector for FastStub {
            fn correct<'a>(&'a self, _: &'a str) -> CorrectionStream<'a> {
                Box::pin(stream::iter([Ok(Correction::new(0..3, "The"))]))
            }
        }

        // Mock OpenAI-compatible SSE server returning a copy-edited passage.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen_body = Arc::new(Mutex::new(String::new()));
        let seen_body_server = Arc::clone(&seen_body);
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = socket.read(&mut buf).await.unwrap();
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..n]);
                if let Some(split) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&request[..split]);
                    let content_len = headers
                        .lines()
                        .find_map(|line| {
                            let (k, v) = line.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    if request.len() >= split + 4 + content_len {
                        break;
                    }
                }
            }
            *seen_body_server.lock().unwrap() = String::from_utf8_lossy(&request).into_owned();
            let sse = concat!(
                "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"The people jump every time they're working with GrammarWord.\"},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n"
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                sse.len(),
                sse
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        });

        let fast = SharedCorrector::new(CorrectionPipeline::proofbird_only(FastStub));
        fast.dictionary().replace(["gramword".to_owned()]);
        let mut snap = config::ValidatedConfig::default();
        snap.rewrite.provider = gram_shell::RewriteChoice::LlamaCpp;
        snap.rewrite.endpoint = format!("http://{addr}/v1");
        snap.rewrite.model = "test-model".into();
        let shared_config = SharedConfig::new(snap);
        let rewriter = ConfiguredRewriter::from_snapshot(shared_config.clone(), None);
        let routed = RoutedCorrector::new(fast, shared_config.clone(), rewriter);

        // 1. Default `Fast` uses the fast pipeline.
        let fast_edits = routed
            .correct("teh dog")
            .try_collect::<Vec<_>>()
            .await
            .unwrap();
        assert_eq!(fast_edits, vec![Correction::new(0..3, "The")]);

        // 2. `LocalLlm` without a local model returns Unavailable cleanly.
        let mut next = shared_config.get();
        next.core.correction_engine = CorrectionEngine::LocalLlm;
        shared_config.set(next);
        let local_err = routed
            .correct("teh dog")
            .try_collect::<Vec<_>>()
            .await
            .unwrap_err();
        assert_eq!(local_err, CorrectionError::Unavailable);

        // 3. `Provider` streams from the configured Rewrite provider and applies diff + Dictionary.
        let mut next = shared_config.get();
        next.core.correction_engine = CorrectionEngine::Provider;
        shared_config.set(next);
        let input = "Teh people jumps eveytime their working with GramWord.";
        let provider_edits = routed.correct(input).try_collect::<Vec<_>>().await.unwrap();
        let mut out = input.to_owned();
        for edit in provider_edits.into_iter().rev() {
            out.replace_range(edit.range, &edit.replacement);
        }
        assert_eq!(
            out,
            "The people jump every time they're working with GramWord."
        );
        let body = seen_body.lock().unwrap().clone();
        // The benchmarked plain prompt (docs/correction-benchmark.md), not a reworded one.
        assert!(
            body.contains(
                "Correct spelling, grammar, and punctuation in the user's text. Make only necessary changes. Keep names, numbers, links, code and Markdown unchanged. Output only the full corrected text, with no introduction or explanation."
            ),
            "{body}"
        );
        assert!(body.contains("\"temperature\":0.0"), "{body}");
        let (_, json) = body.split_once("\r\n\r\n").unwrap();
        let payload: serde_json::Value = serde_json::from_str(json).unwrap();
        // A remote server also gets room for the model to think.
        assert_eq!(payload["max_tokens"], 64 + input.len().div_ceil(2) + 8_192);

        // 4. Oversized input (> 4,000 bytes) is rejected before contacting the provider.
        let oversized = "a".repeat(LLM_CORRECTION_INPUT_LIMIT + 1);
        let oversize_err = routed
            .correct(&oversized)
            .try_collect::<Vec<_>>()
            .await
            .unwrap_err();
        assert_eq!(oversize_err, CorrectionError::InvalidOutput);
    }
}
