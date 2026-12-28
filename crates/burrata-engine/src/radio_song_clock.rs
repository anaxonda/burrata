//! Where in its song a playing radio station is, from the recognitions of what was heard.
//!
//! A recognition says: the sample that began at this second of the played stream is that second of
//! the reference recording. Between two of them the song runs on with the station's speed; some
//! stations play a song up to three percent faster than the reference. The stream clock is the
//! engine's own (played samples), so the station delay and the output buffer are already in it.
use burrata_core::recording_identity::RecognitionIdentifiers;
use burrata_providers::radio::same_radio_recording;
use serde_json::{json, Value};
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

/// Two recognitions this far apart give a speed.
const SPEED_BASELINE: f64 = 25.0;
/// Stations were measured between 1.000 and 1.018, and three percent is known to be used. Anything
/// else is an edit, not a speed.
const SPEEDS: std::ops::RangeInclusive<f64> = 0.995..=1.031;
/// Two measured speeds this close are one speed; a recognition is right within 10 ms.
const SAME_SPEED: f64 = 0.003;
/// Further off than this the station jumped, or the recognizer took another chorus for this one.
const JUMP: f64 = 0.7;
/// Recognitions agree within a few hundredths; more than this is a small edit.
const AGREES: f64 = 0.15;
/// A correction is spread over this much of the stream.
const EASE_SECONDS: f64 = 5.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Recording {
    pub artist: String,
    pub title: String,
    /// Length of the recognized recording, once a catalog named it.
    pub duration: Option<f64>,
    /// What the recognizer calls this recording. Versions of one song have different ones.
    pub identifiers: Option<RecognitionIdentifiers>,
}

impl Recording {
    /// The very same recording: a mix or a live version has other places and another length.
    fn same(&self, other: &Self) -> bool {
        if let (Some(a), Some(b)) = (self.duration, other.duration) {
            if (a - b).abs() > 2.0 {
                return false;
            }
        }
        let ids = |of: fn(&RecognitionIdentifiers) -> Option<&String>| {
            // A newly supplied ID must reach the snapshot even if the names are unchanged.
            let incoming = of(other.identifiers.as_ref()?)?;
            Some(self.identifiers.as_ref().and_then(of) == Some(incoming))
        };
        match (ids(|i| i.isrc.as_ref()), ids(|i| i.shazam_id.as_ref())) {
            (None, None) => {
                let plain = |text: &str| text.trim().to_lowercase();
                plain(&self.artist) == plain(&other.artist)
                    && plain(&self.title) == plain(&other.title)
            }
            (isrc, shazam) => isrc != Some(false) && shazam != Some(false),
        }
    }
    /// The names agree and do not specify conflicting versions.
    pub fn is(&self, artist: &str, title: &str) -> bool {
        same_radio_recording((&self.artist, &self.title), (artist, title))
    }
}

/// `song` seconds of the recording were heard at `stream` seconds of the played stream.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Anchor {
    pub stream: f64,
    pub song: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Line {
    from: Anchor,
    speed: f64,
    /// What the line before showed more than this one at `from`; it fades out.
    ease: f64,
}

