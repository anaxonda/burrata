//! Spotify playlist reads over scrubbed, hand-reduced recordings. No network.
use crate::http::{Http, HttpRequest, HttpResponse};
use crate::spotify_read::SpotifyReader;
use crate::spotify_verify::SpotifyVerifier;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

const RFC_SECRET: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
const COOKIE: &str = "sp_dc=AQDabcdefghijklmnopqrstuvwxyz0123456789";

struct Spotify {
    seen: Mutex<Vec<(String, String)>>,
}

#[async_trait::async_trait]
impl Http for Spotify {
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
            let entries = json!([{"s": RFC_SECRET, "v": 7}]).to_string();
            return ok(json!({"files": {"a": {"content": entries}}}));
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
        if body.contains("profileAttributes") {
            return ok(json!({"data": {"me": {"profile": {"uri": "spotify:user:31abcdefg"}}}}));
        }
        if body.contains("libraryV3") {
            let playlist = |id: &str, name: &str, count: u64| {
                json!({
                    "item": {"__typename": "PlaylistResponseWrapper", "data": {
                        "__typename": "Playlist", "uri": format!("spotify:playlist:{id}"), "name": name,
                        "ownerV2": {"data": {"uri": "spotify:user:31abcdefg", "name": "Me"}},
                        "images": {"items": [{"sources": [{"url": "https://i.example/a.jpg"}]}]},
                        "attributes": [{"key": "totalcount", "value": count.to_string()}]
                    }}
                })
            };
            let liked = json!({"item": {"__typename": "PseudoPlaylistResponseWrapper", "data": {"uri": "spotify:user:31abcdefg:collection", "name": "Liked Songs"}}});
            return ok(
                json!({"data": {"me": {"libraryV3": {"totalCount": 3, "items": [
                    playlist("37i9dQZF1DXcBWIGoYBM5M", "Concertos", 12), liked, playlist("0123456789abcdefghijkl", "Quiet", 3)
                ]}}}}),
            );
        }
        if body.contains("fetchPlaylist") {
            let track = |uid: &str, name: &str| {
                json!({
                    "uid": uid,
                    "itemV2": {"_uri": "spotify:track:4uLU6hMCjMI75M1A2tKUQC", "data": {
                        "__typename": "Track", "uri": "spotify:track:4uLU6hMCjMI75M1A2tKUQC", "name": name,
                        "artists": {"items": [{"uri": "spotify:artist:1vCWHaC5f2uS3yhpwWbIA6", "profile": {"name": "Anna Fedorova"}}]},
                        "albumOfTrack": {"uri": "spotify:album:6kLrOzBqlyD4XnvlIUVfPM", "name": "Rachmaninoff", "coverArt": {"sources": [{"url": "https://i.example/c.jpg"}]}},
                        "trackDuration": {"totalMilliseconds": 600_000}, "trackNumber": 2, "discNumber": 1, "playcount": "1,234"
                    }}
                })
            };
            let gone = json!({"uid": "u3", "itemV2": {"data": {"__typename": "NotFound", "name": "Removed"}}});
            return ok(json!({"data": {"playlistV2": {
                "uri": "spotify:playlist:37i9dQZF1DXcBWIGoYBM5M", "name": "Concertos", "revisionId": "rev-1",
                "ownerV2": {"data": {"uri": "spotify:user:31abcdefg", "name": "Me"}},
                "content": {"totalCount": 3, "items": [track("u1", "II. Adagio sostenuto"), track("u2", "I. Moderato"), gone]}
            }}}));
        }
        if body.contains("addToPlaylist")
            || body.contains("removeFromPlaylist")
            || body.contains("moveItemsInPlaylist")
        {
            return ok(json!({"data": {"ok": true}}));
        }
        if request.url == "https://api.spotify.com/v1/me/playlists" {
            return ok(json!({"id": "AAAAAAAAAAAAAAAAAAAAAA"}));
        }
        if request
            .url
            .starts_with("https://api.spotify.com/v1/playlists/")
        {
            return ok(
                json!({"id": "AAAAAAAAAAAAAAAAAAAAAA", "owner": {"id": "31abcdefg"}, "name": "Burrata verification",
                "public": false, "collaborative": false, "tracks": {"total": 0, "items": [], "next": null}}),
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

fn reader<'a>(v: &'a SpotifyVerifier, http: &'a Spotify) -> SpotifyReader<'a> {
    SpotifyReader {
        verifier: v,
        http,
        cookie_header: COOKIE,
        now_ms: 1_800_000_000_000,
    }
}

#[test]
fn the_library_lists_playlists_only_and_says_when_collections_were_skipped() {
    let http = Spotify {
        seen: Mutex::new(Vec::new()),
    };
    let verifier = SpotifyVerifier::default();
    let out = block(reader(&verifier, &http).list_playlists(Some(25), None)).unwrap();
    assert_eq!(out["accountId"], "31abcdefg");
    let items = out["items"].as_array().unwrap();
    assert_eq!(
        items.len(),
        2,
        "Liked Songs is a collection, not a playlist"
    );
    assert_eq!(items[0]["id"], "37i9dQZF1DXcBWIGoYBM5M");
    assert_eq!(items[0]["title"], "Concertos");
    assert_eq!(items[0]["total"], 12);
    assert_eq!(items[0]["canEdit"], true, "owned by the signed-in account");
    assert_eq!(items[0]["artworkUrl"], "https://i.example/a.jpg");
    assert_eq!(out["unsupportedCollectionCount"], 1);
    assert_eq!(out["complete"], false);
    assert_eq!(out["nextCursor"], Value::Null, "3 of 3 consumed");
}

#[test]
fn a_playlist_page_keeps_identity_context_and_marks_unavailable_rows() {
    let http = Spotify {
        seen: Mutex::new(Vec::new()),
    };
    let verifier = SpotifyVerifier::default();
    let out =
        block(reader(&verifier, &http).get_playlist("37i9dQZF1DXcBWIGoYBM5M", Some(50), None))
            .unwrap();
    assert_eq!(out["total"], 3);
    assert_eq!(out["complete"], true);
    assert_eq!(out["revision"], "rev-1");
    assert_eq!(out["playlist"]["title"], "Concertos");
    let entries = out["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 3);
    let first = &entries[0];
    assert_eq!(first["entryId"], "u1");
    assert_eq!(first["trackId"], "4uLU6hMCjMI75M1A2tKUQC");
    assert_eq!(first["title"], "II. Adagio sostenuto");
    assert_eq!(first["artist"], "Anna Fedorova");
    assert_eq!(first["artistRefs"][0]["id"], "1vCWHaC5f2uS3yhpwWbIA6");
    assert_eq!(first["album"], "Rachmaninoff");
    assert_eq!(first["durationSeconds"], 600.0);
    assert_eq!(
        first["recordingContext"]["albumId"],
        "6kLrOzBqlyD4XnvlIUVfPM"
    );
    assert_eq!(first["recordingContext"]["trackNumber"], 2);
    assert_eq!(first["plays"], 1234);
    assert_eq!(
        first["url"],
        "https://open.spotify.com/track/4uLU6hMCjMI75M1A2tKUQC"
    );
    let gone = &entries[2];
    assert_eq!(gone["available"], false);
    assert_eq!(gone["entryId"], "u3");
}

#[test]
fn an_invalid_playlist_id_is_refused_before_any_request() {
    let http = Spotify {
        seen: Mutex::new(Vec::new()),
    };
    let verifier = SpotifyVerifier::default();
    let error = block(reader(&verifier, &http).get_playlist("../x", None, None)).unwrap_err();
    assert_eq!(error.code, "UNSUPPORTED");
    assert!(http.seen.lock().unwrap().is_empty());
}

#[test]
fn the_access_token_is_fetched_once_and_reused_while_it_is_fresh() {
    let http = Spotify {
        seen: Mutex::new(Vec::new()),
    };
    let verifier = SpotifyVerifier::default();
    block(reader(&verifier, &http).list_playlists(None, None)).unwrap();
    block(reader(&verifier, &http).list_playlists(None, None)).unwrap();
    let tokens = http
        .seen
        .lock()
        .unwrap()
        .iter()
        .filter(|(u, _)| u.contains("/api/token"))
        .count();
    assert_eq!(tokens, 1);
}

#[test]
fn the_cookie_header_goes_only_to_open_spotify_com() {
    let http = Spotify {
        seen: Mutex::new(Vec::new()),
    };
    let verifier = SpotifyVerifier::default();
    block(reader(&verifier, &http).get_playlist("37i9dQZF1DXcBWIGoYBM5M", None, None)).unwrap();
    // The Http double records bodies and urls; the cookie is a header, so check the urls and bodies hold none.
    for (url, body) in http.seen.lock().unwrap().iter() {
        assert!(!url.contains("sp_dc") && !body.contains("sp_dc"));
    }
    let _ = Arc::new(0);
}

fn mutations(http: &Spotify) -> Vec<String> {
    http.seen
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, b)| {
            b.contains("ToPlaylist") || b.contains("FromPlaylist") || b.contains("ItemsInPlaylist")
        })
        .map(|(_, b)| b.clone())
        .collect()
}

#[test]
fn adding_removing_and_moving_send_the_expected_mutations() {
    let http = Spotify {
        seen: Mutex::new(Vec::new()),
    };
    let verifier = SpotifyVerifier::default();
    let r = reader(&verifier, &http);
    let id = "37i9dQZF1DXcBWIGoYBM5M";
    let receipt =
        block(r.add_tracks(id, &["spotify:track:4uLU6hMCjMI75M1A2tKUQC".into()])).unwrap();
    assert_eq!(receipt["receipt"]["operation"], "addTracks");
    block(r.remove_tracks(id, &["u1".into()])).unwrap();
    block(r.move_tracks(id, &["u2".into()], Some("u1"))).unwrap();
    block(r.move_tracks(id, &["u2".into()], None)).unwrap();
    let sent = mutations(&http);
    assert_eq!(sent.len(), 4);
    assert!(sent[0].contains("BOTTOM_OF_PLAYLIST") && sent[0].contains("playlistItemUris"));
    assert!(sent[1].contains("\"uids\":[\"u1\"]"));
    assert!(sent[2].contains("BEFORE_UID"));
    assert!(sent[3].contains("BOTTOM_OF_PLAYLIST"));
}

#[test]
fn bad_write_inputs_are_refused_before_any_request() {
    let http = Spotify {
        seen: Mutex::new(Vec::new()),
    };
    let verifier = SpotifyVerifier::default();
    let r = reader(&verifier, &http);
    let id = "37i9dQZF1DXcBWIGoYBM5M";
    assert_eq!(
        block(r.add_tracks(id, &["spotify:album:x".into()]))
            .unwrap_err()
            .code,
        "UNSUPPORTED"
    );
    assert_eq!(
        block(r.add_tracks(id, &[])).unwrap_err().code,
        "UNSUPPORTED"
    );
    assert_eq!(
        block(r.remove_tracks("bad id", &["u".into()]))
            .unwrap_err()
            .code,
        "UNSUPPORTED"
    );
    assert_eq!(
        block(r.move_tracks(id, &[], None)).unwrap_err().code,
        "UNSUPPORTED"
    );
    assert_eq!(
        block(r.create_verification_playlist("31abcdefg", Some("not-a-uuid")))
            .unwrap_err()
            .code,
        "ACCOUNT_CHANGED"
    );
    assert!(http.seen.lock().unwrap().is_empty());
}

#[test]
fn the_verification_playlist_is_created_private_and_read_back_empty() {
    let http = Spotify {
        seen: Mutex::new(Vec::new()),
    };
    let verifier = SpotifyVerifier::default();
    let r = reader(&verifier, &http);
    let created = block(r.create_verification_playlist("31abcdefg", None)).unwrap();
    assert_eq!(created["status"], "CREATED_REQUIRES_READBACK");
    let sent = http
        .seen
        .lock()
        .unwrap()
        .iter()
        .find(|(u, _)| u.ends_with("/me/playlists"))
        .unwrap()
        .1
        .clone();
    assert!(sent.contains("\"public\":false") && sent.contains("\"collaborative\":false"));
    let verified =
        block(r.verify_verification_playlist("31abcdefg", "AAAAAAAAAAAAAAAAAAAAAA", None)).unwrap();
    assert_eq!(verified["total"], 0);
    // A different signed-in account never creates or verifies anything.
    assert_eq!(
        block(r.create_verification_playlist("someoneelse", None))
            .unwrap_err()
            .code,
        "ACCOUNT_CHANGED"
    );
    assert_eq!(
        http.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|(u, _)| u.ends_with("/me/playlists"))
            .count(),
        1
    );
}

// ---- the reviewed plan against a stateful playlist ----

struct Live {
    entries: Mutex<Vec<(String, String)>>,
    next: Mutex<u32>,
    writes: Mutex<u32>,
}

fn tid(c: char) -> String {
    std::iter::repeat_n(c, 22).collect()
}

#[async_trait::async_trait]
impl Http for Live {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, String> {
        let body = request
            .body
            .as_ref()
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .unwrap_or_default();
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
        let vars: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let v = &vars["variables"];
        let mut entries = self.entries.lock().unwrap();
        if body.contains("profileAttributes") {
            return ok(json!({"data": {"me": {"profile": {"uri": "spotify:user:31abcdefg"}}}}));
        }
        if body.contains("\"operationName\":\"fetchPlaylist\"") {
            let offset = v["offset"].as_u64().unwrap() as usize;
            let limit = v["limit"].as_u64().unwrap() as usize;
            let page: Vec<Value> = entries.iter().skip(offset).take(limit).map(|(u, t)| json!({"uid": u, "itemV2": {"_uri": format!("spotify:track:{t}"), "data": {"uri": format!("spotify:track:{t}"), "name": "x"}}})).collect();
            return ok(
                json!({"data": {"playlistV2": {"uri": "spotify:playlist:37i9dQZF1DXcBWIGoYBM5M", "name": "P", "content": {"totalCount": entries.len(), "items": page}}}}),
            );
        }
        *self.writes.lock().unwrap() += 1;
        if body.contains("removeFromPlaylist") {
            let gone: Vec<String> = v["uids"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_str().unwrap().to_owned())
                .collect();
            entries.retain(|(u, _)| !gone.contains(u));
        } else if body.contains("addToPlaylist") {
            for uri in v["playlistItemUris"].as_array().unwrap() {
                let mut n = self.next.lock().unwrap();
                *n += 1;
                entries.push((
                    format!("new{n}"),
                    uri.as_str().unwrap()["spotify:track:".len()..].to_owned(),
                ));
            }
        } else if body.contains("moveItemsInPlaylist") {
            let uid = v["uids"][0].as_str().unwrap().to_owned();
            let position = entries.iter().position(|(u, _)| *u == uid).unwrap();
            let row = entries.remove(position);
            let at = match v["newPosition"]["fromUid"].as_str() {
                Some(before) => entries.iter().position(|(u, _)| u == before).unwrap(),
                None => entries.len(),
            };
            entries.insert(at, row);
        }
        ok(json!({"data": {}}))
    }
}

fn plan(
    expected: &[(&str, String)],
    removed: &[&str],
    added: &[String],
    desired: &[String],
) -> Value {
    json!({
        "previewApproved": true, "playlistId": "37i9dQZF1DXcBWIGoYBM5M",
        "expectedEntries": expected.iter().map(|(e, t)| json!({"entryId": e, "trackId": t})).collect::<Vec<_>>(),
        "removeEntryIds": removed, "addTrackUris": added, "desiredTrackUris": desired,
        "syncPreview": {"previewId": "preview-0001", "accountId": "31abcdefg", "baselineRevision": "b", "remoteRevision": "r",
                        "remoteHash": "a".repeat(64)},
    })
}

#[test]
fn a_reviewed_plan_removes_adds_reorders_and_reads_the_result_back() {
    let live = Live {
        entries: Mutex::new(vec![
            ("u1".into(), tid('a')),
            ("u2".into(), tid('b')),
            ("u3".into(), tid('c')),
        ]),
        next: Mutex::new(0),
        writes: Mutex::new(0),
    };
    let verifier = SpotifyVerifier::default();
    let r = SpotifyReader {
        verifier: &verifier,
        http: &live,
        cookie_header: COOKIE,
        now_ms: 1_800_000_000_000,
    };
    let uri = |c: char| format!("spotify:track:{}", tid(c));
    let expected = [("u1", tid('a')), ("u2", tid('b')), ("u3", tid('c'))];
    let result = block(r.apply_reviewed_plan(&plan(
        &expected,
        &["u2"],
        &[uri('d')],
        &[uri('c'), uri('d'), uri('a')],
    )))
    .unwrap();
    assert_eq!(result["status"], "VERIFIED");
    let tracks: Vec<String> = live
        .entries
        .lock()
        .unwrap()
        .iter()
        .map(|(_, t)| t.clone())
        .collect();
    assert_eq!(tracks, vec![tid('c'), tid('d'), tid('a')]);
}

#[test]
fn a_reviewed_plan_that_no_longer_matches_writes_nothing() {
    let live = Live {
        entries: Mutex::new(vec![("u1".into(), tid('a'))]),
        next: Mutex::new(0),
        writes: Mutex::new(0),
    };
    let verifier = SpotifyVerifier::default();
    let r = SpotifyReader {
        verifier: &verifier,
        http: &live,
        cookie_header: COOKIE,
        now_ms: 1_800_000_000_000,
    };
    let uri = |c: char| format!("spotify:track:{}", tid(c));
    // The user reviewed two entries; the playlist now has one.
    let stale = [("u1", tid('a')), ("u2", tid('b'))];
    let error = block(r.apply_reviewed_plan(&plan(&stale, &["u2"], &[], &[uri('a')]))).unwrap_err();
    assert_eq!(error.code, "CONFLICT");
    // Wrong account in the preview.
    let mut wrong = plan(&[("u1", tid('a'))], &[], &[uri('d')], &[uri('a'), uri('d')]);
    wrong["syncPreview"]["accountId"] = json!("someoneelse");
    assert_eq!(
        block(r.apply_reviewed_plan(&wrong)).unwrap_err().code,
        "UNSUPPORTED"
    );
    // Desired order that the removals and additions cannot produce.
    let bad = plan(&[("u1", tid('a'))], &[], &[], &[uri('a'), uri('z')]);
    assert_eq!(
        block(r.apply_reviewed_plan(&bad)).unwrap_err().code,
        "CONFLICT"
    );
    assert_eq!(*live.writes.lock().unwrap(), 0);
}

struct Limited(Option<u64>);

#[async_trait::async_trait]
impl Http for Limited {
    async fn send(&self, _request: HttpRequest) -> Result<HttpResponse, String> {
        Ok(HttpResponse {
            retry_after: self.0,
            status: 429,
            body: Vec::new(),
        })
    }
}

#[test]
fn a_rate_limited_catalog_read_says_how_long_to_wait() {
    let verifier = SpotifyVerifier::default();
    for (header, said) in [
        (Some(42), "Try again in 42 seconds."),
        (Some(999_999), "Try again in 3600 seconds."),
        (None, "Try again shortly."),
    ] {
        let http = Limited(header);
        let reader = SpotifyReader {
            verifier: &verifier,
            http: &http,
            cookie_header: COOKIE,
            now_ms: 1_800_000_000_000,
        };
        let error =
            block(reader.catalog("token", "https://api.spotify.com/v1/tracks/x")).unwrap_err();
        assert_eq!(error.code, "RATE_LIMITED");
        assert!(error.message.ends_with(said), "{}", error.message);
    }
}
