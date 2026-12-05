use crate::bandcamp_artist_http::native_artist_origin;
use scraper::{ElementRef, Html, Selector};
use serde_json::Value;
use std::collections::HashSet;
use url::Url;

const MAX_ITEMS: usize = 500;
const MAX_HTML_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum BandcampItemKind {
    Album,
    Track,
}

impl BandcampItemKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Album => "album",
            Self::Track => "track",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "album" => Some(Self::Album),
            "track" => Some(Self::Track),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct BandcampListingItem {
    pub id: u64,
    pub kind: BandcampItemKind,
    pub title: String,
    pub artist: String,
    pub source_url: Url,
    pub artwork_url: Option<String>,
}

#[derive(Debug)]
pub(crate) struct BandcampArtistListing {
    pub band_id: u64,
    pub name: String,
    /// Page metadata claims this origin. Custom hosts still require independent
    /// verification against the native origin before using this listing.
    pub canonical_origin: Url,
    pub is_label: bool,
    pub items: Vec<BandcampListingItem>,
    pub incomplete: bool,
}

fn id(value: &str) -> Option<u64> {
    let id = value.parse::<u64>().ok()?;
    (id > 0 && id.to_string() == value).then_some(id)
}

fn text(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty() && value.len() <= 512 && !value.chars().any(char::is_control))
        .then(|| value.to_owned())
}

fn safe_https(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.domain().is_some_and(|domain| {
            domain.is_ascii() && !domain.split('.').any(|label| label.starts_with("xn--"))
        })
}

fn item_url(page: &Url, kind: BandcampItemKind, raw_path: &str) -> Option<Url> {
    let mut url = page.join(raw_path).ok()?;
    if !safe_https(&url) || url.origin() != page.origin() {
        return None;
    }
    let path = url.path().strip_prefix('/')?;
    let (prefix, slug) = path.split_once('/')?;
    if prefix != kind.as_str()
        || slug.is_empty()
        || slug.len() > 200
        || !slug
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        return None;
    }
    url.set_query(None);
    url.set_fragment(None);
    Some(url)
}

fn artwork(raw: &str) -> Option<String> {
    let url = Url::parse(raw).ok()?;
    (safe_https(&url)
        && url.domain()?.ends_with(".bcbits.com")
        && url.path().starts_with("/img/")
        && url.query().is_none()
        && url.fragment().is_none())
    .then(|| url.to_string())
}

fn server_item(
    row: ElementRef<'_>,
    page: &Url,
    band_id: u64,
    band_name: &str,
) -> Option<BandcampListingItem> {
    let (kind, native_id) = row.value().attr("data-item-id")?.split_once('-')?;
    let kind = BandcampItemKind::parse(kind)?;
    if id(row.value().attr("data-band-id")?)? != band_id {
        return None;
    }
    let anchor_selector = Selector::parse("a[href]").unwrap();
    let title_selector = Selector::parse(".title").unwrap();
    let artist_selector = Selector::parse(".artist-override").unwrap();
    let image_selector = Selector::parse("img").unwrap();
    let link = row.select(&anchor_selector).next()?;
    let title = link.select(&title_selector).next()?;
    let artist = match title.select(&artist_selector).next() {
        Some(artist) => text(&artist.text().collect::<String>())?,
        None => band_name.to_owned(),
    };
    // The provider nests credited-artist overrides inside the title paragraph.
    let title = title
        .children()
        .filter_map(|node| node.value().as_text())
        .map(|node| &**node)
        .collect::<String>();
    let artwork_url = link.select(&image_selector).next().and_then(|image| {
        image
            .value()
            .attr("data-original")
            .and_then(artwork)
            .or_else(|| image.value().attr("src").and_then(artwork))
    });
    Some(BandcampListingItem {
        id: id(native_id)?,
        kind,
        title: text(&title)?,
        artist,
        source_url: item_url(page, kind, link.value().attr("href")?)?,
        artwork_url,
    })
}

fn client_item(
    row: &Value,
    page: &Url,
    band_id: u64,
    band_name: &str,
) -> Option<BandcampListingItem> {
    let kind = BandcampItemKind::parse(row["type"].as_str()?)?;
    if row["band_id"].as_u64()? != band_id {
        return None;
    }
    let artist = match &row["artist"] {
        Value::Null => band_name.to_owned(),
        Value::String(name) if name.trim().is_empty() => band_name.to_owned(),
        Value::String(name) => text(name)?,
        _ => return None,
    };
    Some(BandcampListingItem {
        id: row["id"].as_u64().filter(|id| *id > 0)?,
        kind,
        title: text(row["title"].as_str()?)?,
        artist,
        source_url: item_url(page, kind, row["page_url"].as_str()?)?,
        artwork_url: row["art_id"]
            .as_u64()
            .filter(|id| (1..=9_999_999_999).contains(id))
            .map(|id| format!("https://f4.bcbits.com/img/a{id:010}_3.jpg")),
    })
}

