use super::*;
use crate::device_sync::connections::{BuiltinConnections, ConnItem, ConnectionsHost, SignInHost};
use axum::{extract::Query, response::IntoResponse, routing::post, Json};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const USER_ID: &str = "11111111111111111111111111111111";
const SONG_ID: &str = "22222222222222222222222222222222";
const ALBUM_ID: &str = "33333333333333333333333333333333";
const ARTIST_ID: &str = "44444444444444444444444444444444";
const SERVER_ID: &str = "55555555555555555555555555555555";
const PNG_HEADER: &[u8] = b"\x89PNG\r\n\x1a\n";
const FIXTURE_PASSWORD: &str = "example-fixture-password";

fn assert_authenticated(headers: &HeaderMap) {
    let value = headers[header::AUTHORIZATION].to_str().unwrap();
    assert!(value.starts_with("MediaBrowser "));
    assert!(value.contains("Token=\"jellyfin-example-token\""));
}

fn song_item() -> serde_json::Value {
    json!({
        "Id": SONG_ID, "Type": "Audio", "MediaType": "Audio", "Name": "Fixture track",
        "Album": "Fixture album", "AlbumId": ALBUM_ID, "AlbumArtist": "Fixture artist",
        "Artists": ["Fixture artist"], "ArtistItems": [{"Id": ARTIST_ID, "Name": "Fixture artist"}],
        "RunTimeTicks": 1230000000_u64, "IndexNumber": 2, "ParentIndexNumber": 1,
        "ImageTags": {"Primary": "stale-song-cover"}
    })
}

fn jellyfin_upstream(album_removed: Arc<AtomicBool>) -> Router {
    Router::new()
        .route("/Users/AuthenticateByName", post(|headers: HeaderMap, Json(login): Json<serde_json::Value>| async move {
            assert_eq!(login, json!({"Username":"fixture-user", "Pw":FIXTURE_PASSWORD}));
            let auth = headers[header::AUTHORIZATION].to_str().unwrap();
            assert!(auth.contains("Client=\"Burrata\""));
            assert!(!auth.contains("Token="));
            Json(json!({"User":{"Id":USER_ID},"ServerId":SERVER_ID,"AccessToken":"jellyfin-example-token"}))
        }))
        .route("/Items", get(|headers: HeaderMap, Query(query): Query<HashMap<String, String>>| async move {
            assert_authenticated(&headers);
            assert_eq!(query["userId"], USER_ID);
            assert_eq!(query["includeItemTypes"], "Audio");
            assert_eq!(query["recursive"], "true");
            let items = match query["startIndex"].as_str() {
                "0" => vec![song_item()],
                "1" => Vec::new(),
                offset => panic!("Unexpected catalog offset {offset}"),
            };
            Json(json!({"Items": items, "TotalRecordCount": 1}))
        }))
        .route("/Items/{id}", get(move |AxumPath(id): AxumPath<String>, headers: HeaderMap, Query(query): Query<HashMap<String, String>>| async move {
            assert_authenticated(&headers);
            assert_eq!(query["userId"], USER_ID);
            let item = match id.as_str() {
                SONG_ID => {
                    let mut item = song_item();
                    if album_removed.load(Ordering::Relaxed) {
                        item.as_object_mut().unwrap().remove("AlbumId");
                    }
                    item
                }
                ALBUM_ID => json!({"Id": ALBUM_ID, "Type": "MusicAlbum", "ImageTags": {"Primary": "cover-tag"}}),
                _ => return StatusCode::NOT_FOUND.into_response(),
            };
            Json(item).into_response()
        }))
        .route("/Items/{id}/Images/Primary", get(|AxumPath(id): AxumPath<String>, headers: HeaderMap, Query(query): Query<HashMap<String, String>>| async move {
            assert_authenticated(&headers);
            assert_eq!(query["maxWidth"], "256");
            assert_eq!(query["maxHeight"], "256");
            match id.as_str() {
                SONG_ID => StatusCode::NOT_FOUND.into_response(),
                ALBUM_ID => ([(header::CONTENT_TYPE, "image/png")], PNG_HEADER).into_response(),
                _ => panic!("Unexpected cover ID {id}"),
            }
        }))
        .route("/Audio/{id}/stream", get(|AxumPath(id): AxumPath<String>, headers: HeaderMap, Query(query): Query<HashMap<String, String>>| async move {
            assert_authenticated(&headers);
            assert_eq!(id, SONG_ID);
            assert_eq!(query["static"], "true");
            let (content_range, bytes): (&str, &[u8]) = match headers[header::RANGE].to_str().unwrap() {
                "bytes=0-1" => ("bytes 0-1/10", b"01"),
                "bytes=3-5" => ("bytes 3-5/10", b"345"),
                range => panic!("Unexpected fixture range {range}"),
            };
            (StatusCode::PARTIAL_CONTENT, [
                (header::CONTENT_TYPE, "audio/flac"), (header::CONTENT_RANGE, content_range),
                (header::ACCEPT_RANGES, "bytes"),
            ], bytes)
        }))
}

