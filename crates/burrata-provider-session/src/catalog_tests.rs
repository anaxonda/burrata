//! Spotify catalog and profile reads over hand-reduced recordings. No network.
use crate::http::{Http, HttpRequest, HttpResponse};
use crate::spotify_read::SpotifyReader;
use crate::spotify_verify::SpotifyVerifier;
use serde_json::{json, Value};
use std::sync::Mutex;

const RFC_SECRET: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
const COOKIE: &str = "sp_dc=AQDabcdefghijklmnopqrstuvwxyz0123456789";
const ARTIST: &str = "1vCWHaC5f2uS3yhpwWbIA6";
const ALBUM: &str = "6kLrOzBqlyD4XnvlIUVfPM";
const TRACK: &str = "4uLU6hMCjMI75M1A2tKUQC";

struct Catalog {
    seen: Mutex<Vec<(String, String)>>,
    profile_total: u64,
}

fn varint(mut n: u64) -> Vec<u8> {
    let mut out = Vec::new();
    while n > 127 {
        out.push((n & 127) as u8 | 128);
        n >>= 7;
    }
    out.push(n as u8);
    out
}

fn field(number: u64, payload: &[u8]) -> Vec<u8> {
    let mut out = varint(number << 3 | 2);
    out.extend(varint(payload.len() as u64));
    out.extend(payload);
    out
}

fn profile_page(ids: &[&str], total: u64) -> Vec<u8> {
    let mut message = Vec::new();
    for id in ids {
        let mut playlist = field(1, format!("spotify:playlist:{id}").as_bytes());
        playlist.extend(field(2, b"Public mix"));
        playlist.extend(field(5, b"Someone"));
        playlist.extend(field(6, b"spotify:user:someone"));
        message.extend(field(1, &playlist));
    }
    message.extend(varint(2 << 3));
    message.extend(varint(total));
    message
}

#[async_trait::async_trait]
impl Http for Catalog {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, String> {
        let body = request
            .body
            .as_ref()
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .unwrap_or_default();
        self.seen
            .lock()
            .unwrap()
            .push((request.url.clone(), body.clone()));
        let ok = |v: Value| {
            Ok(HttpResponse {
                retry_after: None,
                status: 200,
                body: v.to_string().into_bytes(),
            })
        };
        if request.url.contains("api.github.com/gists") {
            return ok(
                json!({"files": {"a": {"content": json!([{"s": RFC_SECRET, "v": 7}]).to_string()}}}),
            );
        }
        if request.url.contains("spotify-gql-hashes") {
            return Ok(HttpResponse {
                retry_after: None,
                status: 404,
                body: Vec::new(),
            });
        }
        if request.url.contains("/api/server-time") {
            return ok(json!({"serverTime": 59}));
        }
        if request.url.contains("/api/token") {
            return ok(
                json!({"accessToken": "BQDfaketoken1234567890", "accessTokenExpirationTimestampMs": 1_900_000_000_000u64}),
            );
        }
        if request.url.contains("user-profile-view") {
            let offset: usize = request
                .url
                .split("offset=")
                .nth(1)
                .and_then(|r| r.split('&').next())
                .and_then(|n| n.parse().ok())
                .unwrap();
            let ids = [
                "AAAAAAAAAAAAAAAAAAAAAA",
                "BBBBBBBBBBBBBBBBBBBBBB",
                "CCCCCCCCCCCCCCCCCCCCCC",
            ];
            let limit: usize = request
                .url
                .split("limit=")
                .nth(1)
                .and_then(|n| n.parse().ok())
                .unwrap();
            let page: Vec<&str> = ids.iter().skip(offset).take(limit).copied().collect();
            return Ok(HttpResponse {
                retry_after: None,
                status: 200,
                body: profile_page(&page, self.profile_total),
            });
        }
        if request
            .url
            .starts_with("https://api.spotify.com/v1/tracks/")
        {
            return ok(
                json!({"id": TRACK, "uri": format!("spotify:track:{TRACK}"), "name": "Adagio",
                "artists": [{"id": ARTIST, "name": "Anna Fedorova"}], "album": {"id": ALBUM, "name": "Rachmaninoff"}, "duration_ms": 600000}),
            );
        }
        if body.contains("profileAttributes") {
            return ok(json!({"data": {"me": {"profile": {"uri": "spotify:user:31abcdefg"}}}}));
        }
        if body.contains("\"searchDesktop\"") {
            return ok(json!({"data": {"searchV2": {
                "tracksV2": {"totalCount": 1, "items": [{"item": {"_uri": format!("spotify:track:{TRACK}"), "data": {
                    "uri": format!("spotify:track:{TRACK}"), "name": "Adagio",
                    "artists": {"items": [{"uri": format!("spotify:artist:{ARTIST}"), "profile": {"name": "Anna Fedorova"}}]},
                    "albumOfTrack": {"uri": format!("spotify:album:{ALBUM}"), "name": "Rachmaninoff"}}}}]},
                "artists": {"items": [{"data": {"uri": format!("spotify:artist:{ARTIST}"), "profile": {"name": "Anna Fedorova"}}}]},
            }}}));
        }
        if body.contains("\"queryArtistMinimal\"") {
            return ok(
                json!({"data": {"artistUnion": {"__typename": "Artist", "uri": format!("spotify:artist:{ARTIST}"), "profile": {"name": "Anna Fedorova"}}}}),
            );
        }
        if body.contains("\"queryArtistDiscographyAll\"") {
            return ok(
                json!({"data": {"artistUnion": {"__typename": "Artist", "uri": format!("spotify:artist:{ARTIST}"),
                "discography": {"all": {"totalCount": 1, "items": [{"releases": {"items": [{"uri": format!("spotify:album:{ALBUM}"), "name": "Rachmaninoff", "type": "ALBUM", "date": {"year": 2020}}]}}]}}}}}),
            );
        }
        if body.contains("\"getAlbum\"") {
            return ok(
                json!({"data": {"albumUnion": {"__typename": "Album", "uri": format!("spotify:album:{ALBUM}"), "name": "Rachmaninoff",
                "tracksV2": {"totalCount": 1, "items": [{"track": {"uri": format!("spotify:track:{TRACK}"), "name": "Adagio", "trackNumber": 2, "discNumber": 1,
                    "duration": {"totalMilliseconds": 600000}, "playability": {"playable": true},
                    "artists": {"items": [{"uri": format!("spotify:artist:{ARTIST}"), "profile": {"name": "Anna Fedorova"}}]}}}]}}}}),
            );
        }
        if body.contains("\"queryNpvArtist\"") {
            let offset = serde_json::from_str::<Value>(&body).unwrap()["variables"]
                ["contributorsOffset"]
                .as_u64()
                .unwrap();
            let items = if offset == 0 {
                vec![
                    json!({"name": "Anna Fedorova", "role": "Piano", "roleGroup": {"name": "Performers"}, "uri": format!("spotify:artist:{ARTIST}")}),
                ]
            } else {
                vec![]
            };
            return ok(
                json!({"data": {"trackUnion": {"__typename": "Track", "uri": format!("spotify:track:{TRACK}"),
                "creditsTrait": {"contributors": {"totalCount": 1, "items": items}}}}}),
            );
        }
        Err(format!("unexpected request {}", request.url))
    }
}

