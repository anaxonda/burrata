pub(super) const NAMES: &[&str] = &[
    "resolve_track_album",
    "get_cached_track_album",
    "remember_track_album_choice",
    "verify_spotify_album_membership",
    "browse_spotify_track",
    "lookup_recording_artwork",
    "get_lastfm_top_track_artwork",
    "resolve_radio_station_artwork",
    "resolve_radio_station_artwork_large",
    "resolve_classical_work_composer",
    "resolve_recording_metadata",
    "lookup_media_context",
    "get_artist_ai_text",
    "cached_spotify_artist_ref",
    "catalog_artist_suggestions",
    "catalog_artist_corroborate",
    "catalog_artist_crosswalk",
    "catalog_search_identity_links",
    "catalog_search_release_links",
    "resolve_bandcamp_artist_alias",
    "resolve_artist_biography_entities",
    "resolve_artist_biography_links",
];

use crate::{
    album_navigation as album,
    args::{optional_str_arg, str_arg},
    catalog_artist_navigation as artist,
    tracks::{required_track, strip_native_playback_fields},
    BoxFuture, CommandError, ServiceCtx,
};
use burrata_providers::{
    artist_alias_discovery, artists::ArtistRef, bandcamp_artist_catalog, catalog_links,
    media_context_lookup, radio, song_artwork,
};
use burrata_store::spotify_mb_crosswalk::valid_mbid;
use serde_json::{json, Value};
use std::time::Duration;