async fn serve(router: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (base_url, server)
}

fn library_ids(store: &Store, source: Option<&str>) -> Vec<String> {
    let (tracks, total, _, _) = store
        .list_tracks_page_with_sort_state(
            "library",
            None,
            20,
            0,
            None,
            Some("sourceOrder"),
            None,
            None,
            None,
            None,
            source,
        )
        .unwrap();
    assert_eq!(tracks.len(), total);
    let mut ids = tracks.into_iter().map(|track| track.id).collect::<Vec<_>>();
    ids.sort();
    ids
}

#[tokio::test]
async fn jellyfin_refresh_publishes_scoped_library_and_plays_through_native_relay() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(
        burrata_providers::test_support::open_store(&root.path().join("library.sqlite")).unwrap(),
    );
    let album_removed = Arc::new(AtomicBool::new(false));
    let (endpoint, upstream) = serve(jellyfin_upstream(album_removed.clone())).await;
    let protocol = Protocol::Jellyfin;
    let service = Service::new_for(
        store.clone(),
        root.path(),
        protocol,
        Arc::new(MemoryServerSecrets::default()),
    );
    let client = jellyfin_client::Client::connect_with_device_id(
        &endpoint,
        "fixture-user",
        FIXTURE_PASSWORD.into(),
        &service.profile,
        env!("CARGO_PKG_VERSION"),
    )
    .await
    .unwrap();
    assert_eq!(client.account_identity(), format!("{SERVER_ID}:{USER_ID}"));
    let config = Configuration {
        api_key: false,
        endpoint,
        username: "fixture-user".into(),
        authenticated_account: Some(client.account_identity().to_owned()),
        visible: true,
        allow_fallback: false,
    };
    let account = config.account();
    store
        .set_json_preference(protocol.preference(), &json!(config))
        .unwrap();
    *service.configured_client.lock().await =
        Some((account.clone(), ServerClient::Jellyfin(client)));
    let (relay_base, relay) = serve(service.router()).await;
    service.set_base_url(relay_base.clone());

    // The same raw item and account identifiers under a different protocol
    // cannot attach themselves to Jellyfin's credentials or catalog state.
    let other_track = server_track(
        "subsonic",
        &account,
        &Song {
            id: SONG_ID.into(),
            title: "Other provider".into(),
            ..Song::default()
        },
    );
    store
        .replace_server_library_catalog(
            "subsonic",
            &account,
            "other-revision",
            &[other_track.clone()],
        )
        .unwrap();

    let status = service.refresh().await.unwrap();
    assert_eq!(status.track_count, 1);
    assert!(status.visible);
    let page = service.page("", 0, 10, None).unwrap();
    assert_eq!(page.total, 1);
    let track = &page.tracks[0];
    assert_eq!(
        track.id,
        format!("jellyfin:{account}.{}", URL_SAFE_NO_PAD.encode(SONG_ID))
    );
    assert_eq!(track.artist, "Fixture artist");
    assert_eq!(track.album.as_deref(), Some("Fixture album"));
    assert_eq!(track.provenance["serverArtistId"], ARTIST_ID);
    assert_eq!(track.provenance["serverAlbumId"], ALBUM_ID);
    assert_eq!(
        library_ids(&store, None),
        [track.id.clone(), other_track.id.clone()]
    );
    assert_eq!(library_ids(&store, Some("jellyfin")), [track.id.clone()]);
    assert!(library_ids(&store, Some("saved")).is_empty());
    for (kind, expected) in [("artist", "Fixture artist"), ("album", "Fixture album")] {
        let entities = store
            .list_library_entities_filtered(
                kind,
                None,
                "",
                Some("jellyfin"),
                None,
                "name",
                false,
                10,
                0,
                burrata_store::storage::library::ArtistGrouping::Individual,
            )
            .unwrap();
        assert_eq!(entities.total, 1);
        assert_eq!(entities.items[0].name, expected);
    }
    assert!(service
        .resolve(&other_track, &Settings::default())
        .await
        .is_err());
    assert_eq!(
        service.track_artwork(&track.id).await.unwrap(),
        Some(format!(
            "data:image/png;base64,{}",
            STANDARD.encode(PNG_HEADER)
        ))
    );
    album_removed.store(true, Ordering::Relaxed);
    assert!(service.track_artwork(&track.id).await.unwrap().is_none());
    album_removed.store(false, Ordering::Relaxed);

    let resolved = service.resolve(track, &Settings::default()).await.unwrap();
    assert_eq!(resolved.quality["provider"], "jellyfin");
    assert_eq!(resolved.duration, Some(123.0));
    assert!(resolved.source.headers.is_empty());
    let prefix = format!("{relay_base}/jellyfin-audio/");
    let token = resolved.source.input.strip_prefix(&prefix).unwrap();
    assert_eq!(service.leases.lock().unwrap()[token].id, SONG_ID);
    let response = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(&resolved.source.input)
        .header(header::RANGE, "bytes=3-5")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(response.headers()[header::CONTENT_RANGE], "bytes 3-5/10");
    assert_eq!(response.bytes().await.unwrap().as_ref(), b"345");

    assert!(service.fallback_track(track).is_none());
    service.preferences(true, true).await.unwrap();
    assert!(service.fallback_track(track).is_none());

    let playlist = store.create_collection("Keep Jellyfin track").unwrap();
    store
        .append_playlist_entries(&playlist.id, std::slice::from_ref(track))
        .unwrap();
    assert!(service.fallback_track(track).is_some());
    assert!(!service.preferences(false, true).await.unwrap().visible);
    assert_eq!(
        library_ids(&store, None),
        [track.id.clone(), other_track.id]
    );
    assert_eq!(library_ids(&store, Some("jellyfin")), [track.id.clone()]);
    let saved = store.list_tracks("collection", Some(&playlist.id)).unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].id, track.id);
    assert!(service.fallback_track(&saved[0]).is_some());
    assert!(service
        .resolve(&saved[0], &Settings::default())
        .await
        .is_ok());
    service.preferences(false, false).await.unwrap();
    assert!(service.fallback_track(&saved[0]).is_none());

    relay.abort();
    upstream.abort();
}

