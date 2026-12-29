//! When a playing station is listened to next. One plan serves song detection and radio lyrics, so
//! one recognition answers both. Times are seconds of the caller's clock.

/// Never two automatic recognitions closer than this.
const SPACING: f64 = 8.0;
/// The slowest choice, and the cadence for music nobody can name.
const USUAL: f64 = 30.0;
/// This many tries without a match (talk, news, unknown music) slow the checks down.
const TRIES: u32 = 5;
/// The first misses are tried again this soon: the sample may have spanned a change.
const RETRY: f64 = 10.0;
/// A place in the song that does not fit is asked about again this soon, twice at most.
const CONFIRM_AFTER: f64 = 9.0;
/// Listen this long after the expected end: the sample is then all new song.
const AFTER_END: f64 = 4.0;

#[derive(Debug, Clone, Copy)]
struct Known {
    at: f64,
    matches: u32,
    /// When the recording is expected to end.
    end: Option<f64>,
}

#[derive(Debug)]
pub struct Checks {
    /// "Check for a new song": 8, 15 or 30 s.
    pub interval: f64,
    /// Lyrics that follow the song are on a screen.
    pub lyrics: bool,
    /// The station names its songs.
    pub tagged: bool,
    /// The station counts its song down, which is evidence enough.
    pub counted: bool,
    last_try: Option<f64>,
    /// Until when automatic checks are paused for the whole process; the service's pause decides,
    /// this is only its present answer.
    pub paused_until: f64,
    /// Not before: a technical failure.
    not_before: f64,
    misses: u32,
    song: Option<Known>,
    title_changed: Option<f64>,
    /// Matches in a row whose place in the song did not fit.
    doubts: u32,
    /// Lyrics need a clean sample after a gap or an overlapping song.
    need_clean_sample: bool,
}

impl Default for Checks {
    fn default() -> Self {
        Self {
            interval: USUAL,
            lyrics: false,
            tagged: false,
            counted: false,
            last_try: None,
            paused_until: 0.0,
            not_before: 0.0,
            misses: 0,
            song: None,
            title_changed: None,
            doubts: 0,
            need_clean_sample: false,
        }
    }
}

impl Checks {
    fn fast(&self) -> bool {
        self.interval < USUAL
    }

    /// Pause, reconnect or a gap: what was known about the song's end is worthless.
    pub fn interrupted(&mut self) {
        self.song = None;
        self.misses = 0;
        self.title_changed = None;
        self.need_clean_sample = true;
    }

    /// The station names another song.
    pub fn station_title_changed(&mut self, now: f64) {
        self.title_changed = Some(now);
        self.misses = 0;
        self.song = None;
    }

    pub fn tried(&mut self, now: f64) {
        self.last_try = Some(now);
        self.need_clean_sample = false;
        self.title_changed = None;
    }

    /// `ends_in`: seconds until the recording ends, when known.
    pub fn matched(&mut self, now: f64, same_song: bool, ends_in: Option<f64>) {
        let matches = self.song.filter(|_| same_song).map_or(0, |k| k.matches) + 1;
        self.misses = 0;
        self.song = Some(Known {
            at: now,
            matches,
            end: ends_in.map(|left| now + left),
        });
    }

    /// Whether the place in the song of the last match fits what was known.
    pub fn place(&mut self, fits: bool) {
        self.doubts = if fits { 0 } else { self.doubts + 1 };
    }

    /// The end became known after the match.
    pub fn ends(&mut self, end: Option<f64>) {
        if let Some(known) = self.song.as_mut() {
            known.end = end;
        }
    }

    /// A normal answer without a song.
    pub fn no_match(&mut self, now: f64) {
        self.misses += 1;
        // Two misses inside a song may be somebody talking over it.
        if self.misses > 2
            || self
                .song
                .is_some_and(|k| k.end.is_none_or(|end| now >= end))
        {
            self.song = None;
        }
    }

    /// Use the normal miss window and ask for fresh lyrics at the next allowed opportunity.
    pub fn crossfade(&mut self, now: f64) {
        self.no_match(now);
        self.need_clean_sample = true;
    }

    /// The service did not work: that says nothing about the song.
    pub fn no_answer(&mut self, now: f64, wait: f64) {
        self.not_before = now + wait;
    }

