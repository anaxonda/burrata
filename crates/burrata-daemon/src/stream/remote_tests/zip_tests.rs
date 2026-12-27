//! Several songs as one file. Songs are fixtures: no lookup asks a real site.
use super::*;
use crate::stream::zip::{self, Limits, Zips};
use serde_json::{json, Value};

struct Host {
    guest: Guest,
    signer: Arc<StreamSigner>,
}

impl Host {
    /// A guest who sees the songs `local:0..shared`, but not `local:hidden`.
    async fn new(shared: usize) -> Self {
        let guest = Guest::new().await;
        let signer = Arc::new(StreamSigner::new(vec![1; 32], guest.daemon.devices.clone()));
        let this = Self { guest, signer };
        this.zips().limit(|limits| limits.reserve = 0);
        let store = &this.guest.daemon.service.ctx.store;
        let playlist = store.create_collection("Shared").unwrap().id;
        for n in 0..shared {
            let track = this.song(&n.to_string(), &format!("Song {n}"), b"ID3 audio of ");
            store.add_to_collection(&playlist, &[track]).unwrap();
        }
        this.song("hidden", "Private title", b"PRIVATE");
        let mut permissions = may_save(true);
        permissions.library_access = Some(crate::guest_access::GuestLibraryAccess {
            playlists: serde_json::from_value(json!({"mode": "selected", "playlists": [playlist]}))
                .unwrap(),
            ..Default::default()
        });
        let devices = &this.guest.daemon.devices;
        devices
            .set_guest_permissions(&this.guest.id, permissions)
            .unwrap();
        this
    }

    fn zips(&self) -> &Arc<Zips> {
        &self.guest.daemon.service.stream.zips
    }

    fn song(&self, name: &str, title: &str, bytes: &[u8]) -> Track {
        let path = self.guest.dir.path().join(format!("{name}.mp3"));
        std::fs::write(&path, [bytes, name.as_bytes()].concat()).unwrap();
        let track = Track {
            id: format!("local:{name}"),
            provider: "local".into(),
            provider_id: name.into(),
            title: title.into(),
            artist: "Artist/One".into(),
            ..Default::default()
        };
        let service = &self.guest.daemon.service;
        service.ctx.store.cache_track(&track).unwrap();
        let mut found = plan(song("http://127.0.0.1:1/"));
        found.origin = Origin::File(path);
        found.direct = Some(Container::Mp3);
        let key = format!("false:{}", track.id);
        service.stream.remember_plan(&key, &track, &found, None);
        track
    }

    fn caller(&self) -> Caller {
        let device = self.guest.daemon.devices.lookup(&self.guest.id);
        Caller::listener(self.guest.id.clone(), device)
    }

    fn start_as(&self, caller: Caller, body: Value) -> Result<String, zip::Problem> {
        let service = self.guest.daemon.service.clone();
        let wanted = serde_json::from_value(body).unwrap();
        zip::start(service, self.signer.clone(), caller, wanted)
            .map(|started| started["id"].as_str().unwrap().to_owned())
    }

    fn start(&self, ids: &[&str]) -> String {
        self.start_as(self.caller(), album(ids)).unwrap()
    }