/// Playing an id that was never browsed or saved: the connected server supplies the track,
/// from its cached snapshot once there is one and from the server itself before that.
#[tokio::test]
async fn an_unsaved_jellyfin_id_resolves_from_the_server_then_the_cache() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(
        burrata_providers::test_support::open_store(&root.path().join("library.sqlite")).unwrap(),
    );
    let (endpoint, upstream) = serve(jellyfin_upstream(Arc::new(AtomicBool::new(false)))).await;
    let protocol = Protocol::Jellyfin;
    let service = Service::new_for(
        store.clone(),
        root.path(),
        protocol,
        Arc::new(MemoryServerSecrets::default()),
    );
    let client = jellyfin_client::Client::connect_with_device_id(
        &endpoint,
        "fixture-user",
        FIXTURE_PASSWORD.into(),
        &service.profile,
        env!("CARGO_PKG_VERSION"),
    )
    .await
    .unwrap();
    let config = Configuration {
        api_key: false,
        endpoint,
        username: "fixture-user".into(),
        authenticated_account: Some(client.account_identity().to_owned()),
        visible: true,
        allow_fallback: false,
    };
    let account = config.account();
    store
        .set_json_preference(protocol.preference(), &json!(config))
        .unwrap();
    *service.configured_client.lock().await =
        Some((account.clone(), ServerClient::Jellyfin(client)));
    let id = format!("jellyfin:{account}.{}", URL_SAFE_NO_PAD.encode(SONG_ID));

    // Nothing cached yet: read from the server.
    let from_server = service.catalog_track(&id).await.unwrap().expect("resolved");
    assert_eq!(from_server.id, id);
    assert_eq!(from_server.artist, "Fixture artist");
    // After a refresh the cached snapshot answers with the same track.
    service.refresh().await.unwrap();
    let from_cache = service.catalog_track(&id).await.unwrap().expect("cached");
    assert_eq!(from_cache.id, from_server.id);
    assert_eq!(from_cache.title, from_server.title);
    // Another account's or protocol's id is not this connection's.
    let other = format!(
        "jellyfin:{}.{}",
        "0".repeat(64),
        URL_SAFE_NO_PAD.encode(SONG_ID)
    );
    assert!(service.catalog_track(&other).await.unwrap().is_none());
    assert!(service
        .catalog_track(&id.replacen("jellyfin:", "subsonic:", 1))
        .await
        .unwrap()
        .is_none());
    upstream.abort();
}