fn block<F: std::future::Future>(future: F) -> F::Output {
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    let mut future = std::pin::pin!(future);
    loop {
        if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
    }
}

fn reader<'a>(v: &'a SpotifyVerifier, http: &'a Catalog) -> SpotifyReader<'a> {
    SpotifyReader {
        verifier: v,
        http,
        cookie_header: COOKIE,
        now_ms: 1_800_000_000_000,
    }
}

fn catalog(total: u64) -> Catalog {
    Catalog {
        seen: Mutex::new(Vec::new()),
        profile_total: total,
    }
}

#[test]
fn search_returns_tracks_and_artists_with_stable_identity() {
    let http = catalog(3);
    let verifier = SpotifyVerifier::default();
    let tracks =
        block(reader(&verifier, &http).search("adagio", Some("track"), Some(20.0), None)).unwrap();
    assert_eq!(tracks["items"][0]["id"], TRACK);
    assert_eq!(tracks["items"][0]["data"]["artistRefs"][0]["id"], ARTIST);
    assert_eq!(tracks["nextCursor"], Value::Null);
    let artists =
        block(reader(&verifier, &http).search("anna", Some("artist"), None, None)).unwrap();
    assert_eq!(artists["items"][0]["data"]["artistId"], ARTIST);
    assert_eq!(
        block(reader(&verifier, &http).search("  ", None, None, None))
            .unwrap_err()
            .code,
        "UNSUPPORTED"
    );
}