    /// When to listen next.
    pub fn due(&self) -> Option<f64> {
        Some(self.planned()?.max(self.not_before).max(self.paused_until))
    }

    /// When the song asks for it, whether or not a request may go out then.
    fn planned(&self) -> Option<f64> {
        let Some(tried) = self.last_try else {
            return (!self.counted || self.lyrics).then_some(0.0);
        };
        let detection = (!self.counted).then(|| self.detection(tried));
        let lyrics =
            (self.lyrics && (self.tagged || self.song.is_some())).then(|| self.lyrics_due(tried));
        let due = match (detection, lyrics) {
            (Some(a), Some(b)) => a.min(b),
            (a, b) => a.or(b)?,
        };
        Some(due.max(tried + SPACING))
    }

    /// The wait after a miss. A longer choice never asks more often than a shorter one.
    fn again(&self) -> f64 {
        match self.misses {
            0 => self.interval,
            1..=2 => self.interval.min(RETRY),
            TRIES.. => USUAL,
            _ => self.interval,
        }
    }

    fn detection(&self, tried: f64) -> f64 {
        let regular = match self.song {
            // The tag names the song; the audio only has to confirm it now and then.
            None if self.tagged && !(1..=2).contains(&self.misses) => tried + 90.0,
            None => tried + self.again(),
            Some(_) if self.misses > 0 => tried + self.again(),
            Some(Known { at, matches, end }) => match end {
                // One light confirmation in between, then right after the end. A station that names
                // its songs confirms them itself.
                Some(end) if matches == 1 && end - at > 60.0 && !self.tagged => {
                    at + (end - at) / 2.0
                }
                Some(end) => (end + AFTER_END).max(tried + self.interval),
                None if self.tagged => tried + 90.0,
                // It may end at any moment.
                None if self.fast() => tried + USUAL,
                None => tried + 60.0,
            },
        };
        match self.title_changed {
            Some(at) if self.fast() => at + AFTER_END,
            Some(at) => regular.max(at + 90.0),
            None => regular,
        }
    }

    fn lyrics_due(&self, tried: f64) -> f64 {
        let soon = |due: f64| self.title_changed.map_or(due, |at| at + AFTER_END);
        match self.song {
            None if self.need_clean_sample => tried + SPACING,
            None if self.misses < 3 => soon(tried + 15.0),
            None => soon(tried + 90.0),
            Some(Known { at, matches, end }) => {
                // The second recognition gives the speed, the third confirms it.
                let next = at
                    + match (self.doubts, matches) {
                        (1..=2, _) => CONFIRM_AFTER,
                        (_, 1..=2) => 27.0,
                        _ => 40.0,
                    };
                let next = end.map_or(next, |end| next.min(end + AFTER_END));
                if self.misses > 0 {
                    next.max(tried + 15.0)
                } else {
                    next
                }
            }
        }
    }

    /// Seconds of sound for this check. A miss makes the next sample longer.
    pub fn window(&self) -> f64 {
        let [short, middle, long] = burrata_core::playback_policy::RECOGNITION_CAPTURE_WINDOWS;
        match self.misses {
            0 => short,
            1 => middle,
            n if self.fast() && n % 2 == 0 => short,
            n if self.fast() || n % 2 == 1 => middle,
            _ => long,
        }
    }

