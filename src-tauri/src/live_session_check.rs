//! A read-only live check of this computer's kept Spotify and YouTube sessions through the shared
//! Rust verifier. Ignored by default: run with
//! `BURRATA_LIVE_DATA_DIR=<app data dir> cargo test -p burrata live_session_check -- --ignored --nocapture`.
//! It reads the saved session list and the keyring entries, asks the providers who the sessions
//! belong to, and prints only "verified" or "rejected" and the length of the account id. It never
//! writes to the app's files or the keyring, and never signs out.
use burrata_provider_session::keeper::{Verifier, VerifyError};
use burrata_provider_session::traits::Provider;
use burrata_provider_session::verifier::HttpVerifier;
use burrata_provider_session::{PersistedSession, SecretString};
use std::sync::Arc;

const SERVICE: &str = "org.burrata.discovery.provider-session";

#[tokio::test]
#[ignore = "live: contacts Spotify and YouTube with the saved sessions"]
async fn live_session_check() {
    let dir = std::env::var("BURRATA_LIVE_DATA_DIR").expect("set BURRATA_LIVE_DATA_DIR");
    let text = std::fs::read_to_string(
        std::path::Path::new(&dir).join("managed-provider-session/session.json"),
    )
    .expect("saved session list");
    let state: PersistedSession = serde_json::from_str(&text).expect("session list");
    let http = burrata_service::session_http::ReqwestHttp::new().expect("http client");
    let http = Arc::new(http);
    let verifier = HttpVerifier::with_system_clock(http.clone());
    let spotify = burrata_provider_session::spotify_verify::SpotifyVerifier::default();
    for provider in [Provider::Spotify, Provider::Youtube] {
        let name = provider.as_str();
        let Some(account) = state.accounts.get(name) else {
            println!("{name}: no saved session");
            continue;
        };
        let entry = keyring::Entry::new(SERVICE, &format!("{name}:{}", state.session_id))
            .expect("keyring entry");
        let secret = match entry.get_password() {
            Ok(secret) => SecretString(secret),
            Err(_) => {
                println!("{name}: saved account but no stored credential");
                continue;
            }
        };
        if provider == Provider::Spotify {
            // Only a fixed step label and status class are printed, never a value.
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            if let Err((error, step)) = spotify.verify_traced(http.as_ref(), &secret.0, now).await {
                println!("spotify detail: {}", spotify.last_detail());
                println!(
                    "spotify diagnosis: step {step}: {}",
                    match error {
                        VerifyError::Rejected => "rejected".to_owned(),
                        VerifyError::Unavailable(reason) => format!("unavailable ({reason})"),
                    }
                );
            }
        }
        match verifier.verify(provider, &secret).await {
            Ok(verified) => println!(
                "{name}: verified, profile id length {} (saved account id length {}), same account as saved: {}",
                verified.account_id.len(),
                account.account_id.len(),
                verified.account_id == account.account_id
            ),
            Err(VerifyError::Rejected) => println!("{name}: rejected"),
            Err(VerifyError::Unavailable(_)) => println!("{name}: provider unavailable (no verdict)"),
        }
    }
}