#[test]
fn track_artist_and_album_reads_check_the_identity_they_were_asked_for() {
    let http = catalog(3);
    let verifier = SpotifyVerifier::default();
    let r = reader(&verifier, &http);
    assert_eq!(
        block(r.get_track(TRACK)).unwrap()["items"][0]["data"]["trackId"],
        TRACK
    );
    assert_eq!(
        block(r.get_artist(ARTIST)).unwrap()["artist"]["data"]["name"],
        "Anna Fedorova"
    );
    let albums = block(r.get_artist_albums(ARTIST, None, None)).unwrap();
    assert_eq!(albums["items"][0]["id"], ALBUM);
    let tracks = block(r.get_album_tracks(ALBUM, None, None)).unwrap();
    assert_eq!(tracks["items"][0]["trackNumber"], 2);
    assert_eq!(tracks["items"][0]["albumId"], ALBUM);
    // Asking for one artist and getting another is refused, not returned.
    let other = "ZZZZZZZZZZZZZZZZZZZZZZ";
    assert_eq!(
        block(r.get_artist(other)).unwrap_err().code,
        "PROVIDER_CHANGED"
    );
    assert_eq!(
        block(r.get_artist("short")).unwrap_err().code,
        "UNSUPPORTED"
    );
    assert_eq!(
        block(r.get_artist_albums(ARTIST, None, Some("01")))
            .unwrap_err()
            .code,
        "UNSUPPORTED"
    );
}

#[test]
fn track_credits_are_bound_to_the_exact_track_and_artists() {
    let http = catalog(3);
    let verifier = SpotifyVerifier::default();
    let r = reader(&verifier, &http);
    let args = json!({"trackId": TRACK, "trackTitle": "Adagio", "mainArtistId": ARTIST, "durationMilliseconds": 600000, "artistIds": [ARTIST]});
    let out = block(r.get_track_credits(&args)).unwrap();
    let credits = &out["spotifyTrackCredits"]["credits"];
    assert_eq!(credits["paginationStatus"], "terminal");
    assert_eq!(credits["performerPreview"][0]["role"], "Piano");
    let mut bad = args.clone();
    bad["artistIds"] = json!(["ZZZZZZZZZZZZZZZZZZZZZZ"]);
    assert_eq!(
        block(r.get_track_credits(&bad)).unwrap_err().code,
        "UNSUPPORTED"
    );
    let mut extra = args.clone();
    extra["more"] = json!(1);
    assert_eq!(
        block(r.get_track_credits(&extra)).unwrap_err().code,
        "UNSUPPORTED"
    );
}

#[test]
fn a_public_profile_is_paged_with_a_consistency_cursor() {
    let http = catalog(3);
    let verifier = SpotifyVerifier::default();
    let r = reader(&verifier, &http);
    let first = block(r.list_owner_playlists(
        "https://open.spotify.com/user/someone/playlists",
        Some(2.0),
        None,
    ))
    .unwrap();
    assert_eq!(first["items"].as_array().unwrap().len(), 2);
    assert_eq!(first["items"][0]["visibility"], "public");
    assert_eq!(first["items"][0]["ownerId"], "someone");
    assert_eq!(first["complete"], false);
    let cursor = first["nextCursor"].as_str().unwrap().to_owned();
    let second = block(r.list_owner_playlists("someone", Some(2.0), Some(&cursor))).unwrap();
    assert_eq!(second["items"].as_array().unwrap().len(), 1);
    assert_eq!(second["complete"], true);
    assert_eq!(second["truncated"], false);
    assert_eq!(second["nextCursor"], Value::Null);
    // The cursor is bound to its owner and to this account.
    let error = block(r.list_owner_playlists("someoneelse", Some(2.0), Some(&cursor))).unwrap_err();
    assert_eq!(error.code, "CURSOR_RESET_REQUIRED");
    assert_eq!(
        block(r.list_owner_playlists("a/b", None, None))
            .unwrap_err()
            .code,
        "UNSUPPORTED"
    );
}

#[test]
fn a_profile_that_changes_while_browsed_is_reported_truncated_not_complete() {
    let verifier = SpotifyVerifier::default();
    let http = catalog(3);
    let first =
        block(reader(&verifier, &http).list_owner_playlists("someone", Some(2.0), None)).unwrap();
    let cursor = first["nextCursor"].as_str().unwrap().to_owned();
    // The profile now claims a different total for the same pages.
    let changed = catalog(9);
    let second = block(reader(&verifier, &changed).list_owner_playlists(
        "someone",
        Some(2.0),
        Some(&cursor),
    ))
    .unwrap();
    assert_eq!(second["truncated"], true);
    assert_eq!(second["complete"], false);
}

#[test]
fn the_profile_decoder_refuses_malformed_bytes() {
    use crate::spotify_profile::decode_page;
    assert!(
        decode_page(&[0x0a, 0xff, 0x01]).is_none(),
        "length past the end"
    );
    assert!(decode_page(&[0x0a]).is_none(), "truncated");
    let (rows, total) = decode_page(&profile_page(&["AAAAAAAAAAAAAAAAAAAAAA"], 7)).unwrap();
    assert_eq!((rows.len(), total), (1, 7));
}
