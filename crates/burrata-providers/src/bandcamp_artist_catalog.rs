use crate::{
    artists::{
        ArtistCredit, ArtistExternalLink, ArtistProfile, ArtistRef, ArtistReleasePage,
        ArtistReleaseRef, ArtistSearchResult, ArtistSourceCoverage,
    },
    bandcamp_artist_http::{custom_artist_origin, fetch_public_html, native_artist_origin},
    bandcamp_artist_listing::{parse_artist_listing, BandcampArtistListing},
    storage::Store,
};

pub const PROVIDER: &str = "bandcamp";
const ALIAS_CACHE: &str = "artists.bandcamp.alias.v1";
const PROFILE_CACHE: &str = "artists.bandcamp.catalog.v2";
const NOMINATED_ALIAS_CACHE: &str = "artists.bandcamp.nominated-alias.v1";
const VERIFIED_ALIAS_CACHE: &str = "artists.bandcamp.verified-alias.v1";
const TTL: u64 = 30 * 60;

pub fn nominate_search_alias(store: &Store, input: &str, band_id: u64) {
    if let Some(origin) = custom_artist_origin(input).filter(|_| band_id > 0) {
        let _ = store.set_provider_cache(
            NOMINATED_ALIAS_CACHE,
            &origin.origin().ascii_serialization(),
            &serde_json::json!(band_id),
            TTL,
        );
    }
}

pub async fn resolve_search_alias(store: &Store, input: &str) -> Result<ArtistRef, String> {
    let alias = custom_artist_origin(input).ok_or("Invalid Bandcamp artist alias")?;
    let alias_key = alias.origin().ascii_serialization();
    let expected = store
        .get_provider_cache(NOMINATED_ALIAS_CACHE, &alias_key)?
        .and_then(|value| value.as_u64())
        .filter(|id| *id > 0)
        .ok_or("Bandcamp did not supply this artist alias in search")?;
    if let Some(origin) = store
        .get_provider_cache(VERIFIED_ALIAS_CACHE, &alias_key)?
        .filter(|value| value["bandId"].as_u64() == Some(expected))
        .and_then(|value| value["origin"].as_str().and_then(native_artist_origin))
    {
        return Ok(ArtistRef {
            provider: PROVIDER.into(),
            id: origin.origin().ascii_serialization(),
        });
    }
    let custom = read_listing(&alias).await?;
    if custom.band_id != expected {
        return Err("Bandcamp artist alias did not confirm the search result".into());
    }
    let canonical = read_listing(&custom.canonical_origin).await?;
    if !same_artist_alias(&custom, &canonical, expected) {
        return Err("Bandcamp native artist and custom alias disagree".into());
    }
    let id = canonical.canonical_origin.origin().ascii_serialization();
    let artist = cache_listing(store, canonical, id.clone()).artist.artist;
    let _ = store.set_provider_cache(
        VERIFIED_ALIAS_CACHE,
        &alias_key,
        &serde_json::json!({"origin":id,"bandId":expected}),
        TTL,
    );
    Ok(artist)
}

fn same_artist_alias(
    custom: &BandcampArtistListing,
    native: &BandcampArtistListing,
    expected: u64,
) -> bool {
    custom.band_id == expected
        && native.band_id == expected
        && custom.canonical_origin.origin() == native.canonical_origin.origin()
}

async fn read_listing(origin: &url::Url) -> Result<BandcampArtistListing, String> {
    let music_url = origin
        .join("music")
        .map_err(|_| "Invalid Bandcamp music page")?;
    let (page, html) = fetch_public_html(music_url, std::slice::from_ref(origin)).await?;
    parse_artist_listing(&page, &html)
}

pub async fn profile(store: &Store, artist: &ArtistRef) -> Result<ArtistProfile, String> {
    let origin = native_artist_origin(&artist.id).ok_or("Invalid Bandcamp artist identity")?;
    let origin_id = origin.origin().ascii_serialization();
    if let Some(band_id) = store
        .get_provider_cache(ALIAS_CACHE, &origin_id)
        .ok()
        .flatten()
        .and_then(|value| value.as_u64())
    {
        if let Some(cached) = store
            .get_provider_cache(PROFILE_CACHE, &band_id.to_string())
            .ok()
            .flatten()
            .and_then(|value| serde_json::from_value::<ArtistProfile>(value).ok())
        {
            if cached.artist.artist.id == origin_id {
                return Ok(cached);
            }
        }
    }
    let listing = read_listing(&origin).await?;
    if listing.canonical_origin.origin() != origin.origin() {
        return Err("Bandcamp page does not confirm the requested artist origin".into());
    }
    Ok(cache_listing(store, listing, origin_id))
}