impl Line {
    fn heard(&self, stream: f64) -> f64 {
        self.from.song + (stream - self.from.stream) * self.speed
    }
    /// As shown: with what is left of the last correction.
    fn at(&self, stream: f64) -> f64 {
        let passed = stream - self.from.stream;
        self.heard(stream) + self.ease * (1.0 - passed / EASE_SECONDS).clamp(0.0, 1.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Agrees,
    /// Far from the expected place: an edit, or a wrong answer. The clock goes on as before until
    /// another recognition, wanted soon, says which.
    Doubtful,
    /// Two recognitions agree on another place; the clock follows them.
    Jumped,
    /// Three places in a row that do not fit together: no timing until two agree again.
    Lost,
}

#[derive(Debug, Default)]
pub struct SongClock {
    recording: Option<Recording>,
    /// The first and the last recognition of an unbroken stretch.
    first: Option<Anchor>,
    last: Option<Anchor>,
    line: Option<Line>,
    /// Speed of the stretch before `last`, not yet confirmed by another one.
    measured: Option<f64>,
    speed_known: bool,
    /// A recognition that fits nothing so far.
    doubt: Option<Anchor>,
}

impl SongClock {
    /// Pause, reconnect or a gap: the stream clock no longer follows the song.
    pub fn interrupted(&mut self) {
        *self = Self {
            recording: self.recording.take(),
            ..Self::default()
        };
    }

    pub fn set_duration(&mut self, seconds: Option<f64>) {
        if let Some(recording) = self.recording.as_mut() {
            recording.duration = seconds.or(recording.duration);
        }
    }

    /// Which recording is heard. Another one than before clears everything about the old one, also when
    /// this recognition has no position. Returns whether it is the same one.
    pub fn hears(&mut self, heard: &Recording) -> bool {
        let same = self.recording.as_ref().is_some_and(|r| r.same(heard));
        if !same {
            *self = Self {
                recording: Some(heard.clone()),
                ..Self::default()
            };
        }
        same
    }

    /// Whether two recognitions can belong to one unbroken stretch.
    fn one_stretch(&self, from: Anchor, to: Anchor) -> bool {
        let (passed, song) = (to.stream - from.stream, to.song - from.song);
        if passed <= 0.0 {
            return false;
        }
        if let Some(line) = self.line_speed().filter(|_| self.speed_known) {
            return (song - passed * line).abs() <= AGREES;
        }
        song >= passed * SPEEDS.start() - 0.05 && song <= passed * SPEEDS.end() + 0.05
    }

    fn line_speed(&self) -> Option<f64> {
        self.line.map(|line| line.speed).or(self.measured)
    }

    pub fn observe(&mut self, anchor: Anchor) -> Outcome {
        let doubt = self.doubt.take();
        let (Some(line), Some(first), Some(last)) = (self.line, self.first, self.last) else {
            // Nothing heard yet, or the timing was lost: then two must fit together.
            let lost = doubt.is_some();
            if doubt.is_some_and(|before| !self.one_stretch(before, anchor)) {
                self.doubt = Some(anchor);
                return Outcome::Lost;
            }
            let speed = self.line_speed().unwrap_or(1.0);
            self.start(anchor, speed, 0.0);
            return if lost {
                Outcome::Jumped
            } else {
                Outcome::Agrees
            };
        };
        let off = anchor.song - line.heard(anchor.stream);
        let expected = if self.speed_known {
            off.abs() <= JUMP
        } else {
            self.one_stretch(last, anchor)
        };
        if !expected {
            if doubt.is_some_and(|before| self.one_stretch(before, anchor)) {
                self.start(anchor, line.speed, 0.0);
                return Outcome::Jumped;
            }
            self.doubt = Some(anchor);
            if doubt.is_none() {
                return Outcome::Doubtful;
            }
            // The speed is the station's: it outlives the place in the song.
            self.measured = self.speed_known.then_some(line.speed);
            self.line = None;
            return Outcome::Lost;
        }
        // Spread what the screen was off.
        let ease = line.at(anchor.stream) - anchor.song;
        let speed_since = |from: Anchor| {
            let passed = anchor.stream - from.stream;
            Some((anchor.song - from.song) / passed)
                .filter(|speed| passed >= SPEED_BASELINE && SPEEDS.contains(speed))
        };
        if self.speed_known {
            if off.abs() > AGREES {
                // A small edit. Its size is no speed: measure again from here.
                self.start(anchor, line.speed, ease);
                return Outcome::Agrees;
            }
            // The longest baseline gives the best speed.
            let speed = speed_since(first)
                .filter(|speed| (speed - line.speed).abs() <= SAME_SPEED)
                .unwrap_or(line.speed);
            self.run_from(anchor, speed, ease);
            return Outcome::Agrees;
        }
        let Some(speed) = speed_since(last) else {
            // Too close to the last one for a speed: keep that one as the start of the baseline.
            self.line = Some(Line {
                from: anchor,
                speed: line.speed,
                ease,
            });
            return Outcome::Agrees;
        };
        // An edit of half a second also looks like a speed. Only a second stretch tells.
        if self
            .measured
            .is_some_and(|before| (before - speed).abs() <= SAME_SPEED)
        {
            self.speed_known = true;
            self.run_from(anchor, speed_since(first).unwrap_or(speed), ease);
        } else {
            self.first = Some(last);
            self.measured = Some(speed);
            self.run_from(anchor, speed, ease);
        }
        Outcome::Agrees
    }

    /// A new stretch. A known speed stays known: the station did not change it with an edit.
    fn start(&mut self, anchor: Anchor, speed: f64, ease: f64) {
        self.first = Some(anchor);
        self.measured = None;
        self.run_from(anchor, speed, ease);
    }

    fn run_from(&mut self, anchor: Anchor, speed: f64, ease: f64) {
        self.first = self.first.or(Some(anchor));
        self.last = Some(anchor);
        self.line = Some(Line {
            from: anchor,
            speed,
            ease,
        });
    }

    pub fn position(&self, stream: f64) -> Option<f64> {
        self.line.map(|line| line.at(stream))
    }

    pub fn running(&self) -> bool {
        self.line.is_some()
    }

    pub fn is(&self, artist: &str, title: &str) -> bool {
        self.recording.as_ref().is_some_and(|r| r.is(artist, title))
    }

    pub fn duration(&self) -> Option<f64> {
        self.recording.as_ref()?.duration
    }

    /// Seconds of the stream until the recording ends, when its length is plausible.
    pub fn remaining(&self, stream: f64) -> Option<f64> {
        let duration = self.duration().filter(|d| (30.0..=1800.0).contains(d))?;
        let line = self.line?;
        let song = line.heard(stream);
        (song <= duration + 2.0).then(|| ((duration - song) / line.speed).max(0.0))
    }

    /// For the screens: they compute the song position from their own playback position.
    pub fn to_json(&self) -> Value {
        let Some(recording) = &self.recording else {
            return Value::Null;
        };
        json!({
            "artist": recording.artist,
            "title": recording.title,
            "shazamId": recording.identifiers.as_ref().and_then(|ids| ids.shazam_id.as_deref()),
            "isrc": recording.identifiers.as_ref().and_then(|ids| ids.isrc.as_deref()),
            "durationSeconds": recording.duration,
            "clock": self.line.map(|line| json!({
                "position": line.from.stream,
                "songSeconds": line.from.song,
                "speed": line.speed,
                "easeSeconds": line.ease,
                "easeOver": EASE_SECONDS,
            })),
        })
    }
}

/// Whether lyrics that need the clock are on a screen now. Screens say so again and again; a
/// closed or hidden one just stops.
#[derive(Default)]
pub struct Demand {
    until: Mutex<Option<Instant>>,
    started: tokio::sync::Notify,
}

impl Demand {
    const LASTS: Duration = Duration::from_secs(30);

    pub fn renew(&self) {
        let fresh = !self.wanted();
        *self.until.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now() + Self::LASTS);
        if fresh {
            self.started.notify_one();
        }
    }
    pub fn wanted(&self) -> bool {
        self.until
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some_and(|until| Instant::now() < until)
    }
    pub async fn started(&self) {
        self.started.notified().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(title: &str) -> Recording {
        Recording {
            artist: "Artist".into(),
            title: title.into(),
            duration: None,
            identifiers: None,
        }
    }
    fn version(title: &str, id: &str) -> Recording {
        Recording {
            identifiers: Some(RecognitionIdentifiers {
                shazam_id: Some(id.into()),
                ..Default::default()
            }),
            ..song(title)
        }
    }
    fn at(stream: f64, song: f64) -> Anchor {
        Anchor { stream, song }
    }
    fn hearing(title: &str) -> SongClock {
        let mut clock = SongClock::default();
        assert!(!clock.hears(&song(title)));
        clock
    }

    #[test]
    fn a_faster_station_is_followed_and_its_speed_needs_three_recognitions() {
        let mut clock = hearing("A");
        let truth = |stream: f64| 10.0 + (stream - 100.0) * 1.018;
        clock.observe(at(100.0, truth(100.0)));
        // Speed 1 until it is measured: half a second off after 27 s.
        assert!((clock.position(127.0).unwrap() - truth(127.0)).abs() < 0.5);
        assert_eq!(
            clock.observe(at(127.0, truth(127.0) + 0.008)),
            Outcome::Agrees
        );
        assert!(!clock.speed_known);
        assert_eq!(
            clock.observe(at(154.0, truth(154.0) - 0.008)),
            Outcome::Agrees
        );
        assert!(clock.speed_known);
        for (stream, noise) in [(194.0, 0.01), (234.0, -0.01), (274.0, 0.0)] {
            assert!((clock.position(stream).unwrap() - truth(stream)).abs() < 0.05);
            assert!(clock.hears(&song("a ")));
            assert_eq!(
                clock.observe(at(stream, truth(stream) + noise)),
                Outcome::Agrees
            );
        }
        clock.set_duration(Some(200.0));
        let end = clock.remaining(274.0).unwrap();
        assert!((end - (200.0 - truth(274.0)) / 1.018).abs() < 0.05, "{end}");
    }

    #[test]
    fn an_edit_before_the_speed_is_known_does_not_become_the_speed() {
        for edit in [0.0, 0.5, 0.8, 1.0, 7.7] {
            for speed in [1.0, 1.005, 1.0067, 1.01, 1.018, 1.025, 1.03] {
                let mut clock = hearing("A");
                let truth = |t: f64| 20.0 + t * speed + if t > 10.0 { edit } else { 0.0 };
                clock.observe(at(0.0, truth(0.0)));
                let mut now = 0.0;
                for _ in 0..6 {
                    // As planned: soon after a doubt, else for the speed.
                    now += if clock.doubt.is_some() { 9.0 } else { 27.0 };
                    clock.observe(at(now, truth(now)));
                    let line = clock.line.unwrap();
                    assert!(SPEEDS.contains(&line.speed), "{edit} {speed}");
                }
                assert!(clock.speed_known);
                let end = now + 40.0;
                assert!(
                    (clock.position(end).unwrap() - truth(end)).abs() < 0.02,
                    "{edit} {speed}"
                );
            }
        }
    }

    #[test]
    fn a_correction_glides_and_the_song_never_runs_backwards() {
        let mut clock = hearing("A");
        for t in [0.0, 30.0, 60.0] {
            clock.observe(at(t, t));
        }
        let before = clock.position(90.0).unwrap();
        clock.observe(at(90.0, 89.5));
        let mut last = clock.position(90.0).unwrap();
        assert!((last - before).abs() < 1e-9);
        for step in 1..=60 {
            let now = clock.position(90.0 + step as f64 * 0.1).unwrap();
            assert!(now > last);
            last = now;
        }
        assert!((clock.position(96.0).unwrap() - 95.5).abs() < 1e-9);
    }

    /// A clock that knows its speed at stream second 60, song second 80.
    fn settled() -> SongClock {
        let mut clock = hearing("A");
        for t in [0.0, 30.0, 60.0] {
            clock.observe(at(t, 20.0 + t));
        }
        assert!(clock.speed_known);
        clock
    }

    #[test]
    fn one_wrong_chorus_never_moves_the_lyrics() {
        let mut clock = settled();
        assert_eq!(clock.observe(at(100.0, 150.0)), Outcome::Doubtful);
        assert_eq!(clock.position(101.0), Some(121.0));
        assert_eq!(clock.observe(at(109.0, 129.0)), Outcome::Agrees);
        assert_eq!(clock.position(110.0), Some(130.0));
        // The same before the speed is known.
        let mut clock = hearing("A");
        clock.observe(at(0.0, 20.0));
        assert_eq!(clock.observe(at(27.0, 77.0)), Outcome::Doubtful);
        assert_eq!(clock.position(28.0), Some(48.0));
        assert_eq!(clock.observe(at(36.0, 56.0)), Outcome::Agrees);
        assert_eq!(clock.position(37.0), Some(57.0));
    }

    #[test]
    fn a_lasting_jump_is_followed_once_another_recognition_confirms_it() {
        let mut clock = settled();
        assert_eq!(clock.observe(at(100.0, 127.7)), Outcome::Doubtful);
        assert_eq!(clock.observe(at(109.0, 136.7)), Outcome::Jumped);
        assert_eq!(clock.position(110.0), Some(137.7));
        assert!(clock.speed_known);
        assert_eq!(clock.observe(at(149.0, 176.7)), Outcome::Agrees);
    }

    #[test]
    fn lost_timing_comes_back_only_with_two_places_that_fit_together() {
        let mut clock = settled();
        assert_eq!(clock.observe(at(100.0, 160.0)), Outcome::Doubtful);
        assert_eq!(clock.observe(at(109.0, 40.0)), Outcome::Lost);
        assert_eq!(clock.position(110.0), None);
        // A pair four percent too fast, as the old limits allowed, is no pair.
        assert_eq!(clock.observe(at(149.0, 81.6)), Outcome::Lost);
        assert_eq!(clock.observe(at(158.0, 178.0)), Outcome::Lost);
        assert_eq!(clock.observe(at(167.0, 187.0)), Outcome::Jumped);
        assert_eq!(clock.position(168.0), Some(188.0));
        assert!(clock.speed_known);
    }

    #[test]
    fn another_version_of_the_song_is_another_clock() {
        let mut clock = SongClock::default();
        clock.hears(&song("Song"));
        assert!(!clock.hears(&version("Song", "1")));
        clock.set_duration(Some(180.0));
        clock.observe(at(0.0, 10.0));
        // The same recording under another spelling.
        assert!(clock.hears(&version("Song (Remastered)", "1")));
        assert!(clock.remaining(1.0).is_some());
        // Another version, first without a position: nothing of the short one may stay.
        assert_eq!(clock.to_json()["shazamId"], "1");
        let with_isrc = |id: &str| {
            let mut recording = version("Song", id);
            recording.identifiers.as_mut().unwrap().isrc = Some("USABC1234567".into());
            recording
        };
        assert!(!with_isrc("1").same(&with_isrc("2")));
        assert!(!clock.hears(&version("Song", "2")));
        assert_eq!(clock.to_json()["shazamId"], "2");
        assert_eq!((clock.duration(), clock.position(1.0)), (None, None));
        clock.set_duration(Some(420.0));
        assert!(clock.hears(&version("Song", "2")));
        assert_eq!(clock.observe(at(30.0, 40.0)), Outcome::Agrees);
        assert_eq!(clock.remaining(30.0), Some(380.0));
        // Without identifiers the length tells, and else only the same name.
        let long = Recording {
            duration: Some(420.0),
            ..song("Song")
        };
        let short = Recording {
            duration: Some(180.0),
            ..song("Song")
        };
        assert!(!long.same(&short) && long.same(&song("song")));
        assert!(!song("Song").same(&song("Song (Dub Mix)")));
    }

    #[test]
    fn another_song_and_an_interruption_start_over() {
        let mut clock = hearing("A");
        clock.observe(at(0.0, 0.0));
        clock.set_duration(Some(180.0));
        clock.interrupted();
        assert_eq!(clock.position(10.0), None);
        assert!(clock.to_json()["clock"].is_null());
        // The lyrics stay those of the recognized recording while it is still that song.
        assert_eq!(clock.duration(), Some(180.0));
        assert!(clock.hears(&song("A")));
        clock.observe(at(5.0, 90.0));
        assert_eq!(clock.position(6.0), Some(91.0));
        // The next song without a position: nothing of the old one is left.
        assert!(!clock.hears(&song("B")));
        assert_eq!((clock.duration(), clock.remaining(60.0)), (None, None));
        assert_eq!(clock.position(60.0), None);
        // Its first position is taken as it is.
        assert!(clock.hears(&song("B")));
        assert_eq!(clock.observe(at(70.0, 13.0)), Outcome::Agrees);
        assert_eq!(clock.remaining(71.0), None);
        clock.set_duration(Some(50.0));
        assert_eq!(clock.remaining(70.0), Some(37.0));
        assert_eq!(clock.remaining(120.0), None, "past the end: implausible");
    }
}
