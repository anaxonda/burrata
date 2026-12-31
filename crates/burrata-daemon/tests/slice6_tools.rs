//! Slice 6 of the API gap audit (item 69): lyrics, transcript, loudness,
//! waveform, selected analysis and track detections on the headless daemon.
//! Nothing here reaches the network or needs ffmpeg: lyrics follow native
//! playback (off in these tests), and analysis is exercised through dry runs,
//! validation and the failure path of jobs on assets that do not exist.
use burrata_core::models::Track;
use burrata_daemon::{service::PERMISSIONS_KEY, start, DaemonConfig, RunningDaemon};
use serde_json::{json, Value};
use std::time::Duration;

const READ_TOOLS: &[&str] = &[
    "get_lyrics",
    "search_lyric_candidates",
    "get_youtube_transcript",
    "get_loudness_analysis_status",
    "get_waveform_analysis",
    "get_selected_analysis",
    "get_track_detections",
];
const CONTROL_TOOLS: &[&str] = &[
    "select_lyric_candidate",
    "translate_lyrics",
    "cancel_loudness_analysis",
    "cancel_waveform_analysis",
    "cancel_selected_analysis",
];
const MANAGE_TOOLS: &[&str] = &[
    "detect_beat_again",
    "export_lyrics",
    "start_loudness_analysis",
    "start_waveform_analysis",
    "start_selected_analysis",
    "apply_selected_analysis",
    "set_track_detection_enabled",
    "review_recognition",
];

struct Harness {
    dir: tempfile::TempDir,
    daemon: RunningDaemon,
    client: reqwest::Client,
    base: String,
}

impl Harness {
    async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut config = DaemonConfig::new(dir.path().join("data"));
        config.use_memory_credentials();
        config.start_playback = false;
        let daemon = start(config).await.unwrap();
        daemon
            .service
            .ctx
            .store
            .set_json_preference(
                PERMISSIONS_KEY,
                &json!({"read":true,"control":true,"manage":true}),
            )
            .unwrap();
        let base = format!("http://{}", daemon.addr);
        Self {
            dir,
            daemon,
            client: reqwest::Client::new(),
            base,
        }
    }

    fn store(&self) -> &burrata_store::storage::Store {
        &self.daemon.service.ctx.store
    }

    fn save_track(&self, id: &str) -> Track {
        let track = Track {
            id: format!("youtube:{id}vid"),
            provider: "youtube".into(),
            provider_id: format!("{id}vid"),
            source_url: format!("https://example.test/{id}"),
            title: "Fixture Song".into(),
            artist: "Fixture Artist".into(),
            duration_seconds: Some(200.0),
            ..Default::default()
        };
        self.store().save_track(&track).unwrap();
        track
    }

    async fn call_body(&self, token: &str, body: Value) -> Result<Value, String> {
        let response = self
            .client
            .post(format!("{}/v1/call", self.base))
            .bearer_auth(token)
            .json(&body)
            .send()
            .await
            .unwrap();
        let body: Value = response.json().await.unwrap();
        if body["isError"] == json!(true) {
            Err(body["structuredContent"]["error"]["code"]
                .as_str()
                .unwrap()
                .to_owned())
        } else {
            Ok(body["structuredContent"]["result"].clone())
        }
    }

    async fn full(&self, name: &str, arguments: Value) -> Result<Value, String> {
        let token = self.daemon.tokens.full.clone();
        self.call_body(&token, json!({"name":name,"arguments":arguments}))
            .await
    }

    async fn read_only(&self, name: &str, arguments: Value) -> Result<Value, String> {
        let token = self.daemon.tokens.read_only.clone();
        self.call_body(&token, json!({"name":name,"arguments":arguments}))
            .await
    }

    async fn dry(&self, name: &str, arguments: Value) -> Result<Value, String> {
        let token = self.daemon.tokens.full.clone();
        self.call_body(
            &token,
            json!({"name":name,"arguments":arguments,"dryRun":true}),
        )
        .await
    }
}

