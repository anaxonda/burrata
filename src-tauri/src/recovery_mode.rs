//! Session-local policy, selected before startup work is admitted.
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RecoveryMode {
    Normal,
    Safe,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlaybackIngress {
    Ordinary,
    DurableCheckpoint,
    RecoveryPlay,
}

pub(crate) const MARKER_STARTUP_FAILURE: &str =
    "Playback recovery marker could not be secured. Saved playback state is protected.";

pub(crate) fn classify_boot_marker(
    result: std::io::Result<crate::backup_manager::ArmedSession>,
) -> (RecoveryMode, Option<crate::backup_manager::ArmedSession>) {
    use crate::backup_manager::PreviousSession;

    match result {
        Ok(armed) => {
            let recovery = match armed.previous {
                PreviousSession::FirstUse | PreviousSession::Clean => RecoveryMode::Normal,
                PreviousSession::Unclean | PreviousSession::Unreadable => RecoveryMode::Safe,
            };
            (recovery, Some(armed))
        }
        Err(_) => (RecoveryMode::Safe, None),
    }
}

impl RecoveryMode {
    pub(crate) fn allows_automatic_work(self) -> bool {
        self == Self::Normal
    }

    pub(crate) fn admit_playback(self, action: &str, ingress: PlaybackIngress) -> bool {
        match (self, ingress) {
            (Self::Normal, PlaybackIngress::Ordinary) => true,
            (Self::Normal, PlaybackIngress::DurableCheckpoint) => {
                matches!(action, "queue" | "seek")
            }
            (Self::Safe, PlaybackIngress::DurableCheckpoint) => false,
            (Self::Safe, PlaybackIngress::RecoveryPlay) => action == "resume",
            (Self::Safe, PlaybackIngress::Ordinary) => matches!(action, "pause" | "stop"),
            (Self::Normal, PlaybackIngress::RecoveryPlay) => false,
        }
    }
}

/// Kept only by the event-loop coordinator. Never serialize to preferences.
pub(crate) struct NormalRestart {
    session: Uuid,
}

impl NormalRestart {
    pub(crate) fn request(mode: RecoveryMode, session: Uuid) -> Option<Self> {
        (mode == RecoveryMode::Safe && !session.is_nil()).then_some(Self { session })
    }

    /// Call only from the current coordinator after durable clean publication.
    /// A timeout or a failed publisher must give the coordinator no clean ID.
    pub(crate) fn finish(self, clean_session: Option<Uuid>, launch: impl FnOnce()) -> bool {
        if clean_session != Some(self.session) {
            return false;
        }
        launch();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_admits_only_explicit_recovered_resume_and_transport_stop() {
        let mode = RecoveryMode::Safe;
        assert!(!mode.allows_automatic_work());
        for action in [
            "play", "resume", "select", "next", "previous", "seek", "queue",
        ] {
            assert!(!mode.admit_playback(action, PlaybackIngress::Ordinary));
        }
        assert!(mode.admit_playback("resume", PlaybackIngress::RecoveryPlay));
        assert!(!mode.admit_playback("play", PlaybackIngress::RecoveryPlay));
        assert!(mode.admit_playback("pause", PlaybackIngress::Ordinary));
        assert!(mode.admit_playback("stop", PlaybackIngress::Ordinary));
        assert!(RecoveryMode::Normal.allows_automatic_work());
    }

    #[test]
    fn durable_commands_require_normal_mode_and_a_queue_or_seek() {
        let ingress = PlaybackIngress::DurableCheckpoint;
        for action in ["queue", "seek"] {
            assert!(RecoveryMode::Normal.admit_playback(action, ingress));
            assert!(!RecoveryMode::Safe.admit_playback(action, ingress));
        }
        for action in ["play", "pause", "stop", "resume"] {
            assert!(!RecoveryMode::Normal.admit_playback(action, ingress));
        }
    }

    #[test]
    fn restart_requires_current_clean_session_and_consumes_the_intent() {
        let session = Uuid::new_v4();
        for invalid in [None, Some(Uuid::new_v4())] {
            let intent = NormalRestart::request(RecoveryMode::Safe, session).unwrap();
            assert!(!intent.finish(invalid, || panic!("unclean restart")));
        }
        let intent = NormalRestart::request(RecoveryMode::Safe, session).unwrap();
        let mut launched = false;
        assert!(intent.finish(Some(session), || launched = true));
        assert!(launched);
        assert!(NormalRestart::request(RecoveryMode::Normal, session).is_none());
    }
}
