//! Artist-service helpers shared by the app commands and the artist tools
//! (moved from the app's lib.rs and automation module).
use crate::{
    args::{str_arg, usize_arg},
    CommandError,
};
use serde_json::{json, Value};
use std::sync::Arc;

pub async fn artist_credentials(
    manager: Arc<burrata_providers::connections::ConnectionManager>,
) -> Result<burrata_providers::artists::ArtistCredentials, String> {
    if !burrata_store::storage::catalog_credentials_allowed() {
        return Ok(Default::default());
    }
    let guest = burrata_store::storage::is_guest_call();
    tokio::task::spawn_blocking(move || {
        let settings = manager.settings()?;
        let mut credentials = collect_artist_credentials(
            settings.discogs_enabled,
            settings.lastfm_enabled,
            |provider| manager.credential(provider),
        );
        if guest {
            credentials.warnings.clear();
        }
        Ok(credentials)
    })
    .await
    .map_err(|e| e.to_string())?
}

pub fn collect_artist_credentials(
    discogs_enabled: bool,
    lastfm_enabled: bool,
    mut lookup: impl FnMut(&str) -> std::result::Result<Option<String>, String>,
) -> burrata_providers::artists::ArtistCredentials {
    let mut warnings = Vec::new();
    let mut credential = |provider: &str, label: &str, enabled: bool, required: bool| {
        if !enabled {
            return None;
        }
        match lookup(provider) {
            Ok(Some(value)) => Some(value),
            Ok(None) if !required => None,
            Ok(None) | Err(_) => {
                warnings.push(format!(
                    "{label} credentials unavailable; check Connections settings."
                ));
                None
            }
        }
    };
    let discogs_token = credential("discogs", "Discogs", discogs_enabled, false);
    let lastfm_api_key = credential("lastfm", "Last.fm", lastfm_enabled, true);
    burrata_providers::artists::ArtistCredentials {
        discogs_token,
        lastfm_api_key,
        warnings,
    }
}

pub async fn search_artist_request(
    service: &burrata_providers::artists::ArtistService,
    credentials: &burrata_providers::artists::ArtistCredentials,
    query: &str,
    page: Option<u32>,
    page_size: Option<u32>,
) -> Result<burrata_providers::artists::ArtistSearchPage, String> {
    // ArtistPage and ArtistService both use one-based pages. Incrementing here
    // skipped exact matches on page 1 and every other subsequent result page.
    service
        .search_artists(
            query,
            page.unwrap_or(1),
            page_size.unwrap_or(25),
            credentials,
        )
        .await
}

pub async fn search_artist_payload(
    artists: &burrata_providers::artists::ArtistService,
    connections: std::sync::Arc<burrata_providers::connections::ConnectionManager>,
    arguments: &Value,
) -> Result<Value, CommandError> {
    let query = str_arg(arguments, "query", 120)?;
    let page = usize_arg(arguments, "page", 200)?.map(|page| page as u32);
    let page_size = usize_arg(arguments, "pageSize", 100)?.map(|size| size as u32);
    if arguments["musicbrainzOnly"] == true {
        let found = artists
            .search_artists_for_match(
                "musicbrainz",
                &query,
                page.unwrap_or(1),
                page_size.unwrap_or(25),
                &Default::default(),
            )
            .await
            .map_err(CommandError::failed)?;
        return Ok(json!(found));
    }
    let credentials = artist_credentials(connections)
        .await
        .map_err(CommandError::failed)?;
    let found = if arguments["quick"] == true {
        artists
            .search_artists_quick(
                &query,
                page.unwrap_or(1),
                page_size.unwrap_or(25),
                &credentials,
            )
            .await
    } else {
        search_artist_request(artists, &credentials, &query, page, page_size).await
    };
    let found = found.map_err(CommandError::failed)?;
    Ok(json!(found))
}