fn single_release_path_kind(page: &Url) -> Option<BandcampItemKind> {
    let path = page.path().strip_prefix('/')?;
    let (prefix, _slug) = path.split_once('/')?;
    let kind = BandcampItemKind::parse(prefix)?;
    item_url(page, kind, page.path()).map(|_| kind)
}

fn single_release_item(
    page: &Url,
    html: &str,
    kind: BandcampItemKind,
    band_id: u64,
    band_name: &str,
) -> Result<BandcampListingItem, String> {
    let data = crate::collection_sources::extract_tralbum_data(html)
        .ok_or("Bandcamp release page has no readable release data")?;
    if data["current"]["band_id"].as_u64() != Some(band_id)
        || data["current"]["type"].as_str() != Some(kind.as_str())
    {
        return Err("Bandcamp release data does not match the artist page".into());
    }
    // `current.id` identifies the displayed album/track even if a page includes a different top-level ID.
    let id = data["current"]["id"]
        .as_u64()
        .or_else(|| data["id"].as_u64())
        .filter(|id| *id > 0)
        .ok_or("Missing Bandcamp release ID")?;
    let title = data["current"]["title"]
        .as_str()
        .or_else(|| data["title"].as_str())
        .and_then(text)
        .ok_or("Missing Bandcamp release title")?;
    let artist = data["artist"]
        .as_str()
        .or_else(|| data["artist_name"].as_str())
        .and_then(text)
        .unwrap_or_else(|| band_name.to_owned());
    let artwork_url = data["art_id"]
        .as_u64()
        .filter(|id| (1..=9_999_999_999).contains(id))
        .map(|id| format!("https://f4.bcbits.com/img/a{id:010}_3.jpg"));
    let source_url = item_url(page, kind, page.path()).ok_or("Invalid Bandcamp release URL")?;
    Ok(BandcampListingItem {
        id,
        kind,
        title,
        artist,
        source_url,
        artwork_url,
    })
}