    /// Until when the name of the audible song may stay on screen without another match. A pause of
    /// the requests does not make a song longer.
    pub fn name_holds_until(&self) -> Option<f64> {
        let song = self.song?;
        let next = self.planned()?;
        let ends = song.end.filter(|_| self.misses == 0);
        Some(ends.map_or(next, |end| next.max(end + AFTER_END)) + 15.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One hour of a made-up station. `known` is false for talk and music nobody can name.
    struct Station {
        tagged: bool,
        /// (length, known) of the items, repeated; a song loses its first and last seconds.
        items: Vec<(f64, bool)>,
        cut: f64,
        speed: f64,
        lengths_known: bool,
    }

    struct Hour {
        requests: Vec<f64>,
        /// Song change to first recognition.
        found_after: Vec<f64>,
    }
    impl Hour {
        fn mean_delay(&self) -> f64 {
            self.found_after.iter().sum::<f64>() / self.found_after.len().max(1) as f64
        }
    }

    impl Station {
        fn songs(tagged: bool) -> Self {
            Self {
                tagged,
                items: vec![(231.0, true), (187.0, true), (262.0, true), (205.0, true)],
                cut: 5.0,
                speed: 1.0,
                lengths_known: true,
            }
        }
        /// (index, begin of the item, end, position in the reference) at `now`.
        fn at(&self, now: f64) -> (usize, f64, bool, f64, f64) {
            let (mut start, mut index) = (0.0, 0);
            loop {
                let (length, known) = self.items[index % self.items.len()];
                let heard = (length - 2.0 * self.cut) / self.speed;
                if now < start + heard {
                    let position = self.cut + (now - start) * self.speed;
                    return (index, start, known, position, length);
                }
                start += heard;
                index += 1;
            }
        }
        /// The fake recognizer: a sample that spans a change or is not known has no match.
        fn hear(&self, now: f64, window: f64) -> Option<(usize, f64)> {
            let (index, start, known, position, length) = self.at(now);
            (known && now - start >= window * 0.7)
                .then_some((index, (length - position) / self.speed))
        }

        fn hour(&self, interval: f64, lyrics: bool) -> Hour {
            let mut checks = Checks {
                interval,
                lyrics,
                tagged: self.tagged,
                ..Checks::default()
            };
            let mut hour = Hour {
                requests: vec![],
                found_after: vec![],
            };
            let (mut shown, mut title, mut now) = (None, 0, 3.0);
            while now < 3600.0 {
                // The tag is read every 30 s, or 15 s with a faster choice.
                let poll: f64 = if interval < USUAL { 15.0 } else { 30.0 };
                let polled = self.at((now / poll).floor() * poll).0;
                if self.tagged && polled != title {
                    title = polled;
                    // As in the worker: the sound may have said so before the station did.
                    if shown != Some(polled) {
                        checks.station_title_changed(now);
                    }
                }
                if checks.due().is_some_and(|due| now >= due) {
                    checks.tried(now);
                    hour.requests.push(now);
                    let answer = self.hear(now, checks.window());
                    match answer {
                        Some((song, ends_in)) => {
                            checks.matched(
                                now,
                                shown == Some(song),
                                self.lengths_known.then_some(ends_in),
                            );
                            if shown != Some(song) {
                                hour.found_after.push(now - self.at(now).1);
                            }
                            shown = Some(song);
                        }
                        None => checks.no_match(now),
                    }
                }
                now += 0.25;
            }
            hour
        }
    }

    /// The cadence before this plan: polls every 30 s, a match shown for 45 s, a tag trusted 90 s.
    fn before(station: &Station) -> Hour {
        let mut hour = Hour {
            requests: vec![],
            found_after: vec![],
        };
        let (mut now, mut matched, mut shown) = (3.0, None::<f64>, None);
        let (mut title, mut checked, mut once) = (0, 0.0, false);
        while now < 3600.0 {
            let current = station.at(now).0;
            if station.tagged && current != title {
                (title, checked) = (current, now);
            }
            let needed = if station.tagged {
                !once || now - checked >= 90.0
            } else {
                !once || matched.is_none_or(|at| now - at > 45.0)
            };
            if needed {
                once = true;
                for (n, window) in [3.0, 6.0, 12.0].into_iter().enumerate() {
                    now += if n > 0 { 10.0 } else { 0.0 };
                    hour.requests.push(now);
                    if let Some((song, _)) = station.hear(now, window) {
                        if shown != Some(song) {
                            hour.found_after.push(now - station.at(now).1);
                        }
                        shown = Some(song);
                        matched = Some(now);
                        break;
                    }
                }
                checked = now;
            }
            now += 30.0;
        }
        hour
    }

    #[test]
    fn default_can_miss_a_short_recognizable_passage() {
        let station = Station {
            items: vec![(58.0, false), (10.0, true), (3600.0, false)],
            cut: 0.0,
            ..Station::songs(false)
        };
        let earlier = before(&station);
        assert!(earlier.requests.contains(&63.0));
        assert_eq!(earlier.found_after, vec![5.0]);
        let hour = station.hour(USUAL, false);
        assert_eq!(&hour.requests[..5], &[3.0, 13.0, 23.0, 53.0, 83.0]);
        assert!(hour.found_after.is_empty());
    }

    #[test]
    fn automatic_requests_stay_apart_and_knowing_the_end_needs_fewer_of_them() {
        let talk = || Station {
            items: vec![(231.0, true), (600.0, false), (187.0, true), (300.0, false)],
            ..Station::songs(false)
        };
        let unknown_lengths = || Station {
            lengths_known: false,
            ..Station::songs(false)
        };
        let fast_station = || Station {
            speed: 1.018,
            ..Station::songs(false)
        };
        println!("station | before | 30 s | 15 s | 8 s | 8 s + lyrics (requests/h, mean s from change to match)");
        for (name, station) in [
            ("songs, no titles", Station::songs(false)),
            ("songs, titles", Station::songs(true)),
            ("songs 1.8 % faster", fast_station()),
            ("songs, lengths unknown", unknown_lengths()),
            ("half talk", talk()),
        ] {
            let old = before(&station);
            let mut line = format!("{name} | {} ({:.0})", old.requests.len(), old.mean_delay());
            for (interval, lyrics) in [(30.0, false), (15.0, false), (8.0, false), (8.0, true)] {
                let hour = station.hour(interval, lyrics);
                line += &format!(" | {} ({:.0})", hour.requests.len(), hour.mean_delay());
                assert!(
                    hour.requests.windows(2).all(|w| w[1] - w[0] >= SPACING),
                    "{name}"
                );
                if name.starts_with("songs, ") && name.ends_with("titles") && !lyrics {
                    assert!(hour.requests.len() <= old.requests.len(), "{name} {line}");
                }
                if interval == 8.0 {
                    assert!(hour.mean_delay() < old.mean_delay(), "{name} {line}");
                }
            }
            println!("{line}");
        }
        // Lyrics listen about every 40 s and share those answers with the detection.
        assert!(Station::songs(false).hour(8.0, true).requests.len() <= 3600 / 30);
    }

    #[test]
    fn a_longer_choice_never_asks_more_often_than_a_shorter_one() {
        let hours = |known: bool, lengths_known: bool, tagged: bool, lyrics: bool| {
            let endless = Station {
                items: vec![(10_000.0, known)],
                lengths_known,
                ..Station::songs(tagged)
            };
            [8.0, 15.0, 30.0].map(|interval| endless.hour(interval, lyrics).requests.len())
        };
        // Nobody can name it: three, four or five early tries, then every 30 s; with titles 90 s.
        assert_eq!(hours(false, false, false, false), [123, 123, 122]);
        assert_eq!(hours(false, false, true, false), [42, 42, 42]);
        // One long song of unknown length: every 30, 30 and 60 s; with titles 90 s.
        assert_eq!(hours(true, false, false, false), [120, 120, 60]);
        assert_eq!(hours(true, false, true, false), [40, 40, 40]);
        // Timed lyrics: after 27 and 54 s, then every 40 s.
        assert_eq!(hours(true, true, true, true), [91, 91, 91]);
        // At no moment of an unknown hour is a longer choice ahead.
        let unknown = Station {
            items: vec![(10_000.0, false)],
            ..Station::songs(false)
        };
        let [a, b, c] = [8.0, 15.0, 30.0].map(|interval| unknown.hour(interval, false).requests);
        assert!(a.iter().zip(&b).all(|(a, b)| a <= b) && b.iter().zip(&c).all(|(b, c)| b <= c));
        // Ordinary programmes too.
        for tagged in [false, true] {
            let [a, b, c] = [8.0, 15.0, 30.0]
                .map(|interval| Station::songs(tagged).hour(interval, false).requests.len());
            assert!(a >= b && b >= c, "{a} {b} {c}");
        }
    }

    #[test]
    fn an_expired_song_loses_its_name_while_the_requests_stay_paused() {
        for ends_in in [Some(200.0), None] {
            let mut checks = Checks {
                interval: 8.0,
                ..Checks::default()
            };
            checks.tried(3.0);
            checks.matched(3.0, false, ends_in);
            let held = checks.name_holds_until().unwrap();
            assert_eq!(held, ends_in.map_or(48.0, |_| 222.0));
            // Refused for half an hour: the next request waits, the name does not.
            checks.paused_until = 1803.0;
            assert_eq!(checks.due(), Some(1803.0));
            assert_eq!(checks.name_holds_until(), Some(held));
            // The pause of the process ended earlier (another choice in Settings).
            checks.paused_until = 0.0;
            assert!(checks.due().unwrap() < 200.0);
        }
    }

    #[test]
    fn the_next_check_is_due_right_after_the_expected_end_with_one_in_between() {
        let mut checks = Checks {
            interval: 8.0,
            ..Checks::default()
        };
        assert_eq!(checks.due(), Some(0.0));
        checks.tried(3.0);
        checks.matched(3.0, false, Some(200.0));
        assert_eq!(checks.due(), Some(103.0));
        checks.tried(103.0);
        checks.matched(103.0, true, Some(100.0));
        assert_eq!(checks.due(), Some(207.0));
        // Still the old song: asked again after the interval, not at once.
        checks.tried(207.0);
        checks.matched(207.0, true, Some(0.0));
        assert_eq!(checks.due(), Some(215.0));
    }

    #[test]
    fn five_misses_slow_down_and_a_title_change_or_a_match_speeds_up_again() {
        let mut checks = Checks {
            interval: 8.0,
            ..Checks::default()
        };
        let mut now = 0.0;
        for expected in [8.0, 8.0, 8.0, 8.0, 30.0, 30.0] {
            checks.tried(now);
            checks.no_match(now);
            assert_eq!(checks.due(), Some(now + expected));
            now += expected;
        }
        assert_eq!(checks.window(), 3.0);
        checks.station_title_changed(now + 1.0);
        assert_eq!(checks.due(), Some(now + 5.0));
        checks.tried(now + 5.0);
        checks.no_match(now + 5.0);
        assert_eq!(checks.window(), 6.0);
        assert_eq!(checks.due(), Some(now + 13.0));
    }

    #[test]
    fn a_refusal_or_failure_waits_and_is_no_miss() {
        let mut checks = Checks {
            interval: 8.0,
            ..Checks::default()
        };
        checks.tried(0.0);
        checks.matched(0.0, false, Some(40.0));
        checks.tried(44.0);
        checks.paused_until = 344.0;
        assert_eq!(checks.due(), Some(344.0));
        assert_eq!(checks.window(), 3.0);
        checks.paused_until = 0.0;
        checks.no_answer(44.0, 30.0);
        assert_eq!(checks.due(), Some(74.0));
    }

    #[test]
    fn a_doubtful_place_is_confirmed_soon_but_never_during_a_refusal() {
        let mut checks = Checks {
            lyrics: true,
            ..Checks::default()
        };
        let mut now = 0.0;
        checks.tried(now);
        checks.matched(now, false, Some(600.0));
        for (fits, wait) in [(false, 9.0), (false, 9.0), (false, 40.0), (true, 40.0)] {
            now = checks.due().unwrap();
            checks.tried(now);
            checks.matched(now, true, Some(600.0 - now));
            checks.place(fits);
            // The third match and later ones: every 40 s when nothing is in doubt.
            let wait = if now == 27.0 { 9.0 } else { wait };
            assert_eq!(checks.due(), Some(now + wait), "{now}");
        }
        checks.place(false);
        checks.paused_until = now + 300.0;
        assert_eq!(checks.due(), Some(now + 300.0));
    }

    #[test]
    fn lyrics_ask_again_for_the_speed_and_then_every_forty_seconds_while_shown() {
        let mut checks = Checks {
            lyrics: true,
            tagged: true,
            counted: true,
            ..Checks::default()
        };
        assert_eq!(checks.due(), Some(0.0));
        checks.tried(0.0);
        checks.matched(0.0, false, Some(300.0));
        assert_eq!(checks.due(), Some(27.0));
        checks.tried(27.0);
        checks.matched(27.0, true, Some(273.0));
        assert_eq!(checks.due(), Some(54.0));
        checks.tried(54.0);
        checks.matched(54.0, true, Some(246.0));
        assert_eq!(checks.due(), Some(94.0));
        // Closed or hidden: a station with its own countdown is not asked about at all.
        checks.lyrics = false;
        assert_eq!(checks.due(), None);
        // Shown again after a pause: from the start.
        checks.lyrics = true;
        checks.interrupted();
        assert_eq!(checks.due(), Some(62.0));
    }
}
