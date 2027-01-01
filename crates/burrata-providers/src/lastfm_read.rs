//! Diagnostics for authenticated Last.fm read operations.

use reqwest::{header, Response};
use serde_json::Value;
use std::time::Duration;

pub(crate) const PRO_REQUIRED_CODE: u64 = 33;
pub(crate) const PRO_REQUIRED: &str =
    "Reading Last.fm catalog and chart data requires active Last.fm Pro on the account that owns the API key.";

const ERROR_BODY_LIMIT: usize = 4096;

pub(crate) fn error_code(value: &Value) -> Option<u64> {
    value.get("error").and_then(Value::as_u64)
}

pub(crate) fn supports_json(response: &Response) -> bool {
    response
        .headers()
        .get(header::CONTENT_TYPE)
        .is_none_or(|value| {
            value.to_str().ok().is_some_and(|value| {
                let media_type = value.split(';').next().unwrap_or_default().trim();
                media_type.eq_ignore_ascii_case("application/json")
            })
        })
}

/// Read only a small, complete error response. Never return the provider's message or URL.
pub(crate) async fn read_error_code(response: &mut Response) -> Option<u64> {
    if !supports_json(response)
        || response
            .content_length()
            .is_some_and(|size| size > ERROR_BODY_LIMIT as u64)
    {
        return None;
    }
    tokio::time::timeout(Duration::from_millis(500), async {
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if chunk.len() > ERROR_BODY_LIMIT.saturating_sub(body.len()) {
                return None;
            }
            body.extend_from_slice(&chunk);
        }
        error_code(&serde_json::from_slice(&body).ok()?)
    })
    .await
    .ok()
    .flatten()
}

#[cfg(test)]
pub(crate) async fn fixture_url(status: u16, content_type: &str, body: &str) -> reqwest::Url {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = reqwest::Url::parse(&format!(
        "http://{}/2.0/?api_key=synthetic-fixture-key",
        listener.local_addr().unwrap()
    ))
    .unwrap();
    let response = format!(
        "HTTP/1.1 {status} Fixture\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len(),
    );
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        let mut buffer = [0; 512];
        while !request.windows(4).any(|window| window == b"\r\n\r\n") {
            let size = stream.read(&mut buffer).await.unwrap();
            assert!(size > 0);
            request.extend_from_slice(&buffer[..size]);
        }
        stream.write_all(response.as_bytes()).await.unwrap();
    });
    url
}

#[cfg(test)]
pub(crate) async fn fixture_response(status: u16, content_type: &str, body: &str) -> Response {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap()
        .get(fixture_url(status, content_type, body).await)
        .send()
        .await
        .unwrap()
}