#[tokio::test]
async fn detect_again_previews_then_clears_a_stopped_stream_immediately() {
    let h = Harness::start().await;
    let track = h.save_track("detect");
    let args = json!({"trackId":track.id});
    h.full(
        "set_beat_correction",
        json!({"track":track,"referenceMs":150,"periodMs":500}),
    )
    .await
    .unwrap();
    let audio = burrata_core::analysis_model::AnalysisResource::Stream {
        recording_id: track.id,
        provider: track.provider.clone(),
        source_identity_sha256: burrata_core::analysis_model::stream_source_identity_digest(
            &track.provider,
            &track.provider_id,
        )
        .unwrap(),
        audio_variant_sha256: None,
        playback_only: false,
    };
    assert_eq!(
        h.dry("detect_beat_again", args.clone()).await.unwrap()["dryRun"],
        true
    );
    assert_eq!(h.store().beat_clock(&audio), None);
    assert_eq!(
        h.full("get_beat_correction", args.clone()).await.unwrap()["correction"]["referenceMs"],
        150.0
    );
    for _ in 0..2 {
        assert_eq!(
            h.full("detect_beat_again", args.clone()).await.unwrap()["status"],
            "The beat is detected the next time it plays."
        );
        assert!(h.store().beat_clock(&audio).is_some());
        assert!(h.full("get_beat_correction", args.clone()).await.unwrap()["correction"].is_null());
    }
}

#[tokio::test]
async fn a_catalog_song_without_audio_clears_only_its_own_tap() {
    let h = Harness::start().await;
    let track = Track {
        provider: "beatport".into(),
        provider_id: "1".into(),
        id: "beatport:1".into(),
        ..h.save_track("catalog")
    };
    h.store().save_track(&track).unwrap();
    let args = json!({"track": track});
    h.full(
        "set_beat_correction",
        json!({"track":track,"referenceMs":150,"periodMs":500}),
    )
    .await
    .unwrap();
    assert_eq!(
        h.full("detect_beat_again", args.clone()).await.unwrap()["status"],
        "The beat is detected the next time it plays."
    );
    assert!(h.full("get_beat_correction", args).await.unwrap()["correction"].is_null());
}

#[tokio::test]
async fn reset_refuses_conflicting_files_and_only_removes_the_selected_offline_tap() {
    let h = Harness::start().await;
    let song = h.save_track("two");
    let file = |id: &str| {
        let path = h.dir.path().join(format!("{id}.flac"));
        std::fs::write(&path, id.as_bytes()).unwrap();
        let track = Track {
            asset_id: Some(id.into()),
            ..song.clone()
        };
        let asset = serde_json::from_value(json!({
            "id":id, "recordingId":song.id, "path":path,
            "hash":burrata_core::file_identity::hash_file(&path).unwrap(),
            "sourceCodec":"flac", "finalCodec":"flac", "processing":"fixture", "track":track,
            "sizeBytes":id.len(),
        }))
        .unwrap();
        h.store().save_asset(&asset).unwrap();
        track
    };
    let (a, b) = (file("first"), file("second"));
    for (track, at) in [(&a, 100), (&b, 200)] {
        h.full(
            "set_beat_correction",
            json!({"track":track,"referenceMs":at,"periodMs":500}),
        )
        .await
        .unwrap();
    }
    let read = |track: &Track| h.full("get_beat_correction", json!({"track":track}));
    assert_eq!(read(&a).await.unwrap()["correction"]["referenceMs"], 100.0);
    assert_eq!(read(&b).await.unwrap()["correction"]["referenceMs"], 200.0);
    assert!(h
        .full("detect_beat_again", json!({"track":a,"assetId":"second"}))
        .await
        .is_err());
    assert_eq!(read(&a).await.unwrap()["correction"]["referenceMs"], 100.0);
    assert_eq!(read(&b).await.unwrap()["correction"]["referenceMs"], 200.0);
    let peer = Harness::start().await;
    let sync = || {
        let page = h.store().beat_sync_page("peer", "").unwrap();
        peer.store().beat_sync_apply("owner", &page).unwrap();
    };
    let key_a = burrata_service::shared::beat_correction_key(h.store(), &a).unwrap();
    let key_b = burrata_service::shared::beat_correction_key(h.store(), &b).unwrap();
    sync();
    assert!(peer.store().beat_correction(&key_b).unwrap().is_some());
    let path = h.dir.path().join("second.flac");
    let offline = h.dir.path().join("offline");
    std::fs::rename(&path, &offline).unwrap();
    assert_eq!(
        h.full("detect_beat_again", json!({"track":b,"assetId":"second"}))
            .await
            .unwrap()["status"],
        "The beat is detected the next time it plays."
    );
    std::fs::rename(&offline, &path).unwrap();
    assert_eq!(read(&a).await.unwrap()["correction"]["referenceMs"], 100.0);
    assert!(read(&b).await.unwrap()["correction"].is_null());
    sync();
    assert!(peer.store().beat_correction(&key_a).unwrap().is_some());
    assert!(peer.store().beat_correction(&key_b).unwrap().is_none());
}