#[derive(Default)]
struct JellyfinAuthCalls {
    password_logins: AtomicUsize,
    api_key_checks: AtomicUsize,
    key_requests: AtomicUsize,
}

/// A Jellyfin fixture that accepts `key` on its API-key routes, refuses
/// password logins, and (when `admin_token` is set) mints `minted_key` for
/// `Burrata <device>` via `/Auth/Keys`.
fn jellyfin_key_upstream(
    key: &'static str,
    admin_token: Option<&'static str>,
    minted_key: &'static str,
    device: &'static str,
    calls: Arc<JellyfinAuthCalls>,
) -> Router {
    fn token_auth(headers: &HeaderMap, token: &str) -> bool {
        headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| {
                value.starts_with("MediaBrowser ") && value.contains(&format!("Token=\"{token}\""))
            })
    }

    let app = format!("Burrata {device}");
    let get_keys = {
        let calls = calls.clone();
        let app = app.clone();
        move |headers: HeaderMap| {
            let calls = calls.clone();
            let app = app.clone();
            async move {
                calls.key_requests.fetch_add(1, Ordering::SeqCst);
                if !admin_token.is_some_and(|token| token_auth(&headers, token)) {
                    return StatusCode::FORBIDDEN.into_response();
                }
                Json(json!({
                    "Items": [{"AppName": app, "AccessToken": minted_key}]
                }))
                .into_response()
            }
        }
    };
    let post_key = {
        let calls = calls.clone();
        let app = app.clone();
        move |headers: HeaderMap, Query(query): Query<HashMap<String, String>>| {
            let calls = calls.clone();
            let app = app.clone();
            async move {
                calls.key_requests.fetch_add(1, Ordering::SeqCst);
                if !admin_token.is_some_and(|token| token_auth(&headers, token))
                    || query.get("app").map(String::as_str) != Some(app.as_str())
                {
                    return StatusCode::FORBIDDEN.into_response();
                }
                StatusCode::NO_CONTENT.into_response()
            }
        }
    };
    let users = {
        let calls = calls.clone();
        move |headers: HeaderMap| {
            let calls = calls.clone();
            async move {
                calls.api_key_checks.fetch_add(1, Ordering::SeqCst);
                if !token_auth(&headers, key) {
                    return StatusCode::UNAUTHORIZED.into_response();
                }
                Json(json!([{
                    "Id": USER_ID,
                    "Name": "fixture-user",
                    "Policy": {"IsAdministrator": true},
                }]))
                .into_response()
            }
        }
    };
    let password_login = {
        let calls = calls.clone();
        move || {
            let calls = calls.clone();
            async move {
                calls.password_logins.fetch_add(1, Ordering::SeqCst);
                (StatusCode::UNAUTHORIZED, "password login is not expected").into_response()
            }
        }
    };
    Router::new()
        .route("/Users", get(users))
        .route("/Users/AuthenticateByName", post(password_login))
        .route(
            "/System/Info/Public",
            get(|| async { Json(json!({"Id": SERVER_ID})) }),
        )
        .route(
            "/Items",
            get(
                move |headers: HeaderMap, Query(query): Query<HashMap<String, String>>| async move {
                    if !token_auth(&headers, key)
                        || query.get("userId").map(String::as_str) != Some(USER_ID)
                    {
                        return StatusCode::UNAUTHORIZED.into_response();
                    }
                    Json(json!({"Items": [], "TotalRecordCount": 0})).into_response()
                },
            ),
        )
        .route("/Auth/Keys", post(post_key).merge(get(get_keys)))
}

