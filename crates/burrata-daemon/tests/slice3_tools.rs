//! Slice 3 of the API gap audit (item 69): library file health, relocation
//! and music-folder roots on the headless daemon. Every file lives in a temp
//! directory; no result carries a host path.
use burrata_core::models::{LocalAsset, Track};
use burrata_daemon::{service::PERMISSIONS_KEY, start, DaemonConfig, RunningDaemon};
use serde_json::{json, Value};
use std::path::Path;

const READ_TOOLS: &[&str] = &[
    "check_library_files",
    "preview_relocate_assets",
    "get_relocate_assets_undo",
    "list_directory_roots",
    "list_saf_library_folders",
    "scan_saf_library_folder",
    "list_directory_children",
    "browse_directory",
    "get_directory_scan",
];
const CONTROL_TOOLS: &[&str] = &["cancel_directory_scan"];
const MANAGE_TOOLS: &[&str] = &[
    "locate_missing_track_file",
    "remove_missing_track_file_record",
    "delete_track_file",
    "remove_missing_downloads",
    "relocate_assets",
    "undo_relocate_assets",
    "add_directory_root",
    "remove_directory_root",
    "remove_saf_library_folder",
    "import_saf_library_folder",
    "start_directory_scan",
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

    /// Register a downloaded file at `path` (written with `content`).
    fn asset(&self, name: &str, path: &Path, content: &[u8]) -> LocalAsset {
        let asset = self.unsaved_asset(name, path, content);
        self.store().save_asset(&asset).unwrap();
        asset
    }

    fn unsaved_asset(&self, name: &str, path: &Path, content: &[u8]) -> LocalAsset {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
        let track = Track {
            id: format!("catalog:{name}"),
            provider: "catalog".into(),
            provider_id: name.into(),
            artist: "Fixture Artist".into(),
            title: name.into(),
            provenance: json!({"publicationJobId":name}),
            ..Track::default()
        };
        serde_json::from_value(json!({
            "id":name, "recordingId":track.id, "path":path,
            "hash":burrata_core::file_identity::hash_file(path).unwrap(),
            "sourceCodec":"flac", "finalCodec":"flac", "processing":"fixture", "track":track,
            "sizeBytes":content.len(),
        }))
        .unwrap()
    }
}