fn decode<T: serde::de::DeserializeOwned>(v: &Value) -> Result<T, CommandError> {
    serde_json::from_value(v.clone())
        .map_err(|_| CommandError::invalid_argument("Invalid navigation arguments"))
}
fn unavailable(_: impl std::fmt::Display) -> CommandError {
    CommandError::failed("Catalog lookup unavailable")
}
/// Same failure for the artist-linking tools, with the provider's own reason attached so a
/// timeout, a rate limit or a missing sign-in can be told apart (bounded, one line, no URLs).
fn unavailable_because(reason: impl std::fmt::Display) -> CommandError {
    let reason = reason.to_string();
    let reason = reason
        .split_whitespace()
        .filter(|word| !word.contains("://"))
        .collect::<Vec<_>>()
        .join(" ");
    let reason: String = reason.chars().take(200).collect();
    if reason.is_empty() {
        unavailable("")
    } else {
        CommandError::failed(format!("Catalog lookup unavailable: {reason}"))
    }
}
/// The listing a navigation tool works on: the saved or cached listing named by
/// `trackId`, else (a radio song or other row the server has never stored) a
/// transient listing built from the visible names only. It carries no ids,
/// paths or provenance, so lookups run on artist, title and album alone.
pub(super) fn listing(
    store: &burrata_store::storage::Store,
    a: &Value,
) -> Result<burrata_core::models::Track, CommandError> {
    let id = a
        .get("trackId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty());
    if let Some(id) = id {
        match required_track(store, id) {
            Ok(mut track) => {
                // A radio song is stored from the station feed, which may lack the album the client shows.
                if track
                    .album
                    .as_deref()
                    .is_none_or(|album| album.trim().is_empty())
                {
                    track.album = a
                        .pointer("/track/album")
                        .and_then(Value::as_str)
                        .map(|v| v.trim().chars().take(512).collect::<String>())
                        .filter(|v| !v.is_empty());
                }
                return Ok(track);
            }
            Err(error) if a.get("track").is_none() => return Err(error),
            Err(_) => {}
        }
    }
    let named = a
        .get("track")
        .and_then(Value::as_object)
        .ok_or_else(|| CommandError::invalid_argument("trackId or track is required"))?;
    let text = |key: &str| {
        named
            .get(key)
            .and_then(Value::as_str)
            .map(|v| v.trim().chars().take(512).collect::<String>())
            .filter(|v| !v.is_empty())
    };
    let (Some(title), Some(artist)) = (text("title"), text("artist")) else {
        return Err(CommandError::invalid_argument(
            "track needs a title and an artist",
        ));
    };
    let provider = match named.get("provider").and_then(Value::as_str) {
        Some("radio_song") => "radio_song",
        Some("youtube") => "youtube",
        Some("soundcloud") => "soundcloud",
        _ => "unknown",
    };
    Ok(burrata_core::models::Track {
        id: id.map(str::to_owned).unwrap_or_else(|| {
            format!(
                "transient:{}",
                burrata_core::matching::normalize(&format!("{artist} {title}")).replace(' ', "-")
            )
        }),
        source_url: if matches!(provider, "youtube" | "soundcloud") {
            text("sourceUrl")
                .filter(|url| url.starts_with("https://"))
                .unwrap_or_default()
        } else {
            String::new()
        },
        provider: provider.into(),
        title,
        artist,
        album: text("album"),
        version: text("version"),
        isrc: text("isrc")
            .filter(|v| v.len() <= 12 && v.bytes().all(|b| b.is_ascii_alphanumeric())),
        duration_seconds: named
            .get("durationSeconds")
            .and_then(Value::as_f64)
            .filter(|d| d.is_finite() && *d > 0.0),
        ..Default::default()
    })
}
fn spotify_id(id: &str) -> bool {
    id.len() == 22 && id.bytes().all(|b| b.is_ascii_alphanumeric())
}
fn valid_artist(r: &ArtistRef) -> bool {
    let id = &r.id;
    !id.is_empty()
        && id.len() <= 512
        && match r.provider.as_str() {
            "musicbrainz" => valid_mbid(id),
            "spotify" => spotify_id(id),
            "discogs" | "monochrome" => id.bytes().all(|b| b.is_ascii_digit()),
            "youtube-music" => id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
            "bandcamp" => {
                burrata_providers::bandcamp_artist_http::native_artist_origin(id).is_some()
            }
            _ => false,
        }
}
fn public_url(raw: &str) -> bool {
    let Ok(url) = url::Url::parse(raw) else {
        return false;
    };
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url.domain().is_some_and(|host| {
            let host = host.trim_end_matches('.');
            host.contains('.')
                && ![".local", ".internal", ".localhost", ".lan"]
                    .iter()
                    .any(|s| host.ends_with(s))
        })
}
fn sanitize(v: &mut Value) {
    match v {
        Value::Array(rows) => rows.iter_mut().for_each(sanitize),
        Value::Object(map) => map.values_mut().for_each(sanitize),
        Value::String(s)
            if (s.starts_with("https://") || s.starts_with("http://")) && !public_url(s) =>
        {
            *v = Value::Null
        }
        _ => {}
    }
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    name: &'a str,
    a: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let mut v = tokio::time::timeout(
            Duration::from_secs(if name == "resolve_track_album" {
                15
            } else {
                60
            }),
            lookup(ctx, name, a),
        )
        .await
        .map_err(|_| CommandError::failed("Catalog lookup timed out"))??;
        strip_native_playback_fields(&mut v);
        sanitize(&mut v);
        Ok(v)
    })
}
async fn lookup(ctx: &ServiceCtx, name: &str, a: Value) -> Result<Value, CommandError> {
    let text = |key| str_arg(&a, key, 512);
    let track = || listing(&ctx.store, &a);
    let spotify = |key| {
        text(key).and_then(|id| {
            if spotify_id(&id) {
                Ok(id)
            } else {
                Err(CommandError::invalid_argument("Invalid Spotify ID"))
            }
        })
    };
    let credentials = || crate::artist_support::artist_credentials(ctx.connections.clone());
    let invalid = || CommandError::invalid_argument("Invalid catalog identity");
    Ok(match name {
        "get_cached_track_album" => {
            if burrata_store::storage::is_listening_guest_call() {
                return Ok(Value::Null);
            }
            let store = ctx.store.clone();
            let request = a.clone();
            return tokio::task::spawn_blocking(move || {
                let t = listing(&store, &request)?;
                Ok(json!(album::cached_lookup(&store, &t).map_err(unavailable)?))
            })
            .await
            .map_err(unavailable)?;
        }
        "resolve_track_album" => {
            let t = track()?;
            json!(
                if a["spotifyOnly"] == true && !burrata_store::storage::is_listening_guest_call() {
                    album::resolve_exact_spotify(ctx, &t).await
                } else {
                    album::resolve(ctx, &t).await
                }
                .map_err(unavailable)?
            )
        }
        "remember_track_album_choice" => {
            let _guard = ctx.mutations.lock().await;
            let t = track()?;
            let release: ArtistRef = decode(&a["release"])?;
            match album::cached_lookup(&ctx.store, &t).map_err(unavailable)? {
                Some(album::AlbumResolution::Ambiguous { choices })
                    if choices
                        .iter()
                        .any(|choice| choice.release.release == release) =>
                {
                    album::remember_choice(&ctx.store, &t, &release).map_err(unavailable)?
                }
                Some(album::AlbumResolution::Resolved { destination })
                    if destination.release.release == release => {}
                _ => return Err(invalid()),
            }
            Value::Null
        }
        "verify_spotify_album_membership" => json!(album::verify_spotify_album_membership(
            ctx.remote_playlists
                .as_deref()
                .ok_or_else(|| CommandError::failed("Spotify is unavailable"))?,
            track()?,
            spotify("albumId")?
        )
        .await
        .map_err(unavailable)?),
        "browse_spotify_track" => json!(album::browse_spotify_track(
            ctx,
            spotify("trackId")?,
            optional_str_arg(&a, "listingId", 512)?,
            optional_str_arg(&a, "artistName", 512)?
        )
        .await
        .map_err(unavailable)?),
        "lookup_recording_artwork" if super::GUEST_CATALOG.try_with(|_| ()).is_ok() => json!(
            song_artwork::public_recording_artwork(&text("artist")?, &text("title")?)
                .await
                .filter(|url| public_url(url))
        ),
        "lookup_recording_artwork" => json!(song_artwork::lookup_recording_artwork(
            &ctx.store,
            &text("artist")?,
            &text("title")?
        )
        .await
        .filter(|url| public_url(url))),
        "get_lastfm_top_track_artwork" => {
            let t = track()?;
            let Some(key) = ctx.connections.credential("lastfm").map_err(unavailable)? else {
                return Ok(Value::Null);
            };
            json!(ctx
                .artists
                .lastfm_top_track_artwork(&t, &key)
                .await
                .map_err(unavailable)?)
        }
        "resolve_radio_station_artwork" => json!(radio::resolve_station_artwork(
            text("stationId")?,
            &ctx.store
        )
        .await
        .map_err(unavailable)?),
        "resolve_radio_station_artwork_large" => json!(radio::resolve_station_artwork_large(
            text("stationId")?,
            &ctx.store
        )
        .await
        .map_err(unavailable)?),
        "resolve_classical_work_composer" => {
            static LIMIT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
            let _permit = LIMIT.try_acquire().map_err(unavailable)?;
            json!(ctx
                .artists
                .resolve_classical_work_composer(
                    &text("composer")?,
                    &text("title")?,
                    optional_str_arg(&a, "catalogue", 512)?.as_deref()
                )
                .await
                .map_err(unavailable)?)
        }
        "resolve_recording_metadata" => {
            let release =
                decode::<Option<burrata_providers::artists::ArtistReleaseRef>>(&a["releaseRef"])?;
            let recording = decode::<Option<ArtistRef>>(&a["recordingRef"])?;
            if recording
                .as_ref()
                .is_some_and(|r| r.provider != "musicbrainz" || !valid_mbid(&r.id))
            {
                return Err(invalid());
            }
            json!(ctx
                .artists
                .resolve_recording_metadata(
                    &track()?,
                    release.as_ref(),
                    recording.as_ref(),
                    &credentials().await.map_err(unavailable)?
                )
                .await
                .map_err(unavailable)?)
        }
        "lookup_media_context" => {
            if a["confirmed"] != true {
                return Err(CommandError::invalid_argument(
                    "Confirm sending metadata to the configured provider",
                ));
            }
            let request = decode(&a["request"])?;
            let permit = media_context_lookup::acquire_lookup_permit().map_err(unavailable)?;
            let manager = ctx.connections.clone();
            let connection =
                tokio::task::spawn_blocking(move || manager.media_context_connection())
                    .await
                    .map_err(unavailable)?
                    .map_err(unavailable)?;
            json!(media_context_lookup::lookup_media_context_with_permit(
                connection, request, permit
            )
            .await
            .map_err(unavailable)?)
        }
        "get_artist_ai_text" => {
            use burrata_providers::artist_text;
            // The visible names only: an ID could name the radio station instead of its song.
            let mut track = listing(&ctx.store, &json!({"track": a["track"]}))?;
            let fact = |key: &str| {
                a["track"][key]
                    .as_str()
                    .map(|v| v.trim().chars().take(160).collect::<String>())
                    .filter(|v| !v.is_empty())
            };
            track.release_date = fact("releaseDate");
            track.genre = fact("genre");
            track.label = fact("label");
            json!(if !crate::dispatch::may_spend() {
                artist_text::stored(&ctx.store, &track)
            } else {
                artist_text::write(
                    &ctx.store,
                    &ctx.connections,
                    &track,
                    &burrata_providers::lyrics_translation::ReqwestChatCompletionTransport,
                )
                .await
                .map_err(|error| {
                    if error.starts_with('[') {
                        CommandError::failed(error)
                    } else {
                        unavailable(error)
                    }
                })?
            })
        }
        "cached_spotify_artist_ref" => {
            let store = ctx.store.clone();
            let id = spotify("artistId")?;
            tokio::task::spawn_blocking(move || {
                json!(
                    artist_alias_discovery::cached_spotify_musicbrainz_artist(&store, &id).map(
                        |id| ArtistRef {
                            provider: "musicbrainz".into(),
                            id
                        }
                    )
                )
            })
            .await
            .map_err(unavailable)?
        }
        "catalog_artist_suggestions" => {
            json!(
                artist::suggestions(ctx, &text("provider")?, &text("query")?)
                    .await
                    .map_err(unavailable_because)?
            )
        }
        "catalog_artist_crosswalk" | "catalog_artist_corroborate" => {
            let r = decode(if name == "catalog_artist_crosswalk" {
                &a["artist"]
            } else {
                &a["seed"]["artist"]
            })?;
            if !valid_artist(&r) {
                return Err(invalid());
            }
            if name == "catalog_artist_crosswalk" {
                json!(artist::crosswalk(
                    ctx,
                    r,
                    optional_str_arg(&a, "name", 512)?.unwrap_or_default()
                )
                .await
                .map_err(unavailable_because)?)
            } else {
                let provider = text("provider")?;
                if provider == "spotify" {
                    // Without a Spotify sign-in there is nothing to compare against: say so
                    // instead of failing the lookup.
                    let connected = match ctx.remote_playlists.as_deref() {
                        Some(service) => service
                            .connection_status("spotify")
                            .await
                            .map(|status| status.connected)
                            .unwrap_or(false),
                        None => false,
                    };
                    if !connected {
                        return Ok(json!({
                            "status": "notConnected",
                            "provider": "spotify",
                            "reason": "Spotify is not connected",
                        }));
                    }
                }
                json!(artist::corroborate(ctx, r, provider)
                    .await
                    .map_err(unavailable_because)?)
            }
        }
        "catalog_search_identity_links" => {
            let refs: Vec<ArtistRef> = decode(&a["artists"])?;
            if refs.len() > 4
                || refs
                    .iter()
                    .any(|r| r.provider != "musicbrainz" || !valid_artist(r))
            {
                return Err(invalid());
            }
            json!(
                catalog_links::identity_links(&ctx.artists, refs, a["expandYoutube"].as_bool())
                    .await
                    .map_err(unavailable)?
            )
        }
        "catalog_search_release_links" => {
            let refs: Vec<catalog_links::CatalogReleaseLinkRequest> = decode(&a["releases"])?;
            if refs.len() > 4
                || refs.iter().any(|r| {
                    r.release.provider != "musicbrainz"
                        || !valid_artist(&r.release)
                        || r.source_url.len() > 2048
                        || burrata_providers::artists::trusted_musicbrainz_release_entity(
                            &r.source_url,
                            &r.release.id,
                        )
                        .is_none()
                })
            {
                return Err(invalid());
            }
            json!(catalog_links::release_links(&ctx.artists, refs)
                .await
                .map_err(unavailable)?)
        }
        "resolve_bandcamp_artist_alias" => json!(bandcamp_artist_catalog::resolve_search_alias(
            &ctx.store,
            &str_arg(&a, "url", 2048)?
        )
        .await
        .map_err(unavailable)?),
        "resolve_artist_biography_entities" => {
            let id = str_arg(&a, "discogsArtistId", 24)?;
            if !id.bytes().all(|b| b.is_ascii_digit()) {
                return Err(invalid());
            }
            json!(ctx
                .artists
                .resolve_artist_biography_entities(&id, &credentials().await.map_err(unavailable)?)
                .await
                .map_err(unavailable)?
                .into_iter()
                .take(200)
                .collect::<std::collections::BTreeMap<_, _>>())
        }
        "resolve_artist_biography_links" => json!(ctx
            .artists
            .resolve_artist_biography_links(
                &str_arg(&a, "wikipediaUrl", 2048)?,
                &str_arg(&a, "text", 20_000)?
            )
            .await
            .map_err(unavailable)?),
        _ => return Err(invalid()),
    })
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artist_lookup_failures_keep_a_bounded_reason_without_urls() {
        let error = unavailable_because(
            "Linked artist profile timed out after 10s https://api.discogs.com/artists/1?token=secret",
        );
        assert_eq!(
            error.message,
            "Catalog lookup unavailable: Linked artist profile timed out after 10s"
        );
        assert_eq!(
            unavailable_because("").message,
            "Catalog lookup unavailable"
        );
        assert!(unavailable_because("x".repeat(500)).message.len() < 260);
    }
    #[test]
    fn navigation_rejects_untrusted_identities_and_private_artwork() {
        assert!(!spotify_id("spotify:listing"));
        assert!(!valid_artist(&ArtistRef {
            provider: "musicbrainz".into(),
            id: "../artist".into()
        }));
        let mut v = json!({"choices":[{"image":"https://127.0.0.1/a","link":"https://user@example.org/a","cover":"https://i.example.org/a"}]});
        sanitize(&mut v);
        assert_eq!(
            v["choices"][0],
            json!({"image":null,"link":null,"cover":"https://i.example.org/a"})
        );
    }
}
