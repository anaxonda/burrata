//! Artist image fallback chain.
//!
//! A catalog artist with no Wikidata portrait or release art (for example a
//! small MusicBrainz artist opened from a Spotify playlist) used to get no
//! image, and one provider answering 5xx aborted the whole lookup. The chain
//! tries, in order:
//!
//! 1. the artist's own provider (as before);
//! 2. the artist of the origin context (the Spotify artist the person came from);
//! 3. linked, verified catalog artists (URL relations / crosswalk);
//! 4. catalog artists found by name on Deezer and YouTube Music, accepted only
//!    when the normalized name matches exactly and the result is unambiguous
//!    (one exact match) or corroborated by a shared release;
//! 5. the official homepage's `og:image`.
//!
//! A failing step (HTTP 5xx, timeout) is skipped, never fatal.

use async_trait::async_trait;
use burrata_core::artist_ref::ArtistRef;
use std::collections::HashSet;

/// Providers whose catalog images are tried for linked and named artists.
pub const LINKED_PROVIDERS: &[&str] = &["spotify", "deezer", "youtube-music"];
/// Providers searched by name as a last catalog resort.
pub const NAME_SEARCH_PROVIDERS: &[&str] = &["deezer", "youtube-music"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedArtist {
    pub artist: ArtistRef,
    pub name: String,
    pub image_url: Option<String>,
}

#[async_trait]
pub trait ArtworkSteps: Send + Sync {
    /// The image of one catalog artist; `Err` is a provider failure to skip.
    async fn image(&self, artist: &ArtistRef) -> Result<Option<String>, String>;
    /// Verified links of the artist to other catalogs (no name guessing).
    async fn linked(&self, artist: &ArtistRef) -> Vec<ArtistRef>;
    /// The artist's display name, when the catalog can say it.
    async fn name(&self, artist: &ArtistRef) -> Option<String>;
    /// Artists a provider returns for a name search.
    async fn search(&self, provider: &str, name: &str) -> Result<Vec<NamedArtist>, String>;
    /// True when `candidate` shares a release or track with `artist`.
    async fn corroborates(&self, artist: &ArtistRef, candidate: &ArtistRef) -> bool;
    /// The official homepage's `og:image`.
    async fn homepage_image(&self, artist: &ArtistRef) -> Result<Option<String>, String>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainResult {
    pub image: Option<String>,
    /// Which step produced the image: `own`, `origin`, `linked`, `name`, `homepage`.
    pub source: &'static str,
    /// Steps that failed and were skipped (no secrets, provider names only).
    pub skipped: Vec<String>,
}

pub async fn resolve(
    steps: &dyn ArtworkSteps,
    artist: &ArtistRef,
    origin: Option<&ArtistRef>,
    name_hint: Option<&str>,
) -> ChainResult {
    let mut skipped = Vec::new();
    let mut tried: HashSet<(String, String)> = HashSet::new();
    let mut attempt =
        |artist: &ArtistRef| tried.insert((artist.provider.clone(), artist.id.clone()));
    macro_rules! try_image {
        ($artist:expr, $source:expr) => {{
            let candidate: &ArtistRef = $artist;
            if attempt(candidate) {
                match steps.image(candidate).await {
                    Ok(Some(image)) => {
                        return ChainResult {
                            image: Some(image),
                            source: $source,
                            skipped,
                        };
                    }
                    Ok(None) => {}
                    Err(_) => skipped.push(format!("{}:{}", $source, candidate.provider)),
                }
            }
        }};
    }
    try_image!(artist, "own");
    if let Some(origin) = origin {
        try_image!(origin, "origin");
    }
    for linked in steps.linked(artist).await {
        if LINKED_PROVIDERS.contains(&linked.provider.as_str()) {
            try_image!(&linked, "linked");
        }
    }
    let name = match name_hint.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => Some(name.to_owned()),
        None => steps.name(artist).await,
    };
    if let Some(name) = name {
        for provider in NAME_SEARCH_PROVIDERS {
            match steps.search(provider, &name).await {
                Ok(found) => {
                    if let Some(pick) = pick_named(steps, artist, &name, found).await {
                        if let Some(image) = pick.image_url.clone() {
                            return ChainResult {
                                image: Some(image),
                                source: "name",
                                skipped,
                            };
                        }
                        try_image!(&pick.artist, "name");
                    }
                }
                Err(_) => skipped.push(format!("name:{provider}")),
            }
        }
    }
    match steps.homepage_image(artist).await {
        Ok(Some(image)) => {
            return ChainResult {
                image: Some(image),
                source: "homepage",
                skipped,
            }
        }
        Ok(None) => {}
        Err(_) => skipped.push("homepage".into()),
    }
    ChainResult {
        image: None,
        source: "none",
        skipped,
    }
}

/// The one acceptable name-search result: exact normalized name match that is
/// either alone or the only one corroborated by a shared release.
async fn pick_named(
    steps: &dyn ArtworkSteps,
    artist: &ArtistRef,
    name: &str,
    found: Vec<NamedArtist>,
) -> Option<NamedArtist> {
    let exact: Vec<NamedArtist> = found
        .into_iter()
        .filter(|row| crate::catalog_artist_corroboration::name_matches(name, &[], &row.name))
        .collect();
    match exact.len() {
        0 => None,
        1 => exact.into_iter().next(),
        _ => {
            let mut corroborated = Vec::new();
            for row in exact {
                if steps.corroborates(artist, &row.artist).await {
                    corroborated.push(row);
                }
            }
            (corroborated.len() == 1).then(|| corroborated.remove(0))
        }
    }
}

/// `og:image` of an HTML page, resolved against `base`; HTTPS only.
pub fn parse_og_image(html: &str, base: &url::Url) -> Option<String> {
    let document = scraper::Html::parse_document(html);
    let selector =
        scraper::Selector::parse("meta[property='og:image'], meta[name='og:image']").ok()?;
    let raw = document
        .select(&selector)
        .find_map(|meta| meta.value().attr("content"))?
        .trim();
    let url = base.join(raw).ok()?;
    (url.scheme() == "https" && url.username().is_empty() && url.password().is_none())
        .then(|| url.to_string())
}

const HOMEPAGE_BYTES: usize = 512 * 1024;

/// Fetch an official homepage and read its `og:image`. Public HTTPS hosts
/// only, the connection is pinned to the addresses that were checked, no
/// redirects, bounded time and size.
pub async fn homepage_og_image(raw: &str) -> Result<Option<String>, String> {
    let page = crate::import_metadata::public_url(raw)?;
    let url = url::Url::parse(&page).map_err(|_| "Invalid homepage URL")?;
    let host = url.host_str().ok_or("Invalid homepage URL")?.to_owned();
    let addresses = crate::net_safety::resolve_public_addresses(&url).await?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(4))
        .resolve_to_addrs(&host, &addresses)
        .build()
        .map_err(|error| error.to_string())?;
    let mut response = client
        .get(url.clone())
        .header("Accept", "text/html")
        .send()
        .await
        .map_err(|_| "Homepage request failed")?;
    if !response.status().is_success() {
        return Err(format!(
            "Homepage returned HTTP {}",
            response.status().as_u16()
        ));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "Homepage read failed")? {
        body.extend_from_slice(&chunk);
        if body.len() > HOMEPAGE_BYTES {
            body.truncate(HOMEPAGE_BYTES);
            break;
        }
    }
    Ok(parse_og_image(&String::from_utf8_lossy(&body), &url))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn artist(provider: &str, id: &str) -> ArtistRef {
        ArtistRef {
            provider: provider.into(),
            id: id.into(),
        }
    }

    #[derive(Default)]
    struct Fake {
        images: HashMap<(String, String), Result<Option<String>, String>>,
        linked: Vec<ArtistRef>,
        name: Option<String>,
        search: HashMap<String, Result<Vec<NamedArtist>, String>>,
        corroborated: Vec<ArtistRef>,
        homepage: Option<Result<Option<String>, String>>,
    }

    #[async_trait]
    impl ArtworkSteps for Fake {
        async fn image(&self, a: &ArtistRef) -> Result<Option<String>, String> {
            self.images
                .get(&(a.provider.clone(), a.id.clone()))
                .cloned()
                .unwrap_or(Ok(None))
        }
        async fn linked(&self, _: &ArtistRef) -> Vec<ArtistRef> {
            self.linked.clone()
        }
        async fn name(&self, _: &ArtistRef) -> Option<String> {
            self.name.clone()
        }
        async fn search(&self, provider: &str, _: &str) -> Result<Vec<NamedArtist>, String> {
            self.search.get(provider).cloned().unwrap_or(Ok(vec![]))
        }
        async fn corroborates(&self, _: &ArtistRef, c: &ArtistRef) -> bool {
            self.corroborated.contains(c)
        }
        async fn homepage_image(&self, _: &ArtistRef) -> Result<Option<String>, String> {
            self.homepage.clone().unwrap_or(Ok(None))
        }
    }

    fn named(provider: &str, id: &str, name: &str, image: Option<&str>) -> NamedArtist {
        NamedArtist {
            artist: artist(provider, id),
            name: name.into(),
            image_url: image.map(str::to_owned),
        }
    }

    fn mb() -> ArtistRef {
        artist("musicbrainz", "52477a2e-eea5-4dca-b689-54bd5094af30")
    }

    #[tokio::test]
    async fn own_image_wins_and_stops_the_chain() {
        let mut fake = Fake::default();
        fake.images.insert(
            ("musicbrainz".into(), mb().id),
            Ok(Some("https://img/own.jpg".into())),
        );
        let result = resolve(
            &fake,
            &mb(),
            Some(&artist("spotify", "s")),
            Some("Lara Gisborne"),
        )
        .await;
        assert_eq!(
            (result.image.as_deref(), result.source),
            (Some("https://img/own.jpg"), "own")
        );
    }

    #[tokio::test]
    async fn a_5xx_from_the_own_provider_moves_on_to_the_origin_artist() {
        let mut fake = Fake::default();
        fake.images
            .insert(("musicbrainz".into(), mb().id), Err("HTTP 503".into()));
        fake.images.insert(
            ("spotify".into(), "s".into()),
            Ok(Some("https://img/spotify.jpg".into())),
        );
        let result = resolve(&fake, &mb(), Some(&artist("spotify", "s")), None).await;
        assert_eq!(
            (result.image.as_deref(), result.source),
            (Some("https://img/spotify.jpg"), "origin")
        );
        assert_eq!(result.skipped, vec!["own:musicbrainz".to_string()]);
    }

    #[tokio::test]
    async fn linked_artists_are_tried_and_unlinked_providers_ignored() {
        let mut fake = Fake::default();
        fake.linked = vec![artist("discogs", "9"), artist("youtube-music", "UCabc")];
        fake.images.insert(
            ("discogs".into(), "9".into()),
            Ok(Some("https://img/discogs.jpg".into())),
        );
        fake.images.insert(
            ("youtube-music".into(), "UCabc".into()),
            Ok(Some("https://img/ytm.jpg".into())),
        );
        let result = resolve(&fake, &mb(), None, None).await;
        assert_eq!(
            (result.image.as_deref(), result.source),
            (Some("https://img/ytm.jpg"), "linked")
        );
    }

    #[tokio::test]
    async fn name_search_needs_an_exact_unambiguous_or_corroborated_match() {
        // One exact match (differently cased, with a similar but different artist) is accepted.
        let mut fake = Fake {
            name: Some("Lara Gisborne".into()),
            ..Fake::default()
        };
        fake.search.insert(
            "deezer".into(),
            Ok(vec![
                named(
                    "deezer",
                    "1",
                    "lara gisborne",
                    Some("https://img/deezer.jpg"),
                ),
                named(
                    "deezer",
                    "2",
                    "Lara Gisborne Band",
                    Some("https://img/other.jpg"),
                ),
            ]),
        );
        let result = resolve(&fake, &mb(), None, None).await;
        assert_eq!(
            (result.image.as_deref(), result.source),
            (Some("https://img/deezer.jpg"), "name")
        );

        // Two exact matches and no corroboration: refuse to guess.
        let mut ambiguous = Fake {
            name: Some("Sam Smith".into()),
            ..Fake::default()
        };
        ambiguous.search.insert(
            "deezer".into(),
            Ok(vec![
                named("deezer", "1", "Sam Smith", Some("https://img/a.jpg")),
                named("deezer", "2", "Sam Smith", Some("https://img/b.jpg")),
            ]),
        );
        assert_eq!(resolve(&ambiguous, &mb(), None, None).await.image, None);

        // Corroboration by a shared release picks exactly one of them.
        ambiguous.corroborated = vec![artist("deezer", "2")];
        let result = resolve(&ambiguous, &mb(), None, None).await;
        assert_eq!(result.image.as_deref(), Some("https://img/b.jpg"));

        // A search that fails is skipped and the next provider still runs.
        let mut failing = Fake {
            name: Some("Lara Gisborne".into()),
            ..Fake::default()
        };
        failing
            .search
            .insert("deezer".into(), Err("HTTP 502".into()));
        failing.search.insert(
            "youtube-music".into(),
            Ok(vec![named(
                "youtube-music",
                "UC",
                "Lara Gisborne",
                Some("https://img/ytm.jpg"),
            )]),
        );
        let result = resolve(&failing, &mb(), None, None).await;
        assert_eq!(result.image.as_deref(), Some("https://img/ytm.jpg"));
        assert_eq!(result.skipped, vec!["name:deezer".to_string()]);
    }

    #[tokio::test]
    async fn homepage_is_the_last_resort_and_nothing_is_none() {
        let mut fake = Fake::default();
        fake.homepage = Some(Ok(Some("https://site/og.jpg".into())));
        let result = resolve(&fake, &mb(), None, None).await;
        assert_eq!(
            (result.image.as_deref(), result.source),
            (Some("https://site/og.jpg"), "homepage")
        );
        fake.homepage = Some(Err("HTTP 500".into()));
        let none = resolve(&fake, &mb(), None, None).await;
        assert_eq!((none.image, none.source), (None, "none"));
        assert_eq!(none.skipped, vec!["homepage".to_string()]);
    }

    #[test]
    fn og_image_is_read_resolved_and_must_be_https() {
        let base = url::Url::parse("https://artist.example/about/").unwrap();
        let page = |content: &str| {
            format!(r#"<html><head><meta property="og:image" content="{content}"></head></html>"#)
        };
        assert_eq!(
            parse_og_image(&page("/img/me.jpg"), &base).as_deref(),
            Some("https://artist.example/img/me.jpg")
        );
        assert_eq!(
            parse_og_image(&page("https://cdn.example/a.png"), &base).as_deref(),
            Some("https://cdn.example/a.png")
        );
        assert_eq!(
            parse_og_image(&page("http://cdn.example/a.png"), &base),
            None
        );
        assert_eq!(parse_og_image("<html></html>", &base), None);
    }

    #[tokio::test]
    async fn homepage_fetch_refuses_private_and_plain_http_hosts() {
        assert!(homepage_og_image("http://artist.example/").await.is_err());
        assert!(homepage_og_image("https://127.0.0.1/").await.is_err());
    }
}
