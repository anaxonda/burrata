//! What a player does when its window is gone. With "Keep playing when the window is closed" off
//! (the default), sound ends with the window as it did when window and player were one program,
//! however the window went; with it on, the player keeps the quiet time the app kept.
use std::time::Duration;

/// A window that restarts or reconnects is back within this.
const GRACE: Duration = Duration::from_secs(15);
/// With nothing to do and the setting off, the player ends this long after its window.
const ENDS: Duration = Duration::from_secs(60);
/// How often a player a window can use looks at it.
pub(crate) const CHECK: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// The usual rule of an idle player decides.
    Usual,
    /// Wait.
    Stay,
    /// Stop this computer's sound. Asked for once for each departure.
    Pause,
    End,
}

#[derive(Debug, Default)]
pub(crate) struct Departure {
    paused: bool,
}

impl Departure {
    /// `gone`: since the last window went. `busy`: sound, a guest's stream or running work.
    /// `asked_lately`: another program used the player within [`ENDS`].
    pub(crate) fn verdict(
        &mut self,
        gone: Option<Duration>,
        keep_playing: bool,
        sounding: bool,
        busy: bool,
        asked_lately: bool,
    ) -> Verdict {
        let Some(gone) = gone.filter(|_| !keep_playing) else {
            if gone.is_none() {
                self.paused = false;
            }
            return Verdict::Usual;
        };
        if gone < GRACE {
            // A new departure: every one starts here, as looks are closer than the grace.
            self.paused = false;
            Verdict::Stay
        } else if sounding && !self.paused {
            // What another program starts after this is its own wish and plays.
            self.paused = true;
            Verdict::Pause
        } else if gone >= ENDS && !busy && !asked_lately {
            Verdict::End
        } else {
            Verdict::Stay
        }
    }

    pub(crate) fn ends_after() -> Duration {
        ENDS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seconds(value: u64) -> Option<Duration> {
        Some(Duration::from_secs(value))
    }

    #[test]
    fn with_the_setting_off_sound_ends_with_the_window_and_then_the_player() {
        let mut departure = Departure::default();
        assert_eq!(
            departure.verdict(seconds(1), false, true, true, false),
            Verdict::Stay
        );
        assert_eq!(
            departure.verdict(seconds(20), false, true, true, false),
            Verdict::Pause
        );
        // Started again by another program: left alone.
        assert_eq!(
            departure.verdict(seconds(25), false, true, true, false),
            Verdict::Stay
        );
        assert_eq!(
            departure.verdict(seconds(61), false, false, true, false),
            Verdict::Stay
        );
        assert_eq!(
            departure.verdict(seconds(61), false, false, false, true),
            Verdict::Stay
        );
        assert_eq!(
            departure.verdict(seconds(61), false, false, false, false),
            Verdict::End
        );
    }

    /// Looks every [`CHECK`] from `from` to `to` seconds after a departure while a song plays
    /// until something pauses it; returns the seconds at which something was to be done.
    fn play_out(departure: &mut Departure, keep: bool, from: u64, to: u64) -> Vec<(u64, Verdict)> {
        let mut sounding = true;
        let mut done = Vec::new();
        for now in (from..=to).step_by(CHECK.as_secs() as usize) {
            match departure.verdict(seconds(now), keep, sounding, sounding, false) {
                Verdict::Usual | Verdict::Stay => {}
                verdict => {
                    sounding &= verdict != Verdict::Pause;
                    let ends = verdict == Verdict::End;
                    done.push((now, verdict));
                    if ends {
                        break;
                    }
                }
            }
        }
        done
    }

    #[test]
    fn a_crash_while_a_song_plays_pauses_and_ends_only_with_the_setting_off() {
        assert_eq!(
            play_out(&mut Departure::default(), false, 0, 300),
            [(15, Verdict::Pause), (60, Verdict::End)]
        );
        assert!(play_out(&mut Departure::default(), true, 0, 3600).is_empty());
    }

    #[test]
    fn a_window_back_within_the_grace_pauses_nothing_and_the_next_departure_counts_anew() {
        let mut departure = Departure::default();
        assert!(play_out(&mut departure, false, 0, 14).is_empty());
        assert_eq!(
            departure.verdict(None, false, true, true, false),
            Verdict::Usual
        );
        assert_eq!(
            play_out(&mut departure, false, 0, 20),
            [(15, Verdict::Pause)]
        );
        // Back and gone again between two looks: the new departure still pauses.
        assert_eq!(
            play_out(&mut departure, false, 0, 20),
            [(15, Verdict::Pause)]
        );
    }

    /// The order close, reopen within the grace, on the window's side itself.
    #[test]
    fn a_reopened_window_is_not_gone_and_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let store =
            burrata_engine::storage_open::open_store(&dir.path().join("library.sqlite")).unwrap();
        let window = std::sync::Arc::new(crate::window_host::DaemonWindow::new(
            std::sync::Arc::new(store),
            None,
            dir.path().to_path_buf(),
        ));
        assert_eq!(window.gone_for(), None, "never there");
        drop(window.attach());
        assert!(window.gone_for().is_some_and(|gone| gone < GRACE));
        assert_eq!(window.left_behind(), Some(serde_json::json!({})));
        let back = window.attach();
        assert_eq!(window.gone_for(), None);
        assert_eq!(window.left_behind(), None);
        drop(back);
    }

    #[test]
    fn a_window_that_is_there_or_was_never_there_or_may_be_left_changes_nothing() {
        let mut departure = Departure::default();
        assert_eq!(
            departure.verdict(None, false, true, true, false),
            Verdict::Usual
        );
        assert_eq!(
            departure.verdict(seconds(3600), true, false, false, false),
            Verdict::Usual
        );
    }
}
