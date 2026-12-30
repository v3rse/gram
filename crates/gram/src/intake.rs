//! Shared transport policy for Gram's two v1 endpoints.
use std::time::Duration;

use reqwest::{Client, Response, Url};
use serde::Serialize;
use uuid::Uuid;

pub(crate) fn endpoint(raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    let local = matches!(url.host_str(), Some("127.0.0.1" | "[::1]"));
    if (cfg!(test) || gram_core::telemetry::TESTING) && !local {
        return None;
    }
    (url.scheme() == "https" || (local && url.scheme() == "http")).then_some(url)
}

pub(crate) fn client() -> Option<Client> {
    Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(3))
        .user_agent(concat!("gram/", env!("CARGO_PKG_VERSION")))
        .build()
        .ok()
}

pub(crate) async fn post(client: &Client, url: Url, body: Vec<u8>) -> reqwest::Result<Response> {
    client
        .post(url)
        .header("X-Gram-Schema", "1")
        .header("Content-Type", "application/json")
        .body(body)
        .send()
        .await
}

#[derive(Serialize)]
pub(crate) struct Metadata<'a> {
    schema_version: u8,
    install_id: Uuid,
    app_version: &'static str,
    os: &'static str,
    os_version: &'a str,
    arch: &'static str,
}

pub(crate) fn metadata(id: Uuid, version: &str) -> Metadata<'_> {
    Metadata {
        schema_version: 1,
        install_id: id,
        app_version: env!("CARGO_PKG_VERSION"),
        os: std::env::consts::OS,
        os_version: version,
        arch: std::env::consts::ARCH,
    }
}
