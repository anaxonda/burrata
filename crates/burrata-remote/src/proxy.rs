//! A loopback proxy for audio. The native decoder reads plain HTTP URLs and
//! knows nothing about certificate pins or device tokens, so it is pointed at
//! `http://127.0.0.1:<port>/remote-audio/<secret>/v1/stream/...` and this proxy forwards
//! the request (with its `Range`) to the daemon over the pinned connection,
//! adding the token. The secret path segment keeps other local software from
//! using the proxy; only `GET`/`HEAD` of `/v1/stream/` and artwork paths are
//! forwarded (the webview loads artwork `<img>` URLs through it too).
use crate::client::RemoteClient;
use axum::{
    body::Body,
    extract::State,
    http::{header, HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode},
    response::Response,
    Router,
};
use std::{net::SocketAddr, sync::Arc};

pub struct AudioProxy {
    addr: SocketAddr,
    secret: String,
    task: tokio::task::JoinHandle<()>,
}

#[derive(Clone)]
struct ProxyState {
    client: Arc<RemoteClient>,
    secret: Arc<str>,
}

const FORWARDED: &[&str] = &[
    "content-type",
    "content-length",
    "accept-ranges",
    "content-range",
    "content-disposition",
    "x-burrata-duration",
    "x-burrata-start",
    "x-burrata-gain-db",
];

/// Audio and artwork: what a decoder or an `<img>` needs to load by URL.
fn allowed_target(target: &str) -> bool {
    target.starts_with("/v1/stream/") || target.starts_with("/v1/assets/artwork?")
}

fn refuse(status: StatusCode) -> Response {
    Response::builder()
        .status(status)
        .body(Body::empty())
        .expect("static response")
}

async fn forward(State(state): State<ProxyState>, request: Request<Body>) -> Response {
    let method = request.method().clone();
    if method != Method::GET && method != Method::HEAD {
        return refuse(StatusCode::METHOD_NOT_ALLOWED);
    }
    let path_and_query = request
        .uri()
        .path_and_query()
        .map(|p| p.as_str())
        .unwrap_or("/");
    let prefix = format!("/remote-audio/{}", state.secret);
    let Some(target) = path_and_query.strip_prefix(&prefix) else {
        return refuse(StatusCode::NOT_FOUND);
    };
    if !allowed_target(target) {
        return refuse(StatusCode::NOT_FOUND);
    }
    let range = request
        .headers()
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok());
    let upstream = match state
        .client
        .stream_request(method.as_str(), target, range)
        .await
    {
        Ok(response) => response,
        Err(_) => return refuse(StatusCode::BAD_GATEWAY),
    };
    let mut headers = HeaderMap::new();
    for name in FORWARDED {
        if let Some(value) = upstream.headers().get(*name) {
            if let Ok(value) = HeaderValue::from_bytes(value.as_bytes()) {
                headers.insert(HeaderName::from_static(name), value);
            }
        }
    }
    let status =
        StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let body = if method == Method::HEAD {
        Body::empty()
    } else {
        Body::from_stream(upstream.bytes_stream())
    };
    let mut response = Response::new(body);
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    response
}

impl AudioProxy {
    pub async fn start(client: Arc<RemoteClient>) -> Result<Self, String> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|e| format!("cannot start the audio proxy: {e}"))?;
        let addr = listener.local_addr().map_err(|e| e.to_string())?;
        let secret = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let state = ProxyState {
            client,
            secret: secret.as_str().into(),
        };
        let app = Router::new().fallback(forward).with_state(state);
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self { addr, secret, task })
    }

    /// `http://127.0.0.1:<port>/remote-audio/<secret>`: append a daemon path.
    pub fn base(&self) -> String {
        format!("http://{}/remote-audio/{}", self.addr, self.secret)
    }

    /// The loopback URL for a daemon stream path (`/v1/stream/...?...`).
    pub fn url_for(&self, target: &str) -> Result<String, String> {
        crate::client::check_target(target).map_err(|e| e.to_string())?;
        if !allowed_target(target) {
            return Err("only stream and artwork paths can be proxied".into());
        }
        Ok(format!(
            "http://{}/remote-audio/{}{target}",
            self.addr, self.secret
        ))
    }
}

impl Drop for AudioProxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}
