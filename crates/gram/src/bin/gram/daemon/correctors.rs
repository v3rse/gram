//! The Correctors the core calls: the Fast pipeline, which Setup can reload, and the router
//! that picks Fast or an LLM tier from the live config.

use std::{
    panic::AssertUnwindSafe,
    sync::{Arc, RwLock},
    task::Poll,
};

use futures::{StreamExt, TryStreamExt, stream};
use gram::{
    config::{self, SharedConfig},
    provider::ConfiguredRewriter,
};
use gram_core::{
    CORRECTION_INSTRUCTIONS, CorrectionEngine, CorrectionError, CorrectionPipeline,
    CorrectionRequest, CorrectionStream, Corrector, Dictionary, PartStream, Passage, PassageStart,
    RewriteError, RewriteStream,
    logline::{DiagnosticLog, EventCode, Field, Flow, Level, Outcome, ProviderId},
    platform::PlatformError,
};

use super::sentence_cache::{Scope, SentenceCache};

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
        self.correct_with_start(text, PassageStart::Standalone)
    }
}

impl SharedCorrector {
    fn correct_with_start<'a>(
        &'a self,
        text: &'a str,
        start: PassageStart,
    ) -> CorrectionStream<'a> {
        let pipeline = self.current();
        // Keep inference inside the returned stream so canceling a check releases
        // the engine future and its session lock.
        let corrections = async_stream::stream! {
            let mut stream = pipeline.correct_with_start(text, start);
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
    cache: SentenceCache,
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
        let cache = SentenceCache::default();
        let stale = cache.clone();
        config.on_change(move || stale.clear());
        Self {
            fast,
            config,
            rewriter,
            cache,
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
        RewriteError::KeyStore(PlatformError::KeyringLocked) => CorrectionError::KeyringLocked,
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
    if engine == CorrectionEngine::LocalLlm
        || (engine == CorrectionEngine::Provider
            && config.rewrite.provider == gram_shell::RewriteChoice::Local)
    {
        return format!("{engine:?} {:?}", config.rewrite.local_model);
    }
    #[cfg(not(feature = "local-only"))]
    if engine == CorrectionEngine::Provider {
        let rewrite = &config.rewrite;
        return format!(
            "{engine:?} {:?} {:?} {:?}",
            rewrite.provider, rewrite.model, rewrite.endpoint
        );
    }
    format!("{engine:?}")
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
        self.prepare(text.to_owned(), Flow::Fix)
            .parts
            .map(|part| match part {
                Ok(edits) => edits.into_iter().map(Ok).collect(),
                Err(error) => vec![Err(error)],
            })
            .flat_map(stream::iter)
            .boxed()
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
        let config = self.config.get();
        CorrectionRequest {
            source: correction_source(&config),
            parts: self.answer(config, text, flow, start),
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
    fn answer(
        &self,
        config: config::ValidatedConfig,
        text: String,
        flow: Flow,
        start: PassageStart,
    ) -> PartStream<'_> {
        let engine = config.core.correction_engine;
        let parts = match engine {
            #[cfg(feature = "hex-spike")]
            CorrectionEngine::Hex => stream::once(async move {
                let hex = self.hex().await?;
                let mut kept = Vec::new();
                let mut corrections = self.fast.correct(&text);
                while let Some(edit) = corrections.next().await {
                    let edit = edit?;
                    if hex.keeps(&text, &edit).await? {
                        kept.push(edit);
                    }
                }
                Ok(kept)
            })
            .boxed(),
            CorrectionEngine::Fast => stream::once(async move {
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
                self.fast
                    .correct_with_start(&text, start)
                    .try_collect()
                    .await
            })
            .boxed(),
            CorrectionEngine::LocalLlm | CorrectionEngine::Provider
                if text.len() > LLM_CORRECTION_INPUT_LIMIT =>
            {
                return stream::iter([Err(CorrectionError::InvalidOutput)]).boxed();
            }
            CorrectionEngine::LocalLlm => self.by_sentence(config, text, flow),
            // One request for the passage. A request for each sentence could cost more and reach
            // a rate limit sooner, and gram cannot tell for which Provider that is true.
            #[cfg(feature = "local-only")]
            CorrectionEngine::Provider => self.by_sentence(config, text, flow),
            #[cfg(not(feature = "local-only"))]
            CorrectionEngine::Provider => stream::once(async move {
                let output = self.ask(&config, flow, text.clone()).await?;
                gram_core::diff_llm_corrections(&text, &output, &self.fast.dictionary().snapshot())
            })
            .boxed(),
        };
        AssertUnwindSafe(parts)
            .catch_unwind()
            .map(|result| result.unwrap_or(Err(CorrectionError::Unavailable)))
            .boxed()
    }

    /// One request to the local model for each sentence, in order, and one part for each answer.
    /// A cache hit requires the full request text, including up to two prior corrected sentences.
    fn by_sentence(
        &self,
        config: config::ValidatedConfig,
        text: String,
        flow: Flow,
    ) -> PartStream<'_> {
        Box::pin(async_stream::stream! {
            let dictionary = self.fast.dictionary().snapshot();
            let answers = self.cache.run(Scope {
                engine: config.core.correction_engine,
                model: self.rewriter.local_model(),
                prompt: CORRECTION_INSTRUCTIONS,
                dictionary: dictionary.clone(),
            });
            let mut passage = Passage::new(text, dictionary.clone());
            while let Some(request) = passage.next_request() {
                if self.config.get().rewrite.local_model != config.rewrite.local_model {
                    yield Err(CorrectionError::Unavailable);
                    return;
                }
                let known = answers.get(&request.input);
                let fresh = known.is_none();
                let output = match known {
                    Some(answer) => Ok(answer),
                    None => self.ask_local(&config, flow, &request.input, &dictionary).await,
                };
                match output {
                    Ok(output) => {
                        let part = passage.answer(&request, &output);
                        if fresh && part.is_ok() {
                            answers.put(request.input, output);
                        }
                        yield part;
                    }
                    // The model gave no usable answer for this sentence. The next one still can.
                    Err(CorrectionError::InvalidOutput) => {
                        yield Err(CorrectionError::InvalidOutput);
                    }
                    // The server is gone or too slow, and it would be for every other sentence.
                    Err(error) => {
                        yield Err(error);
                        return;
                    }
                }
            }
        })
    }

    /// The cache key and both diffs use the original text. Only the local
    /// model sees spelling clues, and it still answers once per sentence.
    async fn ask_local(
        &self,
        config: &config::ValidatedConfig,
        flow: Flow,
        original: &str,
        dictionary: &std::collections::HashSet<String>,
    ) -> Result<String, CorrectionError> {
        let Some(input) = gram_spelling::LocalSpellingInput::prepare(original, dictionary)
            .filter(|input| input.text().len() <= LLM_CORRECTION_INPUT_LIMIT)
        else {
            return self.ask(config, flow, original.to_owned()).await;
        };
        let output = self.ask(config, flow, input.text().to_owned()).await?;
        input.resolve(output).ok_or(CorrectionError::InvalidOutput)
    }

    /// Send `input` to the LLM that `config` names and return its whole answer.
    async fn ask(
        &self,
        config: &config::ValidatedConfig,
        flow: Flow,
        input: String,
    ) -> Result<String, CorrectionError> {
        let mut chunks = self.rewriter.correction(
            config.core.correction_engine,
            config.rewrite.clone(),
            flow,
            input,
            CORRECTION_INSTRUCTIONS.into(),
        );
        // Always-on runs unasked, so it may only send where Settings and the tray say.
        if flow == Flow::AlwaysOn {
            chunks = while_in_force(chunks, self.config.clone(), correction_source(config));
        }
        let mut output = String::new();
        while let Some(chunk) = chunks.next().await {
            let part = chunk.map_err(map_rewrite_error)?;
            if output.len() + part.len() > 16_000 {
                return Err(CorrectionError::InvalidOutput);
            }
            output.push_str(&part);
        }
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    #[tokio::test]
    async fn fast_logs_started_only_when_the_engine_runs() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("daemon.log");
        let mut snapshot = gram::config::ValidatedConfig::default();
        snapshot.core.correction_engine = CorrectionEngine::Fast;
        let config = SharedConfig::new(snapshot);
        let corrector = RoutedCorrector::new(
            SharedCorrector::unavailable(),
            config.clone(),
            ConfiguredRewriter::from_snapshot(config, None),
        )
        .with_log(gram::daemon_log::DaemonLog::new(path.clone()).sink());

        drop(corrector.prepare("A draft".into(), Flow::Review));
        let started = if cfg!(feature = "local-only") {
            "INFO inference flow=review engine=fast backend=fast result=started"
        } else {
            "INFO provider flow=review engine=fast provider=fast result=started"
        };
        assert!(
            !std::fs::read_to_string(&path)
                .unwrap_or_default()
                .contains(started)
        );

        corrector
            .prepare("A draft".into(), Flow::Review)
            .parts
            .next()
            .await;
        assert_eq!(
            std::fs::read_to_string(path)
                .unwrap()
                .matches(started)
                .count(),
            1
        );
    }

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

    #[cfg(not(feature = "local-only"))]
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

        let request = routed.prepare("teh dog".into(), Flow::Fix);
        assert_eq!(request.source, routed.source());

        // The user picks another Provider before the request leaves. A Fix they asked for
        // still goes where it was prepared to go.
        let mut next = shared.get();
        next.rewrite.provider = gram_shell::RewriteChoice::Local;
        shared.set(next);
        assert_ne!(request.source, routed.source());

        let error = request.parts.try_collect::<Vec<_>>().await;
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
        let rewriter = ConfiguredRewriter::from_snapshot(shared.clone(), None);
        #[cfg(feature = "local-only")]
        let _ = keys;
        #[cfg(not(feature = "local-only"))]
        let seen = shared.clone();
        #[cfg(not(feature = "local-only"))]
        let rewriter = rewriter.with_keys(move |_| {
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
        parts: PartStream<'_>,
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
        let answer = parts.try_collect::<Vec<_>>();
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
    async fn always_on_respects_the_build_policy_even_for_a_raw_snapshot() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (routed, _) = routed_to(listener.local_addr().unwrap(), |_| {});
        let request = routed.prepare("teh dog".into(), Flow::AlwaysOn);
        assert_eq!(
            sends(listener, request.parts).await,
            if cfg!(feature = "local-only") {
                (false, Some(CorrectionError::Unavailable))
            } else {
                (true, Some(CorrectionError::RateLimited))
            }
        );
    }

    #[tokio::test]
    async fn always_on_sends_nothing_once_the_provider_changed() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (routed, shared) = routed_to(listener.local_addr().unwrap(), |_| {});
        let request = routed.prepare("teh dog".into(), Flow::AlwaysOn);
        choose_local(&shared);
        assert_eq!(
            sends(listener, request.parts).await,
            (false, Some(CorrectionError::Unavailable))
        );
    }

    #[tokio::test]
    async fn always_on_sends_nothing_if_the_provider_changes_while_its_key_is_read() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (routed, _) = routed_to(listener.local_addr().unwrap(), choose_local);
        let request = routed.prepare("teh dog".into(), Flow::AlwaysOn);
        assert_eq!(
            sends(listener, request.parts).await,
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
        snap.core.correction_engine = CorrectionEngine::Fast;
        snap.rewrite.provider = gram_shell::RewriteChoice::LlamaCpp;
        snap.rewrite.endpoint = format!("http://{addr}/v1");
        snap.rewrite.model = "test-model".into();
        let shared_config = SharedConfig::new(snap);
        let rewriter = ConfiguredRewriter::from_snapshot(shared_config.clone(), None);
        let routed = RoutedCorrector::new(fast, shared_config.clone(), rewriter);

        // 1. Legacy `Fast` uses the fast pipeline.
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
        if cfg!(feature = "local-only") {
            assert_eq!(
                routed.correct(input).next().await,
                Some(Err(CorrectionError::Unavailable))
            );
            assert!(seen_body.lock().unwrap().is_empty());
            return;
        }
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

/// The local LLM tier against a stand-in for `llama-server` on a Unix socket.
#[cfg(test)]
mod by_sentence {
    use std::{fs, io, path::Path, sync::Mutex, time::Duration};

    use futures::{FutureExt, future::BoxFuture};
    use gram::{
        SystemClock,
        provider::local::{Asset, Launch, LocalAssets, LocalProvider, Running},
    };
    use gram_core::{Correction, CorrectionPart};
    use sha2::{Digest, Sha256};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, UnixListener},
    };

    use super::*;

    const TEXT: &str = "We was late today. He dont mind it. They was very tired.";

    /// What the model was sent, and how it answers. `None` never answers.
    #[derive(Clone)]
    struct Model {
        sent: Arc<Mutex<Vec<String>>>,
        answer: fn(&str) -> Option<String>,
    }

    impl Model {
        fn new(answer: fn(&str) -> Option<String>) -> Self {
            Self {
                sent: Arc::default(),
                answer,
            }
        }

        /// The requests since the last call.
        fn take(&self) -> Vec<String> {
            std::mem::take(&mut self.sent.lock().unwrap())
        }

        async fn serve(self, mut conn: impl AsyncReadExt + AsyncWriteExt + Unpin) {
            let mut request = Vec::new();
            let mut chunk = [0; 4096];
            let body = loop {
                let n = conn.read(&mut chunk).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                request.extend_from_slice(&chunk[..n]);
                let Some(at) = request.windows(4).position(|w| w == b"\r\n\r\n") else {
                    continue;
                };
                if let Ok(body) = serde_json::from_slice::<serde_json::Value>(&request[at + 4..]) {
                    break body;
                }
            };
            let input = body["messages"][1]["content"].as_str().unwrap().to_owned();
            let answer = (self.answer)(&input);
            self.sent.lock().unwrap().push(input);
            let Some(answer) = answer else {
                return std::future::pending().await;
            };
            let event = serde_json::json!({
                "choices": [{ "index": 0, "delta": { "content": answer }, "finish_reason": "stop" }]
            });
            let body = format!("data: {event}\n\ndata: [DONE]\n\n");
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = conn.write_all(response.as_bytes()).await;
        }
    }

    fn fix(input: &str) -> Option<String> {
        Some(
            input
                .replace("We was", "We were")
                .replace("He dont", "He doesn't")
                .replace("They was", "They were"),
        )
    }

    struct Server {
        socket: std::path::PathBuf,
        accepting: tokio::task::JoinHandle<()>,
        _folder: tempfile::TempDir,
    }

    impl Drop for Server {
        fn drop(&mut self) {
            self.accepting.abort();
        }
    }

    impl Running for Server {
        fn socket(&self) -> &Path {
            &self.socket
        }

        fn has_exited(&mut self) -> bool {
            false
        }
    }

    impl Launch for Model {
        fn launch(&self, _path: std::path::PathBuf) -> BoxFuture<'_, io::Result<Box<dyn Running>>> {
            let model = self.clone();
            async move {
                let folder = tempfile::tempdir()?;
                let socket = folder.path().join("llama.sock");
                let listener = UnixListener::bind(&socket)?;
                let accepting = tokio::spawn(async move {
                    while let Ok((conn, _)) = listener.accept().await {
                        tokio::spawn(model.clone().serve(conn));
                    }
                });
                Ok(Box::new(Server {
                    socket,
                    accepting,
                    _folder: folder,
                }) as Box<dyn Running>)
            }
            .boxed()
        }
    }

    struct Rig {
        routed: RoutedCorrector,
        config: SharedConfig,
        model: Model,
        files: tempfile::TempDir,
    }

    fn rig(answer: fn(&str) -> Option<String>) -> Rig {
        let files = tempfile::tempdir().unwrap();
        let runtime = files.path().join("runtime");
        fs::create_dir(&runtime).unwrap();
        fs::write(runtime.join("llama-server"), "stand-in").unwrap();
        LocalAssets::write_runtime_manifest(&runtime).unwrap();
        let weights = files.path().join("model.gguf");
        fs::write(&weights, "weights").unwrap();
        let asset = |bytes: &[u8]| Asset {
            url: String::new(),
            size: bytes.len() as u64,
            sha256: format!("{:x}", Sha256::digest(bytes)),
        };
        let assets = LocalAssets::new(weights, runtime, asset(b"weights"), asset(b""));
        let model = Model::new(answer);
        let local = LocalProvider::new(assets, model.clone(), SystemClock);

        let mut snapshot = config::ValidatedConfig::default();
        snapshot.core.correction_engine = CorrectionEngine::LocalLlm;
        let config = SharedConfig::new(snapshot);
        let routed = RoutedCorrector::new(
            SharedCorrector::unavailable(),
            config.clone(),
            ConfiguredRewriter::from_snapshot(config.clone(), Some(local)),
        );
        Rig {
            routed,
            config,
            model,
            files,
        }
    }

    impl Rig {
        async fn check(&self, text: &str) -> Vec<CorrectionPart> {
            self.routed
                .prepare(text.to_owned(), Flow::Fix)
                .parts
                .collect()
                .await
        }

        async fn fixed(&self, text: &str) -> String {
            let mut out = text.to_owned();
            let parts = self.check(text).await;
            for edit in parts.into_iter().flat_map(Result::unwrap).rev() {
                out.replace_range(edit.range, &edit.replacement);
            }
            out
        }
    }

    #[tokio::test]
    async fn tier_changes_invalidate_prepared_and_cached_local_corrections() {
        let rig = rig(fix);
        let text = "We was late.";
        assert_eq!(rig.fixed(text).await, "We were late.");
        let request = rig.routed.prepare(text.into(), Flow::Fix);
        let mut next = rig.config.get();
        next.rewrite.local_model = gram_core::LocalModelTier::Accurate;
        rig.config.set(next);
        assert_ne!(rig.routed.source(), request.source);
        assert_eq!(
            request.parts.collect::<Vec<_>>().await,
            [Err(CorrectionError::Unavailable)]
        );
        assert_eq!(rig.check(text).await, [Err(CorrectionError::Unavailable)]);
        assert_eq!(rig.model.take(), [text]);
    }

    #[tokio::test]
    async fn local_model_sees_spelling_clues_but_edits_and_undo_use_the_original() {
        let rig = rig(|input| Some(input.replace("keeps", "keep").replace("losst", "lost")));
        let original = "Those childrens keeps gettin losst.";
        let parts = rig.check(original).await;
        assert_eq!(rig.model.take(), ["Those children keeps getting losst."]);
        let edits = parts.into_iter().collect::<Result<Vec<_>, _>>().unwrap();
        let fixed = gram_core::apply_corrections_to_text(original, edits.concat())
            .unwrap()
            .unwrap();
        assert_eq!(fixed.text, "Those children keep getting lost.");
        assert_eq!(fixed.undo.apply(&fixed.text).unwrap(), original);
        assert_eq!(rig.fixed(original).await, fixed.text);
        assert!(rig.model.take().is_empty());
        rig.routed.fast.dictionary().replace(["gettin".to_owned()]);
        rig.check(original).await;
        assert_eq!(rig.model.take(), [original]);
    }

    #[tokio::test]
    async fn spelling_clues_never_expand_a_request_past_the_input_limit() {
        let rig = rig(fix);
        let tail = " realy like your singin.";
        let original = format!(
            "{}{tail}",
            "a".repeat(LLM_CORRECTION_INPUT_LIMIT - tail.len())
        );
        assert!(
            gram_spelling::LocalSpellingInput::prepare(&original, &Default::default()).is_some()
        );
        assert_eq!(rig.fixed(&original).await, original);
        assert_eq!(rig.model.take(), [original]);
    }

    #[tokio::test]
    async fn an_incomplete_answer_to_a_spelling_choice_is_never_cached() {
        let rig = rig(|_| Some("I really like singing.".into()));
        for _ in 0..2 {
            assert_eq!(
                rig.check("I realy like your singin.").await,
                [Err(CorrectionError::InvalidOutput)]
            );
            assert_eq!(rig.model.take(), ["I realy like your/you're singing."]);
        }
    }

    #[tokio::test]
    async fn each_sentence_is_one_request_and_one_part_in_order() {
        let rig = rig(fix);
        let parts = rig.check(TEXT).await;
        assert_eq!(
            parts,
            [
                Ok(vec![Correction::new(3..6, "were")]),
                Ok(vec![Correction::new(22..26, "doesn't")]),
                Ok(vec![Correction::new(41..44, "were")]),
            ]
        );
        assert_eq!(
            rig.model.take(),
            [
                "We was late today.",
                "We were late today. He dont mind it.",
                "We were late today. He doesn't mind it. They was very tired.",
            ]
        );
    }

    #[tokio::test]
    async fn only_the_edited_sentence_is_sent_again() {
        let rig = rig(fix);
        rig.check(TEXT).await;
        rig.model.take();

        rig.check(TEXT).await;
        assert!(rig.model.take().is_empty(), "nothing changed");

        // The edit moves the sentences after it, and they are still known.
        let longer = format!("It rained all of Monday. {TEXT}");
        let fixed = rig.fixed(&longer).await;
        assert_eq!(
            fixed,
            "It rained all of Monday. We were late today. He doesn't mind it. They were very tired."
        );
        assert_eq!(
            rig.model.take(),
            [
                "It rained all of Monday.",
                // Its neighbours are new, so what would be sent is new too.
                "It rained all of Monday. We was late today.",
                "It rained all of Monday. We were late today. He dont mind it.",
            ]
        );

        let edited = TEXT.replace("very tired", "so tired");
        rig.check(&edited).await;
        assert_eq!(
            rig.model.take(),
            ["We were late today. He doesn't mind it. They was so tired."]
        );
    }

    #[tokio::test]
    async fn a_dictionary_word_protects_a_sentence_that_was_already_checked() {
        let rig = rig(|input| Some(input.replace("gramword", "grammar word")));
        let text = "We all use gramword daily.";
        assert_eq!(rig.fixed(text).await, "We all use grammar word daily.");
        rig.routed
            .fast
            .dictionary()
            .replace(["gramword".to_owned()]);
        assert_eq!(rig.fixed(text).await, text);
    }

    #[tokio::test]
    async fn any_settings_change_empties_the_cache() {
        let rig = rig(fix);
        rig.check(TEXT).await;
        rig.model.take();
        let mut next = rig.config.get();
        next.core.correction_engine = CorrectionEngine::Fast;
        rig.config.set(next.clone());
        next.core.correction_engine = CorrectionEngine::LocalLlm;
        rig.config.set(next);
        rig.check(TEXT).await;
        assert_eq!(rig.model.take().len(), 3);
    }

    #[tokio::test]
    async fn one_failed_sentence_of_three_keeps_the_others_and_is_asked_again() {
        let rig = rig(|input| {
            if input.ends_with("mind it.") {
                Some("I'm sorry, I cannot help with that request at all.".into())
            } else {
                fix(input)
            }
        });
        let parts = rig.check(TEXT).await;
        assert!(parts[0].is_ok() && parts[2].is_ok());
        assert_eq!(parts[1], Err(CorrectionError::InvalidOutput));
        rig.model.take();
        rig.check(TEXT).await;
        assert_eq!(rig.model.take(), ["We were late today. He dont mind it."]);
    }

    #[tokio::test]
    async fn a_dropped_run_sends_nothing_more_and_caches_no_unfinished_answer() {
        let rig = rig(|input| {
            if input.ends_with("mind it.") {
                None
            } else {
                fix(input)
            }
        });
        let mut parts = rig.routed.prepare(TEXT.to_owned(), Flow::Fix).parts;
        assert!(parts.next().await.unwrap().is_ok());
        let waiting = tokio::time::timeout(Duration::from_millis(300), parts.next()).await;
        assert!(
            waiting.is_err(),
            "the second sentence is still being checked"
        );
        drop(parts);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(rig.model.take().len(), 2, "the third was never sent");

        // The finished sentence is known. The one that was cut off is asked about again.
        let mut parts = rig.routed.prepare(TEXT.to_owned(), Flow::Fix).parts;
        assert!(parts.next().await.unwrap().is_ok());
        assert!(rig.model.take().is_empty());
    }

    #[tokio::test]
    async fn always_on_sends_no_further_sentence_once_the_engine_changed() {
        let rig = rig(fix);
        let mut parts = rig.routed.prepare(TEXT.to_owned(), Flow::AlwaysOn).parts;
        assert!(parts.next().await.unwrap().is_ok());
        let mut next = rig.config.get();
        next.core.correction_engine = CorrectionEngine::Fast;
        rig.config.set(next);
        assert_eq!(parts.next().await, Some(Err(CorrectionError::Unavailable)));
        assert_eq!(parts.next().await, None);
        assert_eq!(rig.model.take().len(), 1);
    }

    #[tokio::test]
    async fn a_missing_server_fails_once_and_not_for_every_sentence() {
        let rig = rig(fix);
        fs::remove_file(rig.files.path().join("model.gguf")).unwrap();
        assert_eq!(rig.check(TEXT).await, [Err(CorrectionError::Unavailable)]);
    }

    #[tokio::test]
    async fn a_provider_gets_the_whole_passage_in_one_request_and_no_cache() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
        let model = Model::new(fix);
        let server = model.clone();
        let accepting = tokio::spawn(async move {
            while let Ok((conn, _)) = listener.accept().await {
                tokio::spawn(server.clone().serve(conn));
            }
        });
        let rig = rig(fix);
        let mut next = rig.config.get();
        next.core.correction_engine = CorrectionEngine::Provider;
        next.rewrite.provider = gram_shell::RewriteChoice::LlamaCpp;
        next.rewrite.endpoint = endpoint;
        next.rewrite.model = "some-model".into();
        rig.config.set(next);
        if cfg!(feature = "local-only") {
            use gram_core::{Rewriter, Tone};
            for flow in [Flow::Fix, Flow::Review, Flow::AlwaysOn] {
                let request = rig.routed.prepare(TEXT.to_owned(), flow);
                let parts: Vec<_> = request.parts.collect().await;
                assert_eq!(parts.len(), 3);
                assert!(parts.iter().all(|part| part.as_ref().unwrap().len() == 1));
            }
            let mut rewrite = rig.routed.rewriter.rewrite(TEXT.into(), Tone::Concise);
            assert_eq!(rewrite.next().await, Some(Ok(fix(TEXT).unwrap())));
            // All three flows use the local sentence cache. Only Rewrite sends the passage.
            assert_eq!(
                rig.model.take(),
                [
                    "We was late today.",
                    "We were late today. He dont mind it.",
                    "We were late today. He doesn't mind it. They was very tired.",
                    TEXT,
                ]
            );
            assert!(model.take().is_empty());
            accepting.abort();
            return;
        }
        for _ in 0..2 {
            let parts = rig.check(TEXT).await;
            assert_eq!(parts.len(), 1);
            assert_eq!(parts[0].as_ref().unwrap().len(), 3);
            assert_eq!(model.take(), [TEXT]);
        }
        assert!(rig.model.take().is_empty());
        accepting.abort();
    }

    #[cfg(not(feature = "local-only"))]
    #[tokio::test]
    async fn key_storage_failures_reach_fix_and_review_surfaces() {
        use futures::channel::mpsc;
        use gram_core::{
            Command, Core, SurfaceState, Trigger,
            platform::{FieldGeometry, PlatformError, ScreenRect},
            testing::{FakeClock, FakeField, FakePlatformAdapter},
        };
        use gram_shell::RewriteChoice;

        const DRAFT: &str = "We was late today.";
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
        let model = Model::new(fix);
        let server = model.clone();
        let accepting = tokio::spawn(async move {
            while let Ok((conn, _)) = listener.accept().await {
                tokio::spawn(server.clone().serve(conn));
            }
        });

        let rect = |x, y, width, height| ScreenRect {
            x,
            y,
            width,
            height,
        };
        let bounds = rect(40.0, 300.0, 900.0, 40.0);
        let mut field = FakeField::new(DRAFT);
        field.geometry = Some(FieldGeometry {
            bounds: Some(bounds),
            visible_bounds: Some(bounds),
            caret: None,
            window: rect(0.0, 0.0, 1000.0, 600.0),
            work_area: rect(0.0, 0.0, 1000.0, 600.0),
        });

        for trigger in [Trigger::Fix, Trigger::Review] {
            for (provider, lookup, error_label) in [
                (
                    RewriteChoice::OpenAi,
                    Err(PlatformError::KeyringLocked),
                    Some("Your keyring is locked. Unlock it and try again."),
                ),
                (
                    RewriteChoice::OpenAi,
                    Ok(None),
                    Some("Correction engine unavailable"),
                ),
                (RewriteChoice::OpenAi, Ok(Some("test-key")), None),
                (
                    RewriteChoice::LlamaCpp,
                    Err(PlatformError::Unavailable),
                    None,
                ),
                (
                    RewriteChoice::LlamaCpp,
                    Err(PlatformError::KeyringLocked),
                    None,
                ),
            ] {
                let mut snapshot = config::ValidatedConfig::default();
                snapshot.core.correction_engine = CorrectionEngine::Provider;
                snapshot.rewrite.provider = provider;
                snapshot.rewrite.endpoint = endpoint.clone();
                snapshot.rewrite.model = "test".into();
                let config = SharedConfig::new(snapshot);
                let rewriter = ConfiguredRewriter::from_snapshot(config.clone(), None)
                    .with_key_lookup(move |_| lookup.map(|key| key.map(str::to_owned)));
                let routed = RoutedCorrector::new(SharedCorrector::unavailable(), config, rewriter);
                let adapter = FakePlatformAdapter::new(field.clone());
                let mut core = Core::new(adapter.clone(), routed, FakeClock::default());
                let (commands, inbox) = mpsc::unbounded();
                let (emit, mut surfaces) = mpsc::unbounded();
                commands.unbounded_send(Command::Trigger(trigger)).unwrap();
                let surface = tokio::time::timeout(Duration::from_secs(3), async {
                    let mut settled = surfaces.by_ref().filter(|state| {
                        std::future::ready(!matches!(
                            state,
                            SurfaceState::Idle | SurfaceState::Busy { .. }
                        ))
                    });
                    tokio::select! {
                        _ = core.run(inbox, |state| emit.unbounded_send(state).unwrap()) => {
                            panic!("core stopped before the result");
                        }
                        state = settled.next() => state.unwrap(),
                    }
                })
                .await
                .unwrap();
                let expected_label = error_label.unwrap_or(match trigger {
                    Trigger::Fix => "1 fixed",
                    Trigger::Review => "Review 1/1",
                    Trigger::Rewrite => unreachable!(),
                });
                assert_eq!(
                    surface.label().as_deref(),
                    Some(expected_label),
                    "{trigger:?} with {provider:?} and lookup error {:?}",
                    lookup.err()
                );
                let expected_text = if trigger == Trigger::Fix && error_label.is_none() {
                    "We were late today."
                } else {
                    DRAFT
                };
                assert_eq!(adapter.field_text().as_deref(), Some(expected_text));
            }
        }
        assert_eq!(model.take(), [DRAFT; 6]);
        accepting.abort();
    }
}
