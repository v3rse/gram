//! A local stub server for Provider contract tests. No test touches the network.
#![allow(dead_code)]

use std::time::Duration;

use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader},
    net::{TcpListener, TcpStream},
    time::timeout,
};

pub const LIMIT: Duration = Duration::from_secs(3);
pub const EVENT_HEADERS: &str =
    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";

/// Binds a stub on loopback and returns it with its `http://127.0.0.1:port` URL.
pub async fn stub() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    (listener, url)
}

/// Accepts one request and returns the connection, the raw header lines
/// (lowercased names are not guaranteed: compare with `to_ascii_lowercase`)
/// and the JSON body.
pub async fn request(listener: TcpListener) -> (TcpStream, String, serde_json::Value) {
    request_on(&listener).await
}

/// Like `request`, for a stub that serves more than one request. A request
/// without a body (a GET) returns `null` for the body.
pub async fn request_on(listener: &TcpListener) -> (TcpStream, String, serde_json::Value) {
    let (conn, _) = timeout(LIMIT, listener.accept()).await.unwrap().unwrap();
    read_request(conn).await
}

/// Reads the same HTTP request over TCP or the local provider's Unix socket.
pub async fn read_request<S: AsyncRead + Unpin>(conn: S) -> (S, String, serde_json::Value) {
    let mut conn = BufReader::new(conn);
    let mut headers = String::new();
    let mut length = 0;
    loop {
        let mut line = String::new();
        conn.read_line(&mut line).await.unwrap();
        if line == "\r\n" {
            break;
        }
        assert!(!line.is_empty(), "request closed before headers");
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().unwrap();
        }
        headers.push_str(&line);
    }
    let mut body = vec![0; length];
    conn.read_exact(&mut body).await.unwrap();
    let body = if body.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&body).unwrap()
    };
    (conn.into_inner(), headers, body)
}

/// The header lines in lowercase, for case-insensitive checks.
pub fn lower(headers: &str) -> String {
    headers.to_ascii_lowercase()
}
