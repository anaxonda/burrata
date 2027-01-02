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
