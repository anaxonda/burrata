//! `/v1/stream/local:{id}` and `/v1/stream/local:{id}/download`: range requests, ffmpeg
//! transcodes (skipped without ffmpeg/libopus), chapter trimming, child
//! cleanup on disconnect, the concurrency cap, token scopes and path privacy.
#[cfg(all(test, unix))]
#[path = "../../../tests/fixtures/test_script.rs"]
mod test_script;

use burrata_core::models::{LocalAsset, PlaybackRange, Track};
use burrata_daemon::{start, tokens::Tier, DaemonConfig, RunningDaemon};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{path::Path, process::Command, time::Duration};

struct Fixture {
    dir: tempfile::TempDir,
    daemon: RunningDaemon,
    client: reqwest::Client,
    base: String,
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().join("data"));
    config.use_memory_credentials();
    config.start_playback = false;
    let daemon = start(config).await.unwrap();
    Fixture {
        base: format!("http://{}", daemon.addr),
        client: reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .build()
            .unwrap(),
        daemon,
        dir,
    }
}

fn track(id: &str, artist: &str, title: &str) -> Track {
    Track {
        id: format!("local:{id}"),
        provider: "local".into(),
        provider_id: id.into(),
        source_url: format!("local:{id}"),
        title: title.into(),
        artist: artist.into(),
        duration_seconds: Some(4.0),
        ..Default::default()
    }
}

impl Fixture {
    /// Registers `bytes` as a local file for a new track and returns its path.
    fn seed(
        &self,
        id: &str,
        file: &str,
        bytes: &[u8],
        codec: &str,
        artist: &str,
        title: &str,
    ) -> String {
        let path = self.dir.path().join(file);
        std::fs::write(&path, bytes).unwrap();
        let path = path.to_string_lossy().into_owned();
        let mut item = track(id, artist, title);
        item.local_path = Some(path.clone());
        item.local_availability = "available".into();
        let store = &self.daemon.service.ctx.store;
        store.save_track(&item).unwrap();
        let asset = LocalAsset {
            id: format!("asset-{id}"),
            recording_id: format!("local:{id}"),
            path: path.clone(),
            hash: format!("{:x}", Sha256::digest(bytes)),
            source_codec: codec.into(),
            final_codec: codec.into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: None,
            channels: None,
            bit_depth: None,
            duration_seconds: Some(4.0),
            size_bytes: Some(bytes.len() as u64),
            bitrate_origin: None,
            processing: "none".into(),
            track: item,
        };
        store.save_asset(&asset).unwrap();
        path
    }

    fn get(&self, path: &str) -> reqwest::RequestBuilder {
        self.client
            .get(format!("{}{path}", self.base))
            .bearer_auth(&self.daemon.tokens.read_only)
    }

    fn set_ffmpeg(&self, path: &str) {
        let store = &self.daemon.service.ctx.store;
        let mut settings = store.settings().unwrap();
        settings.ffmpeg_path = path.into();
        store.save_settings(&settings).unwrap();
    }
}

fn fake_flac(len: usize) -> Vec<u8> {
    let mut bytes = b"fLaC".to_vec();
    bytes.extend((0..len - 4).map(|i| (i % 251) as u8));
    bytes
}

/// 4 s of a 440 Hz tone, mono 16-bit 22.05 kHz.
fn wav() -> Vec<u8> {
    let rate = 22_050u32;
    let samples: Vec<i16> = (0..rate * 4)
        .map(|n| ((n as f64 * 440.0 * std::f64::consts::TAU / rate as f64).sin() * 8000.0) as i16)
        .collect();
    let data_len = samples.len() as u32 * 2;
    let mut out = b"RIFF".to_vec();
    out.extend((36 + data_len).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(rate.to_le_bytes());
    out.extend((rate * 2).to_le_bytes());
    out.extend(2u16.to_le_bytes());
    out.extend(16u16.to_le_bytes());
    out.extend(b"data");
    out.extend(data_len.to_le_bytes());
    for sample in samples {
        out.extend(sample.to_le_bytes());
    }
    out
}

fn ffmpeg_can_opus() -> bool {
    Command::new("ffmpeg")
        .args(["-hide_banner", "-encoders"])
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).contains("libopus"))
        .unwrap_or(false)
}

fn probe(path: &Path, entries: &str) -> Option<Value> {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", entries, "-of", "json"])
        .arg(path)
        .output()
        .ok()?;
    serde_json::from_slice(&out.stdout).ok()
}

