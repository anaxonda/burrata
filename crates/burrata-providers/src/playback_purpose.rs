//! What a song is looked up for. Sources nobody verified, of whatever origin, only take part when
//! somebody listens; they carry `radio_song::PLAYBACK_ONLY_KEY`, and beside it who found them.
use std::future::Future;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// The owner listens: only then may the AI be asked when nothing is found.
    OwnerListens,
    /// The owner's player makes its next song ready, which may never play, or follows a signed
    /// link: what the AI chose earlier plays, but it is asked nothing, as a request costs money.
    OwnerWithoutAsking,
    /// Somebody else listens, or what they hear is examined.
    Other,
    /// A file to keep. It is only made from a source known to be the song.
    Download,
}

tokio::task_local! {
    static PURPOSE: Purpose;
}

impl Purpose {
    pub fn of_listener(owner: bool, may_ask: bool) -> Self {
        match (owner, may_ask) {
            (true, true) => Self::OwnerListens,
            (true, false) => Self::OwnerWithoutAsking,
            (false, _) => Self::Other,
        }
    }

    /// Runs `lookup` for this purpose. Without one, as for a measurement or a preparation, only
    /// what the ordinary rules accept is found.
    pub async fn scope<F: Future>(self, lookup: F) -> F::Output {
        PURPOSE.scope(self, lookup).await
    }

    pub(crate) fn current() -> Option<Self> {
        PURPOSE.try_with(|purpose| *purpose).ok()
    }

    /// The owner listens, now or soon: what the AI chose may play.
    pub(crate) fn owner() -> bool {
        matches!(
            Self::current(),
            Some(Self::OwnerListens | Self::OwnerWithoutAsking)
        )
    }

    pub(crate) fn listening() -> bool {
        Self::current().is_some_and(|purpose| purpose != Self::Download)
    }
}