fn jellyfin_service(root: &std::path::Path) -> (Arc<Store>, Arc<Service>) {
    let store = Arc::new(
        burrata_providers::test_support::open_store(&root.join("library.sqlite")).unwrap(),
    );
    let service = Service::new_for(
        store.clone(),
        root,
        Protocol::Jellyfin,
        Arc::new(MemoryServerSecrets::default()),
    );
    (store, service)
}

fn builtin_connections(
    store: Arc<Store>,
    root: &std::path::Path,
    jellyfin: Arc<Service>,
) -> BuiltinConnections {
    let manager = Arc::new(
        burrata_providers::connections::ConnectionManager::with_keyring(
            store.clone(),
            burrata_providers::connections::MemoryCredentialStore::new(),
        ),
    );
    let subsonic = Service::new(
        store.clone(),
        root,
        Arc::new(MemoryServerSecrets::default()),
    );
    BuiltinConnections {
        store,
        manager,
        sign_ins: Some(Arc::new(MediaServerSignIns { subsonic, jellyfin })),
    }
}

#[tokio::test]
async fn jellyfin_sync_import_password_uses_password_login_and_exports_as_password() {
    let root = tempfile::tempdir().unwrap();
    let (store, service) = jellyfin_service(root.path());
    let (endpoint, upstream) = serve(jellyfin_upstream(Arc::new(AtomicBool::new(false)))).await;
    let builtin = builtin_connections(store, root.path(), service.clone());
    let item = ConnItem {
        provider: "jellyfin".into(),
        secret: FIXTURE_PASSWORD.into(),
        settings: json!({
            "endpoint": endpoint.clone(),
            "username": "fixture-user",
            "secretKind": "password",
        }),
    };
    assert!(item.is_password());
    assert!(!format!("{item:?}").contains(FIXTURE_PASSWORD));
    assert_eq!(builtin.import(item, "Phone", false).await, "copied");
    let status = service.status().unwrap();
    assert!(!status.uses_server_key);
    assert_eq!(status.username.as_deref(), Some("fixture-user"));
    let status_json = serde_json::to_string(&status).unwrap();
    assert!(!status_json.contains(FIXTURE_PASSWORD));
    assert!(!status_json.contains("jellyfin-example-token"));
    let exported = builtin.export().await;
    let jellyfin: Vec<_> = exported
        .iter()
        .filter(|item| item.provider == "jellyfin")
        .collect();
    assert_eq!(jellyfin.len(), 1);
    assert_eq!(jellyfin[0].secret, FIXTURE_PASSWORD);
    assert_eq!(jellyfin[0].settings["secretKind"], "password");
    assert_eq!(jellyfin[0].settings["endpoint"], endpoint.as_str());
    assert_eq!(jellyfin[0].settings["username"], "fixture-user");
    let again = ConnItem {
        provider: "jellyfin".into(),
        secret: "other-password".into(),
        settings: json!({
            "endpoint": endpoint.clone(),
            "username": "fixture-user",
            "secretKind": "password",
        }),
    };
    assert_eq!(builtin.import(again, "Phone", false).await, "kept-existing");
    assert_eq!(
        service.status().unwrap().username.as_deref(),
        Some("fixture-user")
    );
    upstream.abort();
}

