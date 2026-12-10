//! Cached yt-dlp update checks and the policy for when to check and install.
//!
//! The state is a small JSON file next to the managed yt-dlp versions. All
//! decisions are pure functions of this state and a caller-supplied clock so
//! they can be tested without a network, a profile or a running app.
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const CHECK_INTERVAL_MS: i64 = 24 * 60 * 60 * 1000;
/// A suspicion-triggered check is rate limited (GitHub's unauthenticated API
/// allows only 60 requests per hour per address).
pub const SUSPICION_MIN_GAP_MS: i64 = 60 * 60 * 1000;
pub const STARTUP_DELAY_SECS: u64 = 30;
pub const STATE_FILE: &str = "update-state.json";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CheckTrigger {
    Startup,
    Periodic,
    Suspicion,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CachedCheck {
    pub channel: String,
    /// `None` when the check itself failed (offline, rate limited, ...).
    pub latest_version: Option<String>,
    pub published_at: Option<String>,
    pub ok: bool,
    pub message: String,
    pub checked_at_ms: i64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UpdateState {
    /// Keep YouTube support updated automatically. On unless the user opts out.
    pub auto_update: bool,
    pub last_check: Option<CachedCheck>,
    /// Last automatic install attempt (success or failure), for rate limiting.
    pub last_auto_install_ms: Option<i64>,
    pub last_auto_install_message: Option<String>,
}

impl Default for UpdateState {
    fn default() -> Self {
        Self {
            auto_update: true,
            last_check: None,
            last_auto_install_ms: None,
            last_auto_install_message: None,
        }
    }
}

impl UpdateState {
    pub fn load(dir: &Path) -> Self {
        std::fs::read(dir.join(STATE_FILE))
            .ok()
            .filter(|bytes| bytes.len() <= 64 * 1024)
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, dir: &Path) -> Result<(), String> {
        std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
        let bytes = serde_json::to_vec_pretty(self).map_err(|error| error.to_string())?;
        let path = dir.join(STATE_FILE);
        let temporary = dir.join(format!("{STATE_FILE}.tmp"));
        std::fs::write(&temporary, bytes).map_err(|error| error.to_string())?;
        std::fs::rename(&temporary, path).map_err(|error| error.to_string())
    }

    pub fn last_checked_ms(&self) -> Option<i64> {
        self.last_check.as_ref().map(|check| check.checked_at_ms)
    }

    pub fn check_due(&self, trigger: CheckTrigger, now_ms: i64) -> bool {
        let age = self.last_checked_ms().map(|at| now_ms - at);
        match trigger {
            // A skewed clock must not stall checks forever: negative age counts as due.
            CheckTrigger::Startup | CheckTrigger::Periodic => {
                age.is_none_or(|age| !(0..CHECK_INTERVAL_MS).contains(&age))
            }
            CheckTrigger::Suspicion => {
                age.is_none_or(|age| !(0..SUSPICION_MIN_GAP_MS).contains(&age))
            }
        }
    }

    pub fn record_check(&mut self, check: CachedCheck) {
        self.last_check = Some(check);
    }

    /// Latest known stable version newer than `installed`, from the cache.
    pub fn update_available(&self, installed: Option<&str>) -> Option<bool> {
        let check = self.last_check.as_ref().filter(|check| check.ok)?;
        Some(is_newer(installed, check.latest_version.as_deref()?))
    }

    /// An automatic install needs the setting on, a cached newer stable
    /// version, an app-managed yt-dlp, and no download or playback startup in
    /// progress. It is also rate limited so a failing install is not retried in
    /// a loop.
    pub fn auto_install_allowed(&self, context: &AutoInstallContext, now_ms: i64) -> bool {
        self.auto_update
            && context.managed
            && context.idle()
            && context.channel == "stable"
            && self
                .update_available(context.installed.as_deref())
                .unwrap_or(false)
            && self
                .last_auto_install_ms
                .is_none_or(|at| !(0..SUSPICION_MIN_GAP_MS).contains(&(now_ms - at)))
    }
}

#[derive(Clone, Debug, Default)]
pub struct AutoInstallContext {
    pub installed: Option<String>,
    /// yt-dlp is the copy Burrata manages (not a user-configured executable).
    pub managed: bool,
    pub active_downloads: bool,
    pub playback_starting: bool,
    /// `stable` is the only channel allowed to install without a click.
    pub channel: String,
}

impl AutoInstallContext {
    pub fn idle(&self) -> bool {
        !self.active_downloads && !self.playback_starting
    }
}

fn numeric(version: &str) -> Option<Vec<u32>> {
    let fields = version
        .trim()
        .split('.')
        .map(|part| part.parse::<u32>().ok())
        .collect::<Option<Vec<_>>>()?;
    (3..=4).contains(&fields.len()).then_some(fields)
}

/// `latest` is strictly newer than `installed`. An unknown installed version
/// counts as outdated so it can be repaired; an unparsable `latest` never does.
pub fn is_newer(installed: Option<&str>, latest: &str) -> bool {
    let Some(latest) = numeric(latest) else {
        return false;
    };
    installed
        .and_then(numeric)
        .is_none_or(|installed| installed < latest)
}

#[cfg(test)]
mod tests {
    use super::*;
    const HOUR: i64 = 3_600_000;

    fn check(version: &str, at: i64) -> CachedCheck {
        CachedCheck {
            channel: "stable".into(),
            latest_version: Some(version.into()),
            published_at: None,
            ok: true,
            message: String::new(),
            checked_at_ms: at,
        }
    }

    fn idle_context(installed: &str) -> AutoInstallContext {
        AutoInstallContext {
            installed: Some(installed.into()),
            managed: true,
            channel: "stable".into(),
            ..Default::default()
        }
    }

    #[test]
    fn default_is_auto_update_on() {
        assert!(UpdateState::default().auto_update);
        assert!(UpdateState::load(Path::new("/nonexistent-burrata-test")).auto_update);
    }

    #[test]
    fn checks_are_due_at_startup_daily_and_rate_limited_on_suspicion() {
        let mut state = UpdateState::default();
        assert!(state.check_due(CheckTrigger::Startup, 0));
        state.record_check(check("2026.12.1", 100 * HOUR));
        assert!(!state.check_due(CheckTrigger::Startup, 110 * HOUR));
        assert!(!state.check_due(CheckTrigger::Periodic, 123 * HOUR));
        assert!(state.check_due(CheckTrigger::Periodic, 125 * HOUR));
        assert!(!state.check_due(CheckTrigger::Suspicion, 100 * HOUR + HOUR / 2));
        assert!(state.check_due(CheckTrigger::Suspicion, 102 * HOUR));
        assert!(
            state.check_due(CheckTrigger::Startup, 50 * HOUR),
            "clock skew"
        );
    }

    #[test]
    fn update_available_comes_from_the_cached_check() {
        let mut state = UpdateState::default();
        assert_eq!(state.update_available(Some("2026.11.23")), None);
        state.record_check(check("2026.12.01", 1));
        assert_eq!(state.update_available(Some("2026.11.23")), Some(true));
        assert_eq!(state.update_available(Some("2026.12.01")), Some(false));
        assert_eq!(
            state.update_available(Some("2026.12.01.233141")),
            Some(false)
        );
        assert_eq!(state.update_available(None), Some(true));
        state.record_check(CachedCheck {
            ok: false,
            ..check("2027.1.1", 2)
        });
        assert_eq!(state.update_available(Some("2026.11.23")), None);
    }

    #[test]
    fn auto_install_only_when_idle_stable_managed_and_enabled() {
        let mut state = UpdateState::default();
        state.record_check(check("2026.12.01", 1));
        let ok = idle_context("2026.11.23");
        assert!(state.auto_install_allowed(&ok, 10));
        for blocked in [
            AutoInstallContext {
                active_downloads: true,
                ..ok.clone()
            },
            AutoInstallContext {
                playback_starting: true,
                ..ok.clone()
            },
            AutoInstallContext {
                managed: false,
                ..ok.clone()
            },
            AutoInstallContext {
                channel: "nightly".into(),
                ..ok.clone()
            },
            idle_context("2026.12.01"),
        ] {
            assert!(!state.auto_install_allowed(&blocked, 10));
        }
        state.auto_update = false;
        assert!(!state.auto_install_allowed(&ok, 10));
        state.auto_update = true;
        state.last_auto_install_ms = Some(5);
        assert!(!state.auto_install_allowed(&ok, 10), "recent attempt");
        assert!(state.auto_install_allowed(&ok, 5 + 2 * HOUR));
    }

    #[test]
    fn state_round_trips_and_corrupt_files_fall_back_to_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = UpdateState {
            auto_update: false,
            ..Default::default()
        };
        state.record_check(check("2026.12.01", 7));
        state.save(dir.path()).unwrap();
        assert_eq!(UpdateState::load(dir.path()), state);
        std::fs::write(dir.path().join(STATE_FILE), b"nope").unwrap();
        assert_eq!(UpdateState::load(dir.path()), UpdateState::default());
    }
}
