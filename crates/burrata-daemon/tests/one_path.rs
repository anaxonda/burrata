//! Dual-path check, service side (see `src/lib/dual-path.test.ts` for the web
//! transport side). The UI requests in `data/ui-requests.json` are sent for a
//! library track, a catalog-only track, a radio song and a local file through
//! (1) the HTTP route, with nulls dropped as the web transport does, and (2)
//! the in-process call the desktop command makes: its typed arguments
//! serialised back to JSON. The service must answer both alike.
use burrata_core::models::Track;
use burrata_daemon::{service::PERMISSIONS_KEY, start, DaemonConfig, RunningDaemon};
use serde_json::{json, Value};

const FIXTURES: &str = include_str!("../../burrata-service/data/ui-requests.json");

struct Side {
    _dir: tempfile::TempDir,
    daemon: RunningDaemon,
    playlist: String,
}

impl Side {
    async fn start(library: &Track) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut config = DaemonConfig::new(dir.path().join("data"));
        config.start_playback = false;
        // Each side keeps its credentials in its own memory, never in the OS keyring.
        config.use_memory_credentials();
        let daemon = start(config).await.unwrap();
        let store = &daemon.service.ctx.store;
        store
            .set_json_preference(
                PERMISSIONS_KEY,
                &json!({"read":true,"control":true,"manage":true}),
            )
            .unwrap();
        // Downloads settings the watch tools require.
        let mut settings = store.settings().unwrap();
        settings.soulseek_wait_for_source = true;
        settings.music_directory = dir.path().join("music").to_string_lossy().into_owned();
        store.save_settings(&settings).unwrap();
        store.save_track(library).unwrap();
        let playlist = store.create_collection("Fixture playlist").unwrap().id;
        Self {
            _dir: dir,
            daemon,
            playlist,
        }
    }

    async fn http(&self, tool: &str, args: Value) -> Value {
        let response = reqwest::Client::new()
            .post(format!("http://{}/v1/call", self.daemon.addr))
            .bearer_auth(&self.daemon.tokens.full)
            .json(&json!({"name":tool,"arguments":args}))
            .send()
            .await
            .unwrap();
        let body: Value = response.json().await.unwrap();
        if body["isError"] == json!(true) {
            json!({"error": body["structuredContent"]["error"]["code"]})
        } else {
            body["structuredContent"]["result"].clone()
        }
    }

    async fn in_process(&self, tool: &str, args: Value) -> Value {
        match burrata_service::handlers::call(&self.daemon.service.ctx, tool, args).await {
            Ok(value) => value,
            Err(error) => json!({"error": error.code.as_str()}),
        }
    }
}

fn expand(value: &Value, track: &Value, candidate: &Value, playlist: &str) -> Value {
    match value {
        Value::String(s) if s == "$track" => track.clone(),
        Value::String(s) if s == "$candidate" => candidate.clone(),
        Value::String(s) if s == "$playlist" => json!(playlist),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|v| expand(v, track, candidate, playlist))
                .collect(),
        ),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), expand(v, track, candidate, playlist)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn without_nulls(args: &Value) -> Value {
    Value::Object(
        args.as_object()
            .unwrap()
            .iter()
            .filter(|(_, v)| !v.is_null())
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    )
}

/// What the desktop command passes: its typed `Track` serialised again.
fn desktop_args(args: &Value) -> Value {
    let mut args = args.clone();
    if let Some(track) = args.get_mut("track") {
        let typed: Track = serde_json::from_value(track.clone()).expect("fixture track parses");
        *track = serde_json::to_value(typed).unwrap();
        // The fixture leaves optional fields out; the typed round trip must not turn
        // those into explicit nulls, which `update_track` reads as "clear the field".
        if let Some(fields) = track.as_object_mut() {
            fields.retain(|_, v| !v.is_null());
        }
    }
    args
}

