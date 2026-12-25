use std::time::Duration;

use futures::{StreamExt, TryStreamExt, stream};
use gram_core::{RewriteError, RewriteStream, Rewriter, Tone};
use reqwest::{Client, Url, header};
use serde::Deserialize;

use super::{
    ProviderStart,
    completion::{Events, check_response, client, endpoint_url, instructions},
    send_completion,
};

const VERSION: &str = "2023-06-01";
// Room for the longest Rewrite gram accepts (16,000 bytes, about 4,000 tokens)
// plus the thinking some models do before they write.
const MAX_TOKENS: usize = 16_000;

/// Anthropic's native Messages API, with an API key.
pub struct Anthropic {
    client: Client,
    endpoint: Url,
    model: String,
    key: header::HeaderValue,
}

impl std::fmt::Debug for Anthropic {
    /// The key never appears in debug output.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Anthropic")
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

impl Anthropic {
    pub fn new(
        endpoint: &str,
        model: &str,
        key: &str,
        deadline: Duration,
    ) -> Result<Self, RewriteError> {
        Self::with_client(client(deadline)?, endpoint, model, key)
    }

    pub(super) fn with_client(
        client: Client,
        endpoint: &str,
        model: &str,
        key: &str,
    ) -> Result<Self, RewriteError> {
        let endpoint = endpoint_url(endpoint, &["messages"])?;
        if model.trim().is_empty() {
            return Err(RewriteError::Unavailable);
        }
        let mut key = header::HeaderValue::from_str(key).map_err(|_| RewriteError::Auth)?;
        key.set_sensitive(true);
        Ok(Self {
            client,
            endpoint,
            model: model.to_owned(),
            key,
        })
    }

    pub(super) fn request(&self, text: String, tone: Tone) -> RewriteStream<'static> {
        self.request_with_instructions(text, instructions(tone), None, None)
    }

    pub(super) fn request_with_instructions(
        &self,
        text: String,
        prompt: String,
        output_limit: Option<usize>,
        start: Option<ProviderStart>,
    ) -> RewriteStream<'static> {
        let mut body = serde_json::json!({
            "model": self.model,
            "max_tokens": output_limit.unwrap_or(MAX_TOKENS),
            "stream": true,
            "system": prompt,
            "messages": [{ "role": "user", "content": text }],
        });
        if let Some(thinking) = thinking_off(&self.model) {
            body["thinking"] = thinking;
        }
        let request = self
            .client
            .post(self.endpoint.clone())
            .header(header::ACCEPT, "text/event-stream")
            .header("x-api-key", self.key.clone())
            .header("anthropic-version", VERSION)
            .json(&body);
        stream::once(async move {
            let response = send_completion(request, start).await?;
            check_response(&response)?;
            Ok(stream::try_unfold(
                Message::new(Events::new(response)),
                |mut message| async move {
                    Ok(message.next_text().await?.map(|text| (text, message)))
                },
            ))
        })
        .try_flatten()
        .boxed()
    }
}

impl Rewriter for Anthropic {
    fn rewrite(&self, text: String, tone: Tone) -> RewriteStream<'_> {
        self.request(text, tone)
    }
}

/// Thinking adds seconds before the first text, so turn it off where the
/// model allows. Each model accepts a different set of values: Sonnet 5.5 and
/// Opus 5.5 reject `disabled` with a 400, and Fable 5.x rejects every explicit
/// setting. For those, and for any model not listed, send no field. A model
/// that thinks anyway sends `thinking` blocks, which `Message` skips.
///
/// Checked against the Claude API model notes (Dec 2026): `disabled` works on
/// Haiku 5.5 and Opus 5 and Sonnet 5 at the default effort; `between_tools`
/// is how Sonnet 5.5 runs without thinking. Models older than these think only
/// when asked.
fn thinking_off(model: &str) -> Option<serde_json::Value> {
    let kind = if is_model(model, "claude-sonnet-5-5") {
        "between_tools"
    } else if ["claude-haiku-5-5", "claude-opus-5", "claude-sonnet-5"]
        .into_iter()
        .any(|id| is_model(model, id))
    {
        "disabled"
    } else {
        return None;
    };
    Some(serde_json::json!({ "type": kind }))
}

/// `model` is `id`, or `id` with a date suffix (`claude-opus-5-20261101`).
fn is_model(model: &str, id: &str) -> bool {
    model.strip_prefix(id).is_some_and(|rest| {
        rest.is_empty()
            || rest
                .strip_prefix('-')
                .is_some_and(|date| date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()))
    })
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Event {
    ContentBlockDelta {
        index: u32,
        delta: Delta,
    },
    MessageDelta {
        delta: MessageDelta,
    },
    MessageStop,
    Error {
        error: ProviderError,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Delta {
    TextDelta {
        text: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct MessageDelta {
    stop_reason: Option<String>,
}

#[derive(Deserialize)]
struct ProviderError {
    #[serde(rename = "type")]
    kind: String,
}

impl ProviderError {
    fn reason(&self) -> RewriteError {
        match self.kind.as_str() {
            "authentication_error" | "permission_error" => RewriteError::Auth,
            "rate_limit_error" => RewriteError::RateLimited,
            "timeout_error" => RewriteError::Timeout,
            // `overloaded_error`, `api_error`, `not_found_error`, ...
            _ => RewriteError::Unavailable,
        }
    }
}

struct Message {
    events: Events,
    // The index of the first `text` block. A model that thinks first sends a
    // `thinking` block at index 0, so the text is not always there.
    text_index: Option<u32>,
    saw_text: bool,
    stop: Option<String>,
}

impl Message {
    fn new(events: Events) -> Self {
        Self {
            events,
            text_index: None,
            saw_text: false,
            stop: None,
        }
    }

    async fn next_text(&mut self) -> Result<Option<String>, RewriteError> {
        loop {
            let data = self.events.next_event().await?;
            let event: Event =
                serde_json::from_slice(&data).map_err(|_| RewriteError::BadOutput)?;
            match event {
                Event::ContentBlockDelta {
                    index,
                    delta: Delta::TextDelta { text },
                } if self.text_index.get_or_insert(index) == &index && !text.is_empty() => {
                    self.saw_text |= !text.trim().is_empty();
                    return Ok(Some(text));
                }
                Event::MessageDelta { delta } => self.stop = delta.stop_reason,
                // The stream is complete only at `message_stop`: a stream that
                // closes earlier is cut off and the Events reader reports it.
                Event::MessageStop => {
                    // `max_tokens` and `refusal` leave a cut-off or empty answer.
                    return match self.stop.as_deref() {
                        Some("end_turn" | "stop_sequence") if self.saw_text => Ok(None),
                        _ => Err(RewriteError::BadOutput),
                    };
                }
                Event::Error { error } => return Err(error.reason()),
                _ => {}
            }
        }
    }
}