fn no_paths(value: &Value, harness: &Harness) {
    let text = value.to_string();
    let root = harness.dir.path().to_string_lossy().into_owned();
    assert!(!text.contains(&root), "host path leaked: {text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn every_tool_is_listed_and_tiered() {
    let h = Harness::start().await;
    let listing: Value = h
        .client
        .get(format!("{}/v1/tools", h.base))
        .bearer_auth(&h.daemon.tokens.full)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let names: Vec<&str> = listing["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for tool in READ_TOOLS.iter().chain(CONTROL_TOOLS).chain(MANAGE_TOOLS) {
        assert!(names.contains(tool), "{tool} is not listed");
    }
    // The read-only token reaches read tools only.
    for tool in CONTROL_TOOLS.iter().chain(MANAGE_TOOLS) {
        assert_eq!(
            h.read_only(tool, json!({})).await.unwrap_err(),
            "TOKEN_SCOPE_DENIED",
            "{tool}"
        );
    }
    assert_ne!(
        h.read_only("get_loudness_analysis_status", json!({"jobId":"x"}))
            .await
            .unwrap_err(),
        "TOKEN_SCOPE_DENIED"
    );
    // The user's own permission tiers apply to the full token too.
    h.store()
        .set_json_preference(
            PERMISSIONS_KEY,
            &json!({"read":true,"control":false,"manage":false}),
        )
        .unwrap();
    for tool in MANAGE_TOOLS {
        assert_eq!(
            h.full(tool, json!({})).await.unwrap_err(),
            "PERMISSION_DENIED",
            "{tool}"
        );
    }
    for tool in CONTROL_TOOLS {
        assert_eq!(
            h.full(tool, json!({})).await.unwrap_err(),
            "PERMISSION_DENIED",
            "{tool}"
        );
    }
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn lyrics_need_native_playback_and_validate_arguments() {
    let h = Harness::start().await;
    for tool in ["get_lyrics", "search_lyric_candidates"] {
        assert_eq!(
            h.full(tool, json!({})).await.unwrap_err(),
            "UNSUPPORTED",
            "{tool}"
        );
    }
    assert_eq!(
        h.full("select_lyric_candidate", json!({"scopeId":"s"}))
            .await
            .unwrap_err(),
        "INVALID_ARGUMENT"
    );
    assert_eq!(
        h.full(
            "select_lyric_candidate",
            json!({"scopeId":"s","candidateId":"c"})
        )
        .await
        .unwrap_err(),
        "UNSUPPORTED"
    );
    assert_eq!(
        h.full("translate_lyrics", json!({"sourceHash":"h","lineStart":1}))
            .await
            .unwrap_err(),
        "UNSUPPORTED"
    );
    assert_eq!(
        h.full("export_lyrics", json!({"mode":"pdf"}))
            .await
            .unwrap_err(),
        "INVALID_ARGUMENT"
    );
    assert_eq!(
        h.dry("export_lyrics", json!({"mode":"embed"}))
            .await
            .unwrap_err(),
        "INVALID_ARGUMENT"
    );
    assert_eq!(
        h.full("get_youtube_transcript", json!({"videoId":"abc"}))
            .await
            .unwrap_err(),
        "UNSUPPORTED"
    );
    assert_eq!(
        h.full("get_youtube_transcript", json!({}))
            .await
            .unwrap_err(),
        "INVALID_ARGUMENT"
    );
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn loudness_validates_previews_and_reports_job_failure() {
    let h = Harness::start().await;
    let dry = h
        .dry("start_loudness_analysis", json!({"assetIds":["a1","a2"]}))
        .await
        .unwrap();
    assert_eq!(dry["dryRun"], true);
    assert_eq!(dry["planned"]["assets"], 2);
    // Album analysis needs 2+ tracks and zero gaps.
    for args in [
        json!({"assetIds":["a1"],"interTrackGapsSeconds":[]}),
        json!({"assetIds":["a1","a2"],"interTrackGapsSeconds":[1.5]}),
        json!({"assetIds":[]}),
        json!({"assetIds":["a1","a1"]}),
    ] {
        assert_eq!(
            h.dry("start_loudness_analysis", args.clone())
                .await
                .unwrap_err(),
            "INVALID_ARGUMENT",
            "{args}"
        );
    }
    assert_eq!(
        h.full("get_loudness_analysis_status", json!({"jobId":"nope"}))
            .await
            .unwrap_err(),
        "NOT_FOUND"
    );
    // A real start on an asset that is not registered ends as a failed job.
    let started = h
        .full(
            "start_loudness_analysis",
            json!({"assetIds":["missing-asset"]}),
        )
        .await
        .unwrap();
    let job = started["jobId"].as_str().unwrap().to_owned();
    let mut status = Value::Null;
    for _ in 0..100 {
        status = h
            .full("get_loudness_analysis_status", json!({"jobId":job}))
            .await
            .unwrap();
        if !matches!(status["status"].as_str(), Some("queued" | "running")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(status["status"], "failed", "{status}");
    no_paths(&status, &h);
    // Cancelling a finished job is a harmless no-op.
    let again = h
        .full("cancel_loudness_analysis", json!({"jobId":job}))
        .await
        .unwrap();
    assert_eq!(again["cancelled"], false);
    assert_eq!(again["status"], "failed");
    assert_eq!(
        h.full("cancel_loudness_analysis", json!({"jobId":"nope"}))
            .await
            .unwrap_err(),
        "NOT_FOUND"
    );
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn waveform_and_selected_analysis_validate_and_preview() {
    let h = Harness::start().await;
    for args in [
        json!({"assetId":"a1","binCount":0}),
        json!({"assetId":"a1","binCount":5000}),
        json!({"binCount":10}),
    ] {
        assert_eq!(
            h.dry("start_waveform_analysis", args.clone())
                .await
                .unwrap_err(),
            "INVALID_ARGUMENT",
            "{args}"
        );
    }
    // An unregistered asset has no hash to bind to.
    assert_eq!(
        h.dry(
            "start_waveform_analysis",
            json!({"assetId":"a1","binCount":64})
        )
        .await
        .unwrap_err(),
        "NOT_FOUND"
    );
    let dry = h
        .dry(
            "start_waveform_analysis",
            json!({"assetId":"a1","binCount":64,"expectedHash":"h"}),
        )
        .await
        .unwrap();
    assert_eq!(dry["planned"]["binCount"], 64);
    assert_eq!(
        h.full("get_waveform_analysis", json!({"jobId":"nope"}))
            .await
            .unwrap_err(),
        "NOT_FOUND"
    );
    assert_eq!(
        h.full("cancel_waveform_analysis", json!({"jobId":"nope"}))
            .await
            .unwrap_err(),
        "NOT_FOUND"
    );

    let dry = h
        .dry(
            "start_selected_analysis",
            json!({"kind":"asset","ids":["a1"],"fields":["bpm","key"]}),
        )
        .await
        .unwrap();
    assert_eq!(dry["planned"]["items"], 1);
    for args in [
        json!({"kind":"disk","ids":["a1"],"fields":["bpm"]}),
        json!({"kind":"asset","ids":["a1"],"fields":["tempo"]}),
        json!({"kind":"asset","ids":["a1"],"fields":[]}),
        json!({"kind":"asset","ids":[],"fields":["bpm"]}),
    ] {
        assert_eq!(
            h.dry("start_selected_analysis", args.clone())
                .await
                .unwrap_err(),
            "INVALID_ARGUMENT",
            "{args}"
        );
    }
    // Stream analysis needs native playback.
    assert_eq!(
        h.full(
            "start_selected_analysis",
            json!({"kind":"stream","ids":["t1"],"fields":["bpm"]})
        )
        .await
        .unwrap_err(),
        "UNSUPPORTED"
    );
    assert_eq!(
        h.full(
            "get_selected_analysis",
            json!({"kind":"asset","jobId":"nope"})
        )
        .await
        .unwrap_err(),
        "NOT_FOUND"
    );
    assert_eq!(
        h.dry(
            "apply_selected_analysis",
            json!({"kind":"asset","jobId":"nope","id":"a1","fields":["bpm"]})
        )
        .await
        .unwrap_err(),
        "NOT_FOUND"
    );
    assert_eq!(
        h.full(
            "apply_selected_analysis",
            json!({"kind":"asset","jobId":"nope","id":"a1","fields":["bpm"],"policies":{"bpm":"overwrite"}})
        )
        .await
        .unwrap_err(),
        "INVALID_ARGUMENT"
    );
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn detections_read_toggle_and_preview() {
    let h = Harness::start().await;
    let track = h.save_track("det1");
    // Nothing is playing, so a track id is required.
    assert_eq!(
        h.full("get_track_detections", json!({})).await.unwrap_err(),
        "INVALID_ARGUMENT"
    );
    assert_eq!(
        h.full("get_track_detections", json!({"trackId":"youtube:nope"}))
            .await
            .unwrap_err(),
        "NOT_FOUND"
    );
    let before = h
        .full("get_track_detections", json!({"trackId":track.id}))
        .await
        .unwrap();
    let was = before["enabled"].as_bool().unwrap();
    assert!(before["resourceKey"].is_string());
    let dry = h
        .dry(
            "set_track_detection_enabled",
            json!({"trackId":track.id,"enabled":!was}),
        )
        .await
        .unwrap();
    assert_eq!(dry["planned"], json!({"from":was,"to":!was}));
    assert_eq!(
        h.full("get_track_detections", json!({"trackId":track.id}))
            .await
            .unwrap()["enabled"],
        was,
        "dry run changes nothing"
    );
    let after = h
        .full(
            "set_track_detection_enabled",
            json!({"trackId":track.id,"enabled":!was}),
        )
        .await
        .unwrap();
    assert_eq!(after["enabled"], !was);
    assert_eq!(
        h.full("set_track_detection_enabled", json!({"trackId":track.id}))
            .await
            .unwrap_err(),
        "INVALID_ARGUMENT"
    );
    no_paths(&after, &h);
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn recognition_review_previews_and_refuses_without_a_review() {
    let h = Harness::start().await;
    let dry = h
        .dry(
            "review_recognition",
            json!({"assetId":"a1","fieldKeys":["title"]}),
        )
        .await
        .unwrap();
    assert_eq!(dry["dryRun"], true);
    assert_eq!(
        h.full(
            "review_recognition",
            json!({"assetId":"a1","fieldKeys":["title"]})
        )
        .await
        .unwrap_err(),
        "NOT_FOUND"
    );
    assert_eq!(
        h.full("review_recognition", json!({"assetId":"a1"}))
            .await
            .unwrap_err(),
        "INVALID_ARGUMENT"
    );
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn dictionaries_are_looked_up_previewed_and_removed_on_the_host() {
    let h = Harness::start().await;
    let list = h.read_only("list_dictionaries", json!({})).await.unwrap();
    no_paths(&list, &h);
    assert_eq!(
        (&list["total"], &list["hasMore"]),
        (&json!(27), &json!(false))
    );
    let list = list["items"].as_array().unwrap();
    assert_eq!(list.len(), 27);
    assert!(list.iter().all(|one| one["installed"] == json!(false)));
    let word = json!({"language":"fr","word":"L’Amour"});
    let missing = h
        .read_only("lookup_dictionary_word", word.clone())
        .await
        .unwrap();
    assert_eq!(missing["installed"], false);

    let folder = h.dir.path().join("data/dictionaries");
    // A preview starts no download: nothing is on its way and no folder is made.
    let plan = h
        .dry("download_dictionary", json!({"language":"fr"}))
        .await
        .unwrap();
    assert_eq!(plan["planned"]["installed"], false);
    let after = h.read_only("list_dictionaries", json!({})).await.unwrap();
    assert_eq!(after["items"].as_array().unwrap(), list);
    assert!(!folder.exists());
    std::fs::create_dir(&folder).unwrap();
    let part = "amour\tNoun\t\tlove\tmasculine";
    // Deflate data that is only stored, not compressed.
    let stored = |text: &str| {
        let length = text.len() as u16;
        let head = [length.to_le_bytes(), (!length).to_le_bytes()].concat();
        [&[1], &head[..], text.as_bytes()].concat()
    };
    let part = stored(part);
    let index = json!({"lang":"fr","parts":[["amour",0,part.len()]]});
    let index = stored(&index.to_string());
    let length = (index.len() as u32).to_le_bytes();
    let file = [b"BTDICT1\n", &length[..], &index, &part].concat();
    std::fs::write(folder.join("fr.dict"), &file).unwrap();
    let found = h.read_only("lookup_dictionary_word", word).await.unwrap();
    assert_eq!(found["found"]["senses"][0]["meanings"], json!(["love"]));
    let nothing = json!({"language":"fr","word":"zzz"});
    let nothing = h
        .read_only("lookup_dictionary_word", nothing)
        .await
        .unwrap();
    assert_eq!(
        (&nothing["installed"], &nothing["found"]),
        (&json!(true), &Value::Null)
    );

    for tool in [
        "lookup_dictionary_word",
        "download_dictionary",
        "remove_dictionary",
    ] {
        let bad = json!({"language":"../fr","word":"a"});
        assert_eq!(h.full(tool, bad).await.unwrap_err(), "INVALID_ARGUMENT");
    }
    for tool in ["download_dictionary", "remove_dictionary"] {
        let french = json!({"language":"fr"});
        assert_eq!(
            h.read_only(tool, french.clone()).await.unwrap_err(),
            "TOKEN_SCOPE_DENIED"
        );
        let plan = h.dry(tool, french).await.unwrap();
        assert_eq!(plan["planned"]["installed"], true, "{tool}");
        assert_eq!(std::fs::read(folder.join("fr.dict")).unwrap(), file);
    }
    // What is there is not downloaded again.
    let again = h
        .full("download_dictionary", json!({"language":"fr"}))
        .await
        .unwrap();
    assert_eq!(again["started"], false);
    let removed = h
        .full("remove_dictionary", json!({"language":"fr"}))
        .await
        .unwrap();
    assert_eq!(removed["removed"], true);
    assert!(!folder.join("fr.dict").exists());
    h.daemon.shutdown().await;
}
