use gram_core::{
    CorrectionEngine, RewriteError,
    logline::{DiagnosticLog, EventCode, Field, Flow, Level, Outcome, ProviderId},
};
use reqwest::{RequestBuilder, Response};

mod anthropic;
mod configured;
mod openai;
mod opencode;

pub use anthropic::Anthropic;
pub use configured::ConfiguredRewriter;
pub use openai::OpenAiCompatible;
pub mod local;
pub use opencode::OpenCode;

pub(crate) use openai::secure_transport;

struct ProviderStart {
    log: DiagnosticLog,
    flow: Flow,
    engine: Option<CorrectionEngine>,
    provider: ProviderId,
}

impl ProviderStart {
    fn record(self) {
        let level = if self.flow == Flow::AlwaysOn {
            Level::Debug
        } else {
            Level::Info
        };
        let flow = Field::flow(self.flow);
        let provider = Field::provider(self.provider);
        let result = Field::result(Outcome::Started);
        match self.engine {
            Some(engine) => self.log.record(
                level,
                EventCode::Provider,
                &[flow, Field::engine(engine), provider, result],
            ),
            None => self
                .log
                .record(level, EventCode::Provider, &[flow, provider, result]),
        }
    }
}

/// Record an attempt to send a completion after validation and any provider preflight.
async fn send_completion(
    request: RequestBuilder,
    start: Option<ProviderStart>,
) -> Result<Response, RewriteError> {
    let (client, request) = request.build_split();
    let request = request.map_err(openai::transport_error)?;
    if let Some(start) = start {
        start.record();
    }
    client
        .execute(request)
        .await
        .map_err(openai::transport_error)
}