/// Ids and timestamps differ between two stores; everything else must match.
fn normalise(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for key in ["id", "bookmarkId", "playlistId"] {
                if map
                    .get(key)
                    .is_some_and(|v| v.as_str().is_some_and(|s| s.len() >= 32))
                {
                    map.insert(key.into(), json!("<generated>"));
                }
            }
            // A time in seconds, counted from when each side was asked.
            if map.get("nextCheck").is_some_and(Value::is_number) {
                map.insert("nextCheck".into(), json!("<time>"));
            }
            map.values_mut().for_each(normalise);
        }
        Value::Array(items) => items.iter_mut().for_each(normalise),
        Value::String(text) if chrono::DateTime::parse_from_rfc3339(text).is_ok() => {
            *value = json!("<time>");
        }
        _ => {}
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn ui_requests_reach_the_service_alike_through_http_and_in_process() {
    // The fixture radio song must not reach the live catalog: both paths save it as given.
    std::env::set_var("BURRATA_NO_RADIO_RESOLUTION", "1");
    let fixtures: Value = serde_json::from_str(FIXTURES).unwrap();
    let tracks = fixtures["tracks"].as_object().unwrap();
    let library: Track = serde_json::from_value(tracks["library"].clone()).unwrap();
    let candidate = &fixtures["candidate"];
    let (web, desktop) = (Side::start(&library).await, Side::start(&library).await);
    let mut checked = 0;
    for (command, entry) in fixtures["commands"].as_object().unwrap() {
        // Commands that reach a provider over the network are covered by the web-transport test only.
        if entry["network"] == json!(true) {
            continue;
        }
        let tool = entry["tool"].as_str().unwrap();
        let kinds: Vec<(&str, Value)> = if entry["perTrack"] == json!(true) {
            tracks
                .iter()
                .map(|(k, v)| (k.as_str(), v.clone()))
                .collect()
        } else {
            vec![("-", Value::Null)]
        };
        for (kind, track) in kinds {
            // Saving a radio song resolves it against online catalogs, so two stores can
            // legitimately pick different catalog ids; the other kinds pin the arguments.
            if kind == "radio" && command == "save_library_tracks" {
                continue;
            }
            let mut over_http = web
                .http(
                    tool,
                    without_nulls(&expand(&entry["args"], &track, candidate, &web.playlist)),
                )
                .await;
            let mut in_process = desktop
                .in_process(
                    tool,
                    desktop_args(&expand(
                        &entry["args"],
                        &track,
                        candidate,
                        &desktop.playlist,
                    )),
                )
                .await;
            if tool == "save_connections" {
                // Revisions belong to individual managers. Check each against
                // its own store before comparing the two responses.
                for (side, result) in [(&web, &mut over_http), (&desktop, &mut in_process)] {
                    let (_, revision) = side
                        .daemon
                        .service
                        .ctx
                        .connections
                        .settings_with_revision()
                        .unwrap();
                    uuid::Uuid::parse_str(&revision).unwrap();
                    assert_eq!(result["aiRevision"], revision);
                    result["aiRevision"] = json!("<revision>");
                }
            }
            normalise(&mut over_http);
            normalise(&mut in_process);
            // A command may be expected to refuse (a precondition of the fixture store): both paths must refuse alike.
            if entry["expectError"] != json!(true) {
                assert!(
                    over_http.get("error").is_none(),
                    "{command} ({kind}) failed over HTTP: {over_http}"
                );
            }
            assert_eq!(over_http, in_process, "{command} ({kind})");
            checked += 1;
        }
    }
    assert!(checked >= 21, "{checked}");
    // The playlist edits must have left the same entries behind.
    let entries = |side: &Side| -> Vec<String> {
        side.daemon
            .service
            .ctx
            .store
            .list_tracks("collection", Some(&side.playlist))
            .unwrap()
            .into_iter()
            .map(|t| t.id)
            .collect()
    };
    let (via_http, via_desktop) = (entries(&web), entries(&desktop));
    assert_eq!(via_http, via_desktop);
    assert!(via_http.len() >= 4, "{via_http:?}");
    web.daemon.shutdown().await;
    desktop.daemon.shutdown().await;
}
