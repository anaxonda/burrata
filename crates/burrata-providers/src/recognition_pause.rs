//! What the recognizer said, and one pause for every automatic song recognition of this process
//! after the service answered "too many requests". A person who presses "Identify" may still try.
use std::{
    sync::{
        atomic::{AtomicU8, Ordering},
        Mutex, MutexGuard, OnceLock,
    },
    time::{Duration, Instant},
};

/// The chosen "Pause after Shazam refuses", in minutes.
static PAUSE_MINUTES: AtomicU8 = AtomicU8::new(5);
const LONGEST_PAUSE: Duration = Duration::from_secs(30 * 60);
/// `burrata-recognize` exits with this code on "too many requests".
const EXIT_RATE_LIMITED: i32 = 75;
pub(crate) const BUSY: &str = "Shazam is busy. Try again in a few minutes.";
pub(crate) const FAILED: &str = "Song recognition did not work. Check the network connection.";

/// The outside recognition service as this process sees it.
#[derive(Default)]
pub(crate) struct Service {
    /// One recognizer at a time.
    pub gate: tokio::sync::Mutex<()>,
    /// When the service refused, and the wait it asked for.
    refused: Mutex<Option<(Instant, Duration)>>,
}

pub(crate) fn service() -> &'static Service {
    static SERVICE: OnceLock<Service> = OnceLock::new();
    SERVICE.get_or_init(Default::default)
}

/// The owner's setting; it also changes a pause that is running.
pub fn set_pause_minutes(minutes: u8) {
    PAUSE_MINUTES.store(minutes, Ordering::Relaxed);
}

pub fn chosen_pause() -> Duration {
    Duration::from_secs(60 * u64::from(PAUSE_MINUTES.load(Ordering::Relaxed)))
}

/// How long automatic recognition still has to wait.
pub fn automatic_pause() -> Option<Duration> {
    service().pause_left(Instant::now(), chosen_pause())
}

impl Service {
    fn refused(&self) -> MutexGuard<'_, Option<(Instant, Duration)>> {
        self.refused
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn pause_left(&self, now: Instant, chosen: Duration) -> Option<Duration> {
        let (at, asked) = (*self.refused())?;
        (at + chosen.max(asked).min(LONGEST_PAUSE))
            .checked_duration_since(now)
            .filter(|left| !left.is_zero())
    }

    /// Whether a request may go out now.
    pub fn admit(&self, automatic: bool) -> Result<(), String> {
        if automatic && self.pause_left(Instant::now(), chosen_pause()).is_some() {
            return Err(BUSY.into());
        }
        Ok(())
    }

    /// Take note of an answer for everybody. An error is the text for whoever asked.
    pub fn note(&self, answer: Answer) -> Result<(), String> {
        self.note_at(answer, Instant::now())
    }

    fn note_at(&self, answer: Answer, now: Instant) -> Result<(), String> {
        match answer {
            // The pause belongs to the automatic checks: an answer to a person does not end it.
            Answer::Done => Ok(()),
            Answer::RateLimited(retry_after) => {
                // Whether the service names a time has never been observed; log it once.
                static LOGGED: std::sync::Once = std::sync::Once::new();
                LOGGED.call_once(|| {
                    eprintln!(
                        "burrata_recognition_rate_limited retry_after={}",
                        retry_after.is_some()
                    )
                });
                let mut refused = self.refused();
                let remaining = refused.as_ref().map_or(Duration::ZERO, |(at, asked)| {
                    (*at + (*asked).min(LONGEST_PAUSE)).saturating_duration_since(now)
                });
                *refused = Some((now, remaining.max(retry_after.unwrap_or_default())));
                Err(BUSY.into())
            }
            Answer::Failed => Err(FAILED.into()),
        }
    }
}

/// A recognizer run, from its exit code and output. Its error text is only searched, never logged
/// or shown: it can name files.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    /// Answered: a song, or no match, which is just as normal.
    Done,
    /// The service refused; it may have said for how long.
    RateLimited(Option<Duration>),
    /// No network, or the program had an error.
    Failed,
}