/// Parse the public music grid after the caller has checked its transport and
/// destination. Long grids have two parts on the same page, rather than a
/// second fetch: the rendered items and an embedded array for client rendering.
/// Single-release Bandcamp artists redirect `/music` to `/album/...` or `/track/...`.
pub(crate) fn parse_artist_listing(
    page: &Url,
    html: &str,
) -> Result<BandcampArtistListing, String> {
    let single_kind = if safe_https(page) && matches!(page.path(), "/" | "/music" | "/music/") {
        None
    } else if safe_https(page) {
        Some(single_release_path_kind(page).ok_or("Invalid Bandcamp artist listing URL")?)
    } else {
        return Err("Invalid Bandcamp artist listing URL".into());
    };
    if html.len() > MAX_HTML_BYTES {
        return Err("Bandcamp artist page exceeds the size limit".into());
    }
    let document = Html::parse_document(html);
    let band_selector = Selector::parse("script[data-band]").unwrap();
    let mut band_markers = document.select(&band_selector);
    let band = band_markers
        .next()
        .and_then(|element| element.value().attr("data-band"))
        .and_then(|value| serde_json::from_str::<Value>(value).ok())
        .filter(|_| band_markers.next().is_none())
        .ok_or("Bandcamp artist page has no unique band data")?;
    let band_id = band["id"]
        .as_u64()
        .filter(|id| *id > 0)
        .ok_or("Invalid Bandcamp band ID")?;
    let name = band["name"]
        .as_str()
        .and_then(text)
        .ok_or("Missing Bandcamp band name")?;
    let host = page.domain().ok_or("Invalid Bandcamp listing host")?;
    // The listing path was checked above. Compare the native storefront
    // origin even when its music grid redirected to one release.
    let native_origin = native_artist_origin(&page.origin().ascii_serialization());
    let hinted_label = band["url_hints"]["subdomain"].as_str();
    let hinted_origin = hinted_label
        .filter(|label| {
            label
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        })
        .and_then(|label| native_artist_origin(&format!("https://{label}.bandcamp.com/")));
    if host == "bandcamp.com"
        || host.ends_with(".bcbits.com")
        || host == "bcbits.com"
        || (host.ends_with(".bandcamp.com") && native_origin.is_none())
        || (hinted_label.is_some() && hinted_origin.is_none())
        || native_origin
            .as_ref()
            .zip(hinted_origin.as_ref())
            .is_some_and(|(native, hinted)| native != hinted)
    {
        return Err("Bandcamp band data does not match the listing host".into());
    }
    let canonical_origin = native_origin
        .or(hinted_origin)
        .ok_or("Bandcamp band data has no valid native origin")?;

    if let Some(kind) = single_kind {
        let item = single_release_item(page, html, kind, band_id, &name)?;
        return Ok(BandcampArtistListing {
            band_id,
            name,
            canonical_origin,
            is_label: band["is_label"] == true,
            items: vec![item],
            incomplete: false,
        });
    }

    let grid_selector = Selector::parse("ol#music-grid").unwrap();
    let row_selector = Selector::parse("li.music-grid-item[data-item-id]").unwrap();
    let grid = document
        .select(&grid_selector)
        .next()
        .ok_or("Bandcamp music grid is missing")?;
    let client_data = grid.value().attr("data-client-items");
    let client_rows = client_data.and_then(|raw| serde_json::from_str::<Vec<Value>>(raw).ok());
    let mut incomplete = client_data.is_some() && client_rows.is_none();
    let rows = grid
        .select(&row_selector)
        .map(|row| server_item(row, page, band_id, &name))
        .chain(
            client_rows
                .iter()
                .flatten()
                .map(|row| client_item(row, page, band_id, &name)),
        );
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for row in rows {
        let Some(item) = row else {
            incomplete = true;
            continue;
        };
        if seen.insert((item.kind, item.id)) {
            if items.len() >= MAX_ITEMS {
                incomplete = true;
                break;
            }
            items.push(item);
        }
    }

    Ok(BandcampArtistListing {
        band_id,
        name,
        canonical_origin,
        is_label: band["is_label"] == true,
        items,
        incomplete,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Minimized public music grids. Band, item, and artwork IDs are retained.
    const ARTIST: &str = r#"
        <script data-band='{"id":4026994108,"name":"Hermanos Gutiérrez","url_hints":{"subdomain":"hermanosgutierrez"},"is_label":false,"has_label":true}'></script>
        <ol id="music-grid" class="editable-grid music-grid columns-4 public">
          <li data-item-id="album-1957933759" data-band-id="4026994108" class="music-grid-item"><a href="/album/los-ojos-del-c-ndor"><img src="https://f4.bcbits.com/img/a0765572232_2.jpg"><p class="title">Los Ojos Del Cóndor</p></a></li>
          <li data-item-id="track-3190629681" data-band-id="4026994108" class="music-grid-item"><a href="/track/elegantly-wasted"><p class="title">Elegantly Wasted<span class="artist-override">Hermanos Gutiérrez Ft. Leon Bridges</span></p></a></li>
        </ol>"#;
    const LABEL: &str = r#"
        <script data-band='{"id":324432931,"name":"International Anthem","url_hints":{"subdomain":"intlanthem"},"is_label":false}'></script>
        <ol id="music-grid" class="editable-grid music-grid columns-4 public" data-client-items="[{&quot;art_id&quot;:3622200608,&quot;artist&quot;:&quot;Makaya McCraven&quot;,&quot;band_id&quot;:324432931,&quot;id&quot;:554872921,&quot;page_url&quot;:&quot;/album/universal-beings-ia11-edition&quot;,&quot;title&quot;:&quot;Universal Beings (IA11 Edition)&quot;,&quot;type&quot;:&quot;album&quot;}]">
          <li data-item-id="album-2268832001" data-band-id="324432931" class="music-grid-item"><a href="/album/dawning"><p class="title">Dawning<span class="artist-override">Damon Locks &amp; D-Composed</span></p></a></li>
        </ol>"#;

    fn page(origin: &str) -> Url {
        Url::parse(&format!("https://{origin}/music")).unwrap()
    }

    #[test]
    fn native_grid_keeps_item_order_artwork_and_collaboration_attribution() {
        let listing =
            parse_artist_listing(&page("hermanosgutierrez.bandcamp.com"), ARTIST).unwrap();
        assert_eq!(listing.band_id, 4026994108);
        assert_eq!(listing.name, "Hermanos Gutiérrez");
        assert_eq!(
            listing.canonical_origin.as_str(),
            "https://hermanosgutierrez.bandcamp.com/"
        );
        assert!(!listing.is_label);
        assert!(!listing.incomplete);
        assert_eq!(listing.items.len(), 2);
        let album = &listing.items[0];
        assert_eq!(
            (album.kind, album.id),
            (BandcampItemKind::Album, 1957933759)
        );
        assert_eq!(album.artist, listing.name);
        assert_eq!(
            album.artwork_url.as_deref(),
            Some("https://f4.bcbits.com/img/a0765572232_2.jpg")
        );
        let track = &listing.items[1];
        assert_eq!(
            (track.kind, track.id),
            (BandcampItemKind::Track, 3190629681)
        );
        assert_eq!(track.title, "Elegantly Wasted");
        assert_eq!(track.artist, "Hermanos Gutiérrez Ft. Leon Bridges");
    }

    #[test]
    fn multiline_grid_with_override_tracks_and_client_overflow_is_fully_parsed() {
        let html = r#"
        <script data-band='{"id":2639093680,"name":"Ry Cooder","url_hints":{"subdomain":"rycooder"},"is_label":false}'></script>
        <ol id="music-grid" class="editable-grid music-grid columns-4 public" data-client-items="[{&quot;art_id&quot;:1584746407,&quot;artist&quot;:&quot;Ry Cooder&quot;,&quot;band_id&quot;:2639093680,&quot;id&quot;:3921183348,&quot;page_url&quot;:&quot;/album/the-prodigal-son&quot;,&quot;title&quot;:&quot;The Prodigal Son&quot;,&quot;type&quot;:&quot;album&quot;},{&quot;art_id&quot;:1728092362,&quot;band_id&quot;:2639093680,&quot;id&quot;:3677669949,&quot;page_url&quot;:&quot;/track/under-my-thumb&quot;,&quot;title&quot;:&quot;Under My Thumb&quot;,&quot;type&quot;:&quot;track&quot;}]">
          <li data-item-id="album-4261225792"
              data-band-id="2639093680"
              class="music-grid-item square first-four"
              data-bind="css: {'featured': featured()}"
          >
            <a href="/album/get-on-board">
              <div class="art"><img src="https://f4.bcbits.com/img/a0464276499_2.jpg" alt="" /></div>
              <p class="title">
                GET ON BOARD
                <br><span class="artist-override">
                Taj Mahal &amp; Ry Cooder
                </span>
              </p>
            </a>
          </li>
          <li data-item-id="track-1304967261" data-band-id="2639093680" class="music-grid-item square first-four">
            <a href="/track/ten-commandments-of-vietnam">
              <div class="art"><img src="https://f4.bcbits.com/img/a3372242331_2.jpg" alt="" /></div>
              <p class="title">
                Ten Commandments of Vietnam
              </p>
            </a>
          </li>
          <li data-item-id="album-2458322812" data-band-id="2639093680" class="music-grid-item square">
            <a href="/album/chavez-ravine-remastered-version">
              <p class="title">
                Chavez Ravine (Remastered Version)
              </p>
            </a>
          </li>
        </ol>"#;
        let listing = parse_artist_listing(&page("rycooder.bandcamp.com"), html).unwrap();
        assert!(!listing.incomplete);
        let rows: Vec<_> = listing
            .items
            .iter()
            .map(|item| {
                (
                    item.kind,
                    item.id,
                    item.title.as_str(),
                    item.artist.as_str(),
                )
            })
            .collect();
        assert_eq!(
            rows,
            vec![
                (
                    BandcampItemKind::Album,
                    4261225792,
                    "GET ON BOARD",
                    "Taj Mahal & Ry Cooder"
                ),
                (
                    BandcampItemKind::Track,
                    1304967261,
                    "Ten Commandments of Vietnam",
                    "Ry Cooder"
                ),
                (
                    BandcampItemKind::Album,
                    2458322812,
                    "Chavez Ravine (Remastered Version)",
                    "Ry Cooder"
                ),
                (
                    BandcampItemKind::Album,
                    3921183348,
                    "The Prodigal Son",
                    "Ry Cooder"
                ),
                (
                    BandcampItemKind::Track,
                    3677669949,
                    "Under My Thumb",
                    "Ry Cooder"
                ),
            ]
        );
    }

    #[test]
    fn grid_preserves_distinct_credits_and_uses_explicit_label_flag() {
        let listing = parse_artist_listing(&page("intlanthem.bandcamp.com"), LABEL).unwrap();
        assert!(!listing.is_label);
        let explicit_label = LABEL.replace("\"is_label\":false", "\"is_label\":true");
        assert!(
            parse_artist_listing(&page("intlanthem.bandcamp.com"), &explicit_label)
                .unwrap()
                .is_label
        );
        assert!(!listing.incomplete);
        assert_eq!(listing.items.len(), 2);
        assert_eq!(listing.items[0].artist, "Damon Locks & D-Composed");
        assert_eq!(listing.items[1].artist, "Makaya McCraven");
        assert_eq!(
            listing.items[1].source_url.as_str(),
            "https://intlanthem.bandcamp.com/album/universal-beings-ia11-edition"
        );
        assert_eq!(
            listing.items[1].artwork_url.as_deref(),
            Some("https://f4.bcbits.com/img/a3622200608_3.jpg")
        );
    }

    #[test]
    fn custom_origin_is_only_a_claim_and_native_identity_cannot_move_hosts() {
        let listing = parse_artist_listing(&page("music.example.org"), ARTIST).unwrap();
        assert_eq!(listing.band_id, 4026994108);
        assert_eq!(
            listing.canonical_origin.as_str(),
            "https://hermanosgutierrez.bandcamp.com/"
        );
        assert_eq!(
            listing.items[0].source_url.host_str(),
            Some("music.example.org")
        );
        for host in [
            "other.bandcamp.com",
            "daily.bandcamp.com",
            "bandcamp.com",
            "f4.bcbits.com",
        ] {
            assert!(parse_artist_listing(&page(host), ARTIST).is_err(), "{host}");
        }
        let invalid_hint = ARTIST.replace("hermanosgutierrez", "other.bandcamp.com/#");
        assert!(parse_artist_listing(&page("music.example.org"), &invalid_hint).is_err());
    }

    #[test]
    fn malformed_or_foreign_grid_rows_leave_other_releases_intact() {
        let foreign = ARTIST.replace(
            "/track/elegantly-wasted",
            "https://other.bandcamp.com/track/elegantly-wasted",
        );
        let listing =
            parse_artist_listing(&page("hermanosgutierrez.bandcamp.com"), &foreign).unwrap();
        assert!(listing.incomplete);
        assert_eq!(listing.items.len(), 1);
        assert_eq!(listing.items[0].id, 1957933759);
        let invalid_array = LABEL.replace("data-client-items=\"[", "data-client-items=\"invalid[");
        let listing =
            parse_artist_listing(&page("intlanthem.bandcamp.com"), &invalid_array).unwrap();
        assert!(listing.incomplete);
        assert_eq!(listing.items.len(), 1);
        assert_eq!(listing.items[0].artist, "Damon Locks & D-Composed");
    }

    #[test]
    fn item_identity_survives_slug_renames_and_separates_album_and_track_namespaces() {
        let updated = ARTIST
            .replace("los-ojos-del-c-ndor", "new-album-slug")
            .replace("3190629681", "1957933759");
        let listing =
            parse_artist_listing(&page("hermanosgutierrez.bandcamp.com"), &updated).unwrap();
        assert_eq!(listing.items.len(), 2);
        assert_eq!(listing.items[0].id, listing.items[1].id);
        assert_ne!(listing.items[0].kind, listing.items[1].kind);
        assert_eq!(listing.items[0].source_url.path(), "/album/new-album-slug");
        let duplicate = updated.replace(
            "</ol>",
            &format!("{}\n</ol>", updated.lines().nth(3).unwrap()),
        );
        let listing =
            parse_artist_listing(&page("hermanosgutierrez.bandcamp.com"), &duplicate).unwrap();
        assert_eq!(listing.items.len(), 2);
        assert!(!listing.incomplete);
    }

    #[test]
    fn oversized_listing_retains_the_first_500_distinct_releases() {
        let html = ARTIST.split_once("<ol").unwrap().0;
        let mut html = format!("{html}<ol id=\"music-grid\">");
        for id in 1..=501 {
            html.push_str(&format!(
                "<li data-item-id=\"album-{id}\" data-band-id=\"4026994108\" class=\"music-grid-item\"><a href=\"/album/item-{id}\"><p class=\"title\">Item {id}</p></a></li>"
            ));
        }
        html.push_str("</ol>");
        let listing = parse_artist_listing(&page("hermanosgutierrez.bandcamp.com"), &html).unwrap();
        assert!(listing.incomplete);
        assert_eq!(listing.items.len(), 500);
        assert_eq!(listing.items.last().unwrap().id, 500);
    }

    #[test]
    fn single_release_redirect_to_album_or_track_parses_one_item_listing() {
        let album_html = r#"
            <script data-band='{"id":777,"name":"Solo Project","url_hints":{"subdomain":"soloproject"},"is_label":false}'></script>
            <script>var TralbumData = {"id":123456,"artist":"Solo Project","art_id":987654,"current":{"id":123456,"band_id":777,"type":"album","title":"Debut LP"},"trackinfo":[{"title":"Debut LP"}]};</script>"#;
        let album_url = Url::parse("https://soloproject.bandcamp.com/album/debut-lp").unwrap();
        let listing = parse_artist_listing(&album_url, album_html).unwrap();
        assert_eq!(listing.band_id, 777);
        assert_eq!(listing.name, "Solo Project");
        assert!(!listing.is_label);
        assert!(!listing.incomplete);
        assert_eq!(listing.items.len(), 1);
        assert_eq!(listing.items[0].kind, BandcampItemKind::Album);
        assert_eq!(listing.items[0].id, 123456);
        assert_eq!(listing.items[0].title, "Debut LP");
        assert_eq!(listing.items[0].artist, "Solo Project");
        assert_eq!(
            listing.items[0].source_url.as_str(),
            "https://soloproject.bandcamp.com/album/debut-lp"
        );
        assert_eq!(
            listing.items[0].artwork_url.as_deref(),
            Some("https://f4.bcbits.com/img/a0000987654_3.jpg")
        );

        let track_html = r#"
            <script data-band='{"id":777,"name":"Solo Project","url_hints":{"subdomain":"soloproject"},"is_label":false}'></script>
            <script>var TralbumData = {"id":654321,"artist":"Solo Project & Guest","current":{"id":654321,"band_id":777,"type":"track","title":"One Off"},"trackinfo":[{"title":"One Off"}]};</script>"#;
        let track_url = Url::parse("https://soloproject.bandcamp.com/track/one-off").unwrap();
        let listing = parse_artist_listing(&track_url, track_html).unwrap();
        assert_eq!(listing.items.len(), 1);
        assert_eq!(listing.items[0].kind, BandcampItemKind::Track);
        assert_eq!(listing.items[0].id, 654321);
        assert_eq!(listing.items[0].artist, "Solo Project & Guest");

        let wrong_origin = album_html.replace("\"soloproject\"", "\"unrelatedstore\"");
        assert!(parse_artist_listing(&album_url, &wrong_origin).is_err());
        let wrong_band = album_html.replace("\"band_id\":777", "\"band_id\":888");
        assert!(parse_artist_listing(&album_url, &wrong_band).is_err());
        let missing_band_id = album_html.replace("\"band_id\":777,", "");
        assert!(parse_artist_listing(&album_url, &missing_band_id).is_err());
        let wrong_type = album_html.replace("\"type\":\"album\"", "\"type\":\"track\"");
        assert!(parse_artist_listing(&album_url, &wrong_type).is_err());
        let missing_type = album_html.replace("\"type\":\"album\",", "");
        assert!(parse_artist_listing(&album_url, &missing_type).is_err());
        let nested_url =
            Url::parse("https://soloproject.bandcamp.com/album/debut-lp/extra").unwrap();
        assert!(parse_artist_listing(&nested_url, album_html).is_err());
        let fan_url = Url::parse("https://soloproject.bandcamp.com/fans/solo").unwrap();
        assert!(parse_artist_listing(&fan_url, album_html).is_err());

        let label_html = r#"
            <script data-band='{"id":900,"name":"Label Imprint","url_hints":{"subdomain":"labelimprint"},"is_label":true}'></script>
            <script>var TralbumData = {"id":111,"artist":"Actual Band","current":{"id":222,"band_id":900,"type":"album","title":"Label Debut"},"trackinfo":[{"title":"Label Debut"}]};</script>"#;
        let label_url = Url::parse("https://labelimprint.bandcamp.com/album/label-debut").unwrap();
        let label_listing = parse_artist_listing(&label_url, label_html).unwrap();
        assert!(label_listing.is_label);
        assert_eq!(label_listing.items.len(), 1);
        assert_eq!(label_listing.items[0].id, 222);
        assert_eq!(label_listing.items[0].artist, "Actual Band");
    }
}