#[tokio::test]
async fn jellyfin_sync_import_non_password_verifies_and_keeps_key_semantics() {
    let calls = Arc::new(JellyfinAuthCalls::default());
    let (endpoint, upstream) = serve(jellyfin_key_upstream(
        "fixture-api-key",
        None,
        "unused-minted-key",
        "Phone",
        calls.clone(),
    ))
    .await;
    let root = tempfile::tempdir().unwrap();
    let (store, service) = jellyfin_service(root.path());
    let builtin = builtin_connections(store, root.path(), service.clone());
    let item = ConnItem {
        provider: "jellyfin".into(),
        secret: "fixture-api-key".into(),
        settings: json!({"endpoint": endpoint.clone(), "secretKind": "token"}),
    };
    assert!(!item.is_password());
    assert_eq!(
        builtin.import(item, "Phone", false).await,
        "copied-with-note"
    );
    let status = service.status().unwrap();
    assert!(
        status.uses_server_key,
        "a non-password Jellyfin import must stay an API-key connection"
    );
    assert_eq!(status.username.as_deref(), Some("fixture-user"));
    assert_eq!(
        calls.password_logins.load(Ordering::SeqCst),
        0,
        "non-password imports must never use AuthenticateByName"
    );
    assert_eq!(calls.api_key_checks.load(Ordering::SeqCst), 1);
    assert_eq!(calls.key_requests.load(Ordering::SeqCst), 1);
    let status_json = serde_json::to_string(&status).unwrap();
    assert!(!status_json.contains("fixture-api-key"));
    assert!(!status_json.contains("unused-minted-key"));
    assert!(service.sync_export().is_none());
    assert!(builtin
        .sign_ins
        .as_ref()
        .is_some_and(|host| host.has("jellyfin")));
    assert!(builtin
        .export()
        .await
        .iter()
        .all(|item| item.provider != "jellyfin"));

    let incoming_password = ConnItem {
        provider: "jellyfin".into(),
        secret: "different-example-password".into(),
        settings: json!({
            "endpoint": endpoint.clone(),
            "username": "fixture-user",
            "secretKind": "password",
        }),
    };
    assert_eq!(
        builtin.import(incoming_password, "Phone", false).await,
        "kept-existing"
    );
    assert!(service.status().unwrap().uses_server_key);
    assert_eq!(calls.password_logins.load(Ordering::SeqCst), 0);
    upstream.abort();
}

#[tokio::test]
async fn jellyfin_sync_import_admin_token_mints_and_verifies_device_key() {
    let calls = Arc::new(JellyfinAuthCalls::default());
    let (endpoint, upstream) = serve(jellyfin_key_upstream(
        "minted-device-key",
        Some("admin-token"),
        "minted-device-key",
        "Phone",
        calls.clone(),
    ))
    .await;
    let root = tempfile::tempdir().unwrap();
    let (store, service) = jellyfin_service(root.path());
    let builtin = builtin_connections(store, root.path(), service.clone());
    let item = ConnItem {
        provider: "jellyfin".into(),
        secret: "admin-token".into(),
        settings: json!({"endpoint": endpoint.clone()}),
    };
    assert_eq!(builtin.import(item, "Phone", false).await, "created-key");
    let status = service.status().unwrap();
    assert!(status.uses_server_key);
    let status_json = serde_json::to_string(&status).unwrap();
    assert!(!status_json.contains("admin-token"));
    assert!(!status_json.contains("minted-device-key"));
    assert_eq!(calls.password_logins.load(Ordering::SeqCst), 0);
    assert_eq!(calls.api_key_checks.load(Ordering::SeqCst), 1);
    assert_eq!(calls.key_requests.load(Ordering::SeqCst), 2);
    assert!(service.sync_export().is_none());
    assert!(builtin
        .export()
        .await
        .iter()
        .all(|item| item.provider != "jellyfin"));
    upstream.abort();
}