/// Read-only: the number of playlists in the signed-in Spotify library and the track count of
/// the first one. Prints counts only, never titles, ids or tokens.
#[tokio::test]
#[ignore = "live: reads the saved Spotify session's playlists"]
async fn live_spotify_read() {
    use burrata_provider_session::spotify_read::SpotifyReader;
    use burrata_provider_session::spotify_verify::SpotifyVerifier;
    let dir = std::env::var("BURRATA_LIVE_DATA_DIR").expect("set BURRATA_LIVE_DATA_DIR");
    let text = std::fs::read_to_string(
        std::path::Path::new(&dir).join("managed-provider-session/session.json"),
    )
    .expect("saved session list");
    let state: PersistedSession = serde_json::from_str(&text).expect("session list");
    let cookie = keyring::Entry::new(SERVICE, &format!("spotify:{}", state.session_id))
        .expect("keyring entry")
        .get_password()
        .expect("stored Spotify session");
    let http = burrata_service::session_http::ReqwestHttp::new().expect("http client");
    let verifier = SpotifyVerifier::default();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let reader = SpotifyReader {
        verifier: &verifier,
        http: &http,
        cookie_header: &cookie,
        now_ms: now,
    };
    let mut count = 0usize;
    let mut cursor: Option<String> = None;
    let mut first_id: Option<String> = None;
    for _ in 0..40 {
        let page = match reader.list_playlists(Some(50), cursor.as_deref()).await {
            Ok(page) => page,
            Err(error) => {
                println!(
                    "spotify read: playlists failed ({}: {})",
                    error.code, error.message
                );
                return;
            }
        };
        let items = page["items"].as_array().cloned().unwrap_or_default();
        if first_id.is_none() {
            first_id = items
                .first()
                .and_then(|i| i["id"].as_str())
                .map(str::to_owned);
        }
        count += items.len();
        cursor = page["nextCursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    println!("spotify read: {count} playlists listed");
    if let Some(id) = first_id {
        match reader.get_playlist(&id, Some(50), None).await {
            Ok(page) => println!(
                "spotify read: first playlist reports {} tracks, {} entries on its first page",
                page["total"],
                page["entries"].as_array().map_or(0, Vec::len)
            ),
            Err(error) => println!(
                "spotify read: playlist failed ({}: {})",
                error.code, error.message
            ),
        }
    }
}

/// Read-only: the number of playlists in the signed-in YouTube library and the entry count of
/// the first one. Prints counts only.
#[tokio::test]
#[ignore = "live: reads the saved YouTube session's playlists"]
async fn live_youtube_read() {
    use burrata_provider_session::validate::YoutubeSession;
    use burrata_provider_session::youtube_playlists::YoutubeClient;
    let dir = std::env::var("BURRATA_LIVE_DATA_DIR").expect("set BURRATA_LIVE_DATA_DIR");
    let text = std::fs::read_to_string(
        std::path::Path::new(&dir).join("managed-provider-session/session.json"),
    )
    .expect("saved session list");
    let state: PersistedSession = serde_json::from_str(&text).expect("session list");
    let secret = keyring::Entry::new(SERVICE, &format!("youtube:{}", state.session_id))
        .expect("keyring entry")
        .get_password()
        .expect("stored YouTube session");
    let session: YoutubeSession = serde_json::from_str(&secret).expect("session shape");
    let http = burrata_service::session_http::ReqwestHttp::new().expect("http client");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let client = YoutubeClient {
        http: &http,
        session: &session,
        now_ms: now,
    };
    let mut count = 0usize;
    let mut cursor: Option<String> = None;
    let mut ids: Vec<String> = Vec::new();
    for _ in 0..20 {
        let page = match client.list_playlists(cursor.as_deref()).await {
            Ok(page) => page,
            Err(error) => {
                println!(
                    "youtube read: playlists failed ({}: {})",
                    error.code, error.message
                );
                return;
            }
        };
        let items = page["items"].as_array().cloned().unwrap_or_default();
        ids.extend(
            items
                .iter()
                .filter_map(|i| i["id"].as_str().map(str::to_owned)),
        );
        count += items.len();
        cursor = page["nextCursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    println!("youtube read: {count} playlists listed");
    let mut editable_count = 0usize;
    let mut owned_count = 0usize;
    for id in ids.iter().take(62) {
        match client.get_playlist(id, None).await {
            Ok(page) => {
                if page["playlist"]["canEdit"] == true {
                    editable_count += 1;
                }
                if page["playlist"]["ownerId"] == session.account_id.as_str() {
                    owned_count += 1;
                    if let Ok(dir) = std::env::var("BURRATA_OWNED_OUT") {
                        use std::io::Write;
                        if let Ok(mut f) = std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(dir)
                        {
                            let _ = writeln!(f, "{id} {}", page["playlist"]["canEdit"]);
                        }
                    }
                }
            }
            Err(error) => println!(
                "youtube read: playlist failed ({}: {})",
                error.code, error.message
            ),
        }
    }
    println!("youtube read: of the first 30, {owned_count} show this channel as owner and {editable_count} are editable");
}

/// Read-only: catalog and profile reads on both providers, printing counts only.
#[tokio::test]
#[ignore = "live: reads the saved sessions' catalog and profiles"]
async fn live_catalog_read() {
    use burrata_provider_session::spotify_read::SpotifyReader;
    use burrata_provider_session::spotify_verify::SpotifyVerifier;
    use burrata_provider_session::validate::YoutubeSession;
    use burrata_provider_session::youtube_playlists::YoutubeClient;
    let dir = std::env::var("BURRATA_LIVE_DATA_DIR").expect("set BURRATA_LIVE_DATA_DIR");
    let text = std::fs::read_to_string(
        std::path::Path::new(&dir).join("managed-provider-session/session.json"),
    )
    .expect("saved session list");
    let state: PersistedSession = serde_json::from_str(&text).expect("session list");
    let cookie = keyring::Entry::new(SERVICE, &format!("spotify:{}", state.session_id))
        .expect("entry")
        .get_password()
        .expect("spotify session");
    let http = burrata_service::session_http::ReqwestHttp::new().expect("http client");
    let now = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    };
    let verifier = SpotifyVerifier::default();
    let r = SpotifyReader {
        verifier: &verifier,
        http: &http,
        cookie_header: &cookie,
        now_ms: now(),
    };
    let n = |v: &serde_json::Value| v.as_array().map_or(0, Vec::len);
    let show = |what: &str,
                result: Result<
        serde_json::Value,
        burrata_provider_session::spotify_read::ReadError,
    >| match result {
        Ok(v) => {
            println!("catalog read: {what} ok, {} items", n(&v["items"]));
            Some(v)
        }
        Err(e) => {
            println!("catalog read: {what} failed ({}: {})", e.code, e.message);
            None
        }
    };
    let tracks = show(
        "spotify track search",
        r.search(
            "rachmaninoff piano concerto",
            Some("track"),
            Some(10.0),
            None,
        )
        .await,
    );
    let artists = show(
        "spotify artist search",
        r.search("rachmaninoff", Some("artist"), Some(5.0), None)
            .await,
    );
    let _ = show(
        "spotify album search",
        r.search(
            "rachmaninoff piano concertos",
            Some("album"),
            Some(5.0),
            None,
        )
        .await,
    );
    let _ = show(
        "spotify profile search",
        r.search("spotify", Some("profile"), Some(5.0), None).await,
    );
    if let Some(t) = tracks
        .as_ref()
        .and_then(|v| v["items"][0]["id"].as_str().map(str::to_owned))
    {
        let _ = show("spotify getTrack", r.get_track(&t).await);
    }
    if let Some(a) = artists
        .as_ref()
        .and_then(|v| v["items"][0]["id"].as_str().map(str::to_owned))
    {
        match r.get_artist(&a).await {
            Ok(v) => println!(
                "catalog read: spotify getArtist ok, name length {}",
                v["artist"]["title"].as_str().map_or(0, str::len)
            ),
            Err(e) => println!(
                "catalog read: spotify getArtist failed ({}: {})",
                e.code, e.message
            ),
        }
        let albums = show(
            "spotify getArtistAlbums",
            r.get_artist_albums(&a, None, None).await,
        );
        let _ = show(
            "spotify getArtistTracks",
            r.get_artist_tracks(&a, None).await,
        );
        if let Some(al) = albums
            .as_ref()
            .and_then(|v| v["items"][0]["id"].as_str().map(str::to_owned))
        {
            match r.get_album(&al).await {
                Ok(v) => println!(
                    "catalog read: spotify getAlbum ok, tracks {}",
                    v["album"]["data"]["totalTracks"]
                ),
                Err(e) => println!(
                    "catalog read: spotify getAlbum failed ({}: {})",
                    e.code, e.message
                ),
            }
            let _ = show(
                "spotify getAlbumTracks",
                r.get_album_tracks(&al, None, None).await,
            );
        }
    }
    // The signed-in user's own public profile (their own id, read-only).
    if let Ok(page) = r.list_playlists(Some(1), None).await {
        if let Some(owner) = page["accountId"].as_str() {
            let _ = show(
                "spotify own public profile playlists",
                r.list_owner_playlists(owner, Some(25.0), None).await,
            );
        }
    }
    let secret = keyring::Entry::new(SERVICE, &format!("youtube:{}", state.session_id))
        .expect("entry")
        .get_password()
        .expect("youtube session");
    let session: YoutubeSession = serde_json::from_str(&secret).expect("session shape");
    let yt = YoutubeClient {
        http: &http,
        session: &session,
        now_ms: now(),
    };
    for kind in ["track", "playlist", "channel"] {
        match yt
            .search("rachmaninoff piano concerto", Some(kind), Some(10), None)
            .await
        {
            Ok(v) => println!(
                "catalog read: youtube {kind} search ok, {} items",
                n(&v["items"])
            ),
            Err(e) => println!(
                "catalog read: youtube {kind} search failed ({}: {})",
                e.code, e.message
            ),
        }
    }
    match yt.list_channel_playlists(&session.account_id, None).await {
        Ok(v) => println!(
            "catalog read: youtube own channel public playlists ok, {} items",
            n(&v["items"])
        ),
        Err(e) => println!(
            "catalog read: youtube own channel public playlists failed ({}: {})",
            e.code, e.message
        ),
    }
}

/// Approved one-off: create a private test playlist, edit it through the Rust path, read back
/// after every step, delete it, and confirm it is gone. Touches nothing else.
#[tokio::test]
#[ignore = "live: writes one private test playlist on the signed-in YouTube account"]
async fn live_youtube_test_playlist() {
    use burrata_provider_session::validate::YoutubeSession;
    use burrata_provider_session::youtube_playlists::YoutubeClient;
    use serde_json::{json, Value};
    const TITLE: &str = "Burrata test (delete me)";
    let dir = std::env::var("BURRATA_LIVE_DATA_DIR").expect("set BURRATA_LIVE_DATA_DIR");
    let text = std::fs::read_to_string(
        std::path::Path::new(&dir).join("managed-provider-session/session.json"),
    )
    .expect("saved session list");
    let state: PersistedSession = serde_json::from_str(&text).expect("session list");
    let secret = keyring::Entry::new(SERVICE, &format!("youtube:{}", state.session_id))
        .expect("entry")
        .get_password()
        .expect("youtube session");
    let session: YoutubeSession = serde_json::from_str(&secret).expect("session shape");
    let http = burrata_service::session_http::ReqwestHttp::new().expect("http client");
    let now = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    };
    let yt = || YoutubeClient {
        http: &http,
        session: &session,
        now_ms: now(),
    };
    let account = session.account_id.clone();
    let show = |step: &str, page: &Value| {
        let entries: Vec<String> = page["entries"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|e| format!("{}", e["trackId"].as_str().unwrap_or("?")))
                    .collect()
            })
            .unwrap_or_default();
        println!(
            "TESTPL {step}: title={:?} visibility={:?} canEdit={} total={} entries={entries:?}",
            page["playlist"]["title"],
            page["playlist"]["visibility"],
            page["playlist"]["canEdit"],
            page["total"]
        );
    };
    // Two real tracks to add.
    let found = yt()
        .search(
            "rachmaninoff piano concerto 2 adagio",
            Some("track"),
            Some(5),
            None,
        )
        .await
        .expect("search");
    let ids: Vec<String> = found["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["id"].as_str().map(str::to_owned))
        .take(2)
        .collect();
    assert_eq!(ids.len(), 2);
    // A leftover from an earlier attempt is reused (never a second one), found by exact title.
    let mut existing: Option<String> = None;
    let mut cursor: Option<String> = None;
    for _ in 0..20 {
        let page = yt()
            .list_playlists(cursor.as_deref())
            .await
            .expect("library");
        for item in page["items"].as_array().into_iter().flatten() {
            if item["title"] == TITLE && existing.is_none() {
                existing = item["id"].as_str().map(str::to_owned);
            }
        }
        cursor = page["nextCursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    let id = match existing {
        Some(id) => id,
        None => yt()
            .create_private_playlist(&account, TITLE)
            .await
            .expect("create")["playlistId"]
            .as_str()
            .unwrap()
            .to_owned(),
    };
    println!("TESTPL created (id length {})", id.len());
    let outcome = async {
        let p0 = yt().get_playlist(&id, None).await.map_err(|e| format!("{}: {}", e.code, e.message))?;
        show("after create", &p0);
        let entries0 = p0["entries"].as_array().cloned().unwrap_or_default();
        let add = json!([{"type":"add","trackId":ids[0]},{"type":"add","trackId":ids[1]}]);
        yt().apply_playlist_edits(&id, &entries0, add.as_array().unwrap()).await.map_err(|e| format!("add {}: {}", e.code, e.message))?;
        let p1 = yt().get_playlist(&id, None).await.map_err(|e| format!("{}: {}", e.code, e.message))?;
        show("after add 2", &p1);
        let e1 = p1["entries"].as_array().cloned().unwrap_or_default();
        if e1.len() == 2 {
            let mv = json!([{"type":"moveBefore","entryId":e1[1]["entryId"],"trackId":e1[1]["trackId"],"successorEntryId":e1[0]["entryId"]}]);
            yt().apply_playlist_edits(&id, &e1, mv.as_array().unwrap()).await.map_err(|e| format!("move {}: {}", e.code, e.message))?;
            let p2 = yt().get_playlist(&id, None).await.map_err(|e| format!("{}: {}", e.code, e.message))?;
            show("after move", &p2);
            let e2 = p2["entries"].as_array().cloned().unwrap_or_default();
            let rm = json!([{"type":"remove","entryId":e2[1]["entryId"],"trackId":e2[1]["trackId"]}]);
            yt().apply_playlist_edits(&id, &e2, rm.as_array().unwrap()).await.map_err(|e| format!("remove {}: {}", e.code, e.message))?;
            let p3 = yt().get_playlist(&id, None).await.map_err(|e| format!("{}: {}", e.code, e.message))?;
            show("after remove", &p3);
        }
        Ok::<(), String>(())
    }
    .await;
    if let Err(message) = &outcome {
        println!("TESTPL step failed: {message}");
    }
    let deleted = yt().delete_owned_playlist(&id, TITLE).await;
    println!(
        "TESTPL delete: {}",
        match &deleted {
            Ok(_) => "ok".to_owned(),
            Err(e) => format!("{}: {}", e.code, e.message),
        }
    );
    // Confirm it is gone from the library list.
    let mut cursor: Option<String> = None;
    let mut still_there = false;
    let mut pages = 0;
    loop {
        let page = yt()
            .list_playlists(cursor.as_deref())
            .await
            .expect("library");
        if page["items"]
            .as_array()
            .is_some_and(|a| a.iter().any(|i| i["id"] == id.as_str()))
        {
            still_there = true;
        }
        pages += 1;
        cursor = page["nextCursor"].as_str().map(str::to_owned);
        if cursor.is_none() || pages > 20 {
            break;
        }
    }
    println!("TESTPL library check: playlist present after delete = {still_there} ({pages} pages)");
    assert!(outcome.is_ok() && deleted.is_ok() && !still_there);
}
