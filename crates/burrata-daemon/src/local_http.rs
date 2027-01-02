//! A listener on this computer that stands in for the desktop app (the player behind a window,
//! the window's browser bridge and audio relays): only requests made straight to it, by name,
//! and no connection that sits on its headers.
use axum::{
    extract::Request,
    http::{header, HeaderMap, StatusCode},
    middleware::{self, Next},
    response::IntoResponse,
    Router,
};
use hyper_util::{rt::TokioIo, service::TowerToHyperService};
use std::{future::Future, net::SocketAddr, time::Duration};
use tokio::net::TcpListener;

const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(10);
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

/// Whether the request names this listener and no proxy or tunnel passed it on. `Origin` is
/// left to each route: the browser extension sends its own.
fn direct(headers: &HeaderMap, port: u16) -> bool {
    let mut hosts = headers.get_all(header::HOST).iter();
    let host = hosts.next().and_then(|value| value.to_str().ok());
    let named = host.is_some_and(|host| {
        ["127.0.0.1", "localhost", "[::1]"]
            .iter()
            .any(|name| host.eq_ignore_ascii_case(&format!("{name}:{port}")))
    });
    named
        && hosts.next().is_none()
        && !headers.keys().any(|name| {
            let name = name.as_str();
            matches!(name, "forwarded" | "via" | "x-real-ip") || name.starts_with("x-forwarded-")
        })
}

/// `app`, for the listener bound to `addr`, refusing everything that did not come straight to it.
pub fn protect(app: Router, addr: SocketAddr) -> Router {
    let port = addr.port();
    app.layer(middleware::from_fn(
        move |request: Request, next: Next| async move {
            if direct(request.headers(), port) {
                next.run(request).await
            } else {
                StatusCode::FORBIDDEN.into_response()
            }
        },
    ))
}

/// Serve until `stop` resolves, closing a connection whose headers take too long.
pub async fn serve(listener: TcpListener, app: Router, stop: impl Future<Output = ()>) {
    let mut connections = tokio::task::JoinSet::new();
    let mut stop = std::pin::pin!(stop);
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((tcp, _)) = accepted else {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                };
                while connections.try_join_next().is_some() {}
                let app = app.clone();
                connections.spawn(async move {
                    let connection = hyper::server::conn::http1::Builder::new()
                        .timer(hyper_util::rt::TokioTimer::new())
                        .header_read_timeout(HEADER_READ_TIMEOUT)
                        .serve_connection(TokioIo::new(tcp), TowerToHyperService::new(app))
                        .with_upgrades();
                    let _ = connection.await;
                });
            }
            _ = stop.as_mut() => break,
        }
    }
    // Event streams never end by themselves.
    let _ = tokio::time::timeout(SHUTDOWN_GRACE, async {
        while connections.join_next().await.is_some() {}
    })
    .await;
    connections.abort_all();
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn answer(addr: SocketAddr, headers: &str) -> String {
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let request = format!("GET / HTTP/1.1\r\n{headers}Connection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).await.unwrap();
        reply.lines().next().unwrap_or_default().to_owned()
    }

    #[tokio::test]
    async fn only_direct_requests_by_name_are_answered() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = protect(Router::new().route("/", get(|| async { "ok" })), addr);
        tokio::spawn(serve(listener, app, std::future::pending()));
        let port = addr.port();
        for good in [
            format!("Host: 127.0.0.1:{port}\r\n"),
            format!("Host: localhost:{port}\r\nOrigin: chrome-extension://abc\r\n"),
        ] {
            assert!(answer(addr, &good).await.contains("200"), "{good}");
        }
        for bad in [
            "Host: evil.example\r\n".to_owned(),
            format!("Host: evil.example:{port}\r\n"),
            format!("Host: 127.0.0.1:{port}\r\nX-Forwarded-For: 10.0.0.2\r\n"),
            format!("Host: 127.0.0.1:{port}\r\nForwarded: for=10.0.0.2\r\n"),
        ] {
            assert!(answer(addr, &bad).await.contains("403"), "{bad}");
        }
    }

    #[tokio::test]
    async fn a_connection_that_sits_on_its_headers_is_closed() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(serve(listener, Router::new(), std::future::pending()));
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream.write_all(b"GET / HTTP/1.1\r\n").await.unwrap();
        let mut reply = Vec::new();
        tokio::time::timeout(Duration::from_secs(20), stream.read_to_end(&mut reply))
            .await
            .expect("the connection is still open")
            .unwrap();
    }
}
