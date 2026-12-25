use std::{
    fs,
    io::Read,
    net::Ipv4Addr,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::Duration,
};

use futures::{StreamExt, stream};
use gram_core::{RewriteError, RewriteStream, Rewriter, Tone};
use reqwest::{Client, RequestBuilder, Response, StatusCode, Url};
use serde::Deserialize;

use super::{
    ProviderStart,
    completion::{client, instructions, status_error, transport_error},
    send_completion,
};

const MAX_BODY_BYTES: usize = 1024 * 1024;
// OpenCode accepts any user name; this is the one its own clients send.
const USER: &str = "opencode";

/// A Rewrite through an OpenCode that is already running, using its one-shot
/// `generate/text` route: no tools, no session, no history. The answer is not
/// streamed, so the stream holds one chunk.
///
/// gram never starts OpenCode and never reads its model credentials. It
/// finds the local service through the file OpenCode writes for its own
/// clients, and asks the service for its PID before it sends the passage: the
/// PID must match the file.
pub struct OpenCode {
    client: Client,
    info: Url,
    endpoint: Url,
    password: String,
    pid: u32,
    model: Option<(String, String)>,
}

impl std::fmt::Debug for OpenCode {
    /// The service password never appears in debug output.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenCode")
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
struct Service {
    url: String,
    password: String,
    pid: u32,
}

impl OpenCode {
    /// `$XDG_STATE_HOME/opencode/service.json`, or under `~/.local/state`.
    pub fn default_service_path() -> Option<PathBuf> {
        crate::host::paths::state_home().map(|state| state.join("opencode").join("service.json"))
    }

    /// `model` is `provider/model` (for example `opencode-go/deepseek-v4-pro`).
    /// An empty `model` lets OpenCode choose its default.
    pub fn new(service: &Path, model: &str, deadline: Duration) -> Result<Self, RewriteError> {
        Self::with_client(client(deadline)?, service, model)
    }

    pub(super) fn with_client(
        client: Client,
        service: &Path,
        model: &str,
    ) -> Result<Self, RewriteError> {
        let model = match model.trim() {
            "" => None,
            model => {
                let (provider, id) = model.split_once('/').ok_or(RewriteError::Unavailable)?;
                if provider.is_empty() || id.is_empty() {
                    return Err(RewriteError::Unavailable);
                }
                Some((provider.to_owned(), id.to_owned()))
            }
        };
        let service = read_service(service)?;
        let base = loopback_url(&service.url)?;
        Ok(Self {
            client,
            info: route(&base, &["api", "info"])?,
            endpoint: route(&base, &["api", "experimental", "generate", "text"])?,
            password: service.password,
            pid: service.pid,
            model,
        })
    }

    pub(super) fn request(&self, text: String, tone: Tone) -> RewriteStream<'static> {
        self.request_with_instructions(text, instructions(tone), None)
    }

    pub(super) fn request_with_instructions(
        &self,
        text: String,
        system_prompt: String,
        start: Option<ProviderStart>,
    ) -> RewriteStream<'static> {
        // The route has no system prompt: the instructions go in the prompt,
        // and the passage is marked as data.
        let prompt = format!("{system_prompt}\n\n<passage>\n{text}\n</passage>");
        let mut body = serde_json::json!({ "prompt": prompt });
        if let Some((provider, id)) = &self.model {
            body["model"] = serde_json::json!({ "providerID": provider, "id": id });
        }
        // Dropping the stream drops these requests, which closes the connection.
        let identity = self
            .client
            .get(self.info.clone())
            .basic_auth(USER, Some(&self.password));
        let pid = self.pid;
        let request = self
            .client
            .post(self.endpoint.clone())
            .basic_auth(USER, Some(&self.password))
            .json(&body);
        stream::once(async move {
            // A file proves nothing about who listens on its URL now. Send the
            // passage only to the OpenCode that wrote it.
            confirm_identity(identity, pid).await?;
            let response = send_completion(request, start).await?;
            let status = response.status();
            let body = read_body(response).await?;
            if status != StatusCode::OK {
                return Err(failure(status, &body));
            }
            let answer: Answer =
                serde_json::from_slice(&body).map_err(|_| RewriteError::BadOutput)?;
            if answer.data.text.trim().is_empty() {
                return Err(RewriteError::BadOutput);
            }
            Ok(answer.data.text)
        })
        .boxed()
    }
}

impl Rewriter for OpenCode {
    fn rewrite(&self, text: String, tone: Tone) -> RewriteStream<'_> {
        self.request(text, tone)
    }
}

