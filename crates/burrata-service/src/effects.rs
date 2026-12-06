/// One kind of side effect a command can have. `Scope` says who may call a
/// command; effects say what it does. They are deliberately independent: a
/// `read` command may still `CacheWrite`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Effect {
    /// Reads from the network or a provider (no local state change implied).
    Network,
    /// Writes provider results into the local track cache (`cache_track`) as
    /// a by-product of a read. Backlog item 36.
    CacheWrite,
    /// Creates, edits or removes user library data (tracks, playlists, tags).
    LibraryWrite,
    /// Starts, stops or changes playback or the play queue.
    Playback,
    /// Changes persisted settings or preferences.
    Settings,
    /// Removes or discards user-visible data that is not recoverable.
    Destructive,
    /// Needs, and acts on, the live webview UI (absent in a headless daemon).
    UiBridge,
    /// Queues, retries or cancels downloads.
    Downloads,
    /// Touches a signed-in provider session or writes to a provider account.
    ProviderAccount,
    /// Writes files outside the app database (exports, tag edits, installs).
    Filesystem,
}

impl Effect {
    pub const ALL: [Effect; 10] = [
        Effect::Network,
        Effect::CacheWrite,
        Effect::LibraryWrite,
        Effect::Playback,
        Effect::Settings,
        Effect::Destructive,
        Effect::UiBridge,
        Effect::Downloads,
        Effect::ProviderAccount,
        Effect::Filesystem,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Effect::Network => "Network",
            Effect::CacheWrite => "CacheWrite",
            Effect::LibraryWrite => "LibraryWrite",
            Effect::Playback => "Playback",
            Effect::Settings => "Settings",
            Effect::Destructive => "Destructive",
            Effect::UiBridge => "UiBridge",
            Effect::Downloads => "Downloads",
            Effect::ProviderAccount => "ProviderAccount",
            Effect::Filesystem => "Filesystem",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|effect| effect.as_str() == name)
    }

    const fn bit(self) -> u16 {
        1 << self as u16
    }
}

/// Set of [`Effect`]s. The empty set is "pure": the command only reads local
/// state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Effects(u16);

impl Effects {
    /// No side effects.
    pub const PURE: Effects = Effects(0);

    pub fn of(effects: &[Effect]) -> Self {
        Effects(effects.iter().fold(0, |bits, effect| bits | effect.bit()))
    }

    pub const fn is_pure(self) -> bool {
        self.0 == 0
    }

    pub const fn contains(self, effect: Effect) -> bool {
        self.0 & effect.bit() != 0
    }

    pub fn names(self) -> Vec<&'static str> {
        self.iter().map(Effect::as_str).collect()
    }

    pub fn iter(self) -> impl Iterator<Item = Effect> {
        Effect::ALL
            .into_iter()
            .filter(move |effect| self.contains(*effect))
    }

    /// Writes local state (anything but network reads and UI bridging).
    pub fn writes_local_state(self) -> bool {
        self.iter()
            .any(|effect| !matches!(effect, Effect::Network | Effect::UiBridge))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_operations() {
        assert!(Effects::PURE.is_pure());
        let effects = Effects::of(&[Effect::Network, Effect::CacheWrite]);
        assert!(effects.contains(Effect::CacheWrite) && !effects.contains(Effect::Playback));
        assert!(effects.writes_local_state());
        assert!(!Effects::of(&[Effect::Network]).writes_local_state());
        assert_eq!(
            effects.iter().collect::<Vec<_>>(),
            vec![Effect::Network, Effect::CacheWrite]
        );
    }

    #[test]
    fn names_round_trip() {
        for effect in Effect::ALL {
            assert_eq!(Effect::parse(effect.as_str()), Some(effect));
        }
        assert_eq!(Effect::parse("Nope"), None);
    }
}
