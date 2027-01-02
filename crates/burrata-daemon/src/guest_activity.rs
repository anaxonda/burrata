//! When a guest was last served here, so that an app closed to the background does not quit
//! under someone listening.
use axum::body::{Body, Bytes, HttpBody};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

/// A guest's player may hold a whole song and ask for nothing until the next one.
const LISTENING: Duration = Duration::from_secs(10 * 60);

static LAST: Mutex<Option<Instant>> = Mutex::new(None);

pub(crate) fn note() {
    *LAST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Instant::now());
}

static STREAMS: AtomicUsize = AtomicUsize::new(0);

/// Sound being sent to anyone right now.
pub(crate) fn open_streams() -> usize {
    STREAMS.load(Ordering::Acquire)
}

/// Count `body` as a stream until it is dropped.
pub(crate) fn counted(body: Body) -> Body {
    STREAMS.fetch_add(1, Ordering::AcqRel);
    Body::new(Counted(body))
}

struct Counted(Body);

impl Drop for Counted {
    fn drop(&mut self) {
        STREAMS.fetch_sub(1, Ordering::AcqRel);
    }
}

impl HttpBody for Counted {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Bytes>, axum::Error>>> {
        Pin::new(&mut self.0).poll_frame(context)
    }

    fn is_end_stream(&self) -> bool {
        self.0.is_end_stream()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.0.size_hint()
    }
}

/// A guest or party guest was here recently enough to still be listening.
pub fn listening() -> bool {
    LAST.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .is_some_and(|last| last.elapsed() < LISTENING)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_body_counts_for_as_long_as_it_lives() {
        let before = super::open_streams();
        let body = super::counted(axum::body::Body::from("abc"));
        assert_eq!(super::open_streams(), before + 1);
        assert_eq!(axum::body::HttpBody::size_hint(&body).exact(), Some(3));
        drop(body);
        assert_eq!(super::open_streams(), before);
    }
    #[test]
    fn a_guest_just_served_counts_as_listening() {
        super::note();
        assert!(super::listening());
    }
}