#[cfg(unix)]
fn pid_alive(pid: i32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

async fn wait_for(mut condition: impl FnMut() -> bool) -> bool {
    for _ in 0..100 {
        if condition() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

#[tokio::test(flavor = "multi_thread")]
async fn local_files_honour_range_requests() {
    let f = fixture().await;
    let bytes = fake_flac(10_000);
    let path = f.seed("t1", "song.flac", &bytes, "flac", "Artist", "Song");

    let whole = f.get("/v1/stream/local:t1").send().await.unwrap();
    assert_eq!(whole.status(), 200);
    assert_eq!(whole.headers()["content-type"], "audio/flac");
    assert_eq!(whole.headers()["accept-ranges"], "bytes");
    assert_eq!(whole.headers()["content-length"], "10000");
    assert_eq!(whole.headers()["x-burrata-duration"], "4.000");
    assert!(whole.headers()["cache-control"]
        .to_str()
        .unwrap()
        .contains("no-store"));
    assert_eq!(whole.bytes().await.unwrap().as_ref(), bytes.as_slice());

    let part = f
        .get("/v1/stream/local:t1")
        .header("range", "bytes=100-199")
        .send()
        .await
        .unwrap();
    assert_eq!(part.status(), 206);
    assert_eq!(part.headers()["content-range"], "bytes 100-199/10000");
    assert_eq!(part.headers()["content-length"], "100");
    assert_eq!(part.bytes().await.unwrap().as_ref(), &bytes[100..200]);

    let tail = f
        .get("/v1/stream/local:t1")
        .header("range", "bytes=-50")
        .send()
        .await
        .unwrap();
    assert_eq!(tail.status(), 206);
    assert_eq!(tail.headers()["content-range"], "bytes 9950-9999/10000");
    assert_eq!(tail.bytes().await.unwrap().as_ref(), &bytes[9950..]);

    let open = f
        .get("/v1/stream/local:t1")
        .header("range", "bytes=9990-")
        .send()
        .await
        .unwrap();
    assert_eq!(open.status(), 206);
    assert_eq!(open.bytes().await.unwrap().len(), 10);

    let beyond = f
        .get("/v1/stream/local:t1")
        .header("range", "bytes=10000-")
        .send()
        .await
        .unwrap();
    assert_eq!(beyond.status(), 416);
    assert_eq!(beyond.headers()["content-range"], "bytes */10000");

    let head = f
        .client
        .head(format!("{}/v1/stream/local:t1", f.base))
        .bearer_auth(&f.daemon.tokens.read_only)
        .send()
        .await
        .unwrap();
    assert_eq!(head.status(), 200);
    assert_eq!(head.headers()["content-length"], "10000");
    assert!(head.bytes().await.unwrap().is_empty());

    // Never a path in any response.
    for response in [
        f.get("/v1/stream/local:t1").send().await.unwrap(),
        f.get("/v1/stream/local:t1/download").send().await.unwrap(),
        f.get("/v1/stream/local:missing").send().await.unwrap(),
    ] {
        let headers = format!("{:?}", response.headers());
        assert!(
            !headers.contains(&path) && !headers.contains("song.flac"),
            "{headers}"
        );
        let body = String::from_utf8_lossy(&response.bytes().await.unwrap()).into_owned();
        assert!(
            !body.contains(&path) || body.starts_with("fLaC"),
            "path leaked"
        );
    }
    f.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn download_pass_through_has_a_safe_filename() {
    let f = fixture().await;
    let bytes = fake_flac(2_000);
    f.seed("t2", "d.flac", &bytes, "flac", "AC/DC", "Back: In Black?");
    let response = f.get("/v1/stream/local:t2/download").send().await.unwrap();
    assert_eq!(response.status(), 200);
    let disposition = response.headers()["content-disposition"]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(disposition.starts_with("attachment;"), "{disposition}");
    assert!(
        disposition.contains("filename=\"AC_DC - Back_ In Black_.flac\""),
        "{disposition}"
    );
    assert_eq!(response.bytes().await.unwrap().as_ref(), bytes.as_slice());
    let ranged = f
        .get("/v1/stream/local:t2/download")
        .header("range", "bytes=0-9")
        .send()
        .await
        .unwrap();
    assert_eq!(ranged.status(), 206);
    f.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wav_is_transcoded_to_opus_and_aac() {
    if !ffmpeg_can_opus() {
        eprintln!("skipped: ffmpeg with libopus is not installed");
        return;
    }
    let f = fixture().await;
    f.seed("w1", "tone.wav", &wav(), "wav", "Tone", "Four Seconds");

    let opus = f.get("/v1/stream/local:w1").send().await.unwrap();
    assert_eq!(opus.status(), 200);
    assert_eq!(opus.headers()["content-type"], "audio/webm");
    assert_eq!(opus.headers()["accept-ranges"], "none");
    assert_eq!(opus.headers()["x-burrata-start"], "0.000");
    let body = opus.bytes().await.unwrap();
    assert_eq!(&body[..4], &[0x1A, 0x45, 0xDF, 0xA3], "WebM/EBML header");
    let full = body.len();

    // A transcode cannot be byte-ranged: a Range header is ignored (200, no
    // partial content), so players seek with ?start= instead.
    let ranged = f
        .get("/v1/stream/local:w1")
        .header("range", "bytes=10-")
        .send()
        .await
        .unwrap();
    assert_eq!(ranged.status(), 200);
    assert!(ranged.headers().get("content-range").is_none());

    let seeked = f.get("/v1/stream/local:w1?start=2").send().await.unwrap();
    assert_eq!(seeked.headers()["x-burrata-start"], "2.000");
    assert_eq!(seeked.headers()["x-burrata-duration"], "2.000");
    let half = seeked.bytes().await.unwrap().len();
    assert!(half < full, "{half} < {full}");

    let aac = f
        .get("/v1/stream/local:w1?format=aac")
        .send()
        .await
        .unwrap();
    assert_eq!(aac.headers()["content-type"], "audio/mp4");
    let body = aac.bytes().await.unwrap();
    assert_eq!(&body[4..8], b"ftyp", "fragmented MP4");

    let bad = f
        .get("/v1/stream/local:w1?format=wma")
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);
    let bad = f.get("/v1/stream/local:w1?start=-3").send().await.unwrap();
    assert_eq!(bad.status(), 400);
    f.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn chapter_ranges_are_trimmed_and_downloads_are_tagged() {
    if !ffmpeg_can_opus() || Command::new("ffprobe").arg("-version").output().is_err() {
        eprintln!("skipped: ffmpeg/ffprobe with libopus is not installed");
        return;
    }
    let f = fixture().await;
    let parent_path = f.dir.path().join("long.wav").to_string_lossy().into_owned();
    std::fs::write(&parent_path, wav()).unwrap();
    let mut chapter = track("parent:c1", "Chapter Artist", "Chapter One");
    chapter.id = "chapter:parent:c1".into();
    chapter.provider = "chapter".into();
    chapter.local_path = Some(parent_path);
    chapter.local_availability = "available".into();
    chapter.playback_range = Some(PlaybackRange {
        parent_track_id: "local:parent".into(),
        chapter_id: "c1".into(),
        source_url: "local:parent".into(),
        start_time: 1.0,
        end_time: 2.5,
        parent_title: "Whole Mix".into(),
        parent_duration_seconds: Some(4.0),
    });
    chapter.duration_seconds = Some(1.5);
    let store = &f.daemon.service.ctx.store;
    store.save_track(&chapter).unwrap();
    // The chapter plays from the parent's whole file: an asset for the
    // chapter's recording whose own track carries no range.
    let whole = std::fs::read(f.dir.path().join("long.wav")).unwrap();
    let mut plain = chapter.clone();
    plain.playback_range = None;
    store
        .save_asset(&LocalAsset {
            id: "asset-chapter".into(),
            recording_id: chapter.id.clone(),
            path: chapter.local_path.clone().unwrap(),
            hash: format!("{:x}", Sha256::digest(&whole)),
            source_codec: "wav".into(),
            final_codec: "wav".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: None,
            channels: None,
            bit_depth: None,
            duration_seconds: Some(4.0),
            size_bytes: Some(whole.len() as u64),
            bitrate_origin: None,
            processing: "none".into(),
            track: plain,
        })
        .unwrap();

    let response = f
        .get("/v1/stream/chapter:parent:c1/download")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200, "{:?}", response.headers());
    assert!(response.headers()["content-disposition"]
        .to_str()
        .unwrap()
        .contains("Chapter Artist - Chapter One.opus"));
    assert_eq!(response.headers()["content-type"], "audio/ogg");
    let file = f.dir.path().join("chapter.opus");
    std::fs::write(&file, response.bytes().await.unwrap()).unwrap();
    let info = probe(
        &file,
        "format=duration:format_tags=title,artist:stream_tags=title,artist",
    )
    .unwrap();
    let duration: f64 = info["format"]["duration"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((duration - 1.5).abs() < 0.1, "chapter length {duration}");
    let tag = |name: &str| {
        info["format"]["tags"][name]
            .as_str()
            .or_else(|| info["streams"][0]["tags"][name].as_str())
            .map(str::to_owned)
    };
    assert_eq!(tag("title").as_deref(), Some("Chapter One"), "{info}");
    assert_eq!(tag("artist").as_deref(), Some("Chapter Artist"), "{info}");

    let streamed = f
        .get("/v1/stream/chapter:parent:c1?start=0.5")
        .send()
        .await
        .unwrap();
    assert_eq!(streamed.headers()["x-burrata-duration"], "1.000");
    f.daemon.shutdown().await;

    // Temp files are gone with the responses.
    let tmp = f.dir.path().join("data/stream-tmp");
    assert!(
        wait_for(|| std::fs::read_dir(&tmp)
            .map(|d| d.count() == 0)
            .unwrap_or(true))
        .await
    );
}

#[cfg(unix)]
const FAKE_FFMPEG: &str =
    "#!/bin/sh\necho $$ > \"$PIDFILE\"\nhead -c 4096 /dev/zero\nexec sleep 300\n";

#[cfg(unix)]
fn install_fake_ffmpeg(f: &Fixture) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let script = f.dir.path().join("fake-ffmpeg.sh");
    let pidfile = f.dir.path().join("pid");
    crate::test_script::write(
        &script,
        FAKE_FFMPEG.replace("$PIDFILE", &pidfile.to_string_lossy()),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    f.set_ffmpeg(&script.to_string_lossy());
    pidfile
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn disconnect_kills_ffmpeg_and_the_cap_is_enforced() {
    let f = fixture().await;
    f.seed("w2", "a.wav", &wav(), "wav", "A", "B");
    let pidfile = install_fake_ffmpeg(&f);

    let mut first = f.get("/v1/stream/local:w2").send().await.unwrap();
    assert_eq!(first.status(), 200);
    assert!(first.chunk().await.unwrap().is_some());
    let pid: i32 = std::fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(pid_alive(pid));

    // Second slot, third is refused.
    let second = f.get("/v1/stream/local:w2").send().await.unwrap();
    assert_eq!(second.status(), 200);
    let third = f.get("/v1/stream/local:w2").send().await.unwrap();
    assert_eq!(third.status(), 503);
    assert_eq!(third.headers()["retry-after"], "5");
    assert_eq!(f.daemon.service.stream.active_transcodes(2), 2);

    drop(first);
    assert!(
        wait_for(|| !pid_alive(pid)).await,
        "ffmpeg survived the disconnect"
    );
    drop(second);
    assert!(wait_for(|| f.daemon.service.stream.active_transcodes(2) == 0).await);
    f.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn guests_stream_and_download_but_do_not_control() {
    let f = fixture().await;
    f.seed("g1", "g.flac", &fake_flac(500), "flac", "G", "Guest Song");

    // No credential, or an unknown one: refused.
    let anonymous = f
        .client
        .get(format!("{}/v1/stream/local:g1", f.base))
        .send()
        .await
        .unwrap();
    assert_eq!(anonymous.status(), 401);
    let wrong = f
        .client
        .get(format!("{}/v1/stream/local:g1", f.base))
        .bearer_auth("nope")
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), 401);
    // Third-party browser origins are refused like /v1/call.
    let foreign = f
        .get("/v1/stream/local:g1")
        .header("origin", "https://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(foreign.status(), 401);

    // The read-only token streams and downloads, but cannot control.
    for path in ["/v1/stream/local:g1", "/v1/stream/local:g1/download"] {
        assert_eq!(f.get(path).send().await.unwrap().status(), 200, "{path}");
    }
    let control: Value = f
        .client
        .post(format!("{}/v1/call", f.base))
        .bearer_auth(&f.daemon.tokens.read_only)
        .json(&json!({"name":"pause_playback","arguments":{}}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(control["isError"], json!(true), "{control}");
    f.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn network_read_devices_stream_over_tls() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.use_memory_credentials();
    config.start_playback = false;
    config.listen = "0.0.0.0:0".parse().unwrap();
    config.allow_network = true;
    // Several daemons share one test process: no pairing-search listener on the fixed port.
    std::env::set_var("BURRATA_DISCOVERY_BIND", "off");
    let daemon = start(config).await.unwrap();
    let bytes = fake_flac(300);
    let file = dir.path().join("n.flac");
    std::fs::write(&file, &bytes).unwrap();
    let mut item = track("n1", "N", "Net");
    item.local_path = Some(file.to_string_lossy().into_owned());
    item.local_availability = "available".into();
    let store = &daemon.service.ctx.store;
    store.save_track(&item).unwrap();
    store
        .save_asset(&LocalAsset {
            id: "asset-n1".into(),
            recording_id: "local:n1".into(),
            path: file.to_string_lossy().into_owned(),
            hash: format!("{:x}", Sha256::digest(&bytes)),
            source_codec: "flac".into(),
            final_codec: "flac".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: None,
            channels: None,
            bit_depth: None,
            duration_seconds: Some(4.0),
            size_bytes: Some(300),
            bitrate_origin: None,
            processing: "none".into(),
            track: item,
        })
        .unwrap();
    let guest = daemon.devices.create("guest", Tier::Read).unwrap().1;
    let cert = std::fs::read(dir.path().join("tls/cert.pem")).unwrap();
    let client = reqwest::Client::builder()
        .tls_built_in_root_certs(false)
        .add_root_certificate(reqwest::Certificate::from_pem(&cert).unwrap())
        .build()
        .unwrap();
    let base = format!("https://127.0.0.1:{}", daemon.network_addr.unwrap().port());
    for path in ["/v1/stream/local:n1", "/v1/stream/local:n1/download"] {
        let response = client
            .get(format!("{base}{path}"))
            .bearer_auth(&guest)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200, "{path}");
        assert_eq!(response.bytes().await.unwrap().as_ref(), bytes.as_slice());
    }
    let no_token = client
        .get(format!("{base}/v1/stream/local:n1"))
        .send()
        .await
        .unwrap();
    assert_eq!(no_token.status(), 401);
    // The loopback discovery tokens are not accepted on the network listener.
    let discovery = client
        .get(format!("{base}/v1/stream/local:n1"))
        .bearer_auth(&daemon.tokens.read_only)
        .send()
        .await
        .unwrap();
    assert_eq!(discovery.status(), 401);
    // Guests cannot call control tools there either.
    let call: Value = client
        .post(format!("{base}/v1/call"))
        .bearer_auth(&guest)
        .json(&json!({"name":"pause_playback","arguments":{}}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(call["isError"], json!(true));
    // Stream requests are audited with the device name.
    let audit = daemon.service.remote_audit.latest(50);
    assert!(format!("{audit:?}").contains("stream"), "{audit:?}");
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saved_radio_plays_redirected_aac_fmp4_vod_and_refreshes_a_live_playlist() {
    use axum::{
        extract::Path as Route,
        http::{header, HeaderMap, StatusCode},
        response::{IntoResponse, Redirect},
        routing::get,
        Router,
    };
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    if !ffmpeg_can_opus() {
        return;
    }
    let f = fixture().await;
    let playlist = f.dir.path().join("index.m3u8");
    let made = Command::new("ffmpeg")
        .current_dir(f.dir.path())
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=330:duration=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=880:duration=2",
            "-filter_complex",
            "[0:a][1:a]concat=n=2:v=0:a=1",
            "-c:a",
            "aac",
            "-threads",
            "1",
            "-f",
            "hls",
            "-hls_segment_type",
            "fmp4",
            "-hls_time",
            "1",
            "-hls_flags",
            "single_file",
            "index.m3u8",
        ])
        .status()
        .unwrap();
    assert!(made.success());
    let list = std::fs::read_to_string(playlist).unwrap();
    let media = Arc::new(std::fs::read(f.dir.path().join("index.m4s")).unwrap());
    let refreshes = Arc::new(AtomicUsize::new(0));
    let count = refreshes.clone();
    let app = Router::new()
        .route(
            "/station",
            get(|| async { Redirect::temporary("/audio/vod.m3u8") }),
        )
        .route(
            "/audio/index.m4s",
            get(move |headers: HeaderMap| {
                let media = media.clone();
                async move {
                    let (a, b) = headers[header::RANGE]
                        .to_str()
                        .unwrap()
                        .strip_prefix("bytes=")
                        .unwrap()
                        .split_once('-')
                        .unwrap();
                    let (a, b) = (a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap());
                    (
                        StatusCode::PARTIAL_CONTENT,
                        [(
                            header::CONTENT_RANGE,
                            format!("bytes {a}-{b}/{}", media.len()),
                        )],
                        media[a..=b].to_vec(),
                    )
                }
            }),
        )
        .route(
            "/audio/{list}",
            get(move |Route(name): Route<String>| {
                let mut text = list.clone();
                if name == "live.m3u8" && count.fetch_add(1, Ordering::SeqCst) == 0 {
                    text.truncate(text.match_indices("#EXTINF").nth(2).unwrap().0);
                }
                async move {
                    (
                        [(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")],
                        text,
                    )
                        .into_response()
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for (path, tail) in [
        ("station", "/download?tags=1"),
        ("audio/live.m3u8", "?format=opus"),
    ] {
        let store = &f.daemon.service.ctx.store;
        let url = format!("{base}/{path}");
        let stations =
            burrata_providers::radio::add_custom_radio_station("Test".into(), url.clone(), store)
                .await
                .unwrap();
        let station = stations.iter().find(|s| s.stream_url == url).unwrap();
        let track = Track {
            id: format!("radio:{}", station.id),
            provider: "radio".into(),
            provider_id: station.id.clone(),
            title: "Test".into(),
            source_url: url,
            artist: "Radio".into(),
            ..Default::default()
        };
        store.save_track(&track).unwrap();
        let response = f
            .get(&format!("/v1/stream/{}{tail}", track.id))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        let file = f.dir.path().join("out");
        std::fs::write(&file, response.bytes().await.unwrap()).unwrap();
        let pcm = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(file)
            .args(["-ar", "8000", "-ac", "1", "-f", "s16le", "pipe:1"])
            .output()
            .unwrap();
        let samples: Vec<_> = pcm
            .stdout
            .chunks_exact(2)
            .map(|p| i16::from_le_bytes([p[0], p[1]]))
            .collect();
        assert!(
            (31000..33500).contains(&samples.len()),
            "samples {}",
            samples.len()
        );
        for (at, hz) in [(4000, 330), (24000, 880)] {
            let crossings = samples[at..at + 4000]
                .windows(2)
                .filter(|p| p[0] <= 0 && p[1] > 0)
                .count();
            assert!((crossings * 2).abs_diff(hz) < 12);
        }
    }
    assert!(refreshes.load(Ordering::SeqCst) >= 2);
    server.abort();
    f.daemon.shutdown().await;
}

/// A browser signs `radio:<id>` for a saved station the server never cached
/// as a track; the stream endpoint must still find the station.
#[tokio::test(flavor = "multi_thread")]
async fn uncached_saved_station_is_found_by_the_stream_endpoint() {
    let f = fixture().await;
    let store = &f.daemon.service.ctx.store;
    let url = "http://127.0.0.1:9/station".to_string();
    let stations =
        burrata_providers::radio::add_custom_radio_station("Uncached".into(), url.clone(), store)
            .await
            .unwrap();
    let station = stations.iter().find(|s| s.stream_url == url).unwrap();
    let id = format!("radio:{}", station.id);
    assert!(store.get_track(&id).unwrap().is_none());
    let response = f.get(&format!("/v1/stream/{id}")).send().await.unwrap();
    if response.status() == 404 {
        assert!(!response.text().await.unwrap().contains("No such track"));
    }
    let missing = f.get("/v1/stream/radio:nonexistent").send().await.unwrap();
    assert!(missing.text().await.unwrap().contains("No such track"));
    f.daemon.shutdown().await;
}

// ------------------------------------------------------------- live stations

/// Saves `url` as a station and returns the id of a playable radio track.
async fn radio_track(f: &Fixture, url: &str) -> String {
    let store = &f.daemon.service.ctx.store;
    let stations =
        burrata_providers::radio::add_custom_radio_station("Live".into(), url.into(), store)
            .await
            .unwrap();
    let station = stations.iter().find(|s| s.stream_url == url).unwrap();
    let track = Track {
        id: format!("radio:{}", station.id),
        provider: "radio".into(),
        provider_id: station.id.clone(),
        title: "Live".into(),
        source_url: url.into(),
        artist: "Radio".into(),
        ..Default::default()
    };
    store.save_track(&track).unwrap();
    track.id
}

fn make_tone(dir: &Path, name: &str, hz: u32, args: &[&str]) -> Option<Vec<u8>> {
    let path = dir.join(name);
    let made = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg(format!("sine=frequency={hz}:duration=1"))
        .args(["-c:a", "aac", "-threads", "1"])
        .args(args)
        .arg(&path)
        .status()
        .ok()?;
    made.success().then(|| std::fs::read(path).unwrap())
}

fn pcm(dir: &Path, bytes: &[u8]) -> Vec<i16> {
    let file = dir.join("live-out");
    std::fs::write(&file, bytes).unwrap();
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(file)
        .args(["-ar", "8000", "-ac", "1", "-f", "s16le", "pipe:1"])
        .output()
        .unwrap();
    out.stdout
        .chunks_exact(2)
        .map(|p| i16::from_le_bytes([p[0], p[1]]))
        .collect()
}

fn hertz(samples: &[i16]) -> usize {
    samples.windows(2).filter(|p| p[0] <= 0 && p[1] > 0).count() * 8000 / samples.len()
}

/// An ADTS AAC station that never ends and stays slightly slower than real
/// time, like an Icecast relay.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_endless_aac_station_keeps_producing_plain_aac_for_safari() {
    use axum::{body::Body, http::header, response::Response, routing::get, Router};
    if !ffmpeg_can_opus() {
        return;
    }
    let f = fixture().await;
    let Some(adts) = make_tone(f.dir.path(), "station.aac", 440, &["-f", "adts"]) else {
        return;
    };
    let adts = std::sync::Arc::new(adts);
    let connections = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = connections.clone();
    let app = Router::new().route(
        "/station",
        get(move || {
            let adts = adts.clone();
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            async move {
                let endless = futures_util::stream::unfold(0usize, move |at| {
                    let adts = adts.clone();
                    async move {
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        let end = (at + 1024).min(adts.len());
                        let chunk = bytes::Bytes::copy_from_slice(&adts[at..end]);
                        Some((
                            Ok::<_, std::io::Error>(chunk),
                            if end == adts.len() { 0 } else { end },
                        ))
                    }
                });
                Response::builder()
                    .header(header::CONTENT_TYPE, "audio/aac")
                    .body(Body::from_stream(endless))
                    .unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/station", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let id = radio_track(&f, &url).await;
    for (format, marker, wanted) in [
        // ADTS frame headers: about 47 a second.
        ("aac", &[0xFF, 0xF1][..], 120),
        ("safari", &[0xFF, 0xF1][..], 120),
        ("opus", &[0x1F, 0x43, 0xB6, 0x75][..], 2),
    ] {
        let mut response = f
            .get(&format!("/v1/stream/{id}?format={format}"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200, "{format}");
        if format != "opus" {
            assert_eq!(response.headers()[header::CONTENT_TYPE], "audio/aac");
        }
        let mut body = Vec::new();
        let count = |body: &[u8]| body.windows(marker.len()).filter(|w| *w == marker).count();
        let began = std::time::Instant::now();
        // Fragments (or clusters) must keep arriving long after the header.
        while count(&body) < wanted {
            let chunk = tokio::time::timeout(Duration::from_secs(15), response.chunk())
                .await
                .unwrap_or_else(|_| panic!("{format} stalled after {} bytes", body.len()))
                .unwrap()
                .unwrap_or_else(|| panic!("{format} ended"));
            body.extend_from_slice(&chunk);
            assert!(
                began.elapsed() < Duration::from_secs(40),
                "{format} too slow"
            );
        }
        if format != "opus" {
            assert_eq!(&body[..2], &[0xFF, 0xF1]);
            let samples = pcm(f.dir.path(), &body);
            assert!(
                samples.len() > 8000 * 2,
                "decoded {} samples",
                samples.len()
            );
            assert!(
                hertz(&samples[4000..]).abs_diff(440) < 15,
                "{}",
                hertz(&samples[4000..])
            );
        }
        drop(response);
    }
    assert!(connections.load(std::sync::atomic::Ordering::SeqCst) >= 2);
    server.abort();
    f.daemon.shutdown().await;
}

/// Live HLS whose window slides, repeats, then jumps past the segment the
/// listener expected, and finally ends. Also: seeking an endless one is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_hls_follows_a_window_that_jumps_ahead_and_refuses_live_seeks() {
    use axum::{
        extract::Path as Route,
        http::{header, StatusCode},
        response::IntoResponse,
        routing::get,
        Router,
    };
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    if !ffmpeg_can_opus() {
        return;
    }
    let f = fixture().await;
    let mut segments = Vec::new();
    for n in 0..10u32 {
        let offset = n.to_string();
        let Some(ts) = make_tone(
            f.dir.path(),
            &format!("seg{n}.ts"),
            300 + 50 * n,
            &["-output_ts_offset", &offset, "-f", "mpegts"],
        ) else {
            return;
        };
        segments.push(ts);
    }
    let segments = Arc::new(segments);
    let polls = Arc::new(AtomicUsize::new(0));
    let count = polls.clone();
    let listing = |start: usize, last: usize, end: bool| {
        let mut text = format!(
            "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:{start}\n"
        );
        for n in start..=last {
            text.push_str(&format!("#EXTINF:1.0,\nseg/{n}.ts\n"));
        }
        if end {
            text.push_str("#EXT-X-ENDLIST\n");
        }
        text
    };
    let app = Router::new()
        .route(
            "/live/index.m3u8",
            get(move || {
                // Window start, last segment, ended: slides, repeats, jumps, ends.
                let plan = [
                    (0, 2, false),
                    (1, 3, false),
                    (5, 7, false),
                    (5, 7, false),
                    (6, 8, false),
                    (7, 9, true),
                ];
                let n = count.fetch_add(1, Ordering::SeqCst).min(plan.len() - 1);
                let (a, b, end) = plan[n];
                let text = listing(a, b, end);
                async move {
                    (
                        [(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")],
                        text,
                    )
                }
            }),
        )
        .route(
            "/live/forever.m3u8",
            get(move || {
                let text = listing(0, 2, false);
                async move {
                    (
                        [(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")],
                        text,
                    )
                }
            }),
        )
        .route(
            "/live/seg/{name}",
            get(move |Route(name): Route<String>| {
                let n: usize = name.trim_end_matches(".ts").parse().unwrap();
                let data = segments.get(n % 10).cloned();
                async move {
                    match data {
                        Some(data) => {
                            ([(header::CONTENT_TYPE, "video/mp2t")], data).into_response()
                        }
                        None => StatusCode::NOT_FOUND.into_response(),
                    }
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let id = radio_track(&f, &format!("{base}/live/index.m3u8")).await;
    let response = f
        .get(&format!("/v1/stream/{id}?format=opus"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let bytes = response.bytes().await.unwrap();
    let samples = pcm(f.dir.path(), &bytes);
    // Segments 0-3 and 5-9 were played; the jump past 4 did not end the feed.
    assert!(
        (7 * 8000..11 * 8000).contains(&samples.len()),
        "samples {}",
        samples.len()
    );
    // Every half second of every delivered segment, in order: 300..450 Hz
    // before the jump and 550..750 Hz (the last segment) after it.
    let profile: Vec<usize> = samples.chunks_exact(4000).map(hertz).collect();
    for wanted in [300, 400, 450, 550, 650, 750] {
        assert!(
            profile.iter().any(|hz| hz.abs_diff(wanted) < 25),
            "no {wanted} Hz in {profile:?}"
        );
    }
    assert!(polls.load(Ordering::SeqCst) >= 6);

    let endless = radio_track(&f, &format!("{base}/live/forever.m3u8")).await;
    let began = std::time::Instant::now();
    let seeked = f
        .get(&format!("/v1/stream/{endless}?start=20"))
        .send()
        .await
        .unwrap();
    assert_ne!(seeked.status(), 200, "an endless playlist cannot be seeked");
    assert!(began.elapsed() < Duration::from_secs(15));
    server.abort();
    f.daemon.shutdown().await;
}

fn stream_tmp_files(f: &Fixture) -> usize {
    std::fs::read_dir(f.dir.path().join("data/stream-tmp")).map_or(0, |entries| entries.count())
}

/// Puts a shell script in front of the real ffmpeg that logs each run.
#[cfg(unix)]
fn install_counting_ffmpeg(f: &Fixture) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let script = f.dir.path().join("counting-ffmpeg.sh");
    let log = f.dir.path().join("runs");
    crate::test_script::write(
        &script,
        format!(
            "#!/bin/sh\necho run >> \"{}\"\nsleep 1\nexec ffmpeg \"$@\"\n",
            log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    f.set_ffmpeg(&script.to_string_lossy());
    log
}

fn runs(log: &Path) -> usize {
    std::fs::read_to_string(log).map_or(0, |text| text.lines().count())
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn safari_gets_byte_ranges_from_one_shared_conversion() {
    if !ffmpeg_can_opus() {
        eprintln!("skipped: ffmpeg with libopus is not installed");
        return;
    }
    let f = fixture().await;
    f.seed("s1", "tone.wav", &wav(), "wav", "Tone", "Four Seconds");
    let log = install_counting_ffmpeg(&f);
    let url = "/v1/stream/local:s1?format=safari";

    // A probe starts no conversion.
    let head = f
        .client
        .head(format!("{}{url}", f.base))
        .bearer_auth(&f.daemon.tokens.read_only)
        .send()
        .await
        .unwrap();
    assert_eq!(head.status(), 200);
    assert_eq!(head.headers()["accept-ranges"], "bytes");
    assert_eq!(head.headers()["content-type"], "audio/mp4");
    assert_eq!(runs(&log), 0);

    // Safari's first request, twice at once.
    let probe = || f.get(url).header("range", "bytes=0-1").send();
    let (one, two) = tokio::join!(probe(), probe());
    let mut total = 0usize;
    for response in [one.unwrap(), two.unwrap()] {
        assert_eq!(response.status(), 206);
        assert_eq!(response.headers()["accept-ranges"], "bytes");
        assert_eq!(response.headers()["content-type"], "audio/mp4");
        assert_eq!(response.headers()["content-length"], "2");
        let content_range = response.headers()["content-range"].to_str().unwrap();
        total = content_range
            .strip_prefix("bytes 0-1/")
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(response.bytes().await.unwrap().len(), 2);
    }
    assert_eq!(runs(&log), 1, "parallel requests share one conversion");

    let whole = f.get(url).send().await.unwrap();
    assert_eq!(whole.status(), 200);
    assert_eq!(
        whole.headers()["content-length"],
        total.to_string().as_str()
    );
    assert_eq!(whole.headers()["x-burrata-duration"], "4.000");
    let body = whole.bytes().await.unwrap();
    assert_eq!(body.len(), total);
    assert_eq!(&body[4..8], b"ftyp");
    let moov = body.windows(4).position(|w| w == b"moov").unwrap();
    let mdat = body.windows(4).position(|w| w == b"mdat").unwrap();
    assert!(moov < mdat, "the index comes first");

    let middle = f
        .get(url)
        .header("range", "bytes=1000-1999")
        .send()
        .await
        .unwrap();
    assert_eq!(middle.status(), 206);
    assert_eq!(middle.bytes().await.unwrap().as_ref(), &body[1000..2000]);
    assert_eq!(runs(&log), 1);
    assert_eq!(stream_tmp_files(&f), 1);

    // A Safari that plays Opus still gets AAC for a source it cannot decode.
    let opus_capable = f
        .get("/v1/stream/local:s1?format=safari-opus")
        .header("range", "bytes=0-1")
        .send()
        .await
        .unwrap();
    assert_eq!(opus_capable.status(), 206);
    assert_eq!(opus_capable.headers()["content-type"], "audio/mp4");
    assert_eq!(runs(&log), 1, "both Safari forms share the conversion");

    // `start` is another file, with its own length.
    let seeked = f.get(&format!("{url}&start=2")).send().await.unwrap();
    assert_eq!(seeked.headers()["x-burrata-start"], "2.000");
    assert_eq!(seeked.headers()["x-burrata-duration"], "2.000");
    assert!(seeked.bytes().await.unwrap().len() < total);
    assert_eq!(runs(&log), 2);

    // `format=aac` is unchanged: a live conversion without ranges.
    let aac = f
        .get("/v1/stream/local:s1?format=aac")
        .header("range", "bytes=0-1")
        .send()
        .await
        .unwrap();
    assert_eq!(aac.status(), 200);
    assert_eq!(aac.headers()["accept-ranges"], "none");
    drop(aac);
    // A Safari download is an M4A; without the parameter it stays as before.
    for (query, mime, extension) in [
        ("?format=safari&tags=1", "audio/mp4", ".m4a\""),
        ("?tags=1", "audio/ogg", ".opus\""),
    ] {
        let download = f
            .get(&format!("/v1/stream/local:s1/download{query}"))
            .send()
            .await
            .unwrap();
        assert_eq!(download.status(), 200);
        assert_eq!(download.headers()["content-type"], mime);
        let disposition = download.headers()["content-disposition"].to_str().unwrap();
        assert!(disposition.contains(extension), "{disposition}");
        assert!(!download.bytes().await.unwrap().is_empty());
    }

    f.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn safari_passes_mp3_and_flac_through() {
    let f = fixture().await;
    let flac = fake_flac(4_000);
    let mut mp3 = b"ID3".to_vec();
    mp3.resize(3_000, 7);
    f.seed("p1", "a.flac", &flac, "flac", "A", "Flac");
    f.seed("p2", "b.mp3", &mp3, "mp3", "B", "Mp3");
    for (id, bytes, mime) in [("p1", &flac, "audio/flac"), ("p2", &mp3, "audio/mpeg")] {
        let part = f
            .get(&format!("/v1/stream/local:{id}?format=safari"))
            .header("range", "bytes=0-1")
            .send()
            .await
            .unwrap();
        assert_eq!(part.status(), 206);
        assert_eq!(part.headers()["content-type"], mime);
        assert_eq!(
            part.headers()["content-range"],
            format!("bytes 0-1/{}", bytes.len()).as_str()
        );
        assert_eq!(part.bytes().await.unwrap().as_ref(), &bytes[..2]);
        let download = f
            .get(&format!("/v1/stream/local:{id}/download?format=safari"))
            .send()
            .await
            .unwrap();
        assert_eq!(download.headers()["content-type"], mime);
        assert_eq!(download.bytes().await.unwrap().as_ref(), bytes.as_slice());
    }
    assert_eq!(stream_tmp_files(&f), 0);
    f.daemon.shutdown().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn skipped_songs_do_not_make_the_next_one_or_a_download_busy() {
    let f = fixture().await;
    for id in ["s1", "s2", "s3", "s4", "s5", "s6"] {
        f.seed(id, &format!("{id}.wav"), &wav(), "wav", "A", id);
    }
    // Two songs skipped while still converting hold both slots.
    install_fake_ffmpeg(&f);
    for id in ["s1", "s2"] {
        let skipped = f
            .get(&format!("/v1/stream/local:{id}?format=safari"))
            .timeout(Duration::from_millis(700))
            .send()
            .await;
        assert!(skipped.is_err());
    }
    assert_eq!(f.daemon.service.stream.active_transcodes(2), 2);
    // The next song gets one at once, before the abandonment grace (5 s).
    install_counting_ffmpeg(&f);
    let next = f
        .get("/v1/stream/local:s3?format=safari")
        .timeout(Duration::from_secs(4))
        .send()
        .await
        .unwrap();
    assert_eq!(next.status(), 200);
    assert!(wait_for(|| f.daemon.service.stream.active_transcodes(2) == 0).await);
    // With both slots really busy, a download waits instead of failing.
    let play = |id: &str| {
        f.get(&format!("/v1/stream/local:{id}?format=safari"))
            .send()
    };
    let download = async {
        tokio::time::sleep(Duration::from_millis(400)).await;
        // Not s1: its cached plan still names the hanging fake ffmpeg.
        f.get("/v1/stream/local:s6/download?format=opus")
            .send()
            .await
    };
    let (a, b, c) = tokio::join!(play("s4"), play("s5"), download);
    for response in [a, b, c] {
        assert_eq!(response.unwrap().status(), 200);
    }
    f.daemon.shutdown().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn an_abandoned_safari_conversion_is_stopped_and_cleaned_up() {
    let f = fixture().await;
    f.seed("a1", "a.wav", &wav(), "wav", "A", "B");
    let pidfile = install_fake_ffmpeg(&f);
    let gave_up = f
        .get("/v1/stream/local:a1?format=safari")
        .timeout(Duration::from_secs(1))
        .send()
        .await;
    assert!(gave_up.is_err());
    let pid: i32 = std::fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(
        pid_alive(pid),
        "kept for a moment in case the player returns"
    );
    assert!(
        wait_for(|| !pid_alive(pid)).await,
        "ffmpeg survived the disconnect"
    );
    assert!(wait_for(|| stream_tmp_files(&f) == 0).await);
    assert!(wait_for(|| f.daemon.service.stream.active_transcodes(2) == 0).await);
    f.daemon.shutdown().await;
}
