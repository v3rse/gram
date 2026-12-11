mod anthropic;
// Reads `config`, which compiles only on Linux until #58.
#[cfg(target_os = "linux")]
mod configured;
mod openai;
mod opencode;

pub use anthropic::Anthropic;
#[cfg(target_os = "linux")]
pub use configured::ConfiguredRewriter;
pub use openai::OpenAiCompatible;
pub mod local;
pub use opencode::OpenCode;

pub(crate) use openai::secure_transport;