pub(crate) fn read_answer(code: Option<i32>, stdout: &[u8], stderr: &[u8]) -> Answer {
    if code == Some(EXIT_RATE_LIMITED) {
        let retry_after = serde_json::from_slice::<serde_json::Value>(stdout)
            .ok()
            .and_then(|value| value["retryAfter"].as_str().and_then(retry_after));
        return Answer::RateLimited(retry_after);
    }
    // The plain SongRec program has no code for it and may even report success without a song.
    let says_nothing = stdout.iter().all(u8::is_ascii_whitespace);
    let text = String::from_utf8_lossy(stderr).to_lowercase();
    let limited = [
        "too many requests",
        "rate limit",
        "rate-limit",
        "status 429",
    ]
    .iter()
    .any(|sign| text.contains(sign));
    match code {
        _ if limited && (code != Some(0) || says_nothing) => Answer::RateLimited(None),
        Some(0) => Answer::Done,
        _ => Answer::Failed,
    }
}

/// `Retry-After`: seconds, or an HTTP date.
fn retry_after(value: &str) -> Option<Duration> {
    if let Ok(seconds) = value.trim().parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let at = chrono::DateTime::parse_from_rfc2822(value.trim()).ok()?;
    (at.with_timezone(&chrono::Utc) - chrono::Utc::now())
        .to_std()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);

    #[test]
    fn a_refusal_pauses_automatic_checks_but_a_person_may_try() {
        let service = Service::default();
        let now = Instant::now();
        assert!(service.admit(true).is_ok());
        assert_eq!(
            service.note_at(Answer::RateLimited(None), now),
            Err(BUSY.into())
        );
        let five = S * 300;
        assert_eq!(service.pause_left(now, five), Some(five));
        assert_eq!(service.pause_left(now + five, five), None);
        // Another choice counts for the pause that is running.
        assert_eq!(service.pause_left(now + S * 61, S * 60), None);
        assert_eq!(service.pause_left(now + five, S * 900), Some(S * 600));
        assert_eq!(service.admit(true), Err(BUSY.into()));
        assert!(service.admit(false).is_ok());
        // That try was answered, with or without a song: the pause stays what it was.
        service.note_at(Answer::Done, now + S).unwrap();
        assert_eq!(service.pause_left(now + S, five), Some(S * 299));
        assert_eq!(service.admit(true), Err(BUSY.into()));
        // The service's own wait wins when it is longer, up to half an hour.
        for (asked, pause) in [(90, 300), (600, 600), (86_400, 1800)] {
            let _ = service.note_at(Answer::RateLimited(Some(S * asked)), now);
            assert_eq!(service.pause_left(now, five), Some(S * pause));
        }
    }

    #[test]
    fn later_refusals_never_shorten_the_service_deadline() {
        let service = Service::default();
        let now = Instant::now();
        let _ = service.note_at(Answer::RateLimited(Some(S * 600)), now);
        for (after, wait) in [(10, Some(S * 60)), (20, None)] {
            let _ = service.note_at(Answer::RateLimited(wait), now + S * after);
            assert_eq!(service.pause_left(now, S * 300), Some(S * 600));
        }
    }

    #[test]
    fn answers_of_both_recognizers_are_understood() {
        assert_eq!(
            read_answer(
                Some(75),
                br#"{"error":"rateLimited","retryAfter":"120"}"#,
                b""
            ),
            Answer::RateLimited(Some(S * 120))
        );
        assert_eq!(
            read_answer(
                Some(75),
                br#"{"error":"rateLimited","retryAfter":null}"#,
                b""
            ),
            Answer::RateLimited(None)
        );
        for text in [
            "Error: Your IP has been rate-limited",
            "HTTP status client error (429 Too Many Requests)",
        ] {
            for code in [Some(1), Some(0)] {
                assert_eq!(
                    read_answer(code, b"\n", text.as_bytes()),
                    Answer::RateLimited(None)
                );
            }
        }
        // A file name with 429 in it is no refusal, and neither is an answer with a song.
        assert_eq!(
            read_answer(Some(1), b"", b"cannot open burrata-429e-429.wav"),
            Answer::Failed
        );
        assert_eq!(
            read_answer(Some(0), b"{\"track\":{}}", b"rate limit"),
            Answer::Done
        );
        assert_eq!(read_answer(Some(0), b"", b""), Answer::Done);
        assert_eq!(read_answer(None, b"", b""), Answer::Failed);
        assert!(retry_after("Wed, 21 Oct 2015 07:28:00 GMT").is_none());
    }
}