    async fn ended(&self, id: &str) -> Value {
        for _ in 0..600 {
            let progress = self.zips().progress(id, &self.caller()).expect("a job");
            if progress["state"] != "running" {
                return progress;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the job did not end");
    }

    /// Through the signed link, as the browser fetches it.
    async fn fetch(&self, id: &str) -> reqwest::Response {
        let now = chrono::Utc::now().timestamp() as u64;
        let link = self
            .signer
            .sign(&format!("zip:{id}"), &self.guest.id, true, now);
        let origin = self.guest.base.split("/v1/").next().unwrap().to_owned();
        reqwest::get(format!("{origin}{link}")).await.unwrap()
    }

    async fn gone(&self) {
        for _ in 0..100 {
            if self.guest.temporary_files() == 0 && self.zips().used() == 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!(
            "{} files, {} bytes left",
            self.guest.temporary_files(),
            self.zips().used()
        );
    }
}

fn album(ids: &[&str]) -> Value {
    let tracks: Vec<_> = ids
        .iter()
        .map(|id| json!({"id": id, "title": "Asked for", "artist": "By page"}))
        .collect();
    json!({"name": "My: Album", "kind": "album", "format": "safari", "tracks": tracks})
}

/// What an independent reader finds, after checking every checksum: name to content.
fn read_zip(path: &FsPath) -> Option<Vec<(String, Vec<u8>)>> {
    let script = "import sys,zipfile,json\n\
        z=zipfile.ZipFile(sys.argv[1])\n\
        assert z.testzip() is None\n\
        assert all(i.compress_type==0 for i in z.infolist())\n\
        print(json.dumps([[i.filename,z.read(i).hex()] for i in z.infolist()]))";
    let out = std::process::Command::new("python3")
        .args(["-I", "-c", script])
        .arg(path)
        .output()
        .ok()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    if let Ok(tested) = std::process::Command::new("unzip")
        .arg("-tqq")
        .arg(path)
        .output()
    {
        assert!(tested.status.success(), "{tested:?}");
    }
    let found: Vec<(String, String)> = serde_json::from_slice(&out.stdout).unwrap();
    let bytes = |hex: String| {
        (0..hex.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
            .collect()
    };
    let found = found.into_iter().map(|(name, hex)| (name, bytes(hex)));
    Some(found.collect())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_guest_gets_the_shared_songs_and_learns_nothing_about_the_others() {
    let host = Host::new(2).await;
    let id = host.start(&["local:0", "local:hidden", "local:nowhere", "local:1"]);
    let ended = host.ended(&id).await;
    assert_eq!(ended["state"], "ready", "{ended}");
    assert_eq!((&ended["done"], &ended["failed"]), (&json!(4), &json!(2)));
    let response = host.fetch(&id).await;
    assert_eq!(response.status(), 200);
    let headers = response.headers().clone();
    assert_eq!(headers["content-type"], "application/zip");
    assert_eq!(headers["accept-ranges"], "bytes");
    let name = headers["content-disposition"].to_str().unwrap();
    assert!(name.contains("My_ Album.zip"), "{name}");
    let bytes = response.bytes().await.unwrap();
    assert_eq!(ended["size"], bytes.len());
    assert!(!bytes.windows(7).any(|w| w == b"PRIVATE" || w == b"Private"));
    let path = host.guest.dir.path().join("got.zip");
    std::fs::write(&path, &bytes).unwrap();
    if let Some(found) = read_zip(&path) {
        assert_eq!(found[0], ("01 Song 0.mp3".into(), b"ID3 audio of 0".into()));
        assert_eq!(found[1], ("04 Song 1.mp3".into(), b"ID3 audio of 1".into()));
        assert_eq!(found[2].0, "Songs not included.txt");
        let list = String::from_utf8(found[2].1.clone()).unwrap();
        // The same words for a private song and one that does not exist.
        assert!(
            list.contains("02 By page - Asked for: not shared with you\r\n")
                && list.contains("03 By page - Asked for: not shared with you\r\n"),
            "{list}"
        );
        assert_eq!(found.len(), 3);
    }
    // Another device neither sees, fetches nor ends it.
    let other = Caller::listener("other".into(), None);
    assert!(host.zips().progress(&id, &other).is_none());
    host.zips().cancel(&id, &other);
    let now = chrono::Utc::now().timestamp() as u64;
    let link = host
        .signer
        .sign(&format!("zip:{id}"), LOOPBACK_DEVICE, true, now);
    let origin = host.guest.base.split("/v1/").next().unwrap();
    let refused = reqwest::get(format!("{origin}{link}")).await.unwrap();
    assert_eq!(refused.status(), 404);
    assert_eq!(host.ended(&id).await["state"], "ready");
    // A withdrawn permission ends the finished file as well.
    let devices = &host.guest.daemon.devices;
    devices
        .set_guest_permissions(&host.guest.id, may_save(false))
        .unwrap();
    host.gone().await;
    let denied = host.start_as(host.caller(), album(&["local:0"]));
    assert_eq!(denied.unwrap_err().status, StatusCode::FORBIDDEN);
    host.guest.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_file_is_made_when_every_song_fails() {
    let host = Host::new(0).await;
    let id = host.start(&["local:hidden", "local:nowhere"]);
    let ended = host.ended(&id).await;
    assert_eq!(ended["state"], "failed");
    assert_eq!(ended["error"]["code"], "ALL_FAILED");
    assert_eq!(
        ended["error"]["message"],
        "None of the 2 songs could be downloaded: not shared with you."
    );
    let response = host.fetch(&id).await;
    assert_eq!(response.status(), 404);
    assert!(response.headers().get("content-disposition").is_none());
    host.gone().await;
    // An online song nothing was found for; the fixture stands in for the site.
    let id = host.start(&[SONG]);
    assert_eq!(
        host.ended(&id).await["error"]["message"],
        "The song could not be downloaded: no source was found."
    );
    host.guest.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_zip_song_is_the_same_as_a_single_download_and_has_its_own_converter() {
    let host = Host::new(1).await;
    let Some((opus, aac)) = long_songs(host.guest.dir.path()) else {
        return;
    };
    let aac = Arc::new(aac);
    let (opus_url, opus_count) = ranged_site(Arc::new(opus.clone()), |_| false).await;
    let (aac_url, _) = ranged_site(aac, |_| false).await;
    let mut both = online(&opus_url, Container::WebmOpus);
    both.aac = Some(Arc::new((aac_url, vec![])));
    host.guest.knows(&both);
    // Every converter of the guests is taken by listeners.
    let stream = &host.guest.daemon.service.stream;
    let first = stream.converter(Some("ann"), false).await;
    let second = stream.converter(Some("ben"), false).await;
    assert!(first.is_some() && second.is_some());
    let id = host.start(&["local:0", SONG]);
    assert_eq!(host.ended(&id).await["failed"], 0);
    let path = host.guest.dir.path().join("got.zip");
    std::fs::write(&path, host.fetch(&id).await.bytes().await.unwrap()).unwrap();
    drop((first, second));
    let (_, _, single) = host.guest.answer("/download?format=safari").await;
    if let Some(found) = read_zip(&path) {
        assert_eq!(found[1].0, "02 Public song.m4a");
        assert!(found[1].1.windows(11).any(|w| w == b"Public song"));
        assert_eq!(found[1].1.len(), single.len());
        assert!((seconds(&found[1].1, host.guest.dir.path()) - 120.).abs() < 0.5);
    }
    assert_eq!(
        opus_count.load(Ordering::SeqCst),
        0,
        "converted for nothing"
    );
    // The songs count for the audit like single downloads.
    let audit = host.guest.daemon.service.remote_audit.latest(20);
    let kept = serde_json::to_string(&audit).unwrap();
    assert!(kept.matches("stream_download").count() >= 3, "{kept}");
    host.guest.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_and_leaving_stop_the_work_and_delete_its_files() {
    let host = Host::new(1).await;
    // A site that never sends its audio.
    let silent = || {
        site(|_, _| {
            let mut response = part(0, 999_999, 1_000_000, vec![]);
            *response.body_mut() =
                Body::from_stream(futures_util::stream::pending::<Result<Bytes, std::io::Error>>());
            response
        })
    };
    let (url, _) = silent().await;
    host.guest.knows(&online(&url, Container::WebmOpus));
    let id = host.start(&["local:0", SONG]);
    for _ in 0..100 {
        if host.zips().progress(&id, &host.caller()).unwrap()["done"] == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(host.guest.temporary_files() > 0);
    host.zips().cancel(&id, &host.caller());
    assert!(host.zips().progress(&id, &host.caller()).is_none());
    host.gone().await;

    // Nobody asks how far it is.
    host.guest.knows(&online(&url, Container::WebmOpus));
    host.zips()
        .limit(|limits| limits.idle = Duration::from_millis(400));
    let id = host.start(&["local:0", SONG]);
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let ended = host.ended(&id).await;
    assert_eq!(ended["error"]["code"], "STOPPED", "{ended}");
    host.gone().await;

    // It takes longer than a job may.
    host.guest.knows(&online(&url, Container::WebmOpus));
    host.zips().limit(|limits| {
        limits.idle = Duration::from_secs(60);
        limits.total = Duration::from_millis(500);
    });
    let id = host.start(&["local:0", SONG]);
    assert_eq!(host.ended(&id).await["error"]["code"], "TOO_SLOW");
    host.gone().await;

    // The server stops in the middle, and a crash is cleaned up at the next start.
    host.guest.knows(&online(&url, Container::WebmOpus));
    host.zips()
        .limit(|limits| limits.total = Duration::from_secs(60));
    let id = host.start(&["local:0", SONG]);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        host.zips().progress(&id, &host.caller()).unwrap()["state"],
        "running"
    );
    let dir = host.guest.daemon.service.stream.tmp_dir.clone();
    host.zips().close();
    let left = std::fs::read_dir(&dir).unwrap().flatten();
    let left: Vec<_> = left
        .filter(|e| e.file_name().to_string_lossy().starts_with("zip-"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
    assert!(host.start_as(host.caller(), album(&["local:0"])).is_err());
    host.guest.daemon.shutdown().await;
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("zip-crashed.zip"), b"left").unwrap();
    let _next = StreamLimits::new(dir.parent().unwrap());
    assert!(!dir.join("zip-crashed.zip").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_not_fetched_is_deleted_and_one_being_sent_is_not() {
    let host = Host::new(1).await;
    std::fs::write(host.guest.dir.path().join("0.mp3"), vec![7; 31_000_000]).unwrap();
    host.zips()
        .limit(|limits| limits.keep = Duration::from_millis(400));
    let id = host.start(&["local:0"]);
    host.ended(&id).await;
    // More than fits into the connection, and a browser that takes its time.
    let mut response = host.fetch(&id).await;
    assert_eq!(response.status(), 200);
    let mut read = response.chunk().await.unwrap().unwrap().len();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(host.guest.temporary_files(), 1);
    while let Some(bytes) = response.chunk().await.unwrap() {
        read += bytes.len();
    }
    assert!(read > 30_000_000, "{read}");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(host.zips().progress(&id, &host.caller()).is_none());
    host.gone().await;
    assert_eq!(host.fetch(&id).await.status(), 404);
    host.guest.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_finished_file_ends_although_somebody_asks_or_fetches() {
    let host = Host::new(1).await;
    // Asking how far it is does not keep a finished file.
    host.zips()
        .limit(|limits| limits.keep = Duration::from_millis(600));
    let id = host.start(&["local:0"]);
    host.ended(&id).await;
    let mut asked = 0;
    while host.zips().progress(&id, &host.caller()).is_some() {
        asked += 1;
        assert!(asked < 100, "asking kept it");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    host.gone().await;

    // Nor does fetching it, in the end; what is being sent then is sent to its end.
    std::fs::write(host.guest.dir.path().join("0.mp3"), vec![7; 31_000_000]).unwrap();
    host.zips().limit(|limits| {
        limits.keep = Duration::from_secs(60);
        limits.life = Duration::from_millis(1500);
    });
    let id = host.start(&["local:0"]);
    let size = host.ended(&id).await["size"].as_u64().unwrap();
    // "Save again" shortly after.
    for _ in 0..2 {
        let again = host.fetch(&id).await;
        assert_eq!(again.bytes().await.unwrap().len() as u64, size);
    }
    let mut response = host.fetch(&id).await;
    let mut read = response.chunk().await.unwrap().unwrap().len() as u64;
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert!(host.zips().progress(&id, &host.caller()).is_none());
    assert_eq!(host.fetch(&id).await.status(), 404);
    assert_eq!(host.guest.temporary_files(), 1);
    while let Some(bytes) = response.chunk().await.unwrap() {
        read += bytes.len() as u64;
    }
    assert_eq!(read, size);
    host.gone().await;
    host.guest.daemon.shutdown().await;
}

#[tokio::test]
async fn guests_leave_half_of_the_room_to_the_owner() {
    let dir = tempfile::tempdir().unwrap();
    let zips = Zips::new(dir.path().to_path_buf());
    let limits = Limits {
        all_bytes: 10_000,
        reserve: 0,
        ..Limits::default()
    };
    let path = dir.path().join("guest.zip");
    std::fs::write(&path, b"").unwrap();
    let mut writer = zip::Writer::new(&path, &zips, &limits, true).await.unwrap();
    writer.begin("song").await.unwrap();
    writer.write(&[7; 4000]).await.unwrap();
    assert!(zips.has_room(&limits, 500, true));
    assert!(!zips.has_room(&limits, 1500, true));
    assert!(zips.has_room(&limits, 5500, false));
    writer.drop_entry().await.unwrap();
    assert!(zips.has_room(&limits, 5000, true));
    drop(writer);
    assert_eq!(zips.used(), 0);
}

/// Media servers and web hosts answer some errors with success and a page.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_error_page_is_never_saved_as_a_song() {
    let host = Host::new(1).await;
    let typed = |status: u16, kind: &'static str| {
        site(move |_, _| {
            let mut response = match status {
                206 => part(0, 999_999, 3_000_000, vec![b'<'; 1_000_000]),
                _ => Response::new(Body::from("<html>Sign in</html>")),
            };
            let headers = response.headers_mut();
            headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
            response
        })
    };
    let (url, _) = typed(200, "text/html; charset=utf-8").await;
    host.guest.knows(&online(&url, Container::Mp3));
    let (status, headers, _) = host.guest.answer("/download?format=safari").await;
    assert_eq!(status, 502);
    assert!(!headers.contains_key("content-disposition"));
    // A refused address is forgotten and looked up once more, which finds nothing here.
    host.guest.knows(&online(&url, Container::Mp3));
    let id = host.start(&["local:0", SONG]);
    assert_eq!(host.ended(&id).await["failed"], 1);
    let path = host.guest.dir.path().join("got.zip");
    std::fs::write(&path, host.fetch(&id).await.bytes().await.unwrap()).unwrap();
    if let Some(found) = read_zip(&path) {
        assert_eq!(found.len(), 2);
        let list = String::from_utf8(found[1].1.clone()).unwrap();
        assert!(list.contains("its audio could not be read"), "{list}");
    }
    for (status, kind, served) in [
        (200, "Application/JSON", false),
        (200, "text/xml", false),
        (206, "application/xml", false),
        (206, "application/xhtml+xml", false),
        (200, "text/plain", true),
        (200, "application/octet-stream", true),
        (206, "audio/mpeg", true),
    ] {
        let (url, _) = typed(status, kind).await;
        for asked in [None, Some("bytes=0-99")] {
            let mut headers = HeaderMap::new();
            if let Some(asked) = asked {
                headers.insert(header::RANGE, HeaderValue::from_static(asked));
            }
            let plan = plan(song(&url));
            // Playback gets good audio under any type; the browser finds out about a page.
            let played = serve_direct(&plan, Container::Mp3, &headers, false, meta(0.)).await;
            assert!(played.status().is_success(), "{status} {kind}");
            let save = Meta {
                filename: Some(("Example".into(), "Marker".into())),
                ..meta(0.)
            };
            let saved = serve_direct(&plan, Container::Mp3, &headers, false, save).await;
            assert_eq!(saved.status().is_success(), served, "{status} {kind}");
            assert!(served || saved.status() == 502);
        }
    }
    host.guest.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn limits_are_told_in_plain_words() {
    let host = Host::new(3).await;
    let all = ["local:0", "local:1", "local:2"];
    let zips = host.zips();
    let refused = |body: Value| host.start_as(host.caller(), body).unwrap_err();
    zips.limit(|limits| limits.songs = 2);
    let problem = refused(album(&all));
    assert_eq!(problem.code, "TOO_MANY_SONGS");
    assert_eq!(
        problem.message,
        "One zip file can hold 2 songs, and this is 3. Select fewer songs."
    );
    assert_eq!(refused(album(&[])).code, "INVALID_ARGUMENT");
    assert_eq!(refused(album(&["local:\n"])).code, "INVALID_ARGUMENT");

    // The size of all songs, noticed while they are added.
    zips.limit(|limits| (limits.songs, limits.bytes) = (200, 80));
    let id = host.start(&all);
    let ended = host.ended(&id).await;
    assert_eq!(ended["error"]["code"], "TOO_LARGE", "{ended}");
    host.gone().await;

    // Room beside the other zip files, and on the disk.
    zips.limit(|limits| (limits.bytes, limits.all_bytes) = (u64::MAX, 80));
    zips.limit(|limits| limits.reserve = u64::MAX);
    assert_eq!(refused(album(&all)).code, "NO_ROOM");
    zips.limit(|limits| {
        *limits = Limits {
            reserve: 0,
            ..Limits::default()
        }
    });

    // One at a time for a device: the newer one takes the place of the older.
    let first = host.start(&all);
    let second = host.start(&all);
    assert!(zips.progress(&first, &host.caller()).is_none());
    assert_eq!(host.ended(&second).await["state"], "ready");

    // A few at a time for everyone, fewer for guests.
    zips.limit(|limits| limits.guests = 0);
    assert_eq!(refused(album(&all)).code, "BUSY");
    let owner = Caller::listener(LOOPBACK_DEVICE.into(), None);
    let id = host.start_as(owner.clone(), album(&all)).unwrap();
    assert!(zips.progress(&id, &owner).is_some());
    zips.limit(|limits| limits.running = 0);
    let again = host.start_as(owner, album(&all));
    assert_eq!(again.unwrap_err().code, "BUSY");
    host.guest.daemon.shutdown().await;
}

#[test]
fn a_zip_leaves_a_guest_half_of_the_online_songs() {
    let half = GUEST_ONLINE_SIGNS_PER_WINDOW / 2;
    let turns = (0..GUEST_ONLINE_SIGNS_PER_WINDOW)
        .filter(|_| guest_online_turn("half-guest", half))
        .count();
    assert_eq!(turns, half);
    assert!(guest_online_budget("half-guest", true));
}

#[test]
fn names_are_safe_everywhere() {
    let name = |title: &str| zip::name_of("03", true, "Ann", title);
    assert_eq!(name("Tïtle 🎵"), "03 Tïtle 🎵.m4a");
    assert_eq!(name("../../etc/passwd"), "03 _.._etc_passwd.m4a");
    assert_eq!(name("a\\b:c*?\"<>|\n"), "03 a_b_c_______.m4a");
    assert_eq!(name("..."), "03 Unknown song.m4a");
    assert_eq!(name("gpj\u{202e}.exe"), "03 gpj.exe.m4a");
    assert_eq!(zip::name_of("12", false, "A/B", "C"), "12 A_B - C.m4a");
    let long = name(&"語".repeat(300));
    assert!(long.len() <= 190 && long.ends_with("語.m4a"), "{long}");
}

#[tokio::test]
async fn a_file_beyond_four_gigabytes_uses_zip64() {
    let dir = tempfile::tempdir().unwrap();
    let zips = Zips::new(dir.path().to_path_buf());
    let limits = Limits {
        bytes: u64::MAX,
        all_bytes: u64::MAX,
        reserve: 0,
        ..Limits::default()
    };
    let path = dir.path().join("big.zip");
    // A hole takes no room on the disk. The small one uses zip64 for its list only.
    for (hole, zip64_from) in [(5 << 30, u32::MAX as u64), (0, 40), (0, u32::MAX as u64)] {
        std::fs::write(&path, b"").unwrap();
        let mut writer = zip::Writer::new(&path, &zips, &limits, false)
            .await
            .unwrap();
        writer.zip64_from = zip64_from;
        for (at, text) in [(0, "first"), (hole, "second")] {
            if at > 0 {
                writer.skip_to(at).await;
            }
            writer.begin(&format!("{text}.txt")).await.unwrap();
            writer.write(text.as_bytes()).await.unwrap();
            writer.end().await.unwrap();
        }
        // An entry taken back leaves no trace.
        writer.begin("broken").await.unwrap();
        writer.write(&[7; 500_000]).await.unwrap();
        writer.drop_entry().await.unwrap();
        let length = zip::finish(writer).await;
        assert_eq!(length, std::fs::metadata(&path).unwrap().len());
        if let Some(found) = read_zip(&path) {
            let first = ("first.txt".to_owned(), b"first".to_vec());
            let second = ("second.txt".to_owned(), b"second".to_vec());
            assert_eq!(found, [first, second], "{hole} {zip64_from}");
        }
    }
    assert_eq!(zips.used(), 0);
}

/// The save window's own port: signed links only, and a ticket that tells its link once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_save_window_port_takes_live_links_only_and_a_ticket_works_once() {
    use crate::save_window::Wanted;
    let host = Host::new(2).await;
    let service = host.guest.daemon.service.clone();
    let router = signed_download_router(service.clone(), host.signer.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await });
    let status = |link: String| {
        let url = format!("{base}{link}");
        async move { reqwest::get(url).await.unwrap() }
    };
    let now = chrono::Utc::now().timestamp() as u64;
    let link = |id: &str, at: u64| host.signer.sign(id, &host.guest.id, true, at);
    let good = status(link("local:0", now)).await;
    assert_eq!(good.status(), 200);
    assert_eq!(good.bytes().await.unwrap(), "ID3 audio of 0");
    let old = status(link("local:0", now - 2 * SIGNED_TTL.as_secs())).await;
    assert_eq!(old.status(), 403);
    assert!(old.text().await.unwrap().contains("LINK_EXPIRED"));
    assert_eq!(status(link("local:hidden", now)).await.status(), 403);
    let unsigned = status("/v1/stream/local%3A0/download".into()).await;
    assert_eq!(unsigned.status(), 401);
    let foreign = StreamSigner::new(vec![2; 32], host.guest.daemon.devices.clone());
    let foreign = foreign.sign("local:0", &host.guest.id, true, now);
    assert_eq!(status(foreign).await.status(), 403);

    let devices = &host.guest.daemon.devices;
    let tickets = &service.stream.save_tickets;
    let ask = |ticket: &str| tickets.ask(ticket, devices, host.zips(), &host.signer, now);
    let put = |ticket: &str, wanted: Wanted| {
        let revision = devices.transfer_revision(&host.guest.id).unwrap();
        assert!(tickets.put(ticket.into(), host.guest.id.clone(), revision, wanted));
    };
    assert_eq!(ask("t1"), json!({"state": "waiting"}));
    let id = host.start(&["local:0", "local:hidden", "local:1"]);
    put("t1", Wanted::Zip(id.clone()));
    let mut answer = ask("t1");
    while answer["state"] == "running" {
        assert_eq!(answer["total"], 3);
        tokio::time::sleep(Duration::from_millis(50)).await;
        answer = ask("t1");
    }
    assert_eq!(
        (&answer["state"], &answer["failed"]),
        (&json!("ready"), &json!(1))
    );
    let file = status(answer["downloadUrl"].as_str().unwrap().into()).await;
    assert_eq!(file.headers()["content-type"], "application/zip");
    assert_eq!(ask("t1"), json!({"state": "waiting"}), "used");

    // The host takes the permission back: neither a ticket nor a link given before still works.
    put(
        "t2",
        Wanted::Song {
            id: "local:0".into(),
            format: None,
        },
    );
    let before = link("local:0", now);
    devices
        .set_guest_permissions(&host.guest.id, may_save(false))
        .unwrap();
    assert_eq!(ask("t2")["error"]["code"], "TOKEN_SCOPE_DENIED");
    assert_eq!(status(before).await.status(), 403);
    host.guest.daemon.shutdown().await;
}