fn cache_listing(
    store: &Store,
    listing: BandcampArtistListing,
    origin_id: String,
) -> ArtistProfile {
    let artist_ref = ArtistRef {
        provider: PROVIDER.into(),
        id: origin_id.clone(),
    };
    let source = ArtistSourceCoverage {
        provider: PROVIDER.into(),
        status: if listing.incomplete {
            "partial"
        } else {
            "available"
        }
        .into(),
        detail: if listing.is_label {
            "Bandcamp label catalog"
        } else {
            "Bandcamp artist discography"
        }
        .into(),
        source_url: Some(origin_id.clone()),
    };
    let warnings = if listing.incomplete {
        vec!["Some Bandcamp releases could not be read.".into()]
    } else {
        Vec::new()
    };
    let items = listing
        .items
        .into_iter()
        .map(|item| {
            let kind = item.kind.as_str();
            let source_url = item.source_url.to_string();
            ArtistReleaseRef {
                release: ArtistRef {
                    provider: PROVIDER.into(),
                    id: format!("{kind}:{}", item.id),
                },
                title: item.title,
                year: None,
                release_date: None,
                country: None,
                label: listing.is_label.then(|| listing.name.clone()),
                catalog_number: None,
                format: Some(if kind == "track" { "Single" } else { "Album" }.into()),
                primary_type: (kind == "track").then(|| "Single".into()),
                secondary_types: Vec::new(),
                track_count: None,
                tracks: Vec::new(),
                artwork_urls: item.artwork_url.into_iter().collect(),
                identity_links: Vec::new(),
                credits: vec![ArtistCredit {
                    name: item.artist,
                    artist: None,
                    role: "artist credit".into(),
                    credited_as: None,
                    join_phrase: None,
                    source_url: source_url.clone(),
                }],
                source_url,
            }
        })
        .collect();
    let result = ArtistProfile {
        artist: ArtistSearchResult {
            artist: artist_ref.clone(),
            name: listing.name,
            image_url: None,
            sort_name: None,
            name_aliases: Vec::new(),
            disambiguation: None,
            artist_type: Some(if listing.is_label { "Label" } else { "Artist" }.into()),
            country: None,
            begin_date: None,
            end_date: None,
            score: None,
            source_url: origin_id.clone(),
        },
        begin_area: None,
        associated_area: None,
        biography: None,
        biography_source: None,
        biography_entities: Default::default(),
        image_url: None,
        biographies: Vec::new(),
        images: Vec::new(),
        genres: Vec::new(),
        tags: Vec::new(),
        source_tags: Vec::new(),
        aliases: Vec::new(),
        links: vec![ArtistExternalLink {
            label: "Bandcamp".into(),
            url: origin_id.clone(),
            provider: Some(PROVIDER.into()),
        }],
        top_tracks: Vec::new(),
        releases: ArtistReleasePage {
            artist: artist_ref,
            items,
            next_cursor: None,
            source_coverage: vec![source.clone()],
            warnings: warnings.clone(),
        },
        discogs_available: false,
        lastfm_available: false,
        source_coverage: vec![source],
        warnings,
    };
    if let Ok(value) = serde_json::to_value(&result) {
        let _ = store.set_provider_cache(PROFILE_CACHE, &listing.band_id.to_string(), &value, TTL);
        let _ = store.set_provider_cache(
            ALIAS_CACHE,
            &origin_id,
            &serde_json::json!(listing.band_id),
            TTL,
        );
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bandcamp_album_kind_preserves_navigation_without_declaring_a_release_type() {
        use crate::bandcamp_artist_listing::{BandcampItemKind, BandcampListingItem};

        let directory = tempfile::tempdir().unwrap();
        let store =
            crate::test_support::open_store(&directory.path().join("bandcamp.sqlite")).unwrap();
        let origin = url::Url::parse("https://artist.bandcamp.com/").unwrap();
        let items = [BandcampItemKind::Album, BandcampItemKind::Track]
            .into_iter()
            .enumerate()
            .map(|(index, kind)| BandcampListingItem {
                id: index as u64 + 1,
                kind,
                title: "Fixture".into(),
                artist: "Artist".into(),
                source_url: origin.join(&format!("{}/fixture", kind.as_str())).unwrap(),
                artwork_url: None,
            })
            .collect();
        let profile = cache_listing(
            &store,
            BandcampArtistListing {
                band_id: 123,
                name: "Artist".into(),
                canonical_origin: origin.clone(),
                is_label: false,
                items,
                incomplete: false,
            },
            origin.origin().ascii_serialization(),
        );
        let releases = profile.releases.items;
        assert_eq!(releases[0].release.id, "album:1");
        assert_eq!(releases[0].format.as_deref(), Some("Album"));
        assert_eq!(releases[0].primary_type, None);
        assert_eq!(releases[1].release.id, "track:2");
        assert_eq!(releases[1].format.as_deref(), Some("Single"));
        assert_eq!(releases[1].primary_type.as_deref(), Some("Single"));
    }

    #[test]
    fn custom_artist_alias_must_agree_with_native_page_and_search_id() {
        let html = r#"<script data-band='{"id":123,"name":"Artist","url_hints":{"subdomain":"artist"}}'></script><ol id="music-grid"></ol>"#;
        let alias = url::Url::parse("https://music.artist.example/music").unwrap();
        let native = url::Url::parse("https://artist.bandcamp.com/music").unwrap();
        let claimed = parse_artist_listing(&alias, html).unwrap();
        let native = parse_artist_listing(&native, html).unwrap();
        assert!(same_artist_alias(&claimed, &native, 123));
        assert!(!same_artist_alias(&claimed, &native, 124));
        let other = url::Url::parse("https://other.bandcamp.com/music").unwrap();
        let other = parse_artist_listing(&other, &html.replace("\"artist\"", "\"other\"")).unwrap();
        assert!(!same_artist_alias(&claimed, &other, 123));
    }
}