#[tokio::test]
async fn jellyfin_sync_import_rejected_key_fails_without_password_fallback() {
    let calls = Arc::new(JellyfinAuthCalls::default());
    let (endpoint, upstream) = serve(jellyfin_key_upstream(
        "accepted-key",
        None,
        "unused-minted-key",
        "Phone",
        calls.clone(),
    ))
    .await;
    let root = tempfile::tempdir().unwrap();
    let (store, service) = jellyfin_service(root.path());
    let builtin = builtin_connections(store, root.path(), service.clone());
    let item = ConnItem {
        provider: "jellyfin".into(),
        secret: "revoked-key".into(),
        settings: json!({"endpoint": endpoint.clone()}),
    };
    let outcome = builtin.import(item, "Phone", false).await;
    assert_eq!(outcome, "failed");
    assert!(!outcome.contains("revoked-key"));
    assert_eq!(calls.password_logins.load(Ordering::SeqCst), 0);
    assert_eq!(calls.key_requests.load(Ordering::SeqCst), 1);
    assert_eq!(calls.api_key_checks.load(Ordering::SeqCst), 1);
    assert!(!service.sync_has());
    assert!(service.sync_export().is_none());
    let status_json = serde_json::to_string(&service.status().unwrap()).unwrap();
    assert!(!status_json.contains("revoked-key"));
    upstream.abort();
}

#[tokio::test]
async fn slskd_and_lidarr_imports_preserve_unrelated_local_configuration() {
    let root = tempfile::tempdir().unwrap();
    let (store, service) = jellyfin_service(root.path());
    let builtin = builtin_connections(store.clone(), root.path(), service);
    // Local credentials have no pending import, even when the same key is offered.
    builtin
        .manager
        .set_credential("slskd", "stored-secret", false)
        .unwrap();
    builtin
        .manager
        .set_credential("lidarr", "stored-lidarr", false)
        .unwrap();
    assert!(builtin
        .manager
        .settings()
        .unwrap()
        .slskd
        .base_url
        .is_empty());
    let slskd = ConnItem {
        provider: "slskd".into(),
        secret: "other-secret".into(),
        settings: json!({"baseUrl": "http://slskd.example:5030"}),
    };
    assert_eq!(builtin.import(slskd, "Phone", false).await, "kept-existing");
    let settings = builtin.manager.settings().unwrap();
    assert!(settings.slskd.base_url.is_empty());
    assert!(!settings.slskd.enabled);
    assert_eq!(
        builtin.manager.credential("slskd").unwrap().as_deref(),
        Some("stored-secret"),
        "the user's credential is not replaced"
    );
    let lidarr = ConnItem {
        provider: "lidarr".into(),
        secret: "stored-lidarr".into(),
        settings: json!({"url": "http://lidarr.example:8686"}),
    };
    assert_eq!(
        builtin.import(lidarr, "Phone", false).await,
        "kept-existing"
    );
    let saved = crate::connectors::load_settings(&store).unwrap();
    assert!(saved.lidarr.url.is_empty());
    assert!(!saved.lidarr.enabled);
    // Another server cannot claim the credential either.
    let again = ConnItem {
        provider: "slskd".into(),
        secret: "x".into(),
        settings: json!({"baseUrl": "http://elsewhere.example"}),
    };
    assert_eq!(builtin.import(again, "Phone", false).await, "kept-existing");
}

#[tokio::test]
async fn lidarr_import_recovers_only_the_original_endpoint() {
    let root = tempfile::tempdir().unwrap();
    let (store, service) = jellyfin_service(root.path());
    let builtin = builtin_connections(store.clone(), root.path(), service);
    let original = ConnItem {
        provider: "lidarr".into(),
        secret: "fixture-key".into(),
        settings: json!({"url":"http://original.example"}),
    };
    store
        .set_json_preference("libraryConnectors.v1", &json!("invalid"))
        .unwrap();
    assert_eq!(
        builtin.import(original.clone(), "Phone", false).await,
        "failed"
    );
    crate::connectors::save_settings(&store, &Default::default()).unwrap();
    let mut other = original.clone();
    other.settings = json!({"url":"http://other.example"});
    assert_eq!(builtin.import(other, "Phone", false).await, "kept-existing");
    assert!(crate::connectors::load_settings(&store)
        .unwrap()
        .lidarr
        .url
        .is_empty());
    assert_eq!(
        builtin.import(original.clone(), "Phone", false).await,
        "copied"
    );
    assert_eq!(
        crate::connectors::load_settings(&store).unwrap().lidarr.url,
        "http://original.example"
    );
    crate::connectors::save_settings(&store, &Default::default()).unwrap();
    assert_eq!(
        builtin.import(original, "Phone", false).await,
        "kept-existing"
    );
}
