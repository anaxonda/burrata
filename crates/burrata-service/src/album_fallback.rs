//! The catalogs' side of `burrata_providers::album_fallback`: which album a song is on.
use burrata_core::models::Track;
use burrata_providers::{
    album_fallback::{AlbumFacts, AlbumLookup},
    album_ranking::AlbumResolution,
};

pub struct Lookup(Box<dyn Fn() -> Option<crate::ServiceCtx> + Send + Sync>);

impl Lookup {
    /// `ctx` gives the context for as long as the host is there.
    pub fn new(ctx: impl Fn() -> Option<crate::ServiceCtx> + Send + Sync + 'static) -> Self {
        Self(Box::new(ctx))
    }
}

impl AlbumLookup for Lookup {
    fn spotify(
        &self,
    ) -> Option<std::sync::Arc<burrata_providers::remote_playlists::RemotePlaylistService>> {
        (self.0)()?.remote_playlists
    }

    fn album_of(
        &self,
        track: Track,
    ) -> crate::BoxFuture<'static, Result<Option<AlbumFacts>, String>> {
        let ctx = (self.0)();
        Box::pin(async move {
            match ctx {
                Some(ctx) => album_of(&ctx, &track).await,
                None => Err("Burrata is closing".into()),
            }
        })
    }
}

async fn album_of(ctx: &crate::ServiceCtx, track: &Track) -> Result<Option<AlbumFacts>, String> {
    let AlbumResolution::Resolved { destination } =
        crate::album_navigation::resolve(ctx, track).await?
    else {
        return Ok(None);
    };
    let credentials = crate::artist_support::artist_credentials(ctx.connections.clone()).await?;
    let release = destination.release;
    // Reviews must not upsert tracks just by opening and cancelling a preview.
    let songs = if burrata_store::storage::catalog_request_is_read_only() {
        ctx.artists
            .get_release_tracks_with_artist_hint(&release, Some(&destination.artist), &credentials)
            .await?
    } else {
        crate::shared::release_tracks(
            &ctx.store,
            &ctx.artists,
            &release,
            Some(&destination.artist),
            &credentials,
        )
        .await?
    };
    let artists = release
        .credits
        .iter()
        .flat_map(|credit| [Some(credit.name.clone()), credit.credited_as.clone()])
        .flatten()
        .collect();
    Ok(Some(AlbumFacts {
        title: release.title,
        artists,
        songs,
    }))
}