fn no_paths(value: &Value, harness: &Harness) {
    let text = value.to_string();
    let root = harness.dir.path().to_string_lossy().into_owned();
    assert!(!text.contains(&root), "host path leaked: {text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn every_new_tool_is_listed_and_tiered() {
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
    for (tool, args) in [
        ("check_library_files", json!({})),
        ("get_relocate_assets_undo", json!({})),
        ("list_directory_roots", json!({})),
    ] {
        assert!(h.full(tool, args.clone()).await.is_ok(), "{tool}");
        assert!(h.read_only(tool, args).await.is_ok(), "{tool} (read token)");
    }
    for tool in CONTROL_TOOLS.iter().chain(MANAGE_TOOLS) {
        assert_eq!(
            h.read_only(tool, json!({})).await.unwrap_err(),
            "TOKEN_SCOPE_DENIED",
            "{tool}"
        );
    }
    h.store()
        .set_json_preference(
            PERMISSIONS_KEY,
            &json!({"read":true,"control":true,"manage":false}),
        )
        .unwrap();
    for tool in MANAGE_TOOLS {
        assert_eq!(
            h.full(tool, json!({})).await.unwrap_err(),
            "PERMISSION_DENIED",
            "{tool}"
        );
    }
    assert_ne!(
        h.full("cancel_directory_scan", json!({}))
            .await
            .unwrap_err(),
        "PERMISSION_DENIED"
    );
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_files_locate_and_forget() {
    let h = Harness::start().await;
    let music = h.dir.path().join("music");
    let original = music.join("one.flac");
    let asset = h.asset("one", &original, b"one-audio");
    let copy = h.dir.path().join("elsewhere/copy.flac");
    std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
    std::fs::write(&copy, b"one-audio").unwrap();
    let wrong = h.dir.path().join("elsewhere/other.flac");
    std::fs::write(&wrong, b"different").unwrap();
    let args = |p: &Path| json!({"trackId":asset.recording_id,"assetId":"one","path":p});

    // Present original: both tools refuse.
    assert!(h
        .full(
            "remove_missing_track_file_record",
            json!({"trackId":asset.recording_id,"assetId":"one"})
        )
        .await
        .is_err());
    assert!(h
        .full("locate_missing_track_file", args(&copy))
        .await
        .is_err());

    std::fs::remove_file(&original).unwrap();
    let report = h.full("check_library_files", json!({})).await.unwrap();
    no_paths(&report, &h);
    assert!(report["roots"].is_array());

    // Dry run validates without changing anything.
    let dry = h
        .dry("locate_missing_track_file", args(&copy))
        .await
        .unwrap();
    assert_eq!(dry["dryRun"], true);
    no_paths(&dry, &h);
    assert!(h
        .dry("locate_missing_track_file", args(&wrong))
        .await
        .is_err());
    assert_eq!(
        h.full("locate_missing_track_file", args(&wrong))
            .await
            .unwrap_err(),
        "OPERATION_FAILED"
    );
    let still = h.store().list_track_files(&asset.recording_id).unwrap();
    assert_eq!(Path::new(&still[0].path), original);

    let located = h
        .full("locate_missing_track_file", args(&copy))
        .await
        .unwrap();
    assert_eq!(located["located"], true);
    no_paths(&located, &h);
    let now = h.store().list_track_files(&asset.recording_id).unwrap();
    assert_eq!(
        Path::new(&now[0].path),
        std::fs::canonicalize(&copy).unwrap()
    );

    // Forget the record of a second, missing file (dry run first).
    let second = h.asset("two", &music.join("two.flac"), b"two-audio");
    std::fs::remove_file(music.join("two.flac")).unwrap();
    let forget = json!({"trackId":second.recording_id,"assetId":"two"});
    let dry = h
        .dry("remove_missing_track_file_record", forget.clone())
        .await
        .unwrap();
    assert_eq!(dry["planned"]["fileMissing"], true);
    assert_eq!(
        h.store()
            .list_track_files(&second.recording_id)
            .unwrap()
            .len(),
        1
    );
    let removed = h
        .full("remove_missing_track_file_record", forget.clone())
        .await
        .unwrap();
    assert_eq!(removed["removed"], true);
    assert!(h
        .store()
        .list_track_files(&second.recording_id)
        .unwrap()
        .is_empty());
    assert_eq!(
        h.full("remove_missing_track_file_record", forget)
            .await
            .unwrap_err(),
        "NOT_FOUND" // its last file is forgotten, so the track is gone too
    );

    // delete_track_file: two steps with a confirmation token, removes the file and its record.
    let third_path = music.join("three.flac");
    let third = h.asset("three", &third_path, b"three-audio");
    let del = json!({"trackId":third.recording_id,"assetId":"three"});
    let dry = h.dry("delete_track_file", del.clone()).await.unwrap();
    assert_eq!(dry["planned"]["deletesFile"], true);
    assert!(third_path.exists());
    assert!(h.full("delete_track_file", del.clone()).await.is_err());
    let token = dry["planned"]["confirmationToken"]
        .as_str()
        .unwrap()
        .to_string();
    let mut confirmed = del.clone();
    confirmed["confirmationToken"] = json!(token);
    let done = h
        .full("delete_track_file", confirmed.clone())
        .await
        .unwrap();
    assert_eq!(done["deleted"], true);
    assert!(!third_path.exists());
    assert!(h
        .store()
        .list_track_files(&third.recording_id)
        .unwrap()
        .is_empty());
    assert!(h.full("delete_track_file", confirmed).await.is_err());

    // remove_missing_downloads previews its scope and runs.
    let dry = h.dry("remove_missing_downloads", json!({})).await.unwrap();
    assert_eq!(dry["planned"]["scope"], "all downloads");
    let done = h.full("remove_missing_downloads", json!({})).await.unwrap();
    assert!(done["removed"].is_number());
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn relocate_preview_apply_and_undo() {
    let h = Harness::start().await;
    let old_root = h.dir.path().join("old");
    let new_root = h.dir.path().join("new");
    let asset = h.asset("moved", &old_root.join("Artist/moved.flac"), b"moved-audio");
    std::fs::create_dir_all(new_root.join("Artist")).unwrap();
    std::fs::rename(
        old_root.join("Artist/moved.flac"),
        new_root.join("Artist/moved.flac"),
    )
    .unwrap();
    let args = json!({"oldRoot":old_root,"newRoot":new_root});

    let preview = h
        .full("preview_relocate_assets", args.clone())
        .await
        .unwrap();
    no_paths(&preview, &h);
    assert_eq!(preview["relinkable"].as_array().unwrap().len(), 1);
    assert_eq!(
        preview["relinkable"][0]["newRelativePath"],
        "Artist/moved.flac"
    );
    assert!(h
        .read_only("preview_relocate_assets", args.clone())
        .await
        .is_ok());

    let dry = h.dry("relocate_assets", args.clone()).await.unwrap();
    assert_eq!(dry["planned"]["wouldUpdate"], 1);
    no_paths(&dry, &h);
    assert_eq!(
        Path::new(&h.store().list_track_files(&asset.recording_id).unwrap()[0].path),
        old_root.join("Artist/moved.flac")
    );

    let applied = h.full("relocate_assets", args.clone()).await.unwrap();
    assert_eq!(applied["updatedCount"], 1);
    no_paths(&applied, &h);
    assert!(h.store().list_track_files(&asset.recording_id).unwrap()[0]
        .path
        .contains("new"));
    let undo = h.full("get_relocate_assets_undo", json!({})).await.unwrap();
    assert_eq!(undo["undo"]["movedCount"], 1);
    no_paths(&undo, &h);

    let dry = h.dry("undo_relocate_assets", json!({})).await.unwrap();
    assert_eq!(dry["dryRun"], true);
    let undone = h.full("undo_relocate_assets", json!({})).await.unwrap();
    no_paths(&undone, &h);
    assert_eq!(
        h.full("undo_relocate_assets", json!({})).await.is_err(),
        true,
        "nothing left to undo"
    );
    h.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn directory_roots_browse_and_scan() {
    let h = Harness::start().await;
    let root = h.dir.path().join("collection");
    std::fs::create_dir_all(root.join("Album")).unwrap();
    std::fs::write(root.join("Album/song.mp3"), b"not really audio").unwrap();

    let dry = h
        .dry("add_directory_root", json!({"path":root}))
        .await
        .unwrap();
    assert_eq!(dry["planned"]["name"], "collection");
    assert_eq!(
        h.full("list_directory_roots", json!({})).await.unwrap()["total"],
        0
    );
    assert!(h
        .full(
            "add_directory_root",
            json!({"path":h.dir.path().join("nope")})
        )
        .await
        .is_err());
    let added = h
        .full("add_directory_root", json!({"path":root}))
        .await
        .unwrap();
    no_paths(&added, &h);
    let id = added["root"]["id"].as_str().unwrap().to_owned();
    let listed = h
        .read_only("list_directory_roots", json!({}))
        .await
        .unwrap();
    assert_eq!(listed["total"], 1);
    no_paths(&listed, &h);

    let children = h
        .read_only("list_directory_children", json!({"rootId":id}))
        .await
        .unwrap();
    no_paths(&children, &h);
    assert_eq!(children["directories"][0]["name"], "Album");
    let page = h
        .read_only(
            "browse_directory",
            json!({"rootId":id,"relativePath":"Album","limit":10}),
        )
        .await
        .unwrap();
    no_paths(&page, &h);
    assert_eq!(page["total"], 1);
    assert_eq!(page["files"][0]["name"], "song.mp3");
    assert_eq!(
        h.full("list_directory_children", json!({"rootId":"nope"}))
            .await
            .unwrap_err(),
        "NOT_FOUND"
    );
    assert!(h
        .full(
            "browse_directory",
            json!({"rootId":id,"relativePath":"../.."})
        )
        .await
        .is_err());

    // Scan: dry run, start, poll to the end.
    assert_eq!(
        h.dry("start_directory_scan", json!({"rootId":id}))
            .await
            .unwrap()["dryRun"],
        true
    );
    assert_eq!(
        h.full("start_directory_scan", json!({"rootId":"nope"}))
            .await
            .unwrap_err(),
        "NOT_FOUND"
    );
    let scan = h
        .full("start_directory_scan", json!({"rootId":id}))
        .await
        .unwrap();
    no_paths(&scan, &h);
    let job = scan["jobId"].as_str().unwrap().to_owned();
    let mut state = String::new();
    for _ in 0..100 {
        let status = h
            .read_only("get_directory_scan", json!({"jobId":job}))
            .await
            .unwrap();
        no_paths(&status, &h);
        state = status["state"].as_str().unwrap().to_owned();
        if state != "running" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(matches!(state.as_str(), "completed" | "failed"), "{state}");
    let cancelled = h
        .full("cancel_directory_scan", json!({"jobId":job}))
        .await
        .unwrap();
    assert_eq!(cancelled["jobId"], job);
    assert_eq!(
        h.read_only("get_directory_scan", json!({"jobId":"nope"}))
            .await
            .unwrap_err(),
        "NOT_FOUND"
    );

    // Removing a root: dry run keeps it.
    assert_eq!(
        h.dry("remove_directory_root", json!({"rootId":id}))
            .await
            .unwrap()["dryRun"],
        true
    );
    assert_eq!(
        h.full("list_directory_roots", json!({})).await.unwrap()["total"],
        1
    );
    let removed = h
        .full("remove_directory_root", json!({"rootId":id}))
        .await
        .unwrap();
    assert_eq!(removed["removed"], true);
    assert_eq!(
        h.full("list_directory_roots", json!({})).await.unwrap()["total"],
        0
    );
    assert!(
        root.join("Album/song.mp3").is_file(),
        "files are never touched"
    );
    h.daemon.shutdown().await;
}

/// A granted Android folder whose documents are plain files in a directory.
struct GrantedFolder {
    dir: std::path::PathBuf,
}

impl burrata_service::saf_library::SafLibraryHost for GrantedFolder {
    fn folders(&self) -> Result<Vec<burrata_service::saf_library::SafFolder>, String> {
        Ok(Vec::new())
    }
    fn scan(&self, _: &str) -> Result<Vec<burrata_service::saf_library::SafAudio>, String> {
        Ok(Vec::new())
    }
    fn remove(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn delete(&self, locator: &str) -> Result<(), String> {
        std::fs::remove_file(self.dir.join(locator)).map_err(|e| e.to_string())
    }
    fn open(&self, locator: &str) -> Result<std::fs::File, String> {
        std::fs::File::open(self.dir.join(locator)).map_err(|e| e.to_string())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_granted_document_is_deleted_only_by_the_record_that_still_names_it() {
    let documents = tempfile::tempdir().unwrap();
    burrata_service::saf_library::set_host(std::sync::Arc::new(GrantedFolder {
        dir: documents.path().to_path_buf(),
    }));
    let h = Harness::start().await;
    let register = |name: &str| {
        let document = documents.path().join(name);
        let mut asset = h.unsaved_asset(name, &document, name.as_bytes());
        asset.path = format!("saf://f1/{name}");
        asset.track.local_path = Some(asset.path.clone());
        asset.processing = "existing-local-file".into();
        h.store().save_asset(&asset).unwrap();
        h.store()
            .set_asset_locator(&burrata_store::storage::locators::AssetLocator {
                asset_id: name.into(),
                kind: "saf".into(),
                locator: name.into(),
                label: format!("Music/{name}"),
            })
            .unwrap();
        (asset, document)
    };
    let locate = |name: &str, path: &Path| json!({"trackId":format!("catalog:{name}"),"assetId":name,"path":path});
    let delete = |name: &str| json!({"trackId":format!("catalog:{name}"),"assetId":name});
    async fn confirm(h: &Harness, args: Value) -> Result<Value, String> {
        let dry = h.dry("delete_track_file", args.clone()).await?;
        let mut args = args;
        args["confirmationToken"] = dry["planned"]["confirmationToken"].clone();
        h.full("delete_track_file", args).await
    }

    // The document still opens: there is nothing to locate.
    let (_, document) = register("one.flac");
    let copy = h.dir.path().join("copy.flac");
    std::fs::write(&copy, b"one.flac").unwrap();
    assert!(h
        .dry("locate_missing_track_file", locate("one.flac", &copy))
        .await
        .is_err());
    assert!(h
        .full("locate_missing_track_file", locate("one.flac", &copy))
        .await
        .is_err());

    // It is out of reach, the user picks a copy, and the document comes back: a delete takes the copy.
    let away = documents.path().join("away");
    std::fs::rename(&document, &away).unwrap();
    h.full("locate_missing_track_file", locate("one.flac", &copy))
        .await
        .unwrap();
    assert!(h.store().get_asset_locator("one.flac").unwrap().is_none());
    std::fs::rename(&away, &document).unwrap();
    confirm(&h, delete("one.flac")).await.unwrap();
    assert!(document.exists());
    assert!(!copy.exists());

    // A record relinked by an older version still carries the document's locator.
    let (mut asset, document) = register("two.flac");
    let copy = h.dir.path().join("two-copy.flac");
    std::fs::write(&copy, b"two.flac").unwrap();
    asset.path = std::fs::canonicalize(&copy)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    asset.track.local_path = Some(asset.path.clone());
    h.store().save_asset(&asset).unwrap();
    assert!(h.store().get_asset_locator("two.flac").unwrap().is_some());
    confirm(&h, delete("two.flac")).await.unwrap();
    assert!(document.exists());
    assert!(!copy.exists());

    // A record whose path a restore lost does not name a document either.
    let (mut asset, document) = register("three.flac");
    asset.path = "burrata-missing://three.flac".into();
    asset.track.local_path = None;
    h.store().save_asset(&asset).unwrap();
    assert!(confirm(&h, delete("three.flac")).await.is_err());
    assert!(document.exists());

    // An intact record still deletes its document.
    let (_, document) = register("four.flac");
    confirm(&h, delete("four.flac")).await.unwrap();
    assert!(!document.exists());
    h.daemon.shutdown().await;
}

/// A track with no file of its own lists a matching one for playback. That file
/// stays the other recording's: nothing destructive may act on it.
#[tokio::test(flavor = "multi_thread")]
async fn a_matched_playback_file_is_never_deleted_through_the_other_track() {
    let h = Harness::start().await;
    let wanted = Track {
        id: "spotify:1234567890123456789012".into(),
        provider: "spotify".into(),
        provider_id: "1234567890123456789012".into(),
        source_url: "https://open.spotify.com/track/1234567890123456789012".into(),
        title: "Baba".into(),
        artist: "Fixture Artist".into(),
        duration_seconds: Some(294.2),
        ..Track::default()
    };
    h.store().save_track(&wanted).unwrap();
    let path = h.dir.path().join("music/baba.flac");
    let mut owned = h.asset("Baba", &path, b"matched-audio");
    owned.duration_seconds = Some(294.2);
    owned.track.duration_seconds = Some(294.2);
    h.store().save_asset(&owned).unwrap();
    let listed = h.store().list_track_files(&wanted.id).unwrap();
    assert!(listed.iter().any(|file| file.id == "Baba"), "not matched");

    let args = json!({"trackId":wanted.id,"assetId":"Baba"});
    for tool in ["delete_track_file", "remove_missing_track_file_record"] {
        assert_eq!(
            h.dry(tool, args.clone()).await.unwrap_err(),
            "NOT_FOUND",
            "{tool}"
        );
    }
    assert!(path.exists());
    assert!(h
        .store()
        .owned_track_file(&owned.recording_id, "Baba")
        .unwrap()
        .is_some());
    h.daemon.shutdown().await;
}

/// A delete confirmation is for the file its preview showed, and no other.
#[tokio::test(flavor = "multi_thread")]
async fn a_delete_confirmation_covers_only_the_previewed_file() {
    let h = Harness::start().await;
    let music = h.dir.path().join("music");
    let (one_path, two_path) = (music.join("one.flac"), music.join("two.flac"));
    let one = h.asset("one", &one_path, b"one-audio");
    let two = h.asset("two", &two_path, b"two-audio");
    let del = |asset: &LocalAsset| json!({"trackId":asset.recording_id,"assetId":asset.id});
    let token = |dry: Value| dry["planned"]["confirmationToken"].clone();

    let mut other = del(&two);
    other["confirmationToken"] = token(h.dry("delete_track_file", del(&one)).await.unwrap());
    assert!(h.full("delete_track_file", other).await.is_err());

    // The record is pointed at another file between preview and execution.
    let mut relinked = del(&one);
    relinked["confirmationToken"] = token(h.dry("delete_track_file", del(&one)).await.unwrap());
    let copy = music.join("copy.flac");
    std::fs::write(&copy, b"one-audio").unwrap();
    let mut moved = one.clone();
    moved.path = copy.to_string_lossy().into_owned();
    moved.track.local_path = Some(moved.path.clone());
    h.store().save_asset(&moved).unwrap();
    assert!(h.full("delete_track_file", relinked).await.is_err());

    // The same path holds another file.
    let mut replaced = del(&two);
    replaced["confirmationToken"] = token(h.dry("delete_track_file", del(&two)).await.unwrap());
    std::fs::write(&two_path, b"something else entirely").unwrap();
    assert!(h.full("delete_track_file", replaced).await.is_err());

    assert!(one_path.exists() && two_path.exists() && copy.exists());
    h.daemon.shutdown().await;
}