fn read_service(path: &Path) -> Result<Service, RewriteError> {
    // The file holds a password. Open it without following a symlink, and
    // judge the file that is open, not the name: it must be yours, and
    // readable by nobody else.
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(path)
        .map_err(|_| RewriteError::Unavailable)?;
    let metadata = file.metadata().map_err(|_| RewriteError::Unavailable)?;
    if !metadata.is_file()
        || metadata.uid() != rustix::process::geteuid().as_raw()
        || metadata.mode() & 0o177 != 0
    {
        return Err(RewriteError::Unavailable);
    }
    let mut text = String::new();
    file.by_ref()
        .take(MAX_BODY_BYTES as u64)
        .read_to_string(&mut text)
        .map_err(|_| RewriteError::Unavailable)?;
    let service: Service = serde_json::from_str(&text).map_err(|_| RewriteError::Unavailable)?;
    // Skip the request when the OpenCode that wrote the file has already
    // exited. This is only a shortcut: a PID can be reused, so the service
    // must also name its own PID (`confirm_identity`).
    if !crate::host::process::is_running(service.pid) {
        return Err(RewriteError::Unavailable);
    }
    Ok(service)
}

fn route(base: &Url, segments: &[&str]) -> Result<Url, RewriteError> {
    let mut url = base.clone();
    url.path_segments_mut()
        .map_err(|_| RewriteError::Unavailable)?
        .pop_if_empty()
        .extend(segments);
    Ok(url)
}

/// `GET /api/info` names the PID of the running service. It must be the PID
/// in the file, or whatever listens on the URL is not that OpenCode.
async fn confirm_identity(request: RequestBuilder, pid: u32) -> Result<(), RewriteError> {
    #[derive(Deserialize)]
    struct Info {
        pid: u32,
    }
    let response = request.send().await.map_err(transport_error)?;
    if response.status() != StatusCode::OK {
        return Err(RewriteError::Unavailable);
    }
    let body = read_body(response).await?;
    match serde_json::from_slice::<Info>(&body) {
        Ok(info) if info.pid == pid => Ok(()),
        _ => Err(RewriteError::Unavailable),
    }
}

/// The OpenCode service is on this machine and speaks plain HTTP. Refuse any
/// other address, so a changed file cannot send the password or the passage
/// elsewhere.
fn loopback_url(url: &str) -> Result<Url, RewriteError> {
    let mut url = Url::parse(url).map_err(|_| RewriteError::Unavailable)?;
    let loopback = match url.host_str() {
        // Dial the address itself: a name is resolved again at every request.
        Some("localhost") => {
            url.set_ip_host(Ipv4Addr::LOCALHOST.into())
                .map_err(|()| RewriteError::Unavailable)?;
            true
        }
        Some("[::1]") => true,
        Some(host) => host.parse::<Ipv4Addr>().is_ok_and(|ip| ip.is_loopback()),
        None => false,
    };
    if url.scheme() != "http"
        || !loopback
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(RewriteError::Unavailable);
    }
    Ok(url)
}

async fn read_body(mut response: Response) -> Result<Vec<u8>, RewriteError> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(transport_error)? {
        if body.len() + chunk.len() > MAX_BODY_BYTES {
            return Err(RewriteError::BadOutput);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

#[derive(Deserialize)]
struct Answer {
    data: Text,
}

#[derive(Deserialize)]
struct Text {
    text: String,
}

#[derive(Deserialize)]
struct Failure {
    #[serde(rename = "_tag")]
    tag: String,
    reason: Option<String>,
    status: Option<u16>,
}

/// Maps OpenCode's typed errors. Raw messages stay inside the adapter.
fn failure(status: StatusCode, body: &[u8]) -> RewriteError {
    let Ok(failure) = serde_json::from_slice::<Failure>(body) else {
        return status_error(status);
    };
    match (failure.tag.as_str(), failure.reason.as_deref()) {
        ("UnauthorizedError", _) | (_, Some("authentication")) => RewriteError::Auth,
        (_, Some("rate_limit")) => RewriteError::RateLimited,
        (_, Some("content_filter")) => RewriteError::BadOutput,
        ("ProviderRequestError", _) => failure
            .status
            .and_then(|code| StatusCode::from_u16(code).ok())
            .map_or(RewriteError::Unavailable, status_error),
        // Model not found, unsupported model, invalid request, unavailable.
        _ => status_error(status),
    }
}
