use super::*;
use burrata_core::models::Candidate;
use burrata_providers::{
    playback_sources_host::MediaServerPlayback, resolved_source::ResolvedSource,
};
use tokio::io::AsyncWriteExt;

mod zip_tests;

fn meta(start: f64) -> Meta {
    Meta {
        duration: None,
        gain_db: None,
        start,
        filename: None,
    }
}

fn plan(remote: Remote) -> Plan {
    Plan {
        beats: None,
        analysis_source_id: None,
        origin: Origin::Http(remote),
        ffmpeg: "ffmpeg".into(),
        direct: None,
        range: None,
        duration: None,
        gain_db: None,
        candidate: None,
        aac: None,
    }
}

fn station(url: String) -> Remote {
    Remote::Web {
        policy: crate::net_policy::NetPolicy::default().for_station(&url),
        url,
        headers: vec![],
        radio: true,
        hls: false,
        renew: None,
    }
}

async fn convert(limits: &StreamLimits, plan: Plan, download: bool, start: f64) -> Response<Body> {
    convert_with(limits, plan, download, start, &HeaderMap::new(), false).await
}

async fn convert_with(
    limits: &StreamLimits,
    plan: Plan,
    download: bool,
    start: f64,
    headers: &HeaderMap,
    head_only: bool,
) -> Response<Body> {
    let track = Track {
        title: "Marker".into(),
        artist: "Example".into(),
        ..Default::default()
    };
    if !download {
        return transcode(limits, plan, Target::Opus, head_only, meta(start), None).await;
    }
    let save = save_job(&track, Target::Opus, plan.direct, Some(true));
    let job = converted::Job {
        plan,
        start,
        save: Some(save),
    };
    if head_only {
        return converted_head(&job, &meta(start));
    }
    match converted::convert(limits, &job, None).await {
        Ok(file) => send_converted(&job, Arc::new(file), headers, false, meta(start)).await,
        Err(failure) => conversion_failure(failure),
    }
}

#[tokio::test]
async fn slow_headers_expire_inside_both_budgets_and_free_the_slot() {
    let dir = tempfile::tempdir().unwrap();
    let mut limits = StreamLimits::with_limits(dir.path(), 1, 10);
    limits.first_byte_timeout = Duration::from_millis(150);
    limits.download_timeout = limits.first_byte_timeout;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/slow", listener.local_addr().unwrap());
    for download in [false, true] {
        let request = convert(&limits, plan(station(url.clone())), download, 0.);
        let stall = async {
            let (socket, _) = listener.accept().await.unwrap();
            tokio::time::sleep(Duration::from_secs(3)).await;
            drop(socket);
        };
        tokio::select! {
            response = request => assert_eq!(response.status(), StatusCode::BAD_GATEWAY),
            _ = stall => panic!("upstream headers exceeded budget"),
        }
        assert_eq!(limits.active_transcodes(1), 0);
    }
}

#[tokio::test]
async fn incomplete_bodies_fail_before_serving_a_tagged_download() {
    let dir = tempfile::tempdir().unwrap();
    let limits = StreamLimits::new(dir.path());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/broken", listener.local_addr().unwrap());
    let path = dir.path().join("prefix.mp3");
    if !tones(&path, &["-c:a", "libmp3lame"]) {
        return;
    }
    let valid_prefix = std::fs::read(path).unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = [0; 1024];
        let mut used = 0;
        while !buf[..used].windows(4).any(|w| w == b"\r\n\r\n") {
            let n = socket.read(&mut buf[used..]).await.unwrap();
            assert!(n > 0, "missing or oversized request headers");
            used += n;
        }
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 999999\r\n\r\n")
            .await
            .unwrap();
        socket.write_all(&valid_prefix).await.unwrap();
    });
    let mut source = plan(station(url));
    source.direct = Some(Container::Mp3);
    let response = convert(&limits, source, true, 0.).await;
    server.await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(std::fs::read_dir(&limits.tmp_dir).unwrap().count(), 0);
}

fn tones(path: &FsPath, args: &[&str]) -> bool {
    let Ok(output) = std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=330:duration=6",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=880:duration=6",
            "-filter_complex",
            "[0:a][1:a]concat=n=2:v=0:a=1",
            "-threads",
            "1",
        ])
        .args(args)
        .arg(path)
        .output()
    else {
        return false;
    };
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    true
}

async fn audible(response: Response<Body>, dir: &FsPath, seconds: f64, first: f64) {
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap();
    audible_bytes(&bytes, dir, seconds, first);
}

fn audible_bytes(bytes: &[u8], dir: &FsPath, seconds: f64, first: f64) {
    let file = dir.join("converted");
    std::fs::write(&file, bytes).unwrap();
    let decoded = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(file)
        .args(["-ar", "8000", "-ac", "1", "-f", "s16le", "pipe:1"])
        .output()
        .unwrap();
    assert!(decoded.status.success());
    let samples: Vec<_> = decoded
        .stdout
        .chunks_exact(2)
        .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    assert!(
        (samples.len() as f64 / 8000. - seconds).abs() < 0.15,
        "samples {}",
        samples.len()
    );
    for (offset, expected) in [(800, first), (samples.len() - 4800, 880.)] {
        let crossings = samples[offset..offset + 4000]
            .windows(2)
            .filter(|p| p[0] <= 0 && p[1] > 0)
            .count();
        assert!(
            (crossings as f64 * 2. - expected).abs() < 12.,
            "crossings {crossings}"
        );
    }
}

struct TestServer(String);

#[async_trait::async_trait]
impl MediaServerPlayback for TestServer {
    fn fallback_track(&self, _: &Track) -> Option<Track> {
        None
    }
    async fn resolve(
        &self,
        _: &Track,
        _: &burrata_core::models::Settings,
    ) -> Result<ResolvedSource, String> {
        unreachable!()
    }
    async fn open_lease(
        &self,
        input: &str,
        range: Option<&str>,
    ) -> Result<reqwest::Response, String> {
        assert_eq!(input, "test lease");
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(&self.0)
            .header(header::RANGE, range.unwrap())
            .send()
            .await
            .map_err(|_| "failed".into())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn leases_support_direct_ranges_seekable_conversion_chapters_and_tagged_remux() {
    let dir = tempfile::tempdir().unwrap();
    let limits = StreamLimits::new(dir.path());
    for (name, args) in [
        ("tail.m4a", vec!["-c:a", "aac", "-b:a", "160k"]),
        ("front.m4a", vec!["-c:a", "aac", "-movflags", "+faststart"]),
        ("chapter.webm", vec!["-c:a", "libopus"]),
    ] {
        let path = dir.path().join(name);
        if !tones(&path, &args) {
            return;
        }
        let data = Arc::new(std::fs::read(path).unwrap());
        let app = Router::new().route(
            "/",
            get(move |headers: HeaderMap| {
                let data = data.clone();
                async move {
                    let ByteRange::Part(a, b) =
                        parse_range(headers[header::RANGE].to_str().ok(), data.len() as u64)
                    else {
                        panic!()
                    };
                    // The server deliberately caps a range; the reader must resume.
                    let b = b.min(a + 65535);
                    (
                        StatusCode::PARTIAL_CONTENT,
                        [(
                            header::CONTENT_RANGE,
                            format!("bytes {a}-{b}/{}", data.len()),
                        )],
                        data[a as usize..=b as usize].to_vec(),
                    )
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = Arc::new(TestServer(format!(
            "http://{}/",
            listener.local_addr().unwrap()
        )));
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let source = || {
            plan(Remote::Lease {
                server: server.clone(),
                input: "test lease".into(),
            })
        };
        let mut headers = HeaderMap::new();
        headers.insert(header::RANGE, HeaderValue::from_static("bytes=2-5"));
        let direct = serve_direct(&source(), Container::Mp4Aac, &headers, false, meta(0.)).await;
        assert_eq!(direct.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            axum::body::to_bytes(direct.into_body(), 32)
                .await
                .unwrap()
                .len(),
            4
        );
        if name.ends_with("webm") {
            let mut chapter = source();
            chapter.range = Some((9., 11.));
            audible(
                convert(&limits, chapter, true, 0.).await,
                dir.path(),
                2.,
                880.,
            )
            .await;
        } else {
            audible(
                convert(&limits, source(), false, 8.).await,
                dir.path(),
                4.,
                880.,
            )
            .await;
            let mut remux = source();
            remux.direct = Some(Container::Mp4Aac);
            audible(
                convert(&limits, remux, true, 0.).await,
                dir.path(),
                12.,
                330.,
            )
            .await;
        }
        task.abort();
    }
}

// ------------------------------------------------- loopback, ranges, budget

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

#[derive(Clone, Copy, Debug)]
enum RangeFault {
    ChangedEtag,
    Gap,
    Overlap,
    MissingEtag,
}

/// A tiny upstream: optional capped ranges, an optional fault on continuation
/// ranges, and a gate that holds back the tail of a full response.
struct Object {
    data: Vec<u8>,
    ranges: bool,
    cap: usize,
    hits: AtomicUsize,
    range_fault: Option<RangeFault>,
    /// Bytes sent before the rest waits for `release`.
    gate: Option<usize>,
    release: tokio::sync::Notify,
    waiting: AtomicBool,
}

impl Object {
    fn new(data: Vec<u8>) -> Self {
        Self {
            data,
            ranges: true,
            cap: usize::MAX,
            hits: AtomicUsize::new(0),
            range_fault: None,
            gate: None,
            release: tokio::sync::Notify::new(),
            waiting: AtomicBool::new(false),
        }
    }

    async fn serve(self) -> (Arc<Object>, String, tokio::task::JoinHandle<()>) {
        let object = Arc::new(self);
        let app = Router::new()
            .route("/", get(Object::respond))
            .with_state(object.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (object, url, task)
    }

    async fn respond(
        axum::extract::State(object): axum::extract::State<Arc<Object>>,
        headers: HeaderMap,
    ) -> Response<Body> {
        object.hits.fetch_add(1, Ordering::SeqCst);
        let len = object.data.len() as u64;
        let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
        let range = parse_range(range.filter(|_| object.ranges), len);
        // FFmpeg can probe or reopen from zero; do not count on its request
        // order. Only a nonzero start can exhibit a one-byte overlap.
        let fault = match range {
            ByteRange::Part(a, _) if a > 0 => object.range_fault,
            _ => None,
        };
        let mut builder = Response::builder();
        match fault {
            Some(RangeFault::MissingEtag) => {}
            Some(RangeFault::ChangedEtag) => builder = builder.header(header::ETAG, "\"v2\""),
            _ => builder = builder.header(header::ETAG, "\"v1\""),
        }
        match range {
            ByteRange::Part(a, b) => {
                let b = b.min(a.saturating_add(object.cap as u64 - 1).min(len - 1));
                let a = match fault {
                    Some(RangeFault::Gap) => (a + 1).min(b),
                    Some(RangeFault::Overlap) => a - 1,
                    _ => a,
                };
                builder
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(header::CONTENT_RANGE, format!("bytes {a}-{b}/{len}"))
                    .body(Body::from(object.data[a as usize..=b as usize].to_vec()))
                    .unwrap()
            }
            _ => {
                let first = object.gate.unwrap_or(object.data.len());
                let tail = object.clone();
                let stream = futures_util::stream::unfold(0u8, move |step| {
                    let object = tail.clone();
                    async move {
                        match step {
                            0 => Some((
                                Ok::<_, std::io::Error>(Bytes::copy_from_slice(
                                    &object.data[..first],
                                )),
                                1,
                            )),
                            1 if first < object.data.len() => {
                                object.waiting.store(true, Ordering::SeqCst);
                                object.release.notified().await;
                                Some((Ok(Bytes::copy_from_slice(&object.data[first..])), 2))
                            }
                            _ => None,
                        }
                    }
                });
                builder
                    .status(StatusCode::OK)
                    .header(header::CONTENT_LENGTH, len)
                    .body(Body::from_stream(stream))
                    .unwrap()
            }
        }
    }
}

/// An ffmpeg that behaves like Ubuntu 22.04's 4.4: no `fd` protocol. It
/// records its arguments, then runs the real one.
#[cfg(unix)]
fn stock_ffmpeg(dir: &FsPath) -> (PathBuf, PathBuf) {
    let log = dir.join("ffmpeg-args.txt");
    let script = dir.join("stock-ffmpeg");
    crate::test_script::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{log}'\nfor a in \"$@\"; do\n  case \"$a\" in fd|fd:*|*,fd|fd,*) echo 'Protocol not found' >&2; exit 1;; esac\ndone\nexec ffmpeg \"$@\"\n",
            log = log.display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    (script, log)
}

fn lease_plan(object_url: &str, ffmpeg: Option<&FsPath>) -> Plan {
    let mut plan = plan(Remote::Lease {
        server: Arc::new(TestServer(object_url.to_owned())),
        input: "test lease".into(),
    });
    if let Some(ffmpeg) = ffmpeg {
        plan.ffmpeg = ffmpeg.to_path_buf();
    }
    plan
}

fn wav(dir: &FsPath) -> Option<Vec<u8>> {
    let path = dir.join("tones.wav");
    tones(&path, &["-c:a", "pcm_s16le"]).then(|| std::fs::read(path).unwrap())
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conversion_needs_only_protocols_every_ffmpeg_build_has() {
    let dir = tempfile::tempdir().unwrap();
    let Some(data) = wav(dir.path()) else { return };
    let (stock, log) = stock_ffmpeg(dir.path());
    let limits = StreamLimits::new(dir.path());
    let (object, url, task) = Object::new(data).serve().await;
    for (name, download, start) in [
        ("stream", false, 0.),
        ("seek", false, 6.),
        ("save", true, 0.),
    ] {
        let response = convert(&limits, lease_plan(&url, Some(&stock)), download, start).await;
        let seconds = if start > 0. { 6. } else { 12. };
        let first = if start > 0. { 880. } else { 330. };
        assert_eq!(response.status(), StatusCode::OK, "{name}");
        audible(response, dir.path(), seconds, first).await;
    }
    let args = std::fs::read_to_string(log).unwrap();
    assert!(args.contains("http,tcp"), "{args}");
    assert!(args.contains("http://127.0.0.1:"), "{args}");
    assert!(!args.lines().any(|l| l.starts_with("fd")), "{args}");
    assert!(object.hits.load(Ordering::SeqCst) >= 3);
    task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn audio_starts_while_the_upstream_object_is_still_being_sent() {
    let dir = tempfile::tempdir().unwrap();
    let Some(data) = wav(dir.path()) else { return };
    let limits = StreamLimits::new(dir.path());
    let mut object = Object::new(data.clone());
    object.ranges = false;
    object.gate = Some(data.len() * 6 / 10);
    let (object, url, task) = object.serve().await;
    let response = convert(&limits, plan(station(url)), false, 0.).await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body().into_data_stream();
    let mut out = Vec::new();
    while out.len() < 16 * 1024 {
        let chunk = tokio::time::timeout(Duration::from_secs(20), body.next())
            .await
            .expect("no audio before the download finished")
            .expect("ended early")
            .unwrap();
        out.extend_from_slice(&chunk);
    }
    // Real audio arrived while the upstream still withheld its last 40%.
    assert!(
        object.waiting.load(Ordering::SeqCst),
        "upstream not gated yet"
    );
    object.release.notify_one();
    while let Some(chunk) = body.next().await {
        out.extend_from_slice(&chunk.unwrap());
    }
    audible_bytes(&out, dir.path(), 12., 330.);
    task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_capping_every_range_never_hits_a_second_limit() {
    let dir = tempfile::tempdir().unwrap();
    let Some(data) = wav(dir.path()) else { return };
    let limits = StreamLimits::new(dir.path());
    let mut object = Object::new(data);
    // More than 1,024 responses are needed for one pass over the object.
    object.cap = 1000;
    assert!(object.data.len() > 1025 * 1000, "{}", object.data.len());
    let (object, url, task) = object.serve().await;
    let response = convert(&limits, lease_plan(&url, None), true, 0.).await;
    audible(response, dir.path(), 12., 330.).await;
    assert!(object.hits.load(Ordering::SeqCst) > 1025);
    task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ranges_that_are_not_the_same_object_fail_instead_of_splicing() {
    let dir = tempfile::tempdir().unwrap();
    let Some(data) = wav(dir.path()) else { return };
    let limits = StreamLimits::new(dir.path());
    for fault in [
        RangeFault::ChangedEtag,
        RangeFault::Gap,
        RangeFault::Overlap,
        RangeFault::MissingEtag,
    ] {
        let mut object = Object::new(data.clone());
        object.cap = 100_000;
        object.range_fault = Some(fault);
        let (_object, url, task) = object.serve().await;
        let response = convert(&limits, lease_plan(&url, None), true, 0.).await;
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY, "{fault:?}");
        assert_eq!(
            std::fs::read_dir(&limits.tmp_dir).unwrap().count(),
            0,
            "{fault:?}"
        );
        task.abort();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_source_that_ignores_range_is_converted_sequentially() {
    let dir = tempfile::tempdir().unwrap();
    let Some(data) = wav(dir.path()) else { return };
    let limits = StreamLimits::new(dir.path());
    let mut object = Object::new(data);
    object.ranges = false;
    let (_object, url, task) = object.serve().await;
    // The lease asks for bytes=0-; the server answers 200 for the whole file.
    let response = convert(&limits, lease_plan(&url, None), false, 0.).await;
    audible(response, dir.path(), 12., 330.).await;
    task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_text_playlist_posing_as_audio_is_never_followed_by_ffmpeg() {
    let dir = tempfile::tempdir().unwrap();
    let limits = StreamLimits::new(dir.path());
    let text = b"#EXTM3U\n#EXTINF:1,x\nhttp://127.0.0.1:9/secret\n".to_vec();
    let mut object = Object::new(text);
    object.ranges = false;
    let (object, url, task) = object.serve().await;
    let response = convert(&limits, plan(station(url)), true, 0.).await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(object.hits.load(Ordering::SeqCst), 1);
    task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn converted_downloads_are_whole_responses_never_independent_ranges() {
    let dir = tempfile::tempdir().unwrap();
    let Some(data) = wav(dir.path()) else { return };
    let limits = StreamLimits::new(dir.path());
    let (_object, url, task) = Object::new(data).serve().await;
    let mut headers = HeaderMap::new();
    headers.insert(header::RANGE, HeaderValue::from_static("bytes=1000-"));
    let response = convert_with(&limits, lease_plan(&url, None), true, 0., &headers, false).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::ACCEPT_RANGES], "none");
    assert!(response.headers().get(header::CONTENT_RANGE).is_none());
    audible(response, dir.path(), 12., 330.).await;
    let head = convert_with(&limits, lease_plan(&url, None), true, 0., &headers, true).await;
    assert_eq!(head.headers()[header::ACCEPT_RANGES], "none");
    task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn download_output_is_capped_budgeted_and_released_with_the_response() {
    let dir = tempfile::tempdir().unwrap();
    let Some(data) = wav(dir.path()) else { return };
    let (_object, url, task) = Object::new(data).serve().await;
    let total = 2 * 1024 * 1024u64;
    let full = (total / 1024) as usize;

    // 1. A remote conversion that reaches its cap is a clear failure, not a
    //    truncated file.
    let small = StreamLimits::new(dir.path()).with_output_budget(total, 16 * 1024);
    let response = convert(&small, lease_plan(&url, None), true, 0.).await;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let body = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&body).contains("TOO_LARGE"));
    assert_eq!(std::fs::read_dir(&small.tmp_dir).unwrap().count(), 0);
    assert_eq!(small.output.available_permits(), full);

    // 2. A delivery holds only the bytes it wrote: a slow or idle reader does
    //    not block the next download.
    let limits = StreamLimits::new(dir.path()).with_output_budget(total, total / 2);
    let first = convert(&limits, lease_plan(&url, None), true, 0.).await;
    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(limits.active_transcodes(MAX_TRANSCODES), 0);
    let held = full - limits.output.available_permits();
    assert!(held > 0 && held < full / 2, "held {held} of {full}");
    let second = convert(&limits, lease_plan(&url, None), true, 0.).await;
    assert_eq!(second.status(), StatusCode::OK);
    assert!(full - limits.output.available_permits() > held);

    // 3. Dropping the responses (cancelled deliveries) frees files and budget.
    drop(first);
    drop(second);
    assert_eq!(std::fs::read_dir(&limits.tmp_dir).unwrap().count(), 0);
    assert_eq!(limits.output.available_permits(), full);
    let again = convert(&limits, lease_plan(&url, None), true, 0.).await;
    audible(again, dir.path(), 12., 330.).await;
    assert_eq!(limits.output.available_permits(), full);

    // 4. When the files being delivered leave no room for this one's actual
    //    size, it is a clear 503, and nothing is left behind.
    let tight = StreamLimits::new(dir.path()).with_output_budget(64 * 1024, 1024 * 1024);
    let busy = convert(&tight, lease_plan(&url, None), true, 0.).await;
    assert_eq!(busy.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(busy.headers().contains_key(header::RETRY_AFTER));
    assert_eq!(
        std::fs::read_dir(&tight.tmp_dir).map_or(0, |d| d.count()),
        0
    );
    task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_local_tagged_copy_is_not_capped_at_the_remote_limit() {
    let dir = tempfile::tempdir().unwrap();
    let Some(_) = wav(dir.path()) else { return };
    let limits = StreamLimits::new(dir.path()).with_output_budget(64 * 1024 * 1024, 16 * 1024);
    let local = Plan {
        beats: None,
        analysis_source_id: None,
        origin: Origin::File(dir.path().join("tones.wav")),
        ffmpeg: "ffmpeg".into(),
        direct: None,
        range: None,
        duration: None,
        gain_db: None,
        candidate: None,
        aac: None,
    };
    // The output is far larger than 16 KiB.
    let response = convert(&limits, local, true, 0.).await;
    audible(response, dir.path(), 12., 330.).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_conversion_and_a_restart_leave_no_files_or_budget() {
    let dir = tempfile::tempdir().unwrap();
    let limits = StreamLimits::new(dir.path());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/stall", listener.local_addr().unwrap());
    let stall = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = [0; 1024];
        let _ = socket.read(&mut buf).await;
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 999999\r\n\r\nabc")
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_secs(30)).await;
    });
    let cancelled = tokio::time::timeout(
        Duration::from_millis(500),
        convert(&limits, plan(station(url)), true, 0.),
    )
    .await;
    assert!(cancelled.is_err(), "the stalled source cannot finish");
    assert_eq!(std::fs::read_dir(&limits.tmp_dir).unwrap().count(), 0);
    assert_eq!(
        limits.output.available_permits() as u64 * 1024,
        DOWNLOAD_BUDGET
    );
    assert_eq!(limits.active_transcodes(MAX_TRANSCODES), 0);
    stall.abort();

    // A crash leaves stale files; the next start sweeps them.
    std::fs::create_dir_all(&limits.tmp_dir).unwrap();
    std::fs::write(limits.tmp_dir.join("dl-stale.m4a"), b"stale").unwrap();
    let restarted = StreamLimits::new(dir.path());
    assert_eq!(
        std::fs::read_dir(&restarted.tmp_dir).map_or(0, |d| d.count()),
        0
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_endless_station_cannot_be_downloaded_or_seeked() {
    let dir = tempfile::tempdir().unwrap();
    let limits = StreamLimits::new(dir.path());
    let app = Router::new().route(
        "/live",
        get(|| async {
            let endless = futures_util::stream::unfold((), |()| async {
                tokio::time::sleep(Duration::from_millis(20)).await;
                Some((
                    Ok::<_, std::io::Error>(Bytes::from_static(&[0xFF, 0xF1, 0x50, 0x80])),
                    (),
                ))
            });
            Response::new(Body::from_stream(endless))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/live", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let started = Instant::now();
    let saved = convert(&limits, plan(station(url.clone())), true, 0.).await;
    assert_eq!(saved.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let seeked = convert(&limits, plan(station(url)), false, 30.).await;
    assert_eq!(seeked.status(), StatusCode::BAD_GATEWAY);
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "refused promptly"
    );
    assert_eq!(
        std::fs::read_dir(&limits.tmp_dir).map_or(0, |d| d.count()),
        0
    );
    server.abort();
}

#[test]
fn live_seeks_move_behind_the_input_for_pipes() {
    let mut args: Vec<String> = [
        "-nostdin", "-ss", "5.000", "-t", "2.000", "-i", "pipe:0", "-vn",
    ]
    .map(String::from)
    .to_vec();
    output_side_seek(&mut args);
    let joined = args.join(" ");
    assert_eq!(joined, "-nostdin -i pipe:0 -t 2.000 -ss 5.000 -vn");
}

// ------------------------------------------------- nested fetches and sniffing

/// Answers every path with `body` and counts the requests.
async fn fixture(body: Vec<u8>) -> (Arc<AtomicUsize>, String, tokio::task::JoinHandle<()>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = hits.clone();
    let body = Arc::new(body);
    let app = Router::new().fallback(move || {
        let (counter, body) = (counter.clone(), body.clone());
        async move {
            counter.fetch_add(1, Ordering::SeqCst);
            Response::builder()
                .header(header::CONTENT_TYPE, "application/octet-stream")
                .body(Body::from(body.to_vec()))
                .unwrap()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (hits, url, task)
}

fn mpd(base: &str) -> String {
    format!(
        r#"<?xml version="1.0"?><MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT10S" minBufferTime="PT1S" profiles="urn:mpeg:dash:profile:isoff-on-demand:2011"><BaseURL>{base}</BaseURL><Period><AdaptationSet mimeType="audio/mp4"><Representation id="1" bandwidth="128000" codecs="mp4a.40.2"><SegmentList><Initialization sourceURL="init.mp4"/><SegmentURL media="seg1.m4s"/></SegmentList></Representation></AdaptationSet></Period></MPD>"#
    )
}

fn m3u8(base: &str) -> String {
    format!(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:5\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXTINF:5,\n{base}seg.ts\n#EXT-X-ENDLIST\n"
    )
}

fn utf16(text: &str, bom: bool) -> Vec<u8> {
    let mut out = if bom { vec![0xFF, 0xFE] } else { vec![] };
    out.extend(text.encode_utf16().flat_map(|u| u.to_le_bytes()));
    out
}

fn disguised(base: &str) -> Vec<(&'static str, Vec<u8>)> {
    let with_bom = |text: String| [&[0xEF, 0xBB, 0xBF][..], text.as_bytes()].concat();
    vec![
        ("BOM + MPD", with_bom(mpd(base))),
        ("BOM + M3U8", with_bom(m3u8(base))),
        ("UTF-16 playlist", utf16(&m3u8(base), true)),
        ("UTF-16 MPD without BOM", utf16(&mpd(base), false)),
        (
            "padded MPD",
            [vec![b'\n'; 600], mpd(base).into_bytes()].concat(),
        ),
        (
            "MPD after binary junk",
            [vec![0x80; 40], b"  ".to_vec(), mpd(base).into_bytes()].concat(),
        ),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disguised_playlists_never_cause_a_nested_fetch() {
    let dir = tempfile::tempdir().unwrap();
    let limits = StreamLimits::new(dir.path());
    let (nested, nested_url, nested_task) = fixture(vec![0; 64]).await;
    for (name, body) in disguised(&nested_url) {
        for download in [false, true] {
            let (first, url, task) = fixture(body.clone()).await;
            let response = convert(&limits, plan(station(url)), download, 0.).await;
            assert_eq!(response.status(), StatusCode::BAD_GATEWAY, "{name}");
            assert_eq!(first.load(Ordering::SeqCst), 1, "{name}");
            task.abort();
        }
    }
    assert_eq!(
        nested.load(Ordering::SeqCst),
        0,
        "a second server was contacted"
    );
    nested_task.abort();
}

async fn run_ffmpeg(args: &[&str]) -> bool {
    let mut child = tokio::process::Command::new("ffmpeg")
        .args(["-nostdin", "-v", "quiet"])
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    matches!(
        tokio::time::timeout(Duration::from_secs(20), child.wait()).await,
        Ok(Ok(status)) if status.success()
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_format_whitelist_alone_stops_ffmpeg_following_manifests() {
    if std::process::Command::new("ffmpeg")
        .arg("-version")
        .output()
        .is_err()
    {
        return;
    }
    let (nested, nested_url, nested_task) = fixture(vec![0; 64]).await;
    // Control: without the whitelist this very file makes FFmpeg fetch.
    let (_, url, task) = fixture(mpd(&nested_url).into_bytes()).await;
    run_ffmpeg(&[
        "-protocol_whitelist",
        "http,tcp",
        "-i",
        &url,
        "-f",
        "null",
        "-",
    ])
    .await;
    task.abort();
    if nested.load(Ordering::SeqCst) == 0 {
        // Some FFmpeg builds (e.g. Ubuntu 22.04's) lack the DASH demuxer, so
        // the unprotected control cannot follow the manifest either; there is
        // nothing to prove on this machine.
        eprintln!("skipping: this FFmpeg does not follow DASH manifests");
        nested_task.abort();
        return;
    }
    nested.store(0, Ordering::SeqCst);
    for (name, body) in disguised(&nested_url) {
        let (_, url, task) = fixture(body).await;
        let accepted = run_ffmpeg(&[
            "-protocol_whitelist",
            "http,tcp",
            "-format_whitelist",
            INPUT_FORMATS,
            "-i",
            &url,
            "-f",
            "null",
            "-",
        ])
        .await;
        assert!(!accepted, "{name}");
        task.abort();
    }
    assert_eq!(nested.load(Ordering::SeqCst), 0);
    nested_task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_container_burrata_plays_passes_the_format_whitelist() {
    let dir = tempfile::tempdir().unwrap();
    for (name, codec, extra) in [
        ("a.flac", "flac", vec![]),
        ("a.mp3", "libmp3lame", vec![]),
        ("a.m4a", "aac", vec!["-f", "ipod"]),
        ("a.mp4", "aac", vec!["-f", "mp4"]),
        ("a.ogg", "libopus", vec![]),
        ("a.mka", "libopus", vec![]),
        ("a.webm", "libopus", vec![]),
        ("a.wav", "pcm_s16le", vec![]),
        ("a.aiff", "pcm_s16be", vec![]),
        ("a.aac", "aac", vec!["-f", "adts"]),
        ("a.wma", "wmav2", vec![]),
    ] {
        let path = dir.path().join(name);
        let mut args = vec!["-c:a", codec];
        args.extend(extra);
        if !tones(&path, &args) {
            return;
        }
        let file = path.to_string_lossy().into_owned();
        assert!(
            run_ffmpeg(&[
                "-format_whitelist",
                INPUT_FORMATS,
                "-i",
                &file,
                "-f",
                "null",
                "-"
            ])
            .await,
            "{name} is refused by the whitelist"
        );
    }
}

#[test]
fn sniffing_catches_text_in_any_disguise_and_passes_real_media() {
    use input::playlist_like;
    assert!(playlist_like(b"\xEF\xBB\xBF<?xml version=\"1.0\"?><MPD>"));
    assert!(playlist_like(b"\xEF\xBB\xBF#EXTM3U\n"));
    assert!(playlist_like(&utf16("#EXTM3U\nhttp://a/\n", true)));
    assert!(playlist_like(&utf16("<MPD></MPD>", false)));
    assert!(playlist_like(b"\n\n  \t<SMIL><body/></SMIL>"));
    assert!(playlist_like(b"[playlist]\nFile1=http://a/\n"));
    assert!(playlist_like(
        &[&[0x80u8; 20][..], b"<MPD xmlns=\"urn:mpeg\">"].concat()
    ));
    assert!(playlist_like(
        &[&[0x80u8; 20][..], &[b' '; 700], b"#EXTM3U"].concat()
    ));
    // Binary containers, including audio that starts with silence.
    assert!(!playlist_like(b"fLaC\0\0\0\"\x10\0\x10\0"));
    assert!(!playlist_like(
        b"OggS\0\x02\0\0\0\0\0\0\0\0OpusHead\x01\x02"
    ));
    assert!(!playlist_like(
        &[
            b"RIFF\x24\x08\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec(),
            vec![0; 1000]
        ]
        .concat()
    ));
    // A BWF WAV (iXML), an ID3-tagged MP3 and an MP4 whose tags hold markup.
    assert!(!playlist_like(
        &[
            b"RIFF\x24\x08\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec(),
            b"iXML\x40\0\0\0<?xml version=\"1.0\"?><BWFXML><NOTE>x</NOTE>".to_vec()
        ]
        .concat()
    ));
    assert!(!playlist_like(b"ID3\x04\0\0\0\0\0\x20TXXX<html><rss>"));
    assert!(!playlist_like(b"\x1A\x45\xDF\xA3\x01\0\0\0<?xml"));
    assert!(!playlist_like(b"\xFF\xFB\x90\x00<?xml #EXTM3U"));
    assert!(playlist_like(b"\xEF\xBB\xBF<MPD>"));
    assert!(!playlist_like(
        &[b"\0\0\0\x20ftypM4A \0\0\0\0".to_vec(), vec![0x13; 100]].concat()
    ));
}

// ------------------------------------------------------- the loopback server

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_owner_of_the_input_can_read_it_and_only_once_in_sequence() {
    let data: Vec<u8> = (0..4000u32).map(|n| (n % 251) as u8 | 0x80).collect();
    let mut object = Object::new(data.clone());
    object.ranges = false;
    let (_object, url, task) = object.serve().await;
    let Ok(input::Prepared::Loopback(loopback)) = station(url).prepare(false, 0.0, None).await
    else {
        panic!("a plain file is served through the loopback")
    };
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    // A wrong token learns nothing.
    let wrong = loopback.url().rsplit_once('/').unwrap().0.to_owned() + "/guess";
    assert_eq!(client.get(&wrong).send().await.unwrap().status(), 404);
    // A probe cannot consume the single response a sequential source has.
    assert_eq!(
        client.head(loopback.url()).send().await.unwrap().status(),
        405
    );
    let got = client.get(loopback.url()).send().await.unwrap();
    assert_eq!(got.status(), 200);
    assert_eq!(got.bytes().await.unwrap().to_vec(), data);
    // Nobody else gets a second read of a sequential source.
    assert_eq!(
        client.get(loopback.url()).send().await.unwrap().status(),
        416
    );
    task.abort();
}

#[test]
fn a_connection_from_another_account_is_refused() {
    use std::net::SocketAddr;
    let server: SocketAddr = "127.0.0.1:41000".parse().unwrap();
    let client: SocketAddr = "127.0.0.1:52000".parse().unwrap();
    let table = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n   \
        0: 0100007F:CB20 0100007F:A028 01 00000000:00000000 00:00000000 00000000  1000        0 11 1 0 100 0 0 10 0\n   \
        1: 0100007F:CB20 0100007F:A028 01 00000000:00000000 00:00000000 00000000  4242        0 12 1 0 100 0 0 10 0\n";
    // 0xCB20 = 52000 (client), 0xA028 = 41000 (server).
    assert_eq!(input::connection_owner(table, client, server), Some(1000));
    assert_eq!(input::connection_owner(table, server, client), None);
    let stranger = "   0: 0100007F:CB20 0100007F:A028 01 00000000:00000000 00:00000000 00000000  4242        0 12 1 0 100 0 0 10 0\n";
    assert_eq!(
        input::connection_owner(&format!("header\n{stranger}"), client, server),
        Some(4242)
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_kernel_reports_our_own_account_for_a_loopback_client() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let server = listener.local_addr().unwrap();
    let client = std::net::TcpStream::connect(server).unwrap();
    let (_accepted, _) = listener.accept().unwrap();
    let table = std::fs::read_to_string("/proc/net/tcp").unwrap();
    let owner = input::connection_owner(&table, client.local_addr().unwrap(), server);
    assert_eq!(owner, Some(unsafe { libc::geteuid() }));
    assert!(input::same_account(client.local_addr().unwrap(), server));
    // An unknown connection (no row) is refused, not waved through.
    let stranger: std::net::SocketAddr = "127.0.0.1:9".parse().unwrap();
    assert!(!input::same_account(stranger, server));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_kernel_reports_our_own_account_for_an_ipv6_loopback_client() {
    let Ok(listener) = std::net::TcpListener::bind("[::1]:0") else {
        return;
    };
    let server = listener.local_addr().unwrap();
    let client = std::net::TcpStream::connect(server).unwrap();
    let (_accepted, _) = listener.accept().unwrap();
    let table = std::fs::read_to_string("/proc/net/tcp6").unwrap();
    let owner = input::connection_owner(&table, client.local_addr().unwrap(), server);
    assert_eq!(owner, Some(unsafe { libc::geteuid() }));
    assert!(input::same_account(client.local_addr().unwrap(), server));
}

// ------------------------------------------------------ sources without Range

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_source_without_range_still_seeks_through_a_bounded_spool() {
    let dir = tempfile::tempdir().unwrap();
    let Some(data) = wav(dir.path()) else { return };
    let (stock, log) = stock_ffmpeg(dir.path());
    let limits = StreamLimits::new(dir.path());
    let mut object = Object::new(data);
    object.ranges = false;
    let (_object, url, task) = object.serve().await;
    let response = convert(&limits, lease_plan(&url, Some(&stock)), false, 6.).await;
    audible(response, dir.path(), 6., 880.).await;
    let args = std::fs::read_to_string(log).unwrap();
    assert!(args.contains("-format_whitelist"), "{args}");
    assert!(
        args.lines()
            .any(|l| l.starts_with("file:") && l.contains("/in-")),
        "{args}"
    );
    assert!(!args.contains("http://127.0.0.1"), "{args}");
    // The spool and its budget go with the conversion.
    assert_eq!(std::fs::read_dir(&limits.tmp_dir).unwrap().count(), 0);
    assert_eq!(
        limits.output.available_permits() as u64 * 1024,
        DOWNLOAD_BUDGET
    );

    // Bigger than the cap: refused cleanly instead of filling the disk.
    let small = StreamLimits::new(dir.path()).with_output_budget(1024 * 1024, 4 * 1024);
    let refused = convert(&small, lease_plan(&url, None), false, 6.).await;
    assert_eq!(refused.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(
        std::fs::read_dir(&small.tmp_dir).map_or(0, |d| d.count()),
        0
    );
    task.abort();
}

// ---------------------------------------------------------------- HLS seeking

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_finite_hls_seek_starts_at_the_segment_that_holds_it() {
    let dir = tempfile::tempdir().unwrap();
    let site = dir.path().join("hls");
    std::fs::create_dir_all(&site).unwrap();
    let playlist = site.join("index.m3u8");
    let segments = format!("{}/seg%d.ts", site.display());
    if !tones(
        &playlist,
        &[
            "-c:a",
            "aac",
            "-f",
            "hls",
            "-hls_time",
            "3",
            "-hls_playlist_type",
            "vod",
            "-hls_segment_filename",
            &segments,
        ],
    ) {
        return;
    }
    let requested = Arc::new(Mutex::new(Vec::<String>::new()));
    let log = requested.clone();
    let root = site.clone();
    let app = Router::new().fallback(move |uri: axum::http::Uri| {
        let (log, root) = (log.clone(), root.clone());
        async move {
            let name = uri.path().trim_start_matches('/').to_owned();
            log.lock().unwrap().push(name.clone());
            match std::fs::read(root.join(&name)) {
                Ok(bytes) => Response::new(Body::from(bytes)),
                Err(_) => Response::builder().status(404).body(Body::empty()).unwrap(),
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/index.m3u8", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let limits = StreamLimits::new(dir.path());
    let response = convert(&limits, plan(station(url)), false, 7.).await;
    audible(response, dir.path(), 5., 880.).await;
    let names = requested.lock().unwrap().clone();
    assert!(
        !names.iter().any(|n| n == "seg0.ts" || n == "seg1.ts"),
        "{names:?}"
    );
    assert!(names.iter().any(|n| n == "seg2.ts"), "{names:?}");
    server.abort();
}

// -------------------------------------------------------------- lease pinning

struct PinServer {
    url: String,
    pins: Arc<AtomicUsize>,
}

struct Pin(Arc<AtomicUsize>);

impl Drop for Pin {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[async_trait::async_trait]
impl MediaServerPlayback for PinServer {
    fn pin_lease(&self, _: &str) -> Option<Box<dyn std::any::Any + Send + Sync>> {
        self.pins.fetch_add(1, Ordering::SeqCst);
        Some(Box::new(Pin(self.pins.clone())))
    }
    fn fallback_track(&self, _: &Track) -> Option<Track> {
        None
    }
    async fn resolve(
        &self,
        _: &Track,
        _: &burrata_core::models::Settings,
    ) -> Result<ResolvedSource, String> {
        unreachable!()
    }
    async fn open_lease(
        &self,
        input: &str,
        range: Option<&str>,
    ) -> Result<reqwest::Response, String> {
        TestServer(self.url.clone()).open_lease(input, range).await
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_conversion_keeps_its_lease_pinned_until_it_ends() {
    let dir = tempfile::tempdir().unwrap();
    let Some(data) = wav(dir.path()) else { return };
    let limits = StreamLimits::new(dir.path());
    let (_object, url, task) = Object::new(data).serve().await;
    let pins = Arc::new(AtomicUsize::new(0));
    let source = plan(Remote::Lease {
        server: Arc::new(PinServer {
            url,
            pins: pins.clone(),
        }),
        input: "test lease".into(),
    });
    let response = convert(&limits, source, false, 0.).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(pins.load(Ordering::SeqCst), 1, "pinned while streaming");
    audible(response, dir.path(), 12., 330.).await;
    assert_eq!(pins.load(Ordering::SeqCst), 0, "released at the end");
    task.abort();
}

#[test]
fn only_an_owner_typed_station_gets_more_than_its_exact_origin() {
    let station = |custom: bool| -> burrata_core::radio_types::RadioStation {
        serde_json::from_value(serde_json::json!({
            "id": if custom { "custom:x" } else { "rb:x" },
            "name": "x",
            "streamUrl": "http://192.168.1.9:8000/live",
            "sourceUrl": "",
            "isCustom": custom,
        }))
        .unwrap()
    };
    let base = crate::net_policy::NetPolicy::default();
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let vet = |policy: &crate::net_policy::NetPolicy, url: &str| {
        rt.block_on(policy.vet(&url::Url::parse(url).unwrap()))
            .is_ok()
    };
    let owner = super::station_policy(&base, &station(true));
    let catalog = super::station_policy(&base, &station(false));
    assert!(vet(&owner, "http://192.168.1.9:8000/live"));
    assert!(
        vet(&owner, "http://192.168.1.9:8001/hls"),
        "owner: same host, other port"
    );
    assert!(vet(&catalog, "http://192.168.1.9:8000/live"));
    assert!(
        !vet(&catalog, "http://192.168.1.9:8001/hls"),
        "catalog: exact origin only"
    );
    assert!(!vet(&base, "http://192.168.1.9:8000/live"));
    // A forged flag on a catalog id must not widen trust; the id prefix decides.
    let mut forged = station(false);
    forged.is_custom = true;
    let forged = super::station_policy(&base, &forged);
    assert!(!vet(&forged, "http://192.168.1.9:8001/hls"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_local_file_of_a_low_bitrate_may_grow_when_it_is_converted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("low.opus");
    let made = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i"])
        .arg("anoisesrc=duration=200:sample_rate=48000")
        .args(["-c:a", "libopus", "-b:a", "8k"])
        .arg(&path)
        .status();
    if !made.is_ok_and(|status| status.success()) {
        return;
    }
    let len = std::fs::metadata(&path).unwrap().len();
    let limits = StreamLimits::new(dir.path());
    let local = Plan {
        beats: None,
        analysis_source_id: None,
        origin: Origin::File(path),
        ffmpeg: "ffmpeg".into(),
        direct: None,
        range: None,
        duration: Some(200.),
        gain_db: None,
        candidate: None,
        aac: None,
    };
    let response = convert(&limits, local, true, 0.).await;
    assert_eq!(response.status(), StatusCode::OK);
    let saved = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(saved.len() as u64 > len * 2 + 1024 * 1024, "{len}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_local_tagged_copy_that_cannot_fit_the_budget_is_refused_before_converting() {
    let dir = tempfile::tempdir().unwrap();
    let Some(_) = wav(dir.path()) else { return };
    // Budget far smaller than the file: a clear 413 up front, no temp file.
    let limits = StreamLimits::new(dir.path()).with_output_budget(64 * 1024, 16 * 1024);
    let local = Plan {
        beats: None,
        analysis_source_id: None,
        origin: Origin::File(dir.path().join("tones.wav")),
        ffmpeg: "ffmpeg".into(),
        direct: None,
        range: None,
        duration: None,
        gain_db: None,
        candidate: None,
        aac: None,
    };
    let response = convert(&limits, local, true, 0.).await;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        std::fs::read_dir(&limits.tmp_dir).map_or(0, |d| d.count()),
        0
    );
    assert_eq!(limits.output.available_permits(), 64);
}

#[test]
fn a_temp_file_guard_deletes_on_every_path() {
    let dir = tempfile::tempdir().unwrap();
    let file = input::TempFile::create(dir.path(), "in-", ".x").unwrap();
    let path = file.to_path_buf();
    assert!(path.exists());
    drop(file);
    assert!(!path.exists());
}

#[test]
fn an_mp4_index_that_is_not_first_needs_a_seekable_input() {
    let atom = |name: &[u8; 4], size: u32| {
        let mut v = size.to_be_bytes().to_vec();
        v.extend_from_slice(name);
        v.resize(size as usize, 0);
        v
    };
    let faststart = [atom(b"ftyp", 24), atom(b"moov", 64), atom(b"mdat", 64)].concat();
    let tail = [atom(b"ftyp", 24), atom(b"free", 16), atom(b"mdat", 64)].concat();
    assert!(!input::mp4_index_not_first(&faststart));
    assert!(input::mp4_index_not_first(&tail));
    assert!(!input::mp4_index_not_first(b"fLaC\0\0\0\"\x10"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_m4a_with_its_index_at_the_end_converts_from_a_source_without_range() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tail.m4a");
    // Default muxing writes `moov` after `mdat`: FFmpeg must seek to the end.
    if !tones(&path, &["-c:a", "aac", "-f", "ipod"]) {
        return;
    }
    let data = std::fs::read(&path).unwrap();
    assert!(input::mp4_index_not_first(&data[..data.len().min(4096)]));
    let limits = StreamLimits::new(dir.path());
    let mut object = Object::new(data);
    object.ranges = false;
    let (_object, url, task) = object.serve().await;
    let response = convert(&limits, lease_plan(&url, None), false, 0.).await;
    audible(response, dir.path(), 12., 330.).await;
    assert_eq!(std::fs::read_dir(&limits.tmp_dir).unwrap().count(), 0);
    task.abort();
}

/// Offline end-to-end request through authorization, cold planner, direct-source
/// remux and response cleanup. Only provider extraction is replaced.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guest_public_download_after_restart_and_rejoin() {
    use crate::{guest_access::GuestPermissions, tokens::Tier};
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("test.webm");
    if !tones(&file, &["-c:a", "libopus"]) {
        return;
    }
    let (_, url, upstream) = Object::new(std::fs::read(&file).unwrap()).serve().await;
    let boot = || {
        let mut config = crate::DaemonConfig::new(dir.path().join("data"));
        config.start_playback = false;
        config.use_memory_credentials();
        crate::start(config)
    };
    let first = boot().await.unwrap();
    let listing = Track {
        id: "youtube:abcdefghijk".into(),
        provider: "youtube".into(),
        provider_id: "abcdefghijk".into(),
        title: "Public song".into(),
        artist: "Public artist".into(),
        ..Default::default()
    };
    first
        .service
        .ctx
        .store
        .cache_guest_lookup(&listing)
        .unwrap();
    first.shutdown().await;
    let daemon = boot().await.unwrap();
    let store = &daemon.service.ctx.store;
    let public = store.public_catalog_track(&listing.id).unwrap().unwrap();
    let mut fake = plan(station(url));
    fake.direct = Some(Container::WebmOpus);
    daemon
        .service
        .stream
        .remember_plan("fixture:youtube:abcdefghijk", &public, &fake, None);
    let app = router(
        daemon.service.clone(),
        device_authorizer(daemon.devices.clone()),
        Arc::new(StreamSigner::new(vec![1; 32], daemon.devices.clone())),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for who in ["guest-first", "guest-rejoined"] {
        let (_, token) = daemon
            .devices
            .create_guest(
                who,
                Tier::Read,
                None,
                Some(GuestPermissions {
                    search_online: true,
                    save_to_device: true,
                    library_access: Some(Default::default()),
                    ..Default::default()
                }),
            )
            .unwrap();
        let response = reqwest::Client::new()
            .get(format!(
                "http://{address}/v1/stream/{}/download",
                listing.id
            ))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.bytes().await.unwrap();
        for tag in ["Public song", "Public artist"] {
            assert!(bytes
                .windows(tag.len())
                .any(|window| window == tag.as_bytes()));
        }
    }
    // Revoke while the upstream request is blocked, before headers or audio.
    let ready = Arc::new(tokio::sync::Notify::new());
    let entered = ready.clone();
    let stalled = Router::new().route(
        "/",
        get(move || async move {
            entered.notify_one();
            std::future::pending::<String>().await
        }),
    );
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut slow = plan(station(format!("http://{}/", socket.local_addr().unwrap())));
    slow.direct = Some(Container::WebmOpus);
    let blocked = tokio::spawn(async move { axum::serve(socket, stalled).await.unwrap() });
    // The copy made for the others would answer at once.
    daemon.service.stream.converted.clear();
    daemon
        .service
        .stream
        .remember_plan("true:youtube:abcdefghijk", &public, &slow, None);
    let grant = GuestPermissions {
        search_online: true,
        save_to_device: true,
        library_access: Some(Default::default()),
        ..Default::default()
    };
    let (guest, token) = daemon
        .devices
        .create_guest("guest-stalled", Tier::Read, None, Some(grant.clone()))
        .unwrap();
    let request = tokio::spawn(
        reqwest::Client::new()
            .get(format!(
                "http://{address}/v1/stream/{}/download",
                listing.id
            ))
            .bearer_auth(token)
            .send(),
    );
    tokio::time::timeout(Duration::from_secs(5), ready.notified())
        .await
        .unwrap();
    daemon
        .devices
        .set_guest_permissions(
            &guest.id,
            GuestPermissions {
                save_to_device: false,
                ..grant
            },
        )
        .unwrap();
    let response = tokio::time::timeout(Duration::from_secs(3), request)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    blocked.abort();
    upstream.abort();
    server.abort();
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guest_album_page_rows_play_and_say_nothing_about_the_host() {
    use crate::{guest_access::GuestPermissions, tokens::Tier};
    let dir = tempfile::tempdir().unwrap();
    let mut config = crate::DaemonConfig::new(dir.path().join("data"));
    config.start_playback = false;
    config.use_memory_credentials();
    let daemon = crate::start(config).await.unwrap();
    let store = &daemon.service.ctx.store;
    let (_, token) = daemon
        .devices
        .create_guest(
            "guest-album",
            Tier::Read,
            None,
            Some(GuestPermissions {
                search_online: true,
                library_access: Some(Default::default()),
                ..Default::default()
            }),
        )
        .unwrap();
    let device = daemon.devices.authenticate(&token).unwrap();
    let authorize = |id: &'static str, download: bool| {
        authorize_guest_stream(
            &daemon.service.ctx,
            &daemon.devices,
            Some(&device),
            id,
            download,
            true,
        )
    };
    let id = "catalog:monochrome:323456789012345678";
    let row = Track {
        id: id.into(),
        provider: "catalog".into(),
        provider_id: "monochrome:323456789012345678".into(),
        source_url: "https://tracks.monochrome.st/track/323456789012345678".into(),
        title: "Public title".into(),
        artist: "Public artist".into(),
        artwork_url: Some("http://192.168.0.1/art".into()),
        duration_seconds: Some(200.0),
        ..Default::default()
    };
    // The host owns it, with an edit. A guest who never saw the page learns nothing.
    let mine = Track {
        title: "Host edit".into(),
        local_path: Some("/private/host.flac".into()),
        ..row.clone()
    };
    store.save_track(&mine).unwrap();
    assert!(authorize(id, false).await.is_err());
    // The album page showed it to the guest.
    store.remember_guest_catalog_track(&row).unwrap();
    let grant = authorize(id, false).await.unwrap();
    assert!(grant.public_only);
    let public = grant.track.unwrap();
    assert_eq!(public.title, "Public title");
    assert_eq!(public.source_url, row.source_url);
    assert!(public.local_path.is_none() && public.artwork_url.is_none());
    assert!(
        authorize(id, true).await.is_err(),
        "no save-to-device grant"
    );
    assert!(authorize("catalog:monochrome:999999999999999999", false)
        .await
        .is_err());
    daemon.shutdown().await;
}

/// Two hosts, one of which owns the song (with an edit) and looked it up: a guest's answers
/// are the same on both, before and after the public lookup knows the song.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_guest_cannot_tell_whether_the_host_has_a_song() {
    use crate::{guest_access::GuestPermissions, tokens::Tier};
    const ID: &str = "youtube:twohostsAAA";
    let song = Track {
        id: ID.into(),
        provider: "youtube".into(),
        provider_id: "twohostsAAA".into(),
        title: "Public title".into(),
        artist: "Public artist".into(),
        ..Default::default()
    };
    let mut hosts = Vec::new();
    for owns in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::DaemonConfig::new(dir.path().join("data"));
        config.start_playback = false;
        config.use_memory_credentials();
        let daemon = crate::start(config).await.unwrap();
        if owns {
            daemon
                .service
                .ctx
                .store
                .save_track(&Track {
                    title: "Host edit".into(),
                    local_path: Some("/private/host.flac".into()),
                    favorite: true,
                    ..song.clone()
                })
                .unwrap();
        }
        let (_, token) = daemon
            .devices
            .create_guest(
                "guest-two-hosts",
                Tier::Read,
                None,
                Some(GuestPermissions {
                    search_online: true,
                    save_to_device: true,
                    library_access: Some(Default::default()),
                    ..Default::default()
                }),
            )
            .unwrap();
        let device = daemon.devices.authenticate(&token).unwrap();
        hosts.push((daemon, device, dir));
    }
    for known in [false, true] {
        *burrata_providers::discovery::TEST_LOOKUPS.lock().unwrap() =
            if known { vec![song.clone()] } else { vec![] };
        let mut answers = Vec::new();
        for (daemon, device, _) in &hosts {
            let ids = vec![ID.to_owned()];
            let listed =
                guest_record_visibility(&daemon.service.ctx, &daemon.devices, device, &ids)
                    .await
                    .unwrap();
            let grant = authorize_guest_stream(
                &daemon.service.ctx,
                &daemon.devices,
                Some(device),
                ID,
                false,
                true,
            )
            .await
            .map(|grant| (grant.public_only, grant.track));
            let after = daemon.service.ctx.store.public_catalog_track(ID).unwrap();
            answers.push((listed, grant, after));
        }
        assert_eq!(answers[0], answers[1], "known: {known}");
        assert_eq!(answers[0].1.is_ok(), known);
        if let Ok((_, Some(track))) = &answers[0].1 {
            assert_eq!(track.title, "Public title");
        }
    }
    burrata_providers::discovery::TEST_LOOKUPS
        .lock()
        .unwrap()
        .clear();
    for (daemon, ..) in hosts {
        daemon.shutdown().await;
    }
}

/// A signed-in Spotify that knows every well-formed id and counts its lookups. Set `.1` to
/// answer every lookup with that error.
#[derive(Default)]
struct FakeSpotify(
    std::sync::atomic::AtomicUsize,
    Mutex<Option<String>>,
    std::sync::atomic::AtomicUsize,
    // Run once after dispatch and before the provider finishes a lookup.
    Mutex<Option<Box<dyn FnOnce() + Send>>>,
);

/// Spotify's cooldown is one per process: tests that look songs up take turns.
static SPOTIFY_LOOKUPS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[async_trait::async_trait]
impl burrata_providers::provider_transport::ProviderTransport for FakeSpotify {
    fn provider_operations_supported(&self) -> bool {
        true
    }
    async fn provider_operation(
        &self,
        _provider: &str,
        operation: &str,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        use serde_json::json;
        if matches!(operation, "getPlaylist" | "getTrack") {
            if let Some(change_grant) = self.3.lock().unwrap().take() {
                change_grant();
            }
        }
        match operation {
            "status" => Ok(json!({"accountId":"fixture","displayName":"Host account name"})),
            "getTrack" => {
                self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if let Some(error) = self.1.lock().unwrap().clone() {
                    return Err(error);
                }
                let id = args["trackId"].as_str().unwrap_or_default();
                let url = format!("https://open.spotify.com/track/{id}");
                Ok(json!({"accountId":"fixture","items":[{
                    "id":id,"kind":"track","title":"Fixture track","subtitle":"Fixture artist",
                    "url":url,"artworkUrl":null,
                    "data":{"id":id,"title":"Fixture track","artist":"Fixture artist",
                        "album":"Fixture album","durationSeconds":230.0,"url":url}
                }]}))
            }
            "getAlbum" => {
                let id = args["albumId"].as_str().unwrap();
                Ok(
                    json!({"accountId":"fixture","album":{"id":id,"kind":"album",
                    "title":"Fixture album","url":format!("https://open.spotify.com/album/{id}")}}),
                )
            }
            "getAlbumTracks" => {
                let id = "L".repeat(22);
                Ok(json!({"accountId":"fixture","items":[{
                    "trackId":id,"title":"Public album track","artist":"Fixture artist",
                    "url":format!("https://open.spotify.com/track/{id}"),"durationSeconds":220.
                }]}))
            }
            "search" if args["kind"] == "track" => {
                let id = "Q".repeat(22);
                Ok(json!({"accountId":"fixture","items":[{
                    "id":id,"kind":"track","title":"Public search track","subtitle":"Fixture artist",
                    "url":format!("https://open.spotify.com/track/{id}"),
                    "data":{"artist":"Fixture artist","durationSeconds":230.}
                }]}))
            }
            "search" if args["kind"] == "playlist" => {
                let id = "V".repeat(22);
                Ok(json!({"accountId":"fixture","items":[{
                    "id":id,"kind":"playlist","title":"Catalog mix",
                    "url":format!("https://open.spotify.com/playlist/{id}"),"canEdit":true,
                    "data":{"id":id,"canEdit":true,"writeCapabilities":{"add":true}}
                }]}))
            }
            "getPlaylist" => {
                self.2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let id = args["playlistId"].as_str().unwrap_or_default();
                let song = "P".repeat(22);
                let mut raw = json!({"accountId":"fixture",
                    "playlist":{"id":id,"url":format!("https://open.spotify.com/playlist/{id}"),
                        "title":"Fixture mix","total":1},
                    "entries":[{"entryId":"entry-one","trackId":song,"title":"Fixture track",
                        "artist":"Fixture artist",
                        "url":format!("https://open.spotify.com/track/{song}")}],
                    "total":1,"complete":true});
                if id == "V".repeat(22) {
                    raw["publicPlaylistVerified"] = json!(true);
                    raw["playlist"]["visibility"] = json!("public");
                    raw["playlist"]["isPublic"] = json!(true);
                    raw["playlist"]["ownerName"] = json!("Fixture host account profile");
                    raw["playlist"]["canEdit"] = json!(true);
                    raw["entries"][0]["durationSeconds"] = json!(180.);
                }
                Ok(raw)
            }
            other => Err(format!("unexpected operation {other}")),
        }
    }
    async fn provider_operation_cancellable(
        &self,
        provider: &str,
        operation: &str,
        args: serde_json::Value,
        _cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    ) -> Result<serde_json::Value, String> {
        self.provider_operation(provider, operation, args).await
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_guest_plays_public_spotify_songs_from_public_audio() {
    let _turn = SPOTIFY_LOOKUPS.lock().await;
    use crate::{
        guest_access::{GuestPermissions, SpotifyAccess},
        tokens::Tier,
    };
    use serde_json::{json, Value};
    let dir = tempfile::tempdir().unwrap();
    let (_, url, upstream) = Object::new(b"PUBLIC PROVIDER AUDIO".to_vec()).serve().await;
    let mut config = crate::DaemonConfig::new(dir.path().join("data"));
    config.start_playback = false;
    config.use_memory_credentials();
    let daemon = crate::start(config).await.unwrap();
    let spotify = Arc::new(FakeSpotify::default());
    let mut ctx = daemon.service.ctx.clone();
    ctx.remote_playlists = Some(Arc::new(
        burrata_providers::remote_playlists::RemotePlaylistService::new(
            ctx.store.clone(),
            spotify.clone(),
        ),
    ));
    let lookups = || spotify.0.load(std::sync::atomic::Ordering::SeqCst);
    let song = |letter: &str| format!("spotify:{}", letter.repeat(22));
    let (old, other, cached) = (song("A"), song("B"), song("C"));
    ctx.store
        .cache_guest_spotify_track(&Track {
            id: cached.clone(),
            provider: "spotify".into(),
            provider_id: "C".repeat(22),
            source_url: format!("https://open.spotify.com/track/{}", "C".repeat(22)),
            title: "Fixture track".into(),
            artist: "Fixture artist".into(),
            album: Some("Fixture album".into()),
            duration_seconds: Some(230.0),
            ..Default::default()
        })
        .unwrap();
    // The host's saved copy, with an edit, is never what a guest is given.
    ctx.store
        .save_track(&Track {
            id: other.clone(),
            provider: "spotify".into(),
            provider_id: "B".repeat(22),
            title: "The host's own edit".into(),
            duration_seconds: Some(200.0),
            ..Default::default()
        })
        .unwrap();

    let grant = |spotify, search_online| GuestPermissions {
        search_online,
        spotify,
        library_access: Some(Default::default()),
        ..Default::default()
    };
    let join = |name: &str| {
        let (record, token) = daemon
            .devices
            .create_guest(
                name,
                Tier::Read,
                None,
                Some(grant(SpotifyAccess::Search, true)),
            )
            .unwrap();
        (record, daemon.devices.authenticate(&token).unwrap(), token)
    };
    let (record, device, token) = join("guest-spotify");
    let authorize = |device: &Device, id: String, signing: bool| {
        let (ctx, devices, device) = (ctx.clone(), daemon.devices.clone(), device.clone());
        async move { authorize_guest_stream(&ctx, &devices, Some(&device), &id, false, signing).await }
    };

    let service = crate::service::DaemonService::new(
        ctx.clone(),
        burrata_service::EventBus::new(None),
        &dir.path().join("second"),
    );
    let remote = crate::remote_http::RemoteState::new(
        service,
        daemon.devices.clone(),
        crate::remote::RemotePolicy {
            remote_manage: false,
        },
        Arc::new(StreamSigner::new(vec![1; 32], daemon.devices.clone())),
    );
    let call = |token: String, name: &'static str, arguments: Value| {
        let remote = remote.clone();
        async move {
            let mut headers = HeaderMap::new();
            headers.insert(
                header::AUTHORIZATION,
                format!("Bearer {token}").parse().unwrap(),
            );
            let body = serde_json::from_value(json!({"name":name,"arguments":arguments})).unwrap();
            let (status, reply) =
                crate::remote_http::call_response(&remote, &headers, Ok(axum::Json(body)), false)
                    .await;
            (status, reply.0.to_string())
        }
    };

    // A song nobody showed this host before is looked up, once, and gives public details.
    let (status, reply) = call(token.clone(), "get_track", json!({"trackId": old})).await;
    assert_eq!(status, StatusCode::OK);
    assert!(reply.contains("Fixture track"), "{reply}");
    assert!(!reply.contains("Host account name"), "{reply}");
    assert_eq!(lookups(), 1);
    let (status, edited) = call(token.clone(), "get_track", json!({"trackId": other})).await;
    assert_eq!(status, StatusCode::OK);
    assert!(edited.contains("Fixture track"), "{edited}");
    assert!(!edited.contains("own edit"), "{edited}");
    // A cached song and a looked-up one answer alike.
    let (_, from_cache) = call(token.clone(), "get_track", json!({"trackId": cached})).await;
    assert_eq!(from_cache.replace(&"C".repeat(22), &"A".repeat(22)), reply);

    // A rejoined guest plays a song from its old history, from public audio.
    let (_, rejoined, _) = join("guest-spotify-again");
    let signed = authorize(&rejoined, old.clone(), true).await.unwrap();
    assert!(signed.public_only, "never the host's file or account");
    let public = signed.track.unwrap();
    let mut fake = plan(station(url.clone()));
    fake.direct = Some(Container::Mp3);
    fake.duration = Some(230.0);
    daemon
        .service
        .stream
        .remember_plan(&format!("fixture:{old}"), &public, &fake, None);
    let response = serve_authorized(
        StreamState {
            service: daemon.service.clone(),
            auth: device_authorizer(daemon.devices.clone()),
            signer: Arc::new(StreamSigner::new(vec![1; 32], daemon.devices.clone())),
        },
        Caller {
            key: rejoined.id.clone(),
            device: Some(rejoined.clone()),
            owner_diagnostics: false,
        },
        old.clone(),
        StreamQuery {
            tags: Some("0".into()),
            ..Default::default()
        },
        Method::GET,
        HeaderMap::new(),
        false,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    assert_eq!(&bytes[..], b"PUBLIC PROVIDER AUDIO");

    // Below Spotify search, or without Search online: refused at once, cached or not.
    for permissions in [
        grant(SpotifyAccess::Matching, true),
        grant(SpotifyAccess::Off, true),
        grant(SpotifyAccess::Playlists, false),
    ] {
        daemon
            .devices
            .set_guest_permissions(&record.id, permissions)
            .unwrap();
        let before = lookups();
        for id in [&old, &cached, &song("D")] {
            assert!(authorize(&device, id.clone(), true).await.is_err());
            let (_, refused) = call(token.clone(), "get_track", json!({"trackId": id})).await;
            assert!(refused.contains("TOKEN_SCOPE_DENIED"), "{refused}");
        }
        assert_eq!(lookups(), before);
    }

    // A party guest gets none.
    let (_, party_token) = daemon
        .devices
        .create_guest("guest-party-spotify", Tier::Read, None, None)
        .unwrap();
    let party_guest = daemon.devices.authenticate(&party_token).unwrap();
    assert!(authorize_stream(
        &ctx,
        &daemon.devices,
        &daemon.service.party,
        Some(&party_guest),
        &old,
        false,
        true,
    )
    .await
    .is_err());

    // Sixty asked-for songs a minute, then 429, cached or not.
    let (_, _, token) = join("guest-spotify-flood");
    for _ in 0..60 {
        let (status, _) = call(token.clone(), "get_track", json!({"trackId": cached})).await;
        assert_eq!(status, StatusCode::OK);
        // The tool budget is shorter than the song budget: stay under it.
        tokio::time::sleep(Duration::from_millis(170)).await;
    }
    // Like every tool refusal, it is in the reply's body.
    let (_, refused) = call(token, "get_track", json!({"trackId": cached})).await;
    assert!(refused.contains("RATE_LIMITED"), "{refused}");
    daemon.shutdown().await;
    upstream.abort();
}

/// A daemon whose Spotify is a [`FakeSpotify`], a guest who may open the host's playlists,
/// and tool calls over that daemon.
async fn spotify_guest(
    dir: &FsPath,
    spotify: Arc<FakeSpotify>,
) -> (
    crate::RunningDaemon,
    burrata_service::ServiceCtx,
    crate::remote_http::RemoteState,
    Device,
    String,
) {
    use crate::{
        guest_access::{GuestPermissions, SpotifyAccess},
        tokens::Tier,
    };
    let mut config = crate::DaemonConfig::new(dir.join("data"));
    config.start_playback = false;
    config.use_memory_credentials();
    let daemon = crate::start(config).await.unwrap();
    let mut ctx = daemon.service.ctx.clone();
    let remote_playlists = Arc::new(
        burrata_providers::remote_playlists::RemotePlaylistService::new(ctx.store.clone(), spotify),
    );
    // The web search handler uses the daemon's existing discovery service.
    // Album reads and search must see the same signed-in test transport.
    ctx.discovery
        .as_ref()
        .expect("daemon discovery")
        .set_remote_service(remote_playlists.clone());
    ctx.remote_playlists = Some(remote_playlists);
    let service = crate::service::DaemonService::new(
        ctx.clone(),
        burrata_service::EventBus::new(None),
        &dir.join("second"),
    );
    let remote = crate::remote_http::RemoteState::new(
        service,
        daemon.devices.clone(),
        crate::remote::RemotePolicy {
            remote_manage: false,
        },
        Arc::new(StreamSigner::new(vec![1; 32], daemon.devices.clone())),
    );
    let (_, token) = daemon
        .devices
        .create_guest(
            "guest-spotify-playlists",
            Tier::Read,
            None,
            Some(GuestPermissions {
                search_online: true,
                spotify: SpotifyAccess::Playlists,
                library_access: Some(Default::default()),
                ..Default::default()
            }),
        )
        .unwrap();
    let device = daemon.devices.authenticate(&token).unwrap();
    (daemon, ctx, remote, device, token)
}

async fn spotify_call(
    remote: &crate::remote_http::RemoteState,
    token: &str,
    name: &str,
    arguments: serde_json::Value,
) -> String {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::AUTHORIZATION,
        format!("Bearer {token}").parse().unwrap(),
    );
    let body = serde_json::from_value(serde_json::json!({"name":name,"arguments":arguments}));
    let (_, reply) =
        crate::remote_http::call_response(remote, &headers, Ok(axum::Json(body.unwrap())), false)
            .await;
    reply.0.to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_guest_saves_a_song_the_host_never_saw_and_hears_the_same_either_way() {
    use crate::{guest_access::GuestPermissions, tokens::Tier};
    let song = Track {
        id: "youtube:neverSeen01".into(),
        provider: "youtube".into(),
        provider_id: "neverSeen01".into(),
        title: "Public song".into(),
        artist: "Public artist".into(),
        ..Default::default()
    };
    let mut replies = Vec::new();
    for owned in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::DaemonConfig::new(dir.path().join("data"));
        config.start_playback = false;
        config.use_memory_credentials();
        let daemon = crate::start(config).await.unwrap();
        let store = &daemon.service.ctx.store;
        store.cache_guest_lookup(&song).unwrap();
        if owned {
            store
                .save_track(&Track {
                    title: "Private host edit".into(),
                    ..song.clone()
                })
                .unwrap();
        } else {
            assert!(store.get_track(&song.id).unwrap().is_none());
        }
        let remote = crate::remote_http::RemoteState::new(
            daemon.service.clone(),
            daemon.devices.clone(),
            crate::remote::RemotePolicy {
                remote_manage: false,
            },
            Arc::new(StreamSigner::new(vec![1; 32], daemon.devices.clone())),
        );
        let (_, token) = daemon
            .devices
            .create_guest(
                "guest-saver",
                Tier::Read,
                None,
                Some(GuestPermissions {
                    save_playlists_on_server: true,
                    ..may_save(false)
                }),
            )
            .unwrap();
        let reserved = spotify_call(
            &remote,
            &token,
            "create_playlist",
            serde_json::json!({"name":"Mine"}),
        )
        .await;
        let id = reserved
            .split("\"playlistId\":\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .unwrap_or_else(|| panic!("{reserved}"))
            .to_owned();
        let saved = spotify_call(
            &remote,
            &token,
            "add_tracks_to_playlist",
            serde_json::json!({"playlistId":id,"trackIds":[song.id]}),
        )
        .await;
        assert!(saved.contains("\"added\":1"), "{saved}");
        replies.push(saved.replace(&id, "playlist"));
        let kept = store.get_track(&song.id).unwrap().unwrap();
        assert_eq!(
            kept.title,
            if owned {
                "Private host edit"
            } else {
                "Public song"
            }
        );
        daemon.shutdown().await;
    }
    assert_eq!(replies[0], replies[1]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_guests_cursor_this_server_did_not_write_starts_the_search_over() {
    use crate::{
        guest_access::{GuestLibraryAccess, GuestPermissions},
        tokens::Tier,
    };
    let dir = tempfile::tempdir().unwrap();
    let mut config = crate::DaemonConfig::new(dir.path().join("data"));
    config.start_playback = false;
    config.use_memory_credentials();
    let daemon = crate::start(config).await.unwrap();
    let remote = crate::remote_http::RemoteState::new(
        daemon.service.clone(),
        daemon.devices.clone(),
        crate::remote::RemotePolicy {
            remote_manage: false,
        },
        Arc::new(StreamSigner::new(vec![1; 32], daemon.devices.clone())),
    );
    let (_, token) = daemon
        .devices
        .create_guest(
            "guest-pager",
            Tier::Read,
            None,
            Some(GuestPermissions {
                library_access: Some(GuestLibraryAccess {
                    saved_library: true,
                    ..Default::default()
                }),
                ..Default::default()
            }),
        )
        .unwrap();
    let mut search =
        serde_json::json!({"query":"Fixture","sourceIds":["library"],"kinds":["track"]});
    let first = spotify_call(&remote, &token, "search_source", search.clone()).await;
    assert!(!first.contains("restarted"), "{first}");
    search["cursor"] = "dsb1:eyJzb3VyY2VJZCI6ImxpYnJhcnkifQ".into();
    let over = spotify_call(&remote, &token, "search_source", search).await;
    assert!(over.contains("\"restarted\":true"), "{over}");
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spotify_public_search_excludes_playlist_bindings_and_edit_state() {
    use crate::guest_access::SpotifyAccess;
    use serde_json::json;

    let _turn = SPOTIFY_LOOKUPS.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let (daemon, _, remote, device, token) =
        spotify_guest(dir.path(), Arc::new(FakeSpotify::default())).await;
    let args = json!({"provider":"spotify","kind":"playlist","query":"Fixture"});
    let account = spotify_call(&remote, &token, "search_remote_playlists", args.clone()).await;
    assert!(
        account.contains("Catalog mix") && account.contains("canEdit"),
        "{account}"
    );
    let mut perms = daemon.devices.guest_permissions(&device.id).unwrap();
    perms.spotify = SpotifyAccess::Search;
    daemon
        .devices
        .set_guest_permissions(&device.id, perms)
        .unwrap();
    for (tool, args) in [
        ("search_remote_playlists", args),
        (
            "search_source",
            json!({"query":"Fixture","sourceIds":["spotify"],"kinds":["playlist"]}),
        ),
    ] {
        let public = spotify_call(&remote, &token, tool, args).await;
        assert!(public.contains("Catalog mix"), "{public}");
        for field in [
            "accountId",
            "canEdit",
            "writeCapabilities",
            "imported",
            "bindingId",
            "collectionId",
        ] {
            assert!(!public.contains(field), "{tool} retained {field}: {public}");
        }
    }
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spotify_reads_require_the_original_live_grant_through_completion() {
    use crate::guest_access::SpotifyAccess;
    use serde_json::json;
    let _turn = SPOTIFY_LOOKUPS.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let spotify = Arc::new(FakeSpotify::default());
    let (daemon, ctx, remote, device, token) = spotify_guest(dir.path(), spotify.clone()).await;
    let mut search = daemon.devices.guest_permissions(&device.id).unwrap();
    search.spotify = SpotifyAccess::Search;
    let account_only = json!({"provider":"spotify","playlistId":"U".repeat(22)});
    let before = spotify_call(&remote, &token, "get_remote_playlist", account_only.clone()).await;
    assert!(before.contains("Fixture mix"), "{before}");

    let devices = daemon.devices.clone();
    let id = device.id.clone();
    let downgraded = search.clone();
    *spotify.3.lock().unwrap() = Some(Box::new(move || {
        devices.set_guest_permissions(&id, downgraded).unwrap();
    }));
    let denied = spotify_call(&remote, &token, "get_remote_playlist", account_only).await;
    assert!(
        denied.contains("TOKEN_SCOPE_DENIED") && !denied.contains("Fixture mix"),
        "{denied}"
    );

    let devices = daemon.devices.clone();
    let id = device.id.clone();
    *spotify.3.lock().unwrap() = Some(Box::new(move || {
        let mut off = search.clone();
        off.spotify = SpotifyAccess::Off;
        devices.set_guest_permissions(&id, off).unwrap();
        devices.set_guest_permissions(&id, search).unwrap();
    }));
    let denied = spotify_call(
        &remote,
        &token,
        "get_remote_playlist",
        json!({"provider":"spotify","playlistId":"V".repeat(22)}),
    )
    .await;
    assert!(
        denied.contains("TOKEN_SCOPE_DENIED") && !denied.contains("Fixture mix"),
        "{denied}"
    );

    let devices = daemon.devices.clone();
    *spotify.3.lock().unwrap() = Some(Box::new(move || {
        devices.set_guest_sharing(None, None, None, true).unwrap();
    }));
    let song = format!("spotify:{}", "X".repeat(22));
    let grant =
        authorize_guest_stream(&ctx, &daemon.devices, Some(&device), &song, false, true).await;
    assert!(daemon.devices.paused(&device.id));
    assert!(matches!(grant, Err(Refused::NotAllowed)));
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spotify_search_opens_only_verified_public_playlist_pages() {
    use crate::guest_access::SpotifyAccess;
    use serde_json::json;
    let _turn = SPOTIFY_LOOKUPS.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let spotify = Arc::new(FakeSpotify::default());
    let (daemon, ctx, remote, device, token) = spotify_guest(dir.path(), spotify.clone()).await;
    let mut perms = daemon.devices.guest_permissions(&device.id).unwrap();
    perms.spotify = SpotifyAccess::Search;
    // Public playlist inspection follows Spotify Search independently of online playback.
    perms.search_online = false;
    daemon
        .devices
        .set_guest_permissions(&device.id, perms.clone())
        .unwrap();
    let checked = spotify_call(
        &remote,
        &token,
        "get_remote_playlist",
        json!({"provider":"spotify","playlistId":"V".repeat(22),"publicOnly":false}),
    )
    .await;
    assert!(checked.contains("Fixture mix"), "{checked}");
    assert!(
        !checked.contains("Fixture host account profile"),
        "{checked}"
    );
    assert!(!checked.contains("canEdit"), "{checked}");
    assert!(!checked.contains("accountId"), "{checked}");
    let song = format!("spotify:{}", "P".repeat(22));
    assert!(ctx.store.get_track(&song).unwrap().is_none());
    assert!(ctx.store.guest_spotify_track(&song).unwrap().is_some());
    assert!(
        authorize_guest_stream(&ctx, &daemon.devices, Some(&device), &song, false, true)
            .await
            .is_err()
    );
    let unverified = spotify_call(
        &remote,
        &token,
        "get_remote_playlist",
        json!({"provider":"spotify","playlistId":"U".repeat(22),"publicOnly":true}),
    )
    .await;
    assert!(
        unverified.contains("Spotify did not confirm that this playlist page is public."),
        "{unverified}"
    );
    assert!(!unverified.contains("TOKEN_SCOPE_DENIED"), "{unverified}");
    assert!(!unverified.contains("Fixture mix"), "{unverified}");
    let account = spotify_call(
        &remote,
        &token,
        "list_remote_playlists",
        json!({"provider":"spotify"}),
    )
    .await;
    assert!(account.contains("TOKEN_SCOPE_DENIED"), "{account}");
    perms.search_online = true;
    daemon
        .devices
        .set_guest_permissions(&device.id, perms)
        .unwrap();
    let signed = authorize_guest_stream(&ctx, &daemon.devices, Some(&device), &song, false, true)
        .await
        .unwrap();
    assert!(signed.public_only);
    assert_eq!(signed.track.unwrap().title, "Fixture track");
    assert_eq!(spotify.0.load(std::sync::atomic::Ordering::SeqCst), 0);
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unverified_public_spotify_reads_spend_quota_after_the_permission_gate() {
    use crate::guest_access::SpotifyAccess;
    use serde_json::json;
    use std::sync::atomic::Ordering;

    let _turn = SPOTIFY_LOOKUPS.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let spotify = Arc::new(FakeSpotify::default());
    let (daemon, _, remote, device, token) = spotify_guest(dir.path(), spotify.clone()).await;
    let mut perms = daemon.devices.guest_permissions(&device.id).unwrap();
    perms.spotify = SpotifyAccess::Matching;
    daemon
        .devices
        .set_guest_permissions(&device.id, perms.clone())
        .unwrap();
    let args = json!({"provider":"spotify","playlistId":"U".repeat(22)});
    for _ in 0..21 {
        let refusal = spotify_call(&remote, &token, "get_remote_playlist", args.clone()).await;
        assert!(refusal.contains("TOKEN_SCOPE_DENIED"), "{refusal}");
    }
    assert_eq!(spotify.2.load(Ordering::SeqCst), 0);

    perms.spotify = SpotifyAccess::Search;
    daemon
        .devices
        .set_guest_permissions(&device.id, perms)
        .unwrap();
    for _ in 0..20 {
        let refusal = spotify_call(&remote, &token, "get_remote_playlist", args.clone()).await;
        assert!(
            refusal.contains("Spotify did not confirm that this playlist page is public."),
            "{refusal}"
        );
        assert!(!refusal.contains("Fixture mix"), "{refusal}");
    }
    let limited = spotify_call(&remote, &token, "get_remote_playlist", args).await;
    assert!(limited.contains("RATE_LIMITED"), "{limited}");
    assert_eq!(spotify.2.load(Ordering::SeqCst), 20);
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guest_spotify_catalog_pages_seed_details_and_signing_but_a_forged_cursor_cannot() {
    use crate::guest_access::SpotifyAccess;
    use serde_json::json;
    use std::sync::atomic::Ordering;

    let _turn = SPOTIFY_LOOKUPS.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let spotify = Arc::new(FakeSpotify::default());
    let (daemon, ctx, remote, device, token) = spotify_guest(dir.path(), spotify.clone()).await;
    let mut perms = daemon.devices.guest_permissions(&device.id).unwrap();
    perms.spotify = SpotifyAccess::Search;
    daemon
        .devices
        .set_guest_permissions(&device.id, perms.clone())
        .unwrap();
    let album_song = "L".repeat(22);
    let album_song_id = format!("spotify:{album_song}");
    ctx.store
        .save_track(&Track {
            id: album_song_id.clone(),
            provider: "spotify".into(),
            provider_id: album_song.clone(),
            title: "Private edit".into(),
            ..Default::default()
        })
        .unwrap();

    let page = spotify_call(
        &remote,
        &token,
        "get_remote_album_tracks",
        json!({"albumId":"A".repeat(22)}),
    )
    .await;
    assert!(page.contains("Public album track"), "{page}");
    let search = spotify_call(
        &remote,
        &token,
        "search_source",
        json!({"query":"Fixture","sourceIds":["spotify"],"kinds":["track"]}),
    )
    .await;
    assert!(search.contains("Public search track"), "{search}");
    for (item, expected) in [
        (album_song.clone(), "Public album track"),
        ("Q".repeat(22), "Public search track"),
    ] {
        let detail = spotify_call(
            &remote,
            &token,
            "get_remote_track",
            json!({"provider":"spotify","trackId":item}),
        )
        .await;
        assert!(detail.contains(expected), "{detail}");
        assert!(!detail.contains("Private edit"), "{detail}");
        let id = format!("spotify:{item}");
        let grant = authorize_guest_stream(&ctx, &daemon.devices, Some(&device), &id, false, true)
            .await
            .unwrap();
        assert!(grant.public_only);
        assert_eq!(grant.track.unwrap().title, expected);
        assert!(
            authorize_guest_stream(&ctx, &daemon.devices, Some(&device), &id, true, true)
                .await
                .is_err()
        );
    }
    assert_eq!(spotify.0.load(Ordering::SeqCst), 0);

    let forged = "F".repeat(22);
    let forged_id = format!("spotify:{forged}");
    let cursor = burrata_providers::discovery::buffered_track_cursor(
        "Fixture",
        Track {
            id: forged_id.clone(),
            provider: "spotify".into(),
            provider_id: forged.clone(),
            source_url: format!("https://open.spotify.com/track/{forged}"),
            title: "Client edit".into(),
            ..Default::default()
        },
        &device.id,
        &daemon.devices.issued(&device.id).unwrap(),
    );
    spotify_call(
        &remote,
        &token,
        "search_source",
        json!({"query":"Fixture","sourceIds":["spotify"],"kinds":["track"],"cursor":cursor}),
    )
    .await;
    assert!(ctx.store.guest_spotify_track(&forged_id).unwrap().is_none());
    assert!(ctx.store.get_track(&forged_id).unwrap().is_none());
    let cursor = burrata_providers::discovery::buffered_track_cursor(
        "Fixture",
        Track {
            id: forged_id.clone(),
            provider: "deezer".into(),
            provider_id: "123".into(),
            title: "Disguised client edit".into(),
            ..Default::default()
        },
        &device.id,
        &daemon.devices.issued(&device.id).unwrap(),
    );
    spotify_call(
        &remote,
        &token,
        "search_source",
        json!({"query":"Fixture","sourceIds":["deezer"],"kinds":["track"],"cursor":cursor}),
    )
    .await;
    assert!(ctx.store.get_track(&forged_id).unwrap().is_none());
    let fallback = spotify_call(
        &remote,
        &token,
        "get_remote_track",
        json!({"provider":"spotify","trackId":forged}),
    )
    .await;
    assert!(fallback.contains("Fixture track"), "{fallback}");
    assert!(!fallback.contains("Client edit"), "{fallback}");
    assert_eq!(spotify.0.load(Ordering::SeqCst), 1);

    perms.spotify = SpotifyAccess::Matching;
    daemon
        .devices
        .set_guest_permissions(&device.id, perms)
        .unwrap();
    let denied = spotify_call(
        &remote,
        &token,
        "get_remote_track",
        json!({"provider":"spotify","trackId":album_song}),
    )
    .await;
    assert!(denied.contains("TOKEN_SCOPE_DENIED"), "{denied}");
    assert!(authorize_guest_stream(
        &ctx,
        &daemon.devices,
        Some(&device),
        &album_song_id,
        false,
        true
    )
    .await
    .is_err());
    assert_eq!(spotify.0.load(Ordering::SeqCst), 1);
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_guest_opens_a_shared_spotify_playlist_and_plays_a_song_from_it() {
    use serde_json::json;
    let _turn = SPOTIFY_LOOKUPS.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let (_, url, upstream) = Object::new(b"PUBLIC PROVIDER AUDIO".to_vec()).serve().await;
    let (daemon, ctx, remote, device, token) =
        spotify_guest(dir.path(), Arc::new(FakeSpotify::default())).await;

    let page = spotify_call(
        &remote,
        &token,
        "get_remote_playlist",
        json!({"provider":"spotify","playlistId":"1234567890123456789012"}),
    )
    .await;
    let id = format!("spotify:{}", "P".repeat(22));
    assert!(page.contains(&id), "{page}");
    let signed = authorize_guest_stream(&ctx, &daemon.devices, Some(&device), &id, false, true)
        .await
        .unwrap();
    assert!(signed.public_only);
    let public = signed.track.unwrap();
    let mut fake = plan(station(url));
    fake.direct = Some(Container::Mp3);
    fake.duration = Some(230.0);
    daemon
        .service
        .stream
        .remember_plan(&format!("fixture:{id}"), &public, &fake, None);
    let response = serve_authorized(
        StreamState {
            service: daemon.service.clone(),
            auth: device_authorizer(daemon.devices.clone()),
            signer: Arc::new(StreamSigner::new(vec![1; 32], daemon.devices.clone())),
        },
        Caller {
            key: device.id.clone(),
            device: Some(device.clone()),
            owner_diagnostics: false,
        },
        id,
        StreamQuery {
            tags: Some("0".into()),
            ..Default::default()
        },
        Method::GET,
        HeaderMap::new(),
        false,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    assert_eq!(&bytes[..], b"PUBLIC PROVIDER AUDIO");
    daemon.shutdown().await;
    upstream.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guests_share_one_spotify_limit_and_never_get_the_hosts_copy() {
    use burrata_providers::remote_playlists::{
        spotify_catalog_rate_limit_remaining, GuestSpotifyLookupFailure,
        GUEST_SPOTIFY_SHARED_LOOKUPS_PER_MINUTE,
    };
    use serde_json::json;
    let _turn = SPOTIFY_LOOKUPS.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let spotify = Arc::new(FakeSpotify::default());
    let lookups = || spotify.0.load(std::sync::atomic::Ordering::SeqCst);
    let (daemon, ctx, remote, device, token) = spotify_guest(dir.path(), spotify.clone()).await;
    let service = ctx.remote_playlists.clone().unwrap();
    let (saved, unsaved) = ("S".repeat(22), "U".repeat(22));
    ctx.store
        .save_track(&Track {
            id: format!("spotify:{saved}"),
            provider: "spotify".into(),
            provider_id: saved.clone(),
            title: "The host's own edit".into(),
            duration_seconds: Some(200.0),
            ..Default::default()
        })
        .unwrap();
    let asked = |id: &str| json!({"provider":"spotify","trackId":id});

    // Other guests use up the shared limit.
    for _ in 0..GUEST_SPOTIFY_SHARED_LOOKUPS_PER_MINUTE {
        service.get_public_spotify_track(&unsaved).await.unwrap();
    }
    let sent = lookups();
    let for_saved = spotify_call(&remote, &token, "get_remote_track", asked(&saved)).await;
    assert!(for_saved.contains("BUSY"), "{for_saved}");
    assert!(for_saved.contains(GuestSpotifyLookupFailure::GuestLimit.message()));
    assert_eq!(
        for_saved,
        spotify_call(&remote, &token, "get_remote_track", asked(&unsaved)).await
    );
    let id = format!("spotify:{unsaved}");
    let row = spotify_call(&remote, &token, "get_track", json!({"trackId": id})).await;
    assert!(row.contains("BUSY"), "{row}");
    assert_eq!(
        authorize_guest_stream(&ctx, &daemon.devices, Some(&device), &id, false, true)
            .await
            .err(),
        Some(Refused::Spotify(GuestSpotifyLookupFailure::GuestLimit))
    );
    assert_eq!(lookups(), sent, "nothing more went out for a guest");
    // The owner's lookup still goes out.
    service.get_remote_track("spotify", &unsaved).await.unwrap();
    assert_eq!(lookups(), sent + 1);

    // While Spotify itself limits us, the owner gets the saved copy and a guest does not.
    *spotify.1.lock().unwrap() = Some("RATE_LIMITED: retry after 1 seconds".into());
    let copy = service.get_remote_track("spotify", &saved).await.unwrap();
    assert_eq!(copy.title, "The host's own edit");
    let for_saved = spotify_call(&remote, &token, "get_remote_track", asked(&saved)).await;
    assert!(!for_saved.contains("own edit"), "{for_saved}");
    assert!(for_saved.contains(GuestSpotifyLookupFailure::ProviderRateLimit.message()));
    assert_eq!(
        for_saved,
        spotify_call(&remote, &token, "get_remote_track", asked(&unsaved)).await
    );
    while spotify_catalog_rate_limit_remaining().is_some() {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guest_spotify_stream_distinguishes_cold_metadata_failure_and_warm_playback() {
    use burrata_providers::remote_playlists::GuestSpotifyLookupFailure;
    let _turn = SPOTIFY_LOOKUPS.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let spotify = Arc::new(FakeSpotify::default());
    let (daemon, ctx, _, device, _) = spotify_guest(dir.path(), spotify.clone()).await;
    let warm = "W".repeat(22);
    let warm_id = format!("spotify:{warm}");
    let warm = Track {
        id: warm_id.clone(),
        provider: "spotify".into(),
        provider_id: warm,
        source_url: format!("https://open.spotify.com/track/{}", "W".repeat(22)),
        title: "Fixture song".into(),
        artist: "Fixture artist".into(),
        ..Default::default()
    };
    ctx.store.cache_guest_spotify_track(&warm).unwrap();
    let cold_id = format!("spotify:{}", "K".repeat(22));
    for (raw, reason, status) in [
        (
            "SIGN_IN_REQUIRED: fixture account",
            GuestSpotifyLookupFailure::Unavailable,
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (
            "REMOTE_IO: fixture timed out",
            GuestSpotifyLookupFailure::Timeout,
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (
            "TRACK_NOT_FOUND: fixture provider result",
            GuestSpotifyLookupFailure::TrackUnavailable,
            StatusCode::NOT_FOUND,
        ),
    ] {
        *spotify.1.lock().unwrap() = Some(raw.into());
        let refusal =
            authorize_guest_stream(&ctx, &daemon.devices, Some(&device), &cold_id, false, true)
                .await
                .err()
                .unwrap();
        assert_eq!(refusal, Refused::Spotify(reason));
        let response = refusal.response();
        assert_eq!(response.status(), status);
        assert_eq!(
            response.headers()[ERROR_CODE].to_str().unwrap(),
            reason.code()
        );
        let text = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        assert!(!String::from_utf8_lossy(&text).contains("fixture"));
        let granted =
            authorize_guest_stream(&ctx, &daemon.devices, Some(&device), &warm_id, false, true)
                .await
                .unwrap();
        assert_eq!(granted.track.unwrap().title, "Fixture song");
    }
    assert_eq!(spotify.0.load(std::sync::atomic::Ordering::SeqCst), 3);
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_spotify_guest_gets_the_sign_limit_only_after_authorization() {
    use burrata_providers::remote_playlists::GuestSpotifyLookupFailure;
    use std::sync::atomic::Ordering;

    let dir = tempfile::tempdir().unwrap();
    let spotify = Arc::new(FakeSpotify::default());
    let (daemon, ctx, _, device, _) = spotify_guest(dir.path(), spotify.clone()).await;
    for _ in 0..GUEST_ONLINE_SIGNS_PER_WINDOW {
        assert!(guest_online_budget(&device.id, true));
    }
    let song = format!("spotify:{}", "T".repeat(22));
    let limited = authorize_guest_stream(&ctx, &daemon.devices, Some(&device), &song, false, true)
        .await
        .err()
        .unwrap();
    assert_eq!(
        limited,
        Refused::Spotify(GuestSpotifyLookupFailure::GuestLimit)
    );
    assert_eq!(limited.response().status(), StatusCode::SERVICE_UNAVAILABLE);

    let mut perms = daemon.devices.guest_permissions(&device.id).unwrap();
    perms.search_online = false;
    daemon
        .devices
        .set_guest_permissions(&device.id, perms)
        .unwrap();
    let refused = authorize_guest_stream(&ctx, &daemon.devices, Some(&device), &song, false, true)
        .await
        .err()
        .unwrap();
    assert_eq!(refused, Refused::NotAllowed);
    assert_eq!(spotify.0.load(Ordering::SeqCst), 0);
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_guests_remembered_songs_show_only_while_it_may_hear_them() {
    use crate::{guest_access::GuestPermissions, tokens::Tier};
    let dir = tempfile::tempdir().unwrap();
    let mut config = crate::DaemonConfig::new(dir.path().join("data"));
    config.start_playback = false;
    config.use_memory_credentials();
    let daemon = crate::start(config).await.unwrap();
    let mine = Track {
        id: "local:mine".into(),
        provider: "local".into(),
        provider_id: "mine".into(),
        title: "Saved".into(),
        ..Default::default()
    };
    daemon.service.ctx.store.save_track(&mine).unwrap();
    let grant = |saved_library, search_online| GuestPermissions {
        search_online,
        library_access: Some(crate::guest_access::GuestLibraryAccess {
            saved_library,
            ..Default::default()
        }),
        ..Default::default()
    };
    let (record, token) = daemon
        .devices
        .create_guest("guest-records", Tier::Read, None, Some(grant(true, true)))
        .unwrap();
    let device = daemon.devices.authenticate(&token).unwrap();
    let ids = ["local:mine", "youtube:x", "local:other"].map(String::from);
    let visible = |permissions| {
        daemon
            .devices
            .set_guest_permissions(&record.id, permissions)
            .unwrap();
        let (daemon, device, ids) = (&daemon, &device, &ids);
        async move {
            guest_record_visibility(&daemon.service.ctx, &daemon.devices, device, ids)
                .await
                .unwrap()
                .into_iter()
                .map(|(id, _)| id)
                .collect::<Vec<_>>()
        }
    };
    assert_eq!(
        visible(grant(true, true)).await,
        ["local:mine", "youtube:x"]
    );
    assert_eq!(visible(grant(false, true)).await, ["youtube:x"]);
    assert!(visible(grant(false, false)).await.is_empty());
    assert_eq!(visible(grant(true, false)).await, ["local:mine"]);

    daemon
        .service
        .ctx
        .store
        .save_track(&Track {
            id: "jellyfin:account.one".into(),
            provider: "jellyfin".into(),
            provider_id: "account.one".into(),
            title: "The host's own edit".into(),
            ..Default::default()
        })
        .unwrap();
    let mut shares_server = grant(true, false);
    shares_server.library_access.as_mut().unwrap().jellyfin = true;
    daemon
        .devices
        .set_guest_permissions(&record.id, shares_server)
        .unwrap();
    let asked = ["jellyfin:account.one".to_owned()];
    let answer = guest_record_visibility(&daemon.service.ctx, &daemon.devices, &device, &asked)
        .await
        .unwrap();
    assert_eq!(answer.len(), 1);
    assert!(answer[0].1.is_none(), "no cached server copy: no listing");
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_guest_hears_directory_stations_only_and_leaves_nothing_on_the_host() {
    use crate::{guest_access::GuestPermissions, tokens::Tier};
    use burrata_providers::radio;
    let dir = tempfile::tempdir().unwrap();
    let mut config = crate::DaemonConfig::new(dir.path().join("data"));
    config.start_playback = false;
    config.use_memory_credentials();
    let daemon = crate::start(config).await.unwrap();
    let store = &daemon.service.ctx.store;
    let guest = |name: &str, search_online: bool| {
        let permissions = GuestPermissions {
            search_online,
            save_to_device: true,
            library_access: Some(Default::default()),
            ..Default::default()
        };
        let (_, token) = daemon
            .devices
            .create_guest(name, Tier::Read, None, Some(permissions))
            .unwrap();
        daemon.devices.authenticate(&token).unwrap()
    };
    let (listener, unsearching) = (
        guest("guest-listener", true),
        guest("guest-unsearching", false),
    );
    const STATION: &str = "radio:rb:960e57c5-0601-11e8-ae97-52543be04c81";
    let directory_entry = |url: &str| -> burrata_core::radio_types::RadioStation {
        serde_json::from_value(serde_json::json!({
            "id": STATION.trim_start_matches("radio:"),
            "name": "Host private name",
            "provider": "radio_browser",
            "streamUrl": url,
            "sourceUrl": "",
        }))
        .unwrap()
    };
    // The host saved the same station under an address on its own network.
    radio::add_radio_station(directory_entry("http://192.168.1.9:8000/live"), store).unwrap();
    let stations = radio::get_radio_stations_saved(store).unwrap();
    let counts = store.library_counts().unwrap();
    let authorize = |device: &crate::tokens::Device, id: &'static str, download: bool| {
        let device = device.clone();
        let daemon = &daemon;
        async move {
            let ctx = &daemon.service.ctx;
            authorize_guest_stream(ctx, &daemon.devices, Some(&device), id, download, true).await
        }
    };

    let grant = authorize(&listener, STATION, false).await.unwrap();
    assert!(grant.public_only, "never planned from the host's stations");
    let track = grant.track.unwrap();
    assert_eq!(
        (track.id.as_str(), track.provider.as_str()),
        (STATION, "radio")
    );
    assert!(track.source_url.is_empty() && !format!("{track:?}").contains("private"));
    assert!(
        authorize(&listener, STATION, true).await.is_err(),
        "not saved"
    );
    assert!(authorize(&unsearching, STATION, false).await.is_err());
    let mut p = daemon.devices.guest_permissions(&unsearching.id).unwrap();
    p.radio_stations.mode = crate::guest_access::Reach::All;
    daemon
        .devices
        .set_guest_permissions(&unsearching.id, p.clone())
        .unwrap();
    assert!(
        authorize(&unsearching, "radio:shared:main", false)
            .await
            .unwrap()
            .public_only
    );
    assert!(authorize(
        &unsearching,
        "radio:shared:rb:960e57c5-0601-11e8-ae97-52543be04c81",
        false
    )
    .await
    .is_err());
    p.radio_stations.mode = crate::guest_access::Reach::None;
    daemon
        .devices
        .set_guest_permissions(&unsearching.id, p)
        .unwrap();
    assert!(authorize(&unsearching, "radio:shared:main", false)
        .await
        .is_err());
    for id in [
        "radio:main",
        "radio:custom:0123456789abcdef",
        "radio:rb:unknown",
        "radio:http://192.168.1.9:8000/live",
    ] {
        assert!(authorize(&listener, id, false).await.is_err(), "{id}");
    }

    // Whatever the directory answers, only public addresses are reached, not even a host the
    // owner trusts for its own music.
    struct Nas;
    #[async_trait::async_trait]
    impl crate::net_policy::Resolve for Nas {
        async fn resolve(&self, _: &str, port: u16) -> std::io::Result<Vec<std::net::SocketAddr>> {
            Ok(vec![([192, 168, 1, 9], port).into()])
        }
    }
    let policy = crate::net_policy::NetPolicy::new(Arc::new(Nas), vec!["nas.test".into()]);
    let trusted = url::Url::parse("http://nas.test:8000/live").unwrap();
    assert!(policy.vet(&trusted).await.is_ok());
    for (url, reached) in [
        (trusted.as_str(), false),
        ("http://192.168.1.9:8000/live", false),
        ("http://127.0.0.1:18080/", false),
        ("http://[fd00::1]:8000/", false),
        ("http://8.8.8.8:8000/live", true),
    ] {
        let plan = directory_station_plan(&policy, directory_entry(url), "ffmpeg".into());
        assert!(is_station(&plan) && plan.duration.is_none());
        // iPhone Safari gets plain AAC, as from the host's own stations.
        assert!(format_for_plan(Format::Safari, &plan) == Format::Aac);
        let Origin::Http(Remote::Web { url, policy, .. }) = plan.origin else {
            panic!("a station is streamed");
        };
        let vetted = policy.vet(&url::Url::parse(&url).unwrap()).await;
        assert_eq!(vetted.is_ok(), reached, "{url}");
    }

    assert_eq!(radio::get_radio_stations_saved(store).unwrap(), stations);
    assert_eq!(store.library_counts().unwrap(), counts);
    assert!(store.get_track(STATION).unwrap().is_none());
    daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_station_link_is_planned_from_the_directory_and_ends_with_search() {
    const STATION: &str = "radio:rb:960e57c5-0601-11e8-ae97-52543be04c81";
    let guest = Guest::new().await;
    let service = &guest.daemon.service;
    let asked = || service.stream.directory.lock().unwrap().1;
    let plan = |id: &str, listener: &str| {
        let (id, listener) = (id.to_owned(), listener.to_owned());
        async move {
            let track = Some(directory_station_track(&id));
            let planned = plan_for(
                service,
                &id,
                false,
                track,
                true,
                true,
                &listener,
                false,
                Purpose::Other,
            )
            .await;
            planned.map_err(|refusal| refusal.response().status().as_u16())
        }
    };
    let entry = serde_json::json!({
        "id": STATION.trim_start_matches("radio:"),
        "name": "Fixture",
        "streamUrl": "http://127.0.0.1:9/live",
        "sourceUrl": "",
    });
    service.stream.directory.lock().unwrap().0.insert(
        STATION.trim_start_matches("radio:").into(),
        serde_json::from_value(entry).unwrap(),
    );

    // The address is the directory's, and a kept plan asks nobody.
    for _ in 0..2 {
        let (_, found) = plan(STATION, "planner").await.ok().unwrap();
        assert!(is_station(&found));
        let Origin::Http(Remote::Web { url, .. }) = found.origin else {
            panic!("a station is streamed");
        };
        assert_eq!(url, "http://127.0.0.1:9/live");
        assert_eq!(asked(), 1);
    }

    // A signed link works while the guest may search, and not a moment longer.
    let signer = StreamSigner::new(vec![1; 32], guest.daemon.devices.clone());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let origin = guest.base.split("/v1/").next().unwrap();
    let link = format!("{origin}{}", signer.sign(STATION, &guest.id, false, now));
    let status = || async { reqwest::get(&link).await.unwrap().status().as_u16() };
    assert_eq!(
        status().await,
        502,
        "allowed, but the address is not public"
    );
    let mut permissions = may_save(true);
    permissions.search_online = false;
    guest
        .daemon
        .devices
        .set_guest_permissions(&guest.id, permissions)
        .unwrap();
    assert_eq!(status().await, 403);

    // An unknown station is asked for once, and one guest cannot ask for many.
    let unknown = |n: usize| format!("radio:rb:00000000-0000-4000-8000-{n:012}");
    let before = asked();
    for _ in 0..3 {
        assert!(plan(&unknown(0), "guesser").await.is_err());
    }
    assert_eq!(asked(), before + 1);
    for n in 1..GUEST_STATION_LOOKUPS_PER_WINDOW + 5 {
        assert!(plan(&unknown(n), "guesser").await.is_err());
    }
    assert_eq!(asked(), before + GUEST_STATION_LOOKUPS_PER_WINDOW);
    assert_eq!(plan(&unknown(99), "guesser").await.err(), Some(503));
    guest.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guest_public_plan_is_independent_of_host_assets_and_choices() {
    use crate::{guest_access::GuestPermissions, tokens::Tier};
    use burrata_core::models::LocalAsset;
    let dir = tempfile::tempdir().unwrap();

    let (_, url, upstream) = Object::new(b"PUBLIC PROVIDER AUDIO".to_vec()).serve().await;
    let mut observations = Vec::new();
    for owned in [false, true] {
        let mut config = crate::DaemonConfig::new(dir.path().join(format!("owned-{owned}")));
        config.start_playback = false;
        config.use_memory_credentials();
        let daemon = crate::start(config).await.unwrap();
        let store = &daemon.service.ctx.store;
        let (_, token) = daemon
            .devices
            .create_guest(
                "guest-probe",
                Tier::Read,
                None,
                Some(GuestPermissions {
                    search_online: true,
                    save_to_device: true,
                    library_access: Some(Default::default()),
                    ..Default::default()
                }),
            )
            .unwrap();
        let device = daemon.devices.authenticate(&token).unwrap();
        let mut results = Vec::new();
        for (id, drm) in [
            ("soundcloud:2303543687", true),
            ("soundcloud:200", false),
            ("youtube:abcdefghijk", false),
            ("itunes:1000", true),
        ] {
            let (provider, item) = id.split_once(':').unwrap();
            let private = dir.path().join(format!("private-{item}.wav"));
            std::fs::write(&private, b"PRIVATE HOST BYTES").unwrap();
            let listing = Track {
                id: id.into(),
                provider: provider.into(),
                provider_id: item.into(),
                artist: "Artist".into(),
                title: "Cipher".into(),
                duration_seconds: Some(230.0),
                ..Default::default()
            };
            store.cache_guest_lookup(&listing).unwrap();
            let expected = store.public_catalog_track(id).unwrap().unwrap();
            if owned {
                let alternate = Track {
                    id: format!("soundcloud:125986334-{item}"),
                    provider: "soundcloud".into(),
                    provider_id: format!("125986334-{item}"),
                    local_path: Some(private.to_string_lossy().into_owned()),
                    ..listing.clone()
                };
                store.save_track(&alternate).unwrap();
                store.save_track(&listing).unwrap();
                store.merge_recordings(&alternate.id, &[id.into()]).unwrap();
                store
                    .save_asset(&LocalAsset {
                        id: format!("asset-{item}"),
                        recording_id: alternate.id.clone(),
                        path: private.to_string_lossy().into_owned(),
                        hash: format!("private-{item}"),
                        source_codec: "wav".into(),
                        final_codec: "wav".into(),
                        source_bitrate: None,
                        final_bitrate: None,
                        sample_rate: None,
                        channels: None,
                        bit_depth: None,
                        duration_seconds: Some(231.282),
                        size_bytes: None,
                        bitrate_origin: None,
                        processing: "none".into(),
                        track: alternate.clone(),
                    })
                    .unwrap();
                store
                    .update_track(&Track {
                        title: "Host edit".into(),
                        ..listing.clone()
                    })
                    .unwrap();
                let choice = serde_json::json!({"id":alternate.id,"provider":"soundcloud"});
                store.set_user_chosen_playback_source(id, &choice).unwrap();
                store.set_verified_source_record(id, &choice).unwrap();
                assert_ne!(store.recording_id(id).unwrap(), id);
                assert!(store.get_track(id).unwrap().unwrap().local_path.is_some());
            }
            let mut fake = plan(station(url.clone()));
            fake.direct = Some(Container::Mp3);
            fake.duration = Some(if drm { -1.0 } else { 230.0 });
            daemon
                .service
                .stream
                .remember_plan(&format!("fixture:{id}"), &expected, &fake, None);
            let mut host = fake.clone();
            host.origin = Origin::File(private.clone());
            daemon
                .service
                .stream
                .remember_plan(&format!("false:{id}"), &listing, &host, None);
            let signed = authorize_guest_stream(
                &daemon.service.ctx,
                &daemon.devices,
                Some(&device),
                id,
                false,
                true,
            )
            .await
            .unwrap();
            assert!(signed.public_only);
            let info = probe(
                &daemon.service,
                id,
                None,
                false,
                signed.track,
                signed.public_only,
                true,
                "device:test",
                Purpose::Other,
            )
            .await;
            if drm {
                assert!(matches!(info,Err(r) if r.status()==StatusCode::NOT_FOUND));
            } else {
                let info = info.unwrap();
                assert_eq!(info.duration, Some(230.0));
                assert!(!info.transcoded);
                assert_eq!(info.mime_type, "audio/mpeg");
            }
            for download in [false, true] {
                let grant = authorize_guest_stream(
                    &daemon.service.ctx,
                    &daemon.devices,
                    Some(&device),
                    id,
                    download,
                    false,
                )
                .await
                .unwrap();
                assert!(grant.public_only);
                assert_eq!(grant.track.as_ref(), Some(&expected));
                assert!(grant.shared().is_none(), "no host artwork grant");
                let response = serve_authorized(
                    StreamState {
                        service: daemon.service.clone(),
                        auth: device_authorizer(daemon.devices.clone()),
                        signer: Arc::new(StreamSigner::new(vec![1; 32], daemon.devices.clone())),
                    },
                    Caller {
                        key: device.id.clone(),
                        device: Some(device.clone()),
                        owner_diagnostics: false,
                    },
                    id.into(),
                    StreamQuery {
                        tags: Some("0".into()),
                        ..Default::default()
                    },
                    Method::GET,
                    HeaderMap::new(),
                    download,
                )
                .await;
                let status = response.status();
                let bytes = axum::body::to_bytes(response.into_body(), 4096)
                    .await
                    .unwrap();
                if drm {
                    assert_eq!(status, StatusCode::NOT_FOUND)
                } else {
                    assert_eq!(status, StatusCode::OK);
                    assert_eq!(&bytes[..], b"PUBLIC PROVIDER AUDIO");
                }
                results.push((expected.clone(), status, bytes));
            }
        }
        observations.push(results);
        daemon.shutdown().await;
    }
    assert_eq!(observations[0], observations[1]);
    upstream.abort();
}

#[tokio::test]
async fn guest_transfer_stops_before_first_byte_or_during_body() {
    use crate::{
        guest_access::GuestPermissions,
        tokens::{Tier, TokenStore},
    };
    let dir = tempfile::tempdir().unwrap();
    let devices = Arc::new(TokenStore::open(dir.path()).unwrap());
    for (i, first) in [false, true, true].into_iter().enumerate() {
        let grant = GuestPermissions {
            search_online: true,
            save_to_device: true,
            ..Default::default()
        };
        let (record, _) = devices
            .create_guest(&format!("guest-{i}"), Tier::Read, None, Some(grant.clone()))
            .unwrap();
        let revision = devices.transfer_revision(&record.id).unwrap();
        let chunks =
            futures_util::stream::iter([Ok::<_, std::io::Error>(Bytes::from_static(b"first"))])
                .chain(futures_util::stream::pending());
        let mut body = end_on_revoke(
            Response::new(Body::from_stream(chunks)),
            devices.clone(),
            record.id.clone(),
            revision,
        )
        .into_body()
        .into_data_stream();
        if first {
            assert_eq!(body.next().await.unwrap().unwrap(), "first");
        }
        if i == 2 {
            devices.revoke(&record.id).unwrap();
        } else {
            devices
                .set_guest_permissions(
                    &record.id,
                    GuestPermissions {
                        search_online: i == 0,
                        save_to_device: i != 0,
                        ..grant
                    },
                )
                .unwrap();
        }
        assert!(tokio::time::timeout(Duration::from_secs(2), body.next())
            .await
            .unwrap()
            .unwrap()
            .is_err());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_public_id_a_guest_saved_is_served_from_the_public_source_only() {
    use crate::{guest_access::GuestPermissions, tokens::Tier};
    let dir = tempfile::tempdir().unwrap();
    let (_, url, upstream) = Object::new(b"PUBLIC PROVIDER AUDIO".to_vec()).serve().await;
    let mut config = crate::DaemonConfig::new(dir.path().join("data"));
    config.start_playback = false;
    config.use_memory_credentials();
    let daemon = crate::start(config).await.unwrap();
    let store = &daemon.service.ctx.store;
    let private = dir.path().join("private.wav");
    std::fs::write(&private, b"PRIVATE HOST BYTES").unwrap();
    let owned = "youtube:ownedAAAAAA";
    let other = "youtube:otherAAAAAA";
    for id in [owned, other] {
        let listing = Track {
            id: id.into(),
            provider: "youtube".into(),
            provider_id: id.split_once(':').unwrap().1.into(),
            title: "Title".into(),
            artist: "Artist".into(),
            local_path: (id == owned).then(|| private.to_string_lossy().into_owned()),
            ..Default::default()
        };
        if id == owned {
            store.save_track(&listing).unwrap();
        } else {
            store.cache_track(&listing).unwrap();
        }
        store
            .cache_guest_lookup(&Track {
                local_path: None,
                ..listing.clone()
            })
            .unwrap();
        // What the public source and the host's own plan would each give.
        let expected = store.public_catalog_track(id).unwrap().unwrap();
        let mut public = plan(station(url.clone()));
        public.direct = Some(Container::Mp3);
        public.duration = Some(230.0);
        let mut host = public.clone();
        host.origin = Origin::File(private.clone());
        let stream = &daemon.service.stream;
        stream.remember_plan(&format!("fixture:{id}"), &expected, &public, None);
        stream.remember_plan(&format!("false:{id}"), &listing, &host, None);
    }
    store
        .save_guest_playlist(
            "guest-saver",
            "mix",
            "Mix",
            &[(owned.into(), true), (other.into(), true)],
            false,
            Some(&[]),
            false,
            || Some(()),
        )
        .unwrap();
    for (mode, playlists) in [
        (
            crate::guest_access::Reach::Selected,
            vec!["mix".to_string()],
        ),
        (crate::guest_access::Reach::All, vec![]),
    ] {
        let name = format!("guest-{}", playlists.len());
        let mut access = crate::guest_access::GuestLibraryAccess::default();
        access.playlists.mode = mode;
        access.playlists.playlists = playlists;
        let (_, token) = daemon
            .devices
            .create_guest(
                &name,
                Tier::Read,
                None,
                Some(GuestPermissions {
                    search_online: true,
                    save_to_device: true,
                    library_access: Some(access),
                    ..Default::default()
                }),
            )
            .unwrap();
        let device = daemon.devices.authenticate(&token).unwrap();
        for id in [owned, other] {
            for download in [false, true] {
                let grant = authorize_guest_stream(
                    &daemon.service.ctx,
                    &daemon.devices,
                    Some(&device),
                    id,
                    download,
                    false,
                )
                .await
                .unwrap();
                assert!(grant.public_only, "{id}");
                assert_eq!(grant.track, store.public_catalog_track(id).unwrap());
                let response = serve_authorized(
                    StreamState {
                        service: daemon.service.clone(),
                        auth: device_authorizer(daemon.devices.clone()),
                        signer: Arc::new(StreamSigner::new(vec![1; 32], daemon.devices.clone())),
                    },
                    Caller {
                        key: device.id.clone(),
                        device: Some(device.clone()),
                        owner_diagnostics: false,
                    },
                    id.into(),
                    StreamQuery {
                        tags: Some("0".into()),
                        ..Default::default()
                    },
                    Method::GET,
                    HeaderMap::new(),
                    download,
                )
                .await;
                assert_eq!(response.status(), StatusCode::OK, "{id}");
                let bytes = axum::body::to_bytes(response.into_body(), 4096)
                    .await
                    .unwrap();
                assert_eq!(&bytes[..], b"PUBLIC PROVIDER AUDIO", "{id}");
            }
        }
    }
    daemon.shutdown().await;
    upstream.abort();
}

#[test]
fn stream_analysis_owner_only_and_distinct_transcodes() {
    let mut p = Plan {
        beats: None,
        analysis_source_id: Some("b".repeat(64)),
        origin: Origin::File("fixture".into()),
        ffmpeg: "ffmpeg".into(),
        direct: None,
        range: None,
        duration: Some(120.),
        gain_db: None,
        candidate: None,
        aac: None,
    };
    assert!(p.analysis_id(true, false, "audio/flac").is_none());
    assert!(p.analysis_id(true, true, "audio/mp4").is_none());
    let raw = p.analysis_id(false, false, "audio/flac").unwrap();
    assert_ne!(raw, p.analysis_id(false, true, "audio/mp4").unwrap());
    assert_ne!(
        p.analysis_id(false, true, "audio/webm"),
        p.analysis_id(false, true, "audio/mp4")
    );
    p.range = Some((1., 10.));
    assert!(p.analysis_id(false, false, "audio/flac").is_none());
}

/// A video site crawls when asked for everything at once: a whole song is read in
/// pieces, and only as long as every piece belongs to the same object.
#[tokio::test]
async fn a_song_for_analysis_is_read_in_small_pieces() {
    const MIB: usize = 1024 * 1024;
    let data: Vec<u8> = (0..MIB * 5 / 2).map(|i| (i / 7) as u8).collect();
    for changes in [false, true] {
        let body = data.clone();
        let app = Router::new().route(
            "/",
            get(move |headers: HeaderMap| {
                let range = headers.get("range").map(|v| v.to_str().unwrap().to_owned());
                let (from, last) = range
                    .as_deref()
                    .and_then(|v| v.strip_prefix("bytes=")?.split_once('-'))
                    .map(|(a, b)| (a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap()))
                    .expect("asked for the whole song at once");
                assert!(last - from < MIB, "{from}-{last}");
                let last = last.min(body.len() - 1);
                let tag = if changes && from > 0 {
                    "\"b\""
                } else {
                    "\"a\""
                };
                let answer = (
                    StatusCode::PARTIAL_CONTENT,
                    [
                        (
                            "content-range",
                            format!("bytes {from}-{last}/{}", body.len()),
                        ),
                        ("etag", tag.to_owned()),
                    ],
                    body[from..=last].to_vec(),
                );
                std::future::ready(answer)
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut song = station(format!("http://{}/", listener.local_addr().unwrap()));
        if let Remote::Web { radio, .. } = &mut song {
            *radio = false;
        }
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        let limit = input::SpoolLimit {
            dir: dir.path().to_owned(),
            cap: 4 * MIB as u64,
            budget: Arc::new(tokio::sync::Semaphore::new(8 * 1024)),
        };
        let spooled = song.spool(&limit).await;
        if changes {
            assert!(spooled.is_none());
        } else {
            assert_eq!(std::fs::read(spooled.unwrap().path()).unwrap(), data);
        }
        server.abort();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guests_safari_conversion_never_takes_the_hosts_slots() {
    use crate::{guest_access::GuestPermissions, tokens::Tier};
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("test.webm");
    if !tones(&file, &["-c:a", "libopus"]) {
        return;
    }
    let (_, url, upstream) = Object::new(std::fs::read(&file).unwrap()).serve().await;
    let mut config = crate::DaemonConfig::new(dir.path().join("data"));
    config.start_playback = false;
    config.use_memory_credentials();
    let daemon = crate::start(config).await.unwrap();
    let store = &daemon.service.ctx.store;
    let id = "jellyfin:account.one";
    store
        .save_track(&Track {
            id: id.into(),
            provider: "jellyfin".into(),
            provider_id: "account.one".into(),
            title: "Server song".into(),
            artist: "Fixture Artist".into(),
            ..Default::default()
        })
        .unwrap();
    let saved = store.get_library_track(id).unwrap().unwrap();
    let app = router(
        daemon.service.clone(),
        device_authorizer(daemon.devices.clone()),
        Arc::new(StreamSigner::new(vec![1; 32], daemon.devices.clone())),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_, guest) = daemon
        .devices
        .create_guest(
            "guest-safari",
            Tier::Read,
            None,
            Some(GuestPermissions {
                library_access: Some(crate::guest_access::GuestLibraryAccess {
                    jellyfin: true,
                    saved_library: true,
                    ..Default::default()
                }),
                ..Default::default()
            }),
        )
        .unwrap();
    // Every one of the host's converters is taken.
    let _host = daemon
        .service
        .stream
        .transcodes
        .clone()
        .try_acquire_many_owned(MAX_TRANSCODES as u32)
        .unwrap();
    // A station is converted as it plays, a song into one stored file.
    for is_station in [true, false] {
        let mut remote = station(url.clone());
        if let Remote::Web { radio, .. } = &mut remote {
            *radio = is_station;
        }
        let mut fake = plan(remote);
        fake.duration = (!is_station).then_some(6.0);
        for public in ["false", "true"] {
            daemon
                .service
                .stream
                .remember_plan(&format!("{public}:{id}"), &saved, &fake, None);
        }
        let response = reqwest::Client::new()
            .get(format!("http://{address}/v1/stream/{id}?format=safari"))
            .timeout(Duration::from_secs(15))
            .bearer_auth(&guest)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "station: {is_station}");
        response.bytes().await.unwrap();
    }
    server.abort();
    upstream.abort();
    daemon.shutdown().await;
}

/// With the guests' half of the disk budget taken, a guest waits and the host still converts.
#[tokio::test(flavor = "multi_thread")]
async fn a_guests_safari_conversion_stays_in_the_guests_disk_budget() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("test.webm");
    if !tones(&file, &["-c:a", "libopus"]) {
        return;
    }
    let (_, url, upstream) = Object::new(std::fs::read(&file).unwrap()).serve().await;
    let mut config = crate::DaemonConfig::new(dir.path().join("data"));
    config.start_playback = false;
    config.use_memory_credentials();
    let daemon = crate::start(config).await.unwrap();
    let store = &daemon.service.ctx.store;
    let id = "jellyfin:account.two";
    store
        .save_track(&Track {
            id: id.into(),
            provider: "jellyfin".into(),
            provider_id: "account.two".into(),
            title: "Server song".into(),
            artist: "Fixture Artist".into(),
            ..Default::default()
        })
        .unwrap();
    let saved = store.get_library_track(id).unwrap().unwrap();
    // A song of known length: a station is never kept as one converted file.
    let mut song = station(url.clone());
    if let Remote::Web { radio, .. } = &mut song {
        *radio = false;
    }
    let mut fake = plan(song);
    fake.duration = Some(6.0);
    for public in ["false", "true"] {
        daemon
            .service
            .stream
            .remember_plan(&format!("{public}:{id}"), &saved, &fake, None);
    }
    let app = router(
        daemon.service.clone(),
        device_authorizer(daemon.devices.clone()),
        Arc::new(StreamSigner::new(vec![1; 32], daemon.devices.clone())),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_, guest) = daemon
        .devices
        .create_guest(
            "guest-disk",
            crate::tokens::Tier::Read,
            None,
            Some(crate::guest_access::GuestPermissions {
                library_access: Some(crate::guest_access::GuestLibraryAccess {
                    jellyfin: true,
                    saved_library: true,
                    ..Default::default()
                }),
                ..Default::default()
            }),
        )
        .unwrap();
    let (_, owner) = daemon
        .devices
        .create("phone", crate::tokens::Tier::Manage)
        .unwrap();
    let budget = daemon.service.stream.guest_output.clone();
    let all = budget.available_permits() as u32;
    let _taken = budget.try_acquire_many_owned(all).unwrap();
    for (token, status) in [
        (&guest, StatusCode::SERVICE_UNAVAILABLE),
        (&owner, StatusCode::OK),
    ] {
        let response = reqwest::Client::new()
            .get(format!("http://{address}/v1/stream/{id}?format=safari"))
            .timeout(Duration::from_secs(15))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), status);
    }
    server.abort();
    upstream.abort();
    daemon.shutdown().await;
}

/// The loudness the host measured for its own copy of a server's song is the host's, not a
/// guest's. The plan is cached, so both ask for the very same one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_guest_hears_no_host_loudness_for_a_server_song() {
    use crate::{guest_access::GuestPermissions, tokens::Tier};
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("test.webm");
    if !tones(&file, &["-c:a", "libopus"]) {
        return;
    }
    let (_, url, upstream) = Object::new(std::fs::read(&file).unwrap()).serve().await;
    let mut config = crate::DaemonConfig::new(dir.path().join("data"));
    config.start_playback = false;
    config.use_memory_credentials();
    let daemon = crate::start(config).await.unwrap();
    let store = &daemon.service.ctx.store;
    for provider in ["jellyfin", "subsonic"] {
        let id = format!("{provider}:account.one");
        store
            .save_track(&Track {
                id: id.clone(),
                provider: provider.into(),
                provider_id: "account.one".into(),
                title: "Server song".into(),
                artist: "Fixture Artist".into(),
                ..Default::default()
            })
            .unwrap();
        let saved = store.get_library_track(&id).unwrap().unwrap();
        let mut fake = plan(station(url.clone()));
        fake.direct = Some(Container::WebmOpus);
        fake.gain_db = Some(-6.0);
        for public in ["false", "true"] {
            daemon
                .service
                .stream
                .remember_plan(&format!("{public}:{id}"), &saved, &fake, None);
        }
    }
    let app = router(
        daemon.service.clone(),
        device_authorizer(daemon.devices.clone()),
        Arc::new(StreamSigner::new(vec![1; 32], daemon.devices.clone())),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_, owner) = daemon.devices.create("phone", Tier::Manage).unwrap();
    let (_, guest) = daemon
        .devices
        .create_guest(
            "guest-loudness",
            Tier::Read,
            None,
            Some(GuestPermissions {
                library_access: Some(crate::guest_access::GuestLibraryAccess {
                    saved_library: true,
                    jellyfin: true,
                    subsonic: true,
                    ..Default::default()
                }),
                ..Default::default()
            }),
        )
        .unwrap();
    for provider in ["jellyfin", "subsonic"] {
        for (token, hears) in [(&owner, true), (&guest, false)] {
            let response = reqwest::Client::new()
                .get(format!("http://{address}/v1/stream/{provider}:account.one"))
                .bearer_auth(token)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{provider} {hears}");
            assert_eq!(
                response.headers().contains_key("x-burrata-gain-db"),
                hears,
                "{provider}"
            );
        }
    }
    server.abort();
    upstream.abort();
    daemon.shutdown().await;
}

/// A video site: one long answer breaks off after 100 KB, the second piece once in its middle.
async fn cutting_site(object: Arc<Vec<u8>>) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
    use axum::extract::State as S;
    type Site = (Arc<Vec<u8>>, Arc<std::sync::Mutex<Vec<String>>>);
    async fn answer(S((object, asked)): S<Site>, headers: HeaderMap) -> Response<Body> {
        let range = headers.get(header::RANGE).map(|v| v.to_str().unwrap());
        asked
            .lock()
            .unwrap()
            .push(range.unwrap_or("whole").to_owned());
        let calls = asked.lock().unwrap().len();
        let (status, from, to) = match parse_range(range, object.len() as u64) {
            ByteRange::Part(from, to) => (206, from as usize, to as usize),
            _ => (200, 0, object.len() - 1),
        };
        let part = object[from..=to].to_vec();
        let keep = match part.len() {
            len if len > 1024 * 1024 => 100_000,
            len if calls == 2 => len / 2,
            len => len,
        };
        let sent = vec![
            Ok(bytes::Bytes::from(part[..keep].to_vec())),
            Err(std::io::Error::other("cut")),
        ];
        let sent = sent.into_iter().take(if keep < part.len() { 2 } else { 1 });
        Response::builder()
            .status(status)
            .header(header::LAST_MODIFIED, "Wed, 02 Dec 2026 10:00:00 GMT")
            .header(header::CONTENT_LENGTH, part.len())
            .header(
                header::CONTENT_RANGE,
                format!("bytes {from}-{to}/{}", object.len()),
            )
            .body(Body::from_stream(futures_util::StreamExt::then(
                futures_util::stream::iter(sent),
                // The part before the cut must arrive.
                |part| async {
                    if part.is_err() {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                    part
                },
            )))
            .unwrap()
    }
    let asked = Arc::new(std::sync::Mutex::new(vec![]));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/song", listener.local_addr().unwrap());
    let app = axum::Router::new()
        .route("/song", axum::routing::get(answer))
        .with_state((object, asked.clone()));
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, asked)
}

#[tokio::test]
async fn a_browser_gets_the_whole_song_from_a_site_that_cuts_long_answers() {
    let object = Arc::new((0..2_600_000u32).map(|n| (n / 7) as u8).collect::<Vec<_>>());
    let last = object.len() - 1;
    // Safari's last request has no range; others ask to the end, or for a long part.
    for (range, status, from) in [
        (None, 200, 0),
        (Some("bytes=0-".to_owned()), 206, 0),
        (Some(format!("bytes=700000-{last}")), 206, 700_000),
    ] {
        let (url, asked) = cutting_site(object.clone()).await;
        let remote = Remote::Web {
            policy: crate::net_policy::NetPolicy::default().for_station(&url),
            url,
            headers: vec![],
            radio: false,
            hls: false,
            renew: None,
        };
        // One long request, as before, does not get the song.
        let long = remote.get(None).await.unwrap().bytes().await;
        assert!(long.is_err(), "the site must cut long answers");
        asked.lock().unwrap().clear();
        let mut headers = HeaderMap::new();
        if let Some(range) = &range {
            headers.insert(header::RANGE, range.parse().unwrap());
        }
        let response = serve_direct(
            &plan(remote),
            Container::WebmOpus,
            &headers,
            false,
            meta(0.),
        )
        .await;
        assert_eq!(response.status(), status, "{range:?}");
        assert_eq!(
            response.headers()[header::CONTENT_LENGTH],
            (object.len() - from).to_string().as_str()
        );
        let content_range = response.headers().get(header::CONTENT_RANGE).cloned();
        assert_eq!(
            content_range.map(|v| v.to_str().unwrap().to_owned()),
            range
                .is_some()
                .then(|| format!("bytes {from}-{last}/{}", object.len()))
        );
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap_or_else(|error| panic!("{range:?}: {error}, asked {asked:?}"));
        assert!(
            body[..] == object[from..],
            "{range:?}: {} bytes",
            body.len()
        );
        assert!(!asked.lock().unwrap().contains(&"whole".to_owned()));
    }
}

fn song(url: &str) -> Remote {
    Remote::Web {
        policy: crate::net_policy::NetPolicy::default().for_station(url),
        url: url.into(),
        headers: vec![],
        radio: false,
        hls: false,
        renew: None,
    }
}

/// A finite file, answered by `answer(number of the request, first, last byte asked)`.
async fn site<F>(answer: F) -> (String, Arc<AtomicUsize>)
where
    F: Fn(usize, Option<(usize, usize)>) -> Response<Body> + Send + Sync + 'static,
{
    let count = Arc::new(AtomicUsize::new(0));
    let (answer, counted) = (Arc::new(answer), count.clone());
    let app = Router::new().fallback(get(move |headers: HeaderMap| {
        let number = counted.fetch_add(1, Ordering::SeqCst);
        let asked = headers.get(header::RANGE).map(|range| {
            let range = range.to_str().unwrap().strip_prefix("bytes=").unwrap();
            let (from, to) = range.split_once('-').unwrap();
            (from.parse().unwrap(), to.parse().unwrap_or(usize::MAX))
        });
        let response = answer(number, asked);
        async move { response }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/song", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, count)
}

/// `data[from..=last]` of a file of `total` bytes that has a validator.
fn part(from: usize, last: usize, total: usize, data: Vec<u8>) -> Response<Body> {
    Response::builder()
        .status(206)
        .header(header::ETAG, "\"one\"")
        .header(
            header::CONTENT_RANGE,
            format!("bytes {from}-{last}/{total}"),
        )
        .body(Body::from(data))
        .unwrap()
}

async fn whole_direct(url: &str) -> Result<Bytes, axum::Error> {
    let plan = plan(song(url));
    let headers = HeaderMap::new();
    let response = serve_direct(&plan, Container::WebmOpus, &headers, false, meta(0.)).await;
    assert_eq!(response.status(), StatusCode::OK);
    axum::body::to_bytes(response.into_body(), usize::MAX).await
}

#[tokio::test]
async fn a_file_that_names_no_version_is_read_in_one_answer_and_never_spliced() {
    const LEN: usize = 2_500_000;
    // Another file of the same length takes its place after the first request.
    let (url, _) = site(|number, asked| {
        let data = vec![number as u8; LEN];
        let Some((from, to)) = asked else {
            return Response::new(Body::from(data));
        };
        let last = to.min(LEN - 1);
        let mut response = part(from, last, LEN, data[from..=last].to_vec());
        response.headers_mut().remove(header::ETAG);
        response
    })
    .await;
    let body = whole_direct(&url).await.unwrap();
    assert_eq!(body.len(), LEN);
    assert!(body.iter().all(|byte| *byte == body[0]), "two files in one");
}

#[tokio::test]
async fn an_answer_longer_than_it_declared_is_refused() {
    const LEN: usize = 2_500_000;
    let (url, _) = site(|_, asked| {
        let (from, to) = asked.unwrap();
        let last = to.min(LEN - 1);
        let extra = if from > 0 { 5000 } else { 0 };
        part(from, last, LEN, vec![1; last - from + 1 + extra])
    })
    .await;
    assert!(whole_direct(&url).await.is_err());
}

#[tokio::test]
async fn a_site_that_breaks_off_after_every_byte_is_not_asked_forever() {
    const LEN: usize = 2_500_000;
    let (url, count) = site(|_, asked| {
        let (from, _) = asked.unwrap();
        part(from, from, LEN, vec![1])
    })
    .await;
    let read = tokio::time::timeout(Duration::from_secs(20), whole_direct(&url)).await;
    assert!(read.expect("still asking").is_err());
    assert!(count.load(Ordering::SeqCst) < 50, "{count:?}");
}

const SONG: &str = "youtube:abcdefghijk";

#[tokio::test]
async fn guest_probe_marks_the_match_without_service_details() {
    let guest = Guest::new().await;
    let mut chosen = plan(song("http://127.0.0.1:1/"));
    chosen.candidate = Some(Arc::new(Candidate {
        id: "youtube:bbbbbbbbbbb".into(),
        provider: "youtube".into(),
        source_metadata: Some(
            serde_json::json!({"aiMatched":true,"playbackOnly":true,"model":"private"}),
        ),
        ..Default::default()
    }));
    guest.knows(&chosen);
    let base = format!("http://{}", guest.daemon.addr);
    let sign = |token: &str| {
        reqwest::Client::new()
            .post(format!("{base}/v1/stream/sign"))
            .header("cookie", format!("burrata_session={token}"))
            .header("origin", &base[..])
            .header("x-burrata-request", "1")
            .json(&serde_json::json!({"trackId": SONG, "probe":true}))
            .send()
    };
    let answer: serde_json::Value = sign(&guest.token).await.unwrap().json().await.unwrap();
    assert_eq!(
        answer["info"]["unverified"]["sourceMetadata"],
        serde_json::json!({"aiMatched":true, "playbackOnly":true})
    );
    assert!(!answer.to_string().contains("private"));
    let (_, other) = guest
        .daemon
        .devices
        .create_guest(
            "guest-second",
            crate::tokens::Tier::Read,
            None,
            Some(may_save(true)),
        )
        .unwrap();
    let refused: serde_json::Value = sign(&other).await.unwrap().json().await.unwrap();
    assert_eq!(refused["probeError"]["status"], 404, "{refused}");
    assert!(refused.get("info").is_none());
    guest.daemon.shutdown().await;
}

#[tokio::test]
async fn only_live_authorized_listeners_can_spend_the_shared_matching_allowance() {
    use crate::guest_access::GuestPermissions;
    let guest = Guest::new().await;
    let devices = &guest.daemon.devices;
    let store = &guest.daemon.service.ctx.store;
    let mut permissions = GuestPermissions::new_guest_default();
    permissions.daily_ai_requests = Some(1);
    devices
        .set_guest_sharing(Some(permissions.clone()), None, None, false)
        .unwrap();
    devices
        .set_guest_permissions(&guest.id, permissions.clone())
        .unwrap();
    let spend = |id: &str, song: &str| {
        store
            .spend_playback_match(song, "test", false, None, Some(id))
            .unwrap()
    };
    assert!(!spend(&guest.id, "monochrome:1")); // server off
    let mut settings = store.settings().unwrap();
    settings.ai_matching.enabled = true;
    store.save_settings(&settings).unwrap();
    let (expired, _) = devices
        .create_guest(
            "guest-expired",
            crate::tokens::Tier::Read,
            Some(chrono::Utc::now() - chrono::Duration::seconds(1)),
            Some(permissions.clone()),
        )
        .unwrap();
    assert!(!spend(&expired.id, "monochrome:1"));
    assert!(!spend(&guest.id, "local:private"));
    permissions.ai_matching = false;
    devices
        .set_guest_permissions(&guest.id, permissions.clone())
        .unwrap();
    assert!(!spend(&guest.id, "monochrome:1"));
    permissions.ai_matching = true;
    devices
        .set_guest_permissions(&guest.id, permissions.clone())
        .unwrap();
    assert!(spend(&guest.id, "monochrome:1"));
    let (second, _) = devices
        .create_guest(
            "guest-second",
            crate::tokens::Tier::Read,
            None,
            Some(permissions.clone()),
        )
        .unwrap();
    assert!(!spend(&second.id, "monochrome:2"));
    assert!(store
        .spend_ai_match_request("monochrome:2", "test", false)
        .unwrap());
    permissions.daily_ai_requests = None;
    devices
        .set_guest_sharing(Some(permissions), None, None, true)
        .unwrap();
    assert!(!spend(&guest.id, "monochrome:3"));
    let (fresh, _) = devices
        .create_guest(
            "guest-fresh",
            crate::tokens::Tier::Read,
            None,
            Some(GuestPermissions::new_guest_default()),
        )
        .unwrap();
    assert!(spend(&fresh.id, "monochrome:4"));
    guest.daemon.service.stream.close();
    assert!(!spend(&fresh.id, "monochrome:5"));
    guest.daemon.shutdown().await;
}

/// A daemon with one public online song and a guest who may keep it.
struct Guest {
    dir: tempfile::TempDir,
    daemon: crate::RunningDaemon,
    base: String,
    token: String,
    id: String,
    track: Track,
}

fn may_save(save_to_device: bool) -> crate::guest_access::GuestPermissions {
    crate::guest_access::GuestPermissions {
        search_online: true,
        save_to_device,
        library_access: Some(Default::default()),
        ..Default::default()
    }
}

impl Guest {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::DaemonConfig::new(dir.path().join("data"));
        config.start_playback = false;
        config.use_memory_credentials();
        let daemon = crate::start(config).await.unwrap();
        let store = &daemon.service.ctx.store;
        store
            .cache_guest_lookup(&Track {
                id: SONG.into(),
                provider: "youtube".into(),
                provider_id: "abcdefghijk".into(),
                title: "Public song".into(),
                artist: "Public artist".into(),
                ..Default::default()
            })
            .unwrap();
        let track = store.public_catalog_track(SONG).unwrap().unwrap();
        let app = router(
            daemon.service.clone(),
            device_authorizer(daemon.devices.clone()),
            Arc::new(StreamSigner::new(vec![1; 32], daemon.devices.clone())),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1/stream/{SONG}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        let (guest, token) = daemon
            .devices
            .create_guest(
                "guest-listener",
                crate::tokens::Tier::Read,
                None,
                Some(may_save(true)),
            )
            .unwrap();
        let this = Self {
            dir,
            daemon,
            base,
            token,
            id: guest.id,
            track,
        };
        // Without another word a lookup finds nothing. It never asks a real site.
        let mut nothing = plan(song("http://127.0.0.1:1/"));
        nothing.duration = Some(-1.0);
        this.finds(&nothing);
        this
    }

    /// What the next lookup of the song finds.
    fn finds(&self, plan: &Plan) {
        let stream = &self.daemon.service.stream;
        stream.remember_plan(&format!("fixture:{SONG}"), &self.track, plan, None);
    }

    /// What an earlier lookup found.
    fn knows(&self, plan: &Plan) {
        let stream = &self.daemon.service.stream;
        stream.remember_plan_for(
            &format!("true:{SONG}"),
            &self.track,
            plan,
            None,
            Some(format!("device:{}", self.id)),
        );
    }

    fn get(&self, rest: &str) -> reqwest::RequestBuilder {
        reqwest::Client::new()
            .get(format!("{}{rest}", self.base))
            .bearer_auth(&self.token)
    }

    async fn answer(&self, rest: &str) -> (u16, reqwest::header::HeaderMap, Vec<u8>) {
        let response = self.get(rest).send().await.unwrap();
        let (status, headers) = (response.status().as_u16(), response.headers().clone());
        (status, headers, response.bytes().await.unwrap().to_vec())
    }

    fn temporary_files(&self) -> usize {
        std::fs::read_dir(&self.daemon.service.stream.tmp_dir).map_or(0, |dir| dir.count())
    }
}

/// Two minutes of Opus, more than one piece, and the same as AAC.
fn long_songs(dir: &FsPath) -> Option<(Vec<u8>, Vec<u8>)> {
    let make = |name: &str, args: &[&str]| {
        let path = dir.join(name);
        let made = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i"])
            .arg("anoisesrc=duration=120:amplitude=0.2:sample_rate=48000")
            .args(args)
            .arg(&path)
            .status()
            .ok()?;
        made.success().then(|| std::fs::read(path).unwrap())
    };
    Some((
        make("song.webm", &["-c:a", "libopus", "-b:a", "160k"])?,
        make(
            "song.m4a",
            &["-c:a", "aac", "-b:a", "128k", "-movflags", "+faststart"],
        )?,
    ))
}

fn online(url: &str, direct: Container) -> Plan {
    let mut plan = plan(song(url));
    plan.direct = Some(direct);
    plan.duration = Some(120.);
    plan
}

fn seconds(bytes: &[u8], dir: &FsPath) -> f64 {
    let path = dir.join("answer");
    std::fs::write(&path, bytes).unwrap();
    let out = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(&path)
        .args(["-ar", "8000", "-ac", "1", "-f", "s16le", "pipe:1"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout.len() as f64 / 16000.
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_conversion_reads_the_whole_song_from_a_site_that_cuts_long_answers() {
    let guest = Guest::new().await;
    let Some((opus, _)) = long_songs(guest.dir.path()) else {
        return;
    };
    assert!(opus.len() > 1024 * 1024, "{}", opus.len());
    let opus = Arc::new(opus);
    // To keep, and to play in Safari.
    for rest in ["/download?format=safari", "?format=safari"] {
        let (url, asked) = cutting_site(opus.clone()).await;
        guest.knows(&online(&url, Container::WebmOpus));
        let (status, _, body) = guest.answer(rest).await;
        assert_eq!(status, 200, "{rest}: {asked:?}");
        let length = seconds(&body, guest.dir.path());
        assert!((length - 120.).abs() < 0.5, "{rest}: {length}");
    }
    guest.daemon.shutdown().await;
}

/// Serves `data` in ranges; `refuses` says for which request number (from 0).
async fn ranged_site(
    data: Arc<Vec<u8>>,
    refuses: impl Fn(usize) -> bool + Send + Sync + 'static,
) -> (String, Arc<AtomicUsize>) {
    site(move |number, asked| {
        if refuses(number) {
            return error(StatusCode::FORBIDDEN, "EXPIRED", "expired");
        }
        let (from, to) = asked.unwrap_or((0, usize::MAX));
        let last = to.min(data.len() - 1);
        part(from, last, data.len(), data[from..=last].to_vec())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_address_is_looked_up_again_within_the_same_request() {
    let guest = Guest::new().await;
    let Some((opus, _)) = long_songs(guest.dir.path()) else {
        return;
    };
    let opus = Arc::new(opus);
    let (fresh, _) = ranged_site(opus.clone(), |_| false).await;
    // The very first request is refused, or only a later piece.
    for good in [0, 1] {
        for rest in ["", "?format=safari", "/download?format=safari"] {
            let (old, _) = ranged_site(opus.clone(), move |number| number >= good).await;
            guest.knows(&online(&old, Container::WebmOpus));
            guest.finds(&online(&fresh, Container::WebmOpus));
            let (status, _, body) = guest.answer(rest).await;
            assert_eq!(status, 200, "{rest} after {good}");
            if rest.is_empty() {
                assert!(body == *opus, "after {good}: {} bytes", body.len());
            } else {
                let length = seconds(&body, guest.dir.path());
                assert!((length - 120.).abs() < 0.5, "{rest} after {good}: {length}");
            }
            // The next request makes its own file again.
            guest.daemon.service.stream.converted.clear();
        }
    }
    guest.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_download_is_prepared_once_and_then_fetched_without_a_wait() {
    let guest = Guest::new().await;
    let Some((opus, _)) = long_songs(guest.dir.path()) else {
        return;
    };
    let (url, count) = ranged_site(Arc::new(opus), |_| false).await;
    guest.knows(&online(&url, Container::WebmOpus));
    let link = "/download?format=safari";
    let (status, headers, body) = guest.answer(&format!("{link}&prepare=1")).await;
    assert_eq!(
        (status, body.as_slice()),
        (200, br#"{"ok":true}"#.as_slice())
    );
    assert!(!headers.contains_key("content-disposition"));
    let asked = count.load(Ordering::SeqCst);
    let (status, headers, body) = guest.answer(link).await;
    assert_eq!(status, 200);
    assert!(headers["content-disposition"]
        .to_str()
        .unwrap()
        .contains(".m4a"));
    assert_eq!(headers["content-length"], body.len().to_string());
    assert_eq!(count.load(Ordering::SeqCst), asked, "converted twice");
    // A withdrawn permission counts for both steps, also with the file at hand.
    let devices = &guest.daemon.devices;
    devices
        .set_guest_permissions(&guest.id, may_save(false))
        .unwrap();
    for rest in ["/download?format=safari&prepare=1", link] {
        assert_eq!(guest.answer(rest).await.0, 403, "{rest}");
    }
    guest.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_preparation_is_an_error_and_leaves_nothing() {
    let guest = Guest::new().await;
    let (url, count) = site(|_, _| error(StatusCode::FORBIDDEN, "NO", "no")).await;
    guest.knows(&online(&url, Container::WebmOpus));
    guest.finds(&online(&url, Container::WebmOpus));
    let (status, headers, body) = guest.answer("/download?format=safari&prepare=1").await;
    assert_eq!(status, 502);
    assert_eq!(headers["content-type"], "application/json");
    let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["error"]["code"], "SOURCE_FAILED");
    // Tried again once, not over and over.
    assert!(count.load(Ordering::SeqCst) <= 8, "{count:?}");
    assert_eq!(guest.temporary_files(), 0);
    guest.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn leaving_a_preparation_stops_it_and_removes_its_file() {
    let guest = Guest::new().await;
    // A site that never sends its audio.
    let (url, _) = site(|_, asked| {
        let mut response = part(0, 999_999, 1_000_000, vec![]);
        assert!(asked.is_some());
        *response.body_mut() =
            Body::from_stream(futures_util::stream::pending::<Result<Bytes, std::io::Error>>());
        response
    })
    .await;
    guest.knows(&online(&url, Container::WebmOpus));
    let request = guest.get("/download?format=safari&prepare=1");
    // Longer than the first sign of life, so the answer has begun when the page leaves.
    let mut response = request.send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.chunk().await.unwrap().unwrap().as_ref(), b" ");
    assert_eq!(guest.temporary_files(), 1);
    drop(response);
    for _ in 0..120 {
        if guest.temporary_files() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(guest.temporary_files(), 0);
    let stream = &guest.daemon.service.stream;
    assert_eq!(
        stream.guest_transcodes.available_permits(),
        GUEST_TRANSCODES
    );
    guest.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_safari_download_takes_the_aac_version_a_source_offers() {
    let guest = Guest::new().await;
    let Some((opus, aac)) = long_songs(guest.dir.path()) else {
        return;
    };
    let aac = Arc::new(aac);
    let (opus_url, opus_count) = ranged_site(Arc::new(opus), |_| false).await;
    let (aac_url, _) = ranged_site(aac.clone(), |_| false).await;
    let mut both = online(&opus_url, Container::WebmOpus);
    both.aac = Some(Arc::new((aac_url, vec![])));
    guest.knows(&both);
    // Without tags the very file, with its length.
    let (status, headers, body) = guest.answer("/download?format=safari&tags=0").await;
    assert_eq!(status, 200);
    assert_eq!(headers["content-type"], "audio/mp4");
    assert_eq!(headers["content-length"], aac.len().to_string());
    let name = headers["content-disposition"].to_str().unwrap();
    assert!(name.contains("Public song.m4a"), "{name}");
    assert!(body == *aac);
    // A guest's copy is tagged by default: the same audio, not converted.
    let (status, _, body) = guest.answer("/download?format=safari").await;
    assert_eq!(status, 200);
    assert!(body.windows(11).any(|w| w == b"Public song"));
    assert!((seconds(&body, guest.dir.path()) - 120.).abs() < 0.5);
    assert_eq!(
        opus_count.load(Ordering::SeqCst),
        0,
        "the Opus version was read"
    );
    // Playback and other browsers keep the version chosen for them.
    let (_, headers, _) = guest.answer("/download?tags=0").await;
    assert_eq!(headers["content-type"], "audio/webm");
    assert!(opus_count.load(Ordering::SeqCst) > 0);

    // An AAC version that is refused does not cost the download.
    let (refused, _) = site(|_, _| error(StatusCode::FORBIDDEN, "NO", "no")).await;
    both.aac = Some(Arc::new((refused, vec![])));
    guest.daemon.service.stream.converted.clear();
    guest.knows(&both);
    guest.finds(&both);
    for rest in ["&prepare=1", ""] {
        let rest = format!("/download?format=safari{rest}");
        assert_eq!(guest.answer(&rest).await.0, 200, "{rest}");
    }
    guest.daemon.shutdown().await;
}

#[test]
fn an_address_is_kept_until_shortly_before_it_expires() {
    let kept = |query: &str| address_ttl(&format!("https://media.example/a?{query}"), 1000);
    let minutes = |n: u64| Duration::from_secs(n * 60);
    assert_eq!(kept("expire=22600&x=1"), minutes(60));
    assert_eq!(kept(&format!("expire={}", 1000 + 25 * 60)), minutes(20));
    assert_eq!(kept(&format!("expire={}", 1000 + 5 * 60)), PLAN_TTL);
    assert_eq!(kept("expire=1030"), Duration::from_secs(30));
    assert_eq!(kept("expire=900"), Duration::ZERO);
    for unknown in ["x=1", "expire=soon", "expire=22600&expire=99999"] {
        assert_eq!(kept(unknown), PLAN_TTL, "{unknown}");
    }
}

#[tokio::test]
async fn an_ordinary_guest_match_cannot_override_the_owners_rejection() {
    let guest = Guest::new().await;
    let service = &guest.daemon.service;
    let store = &service.ctx.store;
    let upload = "youtube:bbbbbbbbbbb";
    store.reject_ai_match(SONG, upload, true).unwrap();
    let rejected = store.ai_match_record(SONG).unwrap();
    assert_eq!(rejected["rejectedByUser"], serde_json::json!([upload]));

    // The rejection predates the guest lookup, so the owner's stamp still matches.
    let stamp = source_stamp(service, SONG, false).await;
    assert!(stamp.is_some());
    let key = format!("false:{SONG}");
    let listener = format!("device:{}", guest.id);
    let mut accepted = online("https://media.example/song", Container::WebmOpus);
    accepted.candidate = Some(Arc::new(Candidate {
        id: upload.into(),
        provider: "youtube".into(),
        ..Default::default()
    }));
    service
        .stream
        .remember_plan_for(&key, &guest.track, &accepted, stamp, Some(listener.clone()));
    let (_, hit) = kept_plan(
        service,
        &key,
        SONG,
        Some(&guest.track),
        false,
        Some(&listener),
    )
    .await
    .unwrap();
    assert_eq!(hit.candidate.unwrap().id, upload);
    assert!(kept_plan(service, &key, SONG, None, false, None)
        .await
        .is_none());
    assert_eq!(store.ai_match_record(SONG).unwrap(), rejected);
    guest.daemon.shutdown().await;
}

#[tokio::test]
async fn cached_ai_choices_stay_with_the_listener() {
    let guest = Guest::new().await;
    let service = &guest.daemon.service;
    let key = format!("false:{SONG}");
    let mut plan = online("https://media.example/song", Container::WebmOpus);
    plan.candidate = Some(Arc::new(Candidate {
        source_metadata: Some(serde_json::json!({"aiMatched":true,"playbackOnly":true})),
        ..Candidate::default()
    }));
    for who in [None, Some("device:a")] {
        service
            .stream
            .remember_plan_for(&key, &guest.track, &plan, None, who.map(str::to_owned));
        for listener in [None, Some("device:a"), Some("device:b")] {
            assert_eq!(
                kept_plan(service, &key, SONG, None, false, listener)
                    .await
                    .is_some(),
                listener == who
            );
        }
    }
    guest.daemon.shutdown().await;
}

/// The owner's plan of an online song outlives the 90 seconds, but not a change of what it
/// was chosen by.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_kept_plan_ends_with_a_changed_setting_or_match() {
    let guest = Guest::new().await;
    let service = &guest.daemon.service;
    let store = &service.ctx.store;
    let expire = chrono::Utc::now().timestamp() + 6 * 3600;
    let url = format!("https://media.example/a?expire={expire}");
    let plan = online(&url, Container::WebmOpus);
    let key = format!("false:{SONG}");
    let keep = || async {
        let stamp = source_stamp(service, SONG, false).await;
        assert!(stamp.is_some());
        let stream = &service.stream;
        stream.remember_plan(&key, &guest.track, &plan, stamp);
        let kept = stream.cached_plan(&key).unwrap();
        assert!(kept.until > Instant::now() + Duration::from_secs(59 * 60));
        assert!(kept_plan(service, &key, SONG, None, false, None)
            .await
            .is_some());
    };
    keep().await;
    let mut settings = store.settings().unwrap();
    settings.playback_startup_timeout_seconds = 45;
    store.save_settings(&settings).unwrap();
    assert!(kept_plan(service, &key, SONG, None, false, None)
        .await
        .is_none());
    keep().await;
    let choice = serde_json::json!({"candidateId":"youtube:bbbbbbbbbbb"});
    store
        .set_user_chosen_playback_source(SONG, &choice)
        .unwrap();
    assert!(kept_plan(service, &key, SONG, None, false, None)
        .await
        .is_none());
    keep().await;
    // A media server's lease and a local file stay at 90 seconds.
    let lease = lease_plan(&url, None);
    service
        .stream
        .remember_plan(&key, &guest.track, &lease, Some(["x".into(), "x".into()]));
    let kept = service.stream.cached_plan(&key).unwrap();
    assert!(kept.until <= Instant::now() + PLAN_TTL);
    for n in 0..PLAN_CACHE_MAX * 2 {
        let stamp = Some(["x".to_owned(), n.to_string()]);
        service
            .stream
            .remember_plan(&format!("false:{n}"), &guest.track, &plan, stamp);
    }
    assert_eq!(service.stream.plans("false").len(), PLAN_CACHE_MAX);
    guest.daemon.shutdown().await;
}

/// What a page asks before it plays: the status, and the code of a refusal.
async fn probed(guest: &Guest, listener: &str, song: &str) -> Result<(), (u16, String)> {
    let service = &guest.daemon.service;
    let track = service.ctx.store.public_catalog_track(song).unwrap();
    let probe = probe(
        service,
        song,
        None,
        false,
        track,
        true,
        true,
        listener,
        Purpose::Other,
    );
    let Err(refusal) = Box::pin(probe).await else {
        return Ok(());
    };
    let status = refusal.status().as_u16();
    let code = refusal.headers().get(ERROR_CODE);
    let code = code.map_or("", |code| code.to_str().unwrap()).to_owned();
    let body = axum::body::to_bytes(refusal.into_body(), 10_000).await;
    let body: serde_json::Value = serde_json::from_slice(&body.unwrap()).unwrap();
    assert!(body["error"].get("diagnostics").is_none(), "{body}");
    Err((status, code))
}

fn slow_lookups(guest: &Guest, delay: Duration) {
    *guest.daemon.service.stream.slow.lock().unwrap() = (delay, 0, 0);
}

/// Lookups begun and finished.
fn lookups(guest: &Guest) -> (usize, usize) {
    let slow = guest.daemon.service.stream.slow.lock().unwrap();
    (slow.1, slow.2)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_lookup_is_told_from_a_missing_song_and_its_work_is_kept() {
    let guest = Guest::new().await;
    // The song is not there: 404, at once.
    assert_eq!(probed(&guest, "a", SONG).await, Err((404, String::new())));

    guest.finds(&online("https://media.example/a", Container::WebmOpus));
    slow_lookups(&guest, lookups::LOOKUP_WAIT + Duration::from_secs(2));
    let late = Err((503, "LOOKUP_TIMEOUT".to_owned()));
    // Two listeners share one lookup, which outlives their requests.
    let two = tokio::join!(probed(&guest, "a", SONG), probed(&guest, "b", SONG));
    assert_eq!(two, (late.clone(), late));
    assert_eq!(lookups(&guest), (1, 0));
    // Asking again joins it.
    assert_eq!(probed(&guest, "a", SONG).await, Ok(()));
    assert_eq!(lookups(&guest), (1, 1));
    // And then it is known.
    assert_eq!(probed(&guest, "c", SONG).await, Ok(()));
    assert_eq!(lookups(&guest), (1, 1));
    guest.daemon.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lookup_nobody_wants_any_more_stops() {
    let guest = Guest::new().await;
    let other = "youtube:lmnopqrstuv";
    let store = &guest.daemon.service.ctx.store;
    let track = Track {
        id: other.into(),
        provider_id: "lmnopqrstuv".into(),
        ..guest.track.clone()
    };
    store.cache_guest_lookup(&track).unwrap();
    let track = store.public_catalog_track(other).unwrap().unwrap();
    let found = online("https://media.example/a", Container::WebmOpus);
    guest.finds(&found);
    let stream = &guest.daemon.service.stream;
    stream.remember_plan(&format!("fixture:{other}"), &track, &found, None);
    slow_lookups(&guest, lookups::LOOKUP_WAIT + Duration::from_secs(2));

    // The page closed its request while it waited.
    let gone = tokio::time::timeout(Duration::from_secs(2), probed(&guest, "a", SONG));
    assert!(gone.await.is_err());
    assert_eq!(stream.lookups.running(), 0);

    // Its request was answered, and then it went on to another song.
    slow_lookups(&guest, lookups::LOOKUP_WAIT + Duration::from_secs(2));
    assert!(probed(&guest, "a", SONG).await.is_err());
    assert_eq!(stream.lookups.running(), 1);
    assert!(probed(&guest, "a", other).await.is_err());
    assert_eq!(stream.lookups.running(), 1);
    // Unless someone else wants that one too.
    assert!(probed(&guest, "b", other).await.is_ok());
    assert_eq!(lookups(&guest), (2, 1));

    // One that never ends has an end.
    stream.plans("true").clear();
    slow_lookups(&guest, Duration::from_secs(3600));
    assert!(probed(&guest, "a", SONG).await.is_err());
    tokio::time::sleep(lookups::LOOKUP_BUDGET - lookups::LOOKUP_WAIT + Duration::from_secs(1))
        .await;
    assert_eq!(stream.lookups.running(), 0);
    guest.daemon.shutdown().await;
}

/// A song found through its album only is there to listen to. A download asks again, by the
/// ordinary rules, and does not get the plan playback left behind.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_download_never_uses_the_album_match_playback_kept() {
    let guest = Guest::new().await;
    let service = &guest.daemon.service;
    let mut album = online("https://media.example/album", Container::WebmOpus);
    let marked = serde_json::json!({"albumSongSource": {"kind": "playlist", "id": "list"}, "playbackOnly": true});
    album.candidate = Some(Arc::new(Candidate {
        source_metadata: Some(marked),
        ..Default::default()
    }));
    let track = &guest.track;
    let listener = &format!("device:{}", guest.id);
    let plan = |purpose: Purpose| async move {
        let track = Some(track.clone());
        let planned = plan_for(
            service, SONG, false, track, true, true, listener, false, purpose,
        );
        let (_, plan) = planned.await.ok().unwrap();
        plan.address().unwrap().to_owned()
    };
    guest.knows(&album);
    guest.finds(&online("https://media.example/own", Container::WebmOpus));
    assert_eq!(
        plan(Purpose::OwnerListens).await,
        "https://media.example/album"
    );
    assert_eq!(plan(Purpose::Download).await, "https://media.example/own");
    // What the download found is good for playback too.
    assert_eq!(
        plan(Purpose::OwnerListens).await,
        "https://media.example/own"
    );
}

/// "Not the right song" counts for a plan playback kept, and a better source found during a play
/// waits for the next one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_kept_album_match_ends_with_a_refusal_and_changes_only_between_plays() {
    use burrata_providers::{album_fallback, verified_source};
    let guest = Guest::new().await;
    let service = &guest.daemon.service;
    let store = &service.ctx.store;
    let mut track = store.get_track(SONG).unwrap().unwrap();
    track.artist = "The Fixtures".into();
    track.album = Some("Umbrella Weather".into());
    store.save_track(&track).unwrap();
    let track = store.get_track(SONG).unwrap().unwrap();
    let video = album_fallback::remember_for_test(store, &track, "abcdefg0000");
    let mut album = online("https://media.example/album", Container::WebmOpus);
    album.candidate = Some(Arc::new(video));
    let key = format!("false:{SONG}");
    let keep = || async {
        let stamp = source_stamp(service, SONG, false).await;
        assert!(stamp.is_some());
        service.stream.remember_plan(&key, &track, &album, stamp);
    };
    let kept = || async {
        kept_plan(service, &key, SONG, None, false, None)
            .await
            .is_some()
    };

    keep().await;
    assert!(kept().await);
    let better = Candidate {
        id: "youtube:hijklmn0000".into(),
        provider: "youtube".into(),
        url: "https://www.youtube.com/watch?v=hijklmn0000".into(),
        ..Default::default()
    };
    verified_source::save(store, &track, &better, false);
    assert!(kept().await, "the play that is running keeps its source");
    forget_outdated(service, &key, SONG, false).await;
    assert!(!kept().await, "the next one gets the better source");

    service.stream.remember_plan(&key, &track, &album, None);
    assert!(kept().await);
    forget_outdated(service, &key, SONG, false).await;
    assert!(
        !kept().await,
        "an unstamped plan must be checked on a new play"
    );

    // Refusal also stops an unstamped plan during playback.
    service.stream.remember_plan(&key, &track, &album, None);
    assert!(kept().await);
    album_fallback::decide(store, &track, "test-list", "refuse").unwrap();
    assert!(!kept().await);
    guest.daemon.shutdown().await;
}
/// What the AI chose may be heard, but never becomes a file named and tagged as the song: not
/// from the plan its playback left behind, and not from a new lookup.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unverified_choice_is_heard_but_not_downloaded() {
    let guest = Guest::new().await;
    let service = &guest.daemon.service;
    let wrong = guest.dir.path().join("tones.wav");
    let Some(_) = wav(guest.dir.path()) else {
        return;
    };
    // Its own file is gone, so a new lookup finds nothing and asks no site.
    let id = "local:gone";
    let track = Track {
        id: id.into(),
        provider: "local".into(),
        provider_id: "gone".into(),
        title: "Blue Paper Boat".into(),
        artist: "Han Seo-Bin".into(),
        ..Track::default()
    };
    service
        .ctx
        .store
        .cache_missing_tracks(std::slice::from_ref(&track))
        .unwrap();
    let track = service.ctx.store.get_track(id).unwrap().unwrap();
    let (_, owner) = guest
        .daemon
        .devices
        .create("phone", crate::tokens::Tier::Manage)
        .unwrap();
    let mut chosen = plan(song("http://127.0.0.1:1/"));
    chosen.origin = Origin::File(wrong.clone());
    chosen.duration = Some(12.);
    chosen.candidate = Some(Arc::new(Candidate {
        id: "youtube:bbbbbbbbbbb".into(),
        provider: "youtube".into(),
        title: "Another song".into(),
        source_metadata: Some(serde_json::json!({"aiMatched":true,"playbackOnly":true})),
        ..Candidate::default()
    }));
    let base = guest.base.replace(SONG, id);
    let ask = |path: &str| {
        reqwest::Client::new()
            .get(format!("{base}{path}"))
            .timeout(Duration::from_secs(60))
            .bearer_auth(&owner)
            .send()
    };
    let key = format!("false:{id}");
    service.stream.remember_plan(&key, &track, &chosen, None);
    assert_eq!(ask("").await.unwrap().status(), StatusCode::OK);
    for query in ["?tags=1", "?tags=0", "?format=safari", "?prepare=1"] {
        let answer = ask(&format!("/download{query}")).await.unwrap();
        let status = answer.status();
        let body = answer.bytes().await.unwrap();
        // A preparation may start its answer before it knows.
        let refused: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_ne!(refused["ok"], true, "{query}");
        assert!(refused["error"].is_object(), "{query} {status}");
    }
    // It still plays. Once the song itself is there, the download finds that, although the
    // choice is still remembered, and it takes the choice's place for listening too.
    assert_eq!(ask("").await.unwrap().status(), StatusCode::OK);
    let own = guest.dir.path().join("own.wav");
    std::fs::write(&own, std::fs::read(&wrong).unwrap()).unwrap();
    let own = own.to_string_lossy().into_owned();
    let mut saved = track.clone();
    saved.local_path = Some(own.clone());
    saved.local_availability = "available".into();
    let store = &service.ctx.store;
    store.save_track(&saved).unwrap();
    store
        .save_asset(&burrata_core::models::LocalAsset {
            id: "asset-gone".into(),
            recording_id: id.into(),
            path: own.clone(),
            hash: "own".into(),
            source_codec: "wav".into(),
            final_codec: "wav".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: None,
            channels: None,
            bit_depth: None,
            duration_seconds: Some(12.),
            size_bytes: None,
            bitrate_origin: None,
            processing: "none".into(),
            track: saved,
        })
        .unwrap();
    let kept = service.stream.cached_plan(&key).unwrap();
    assert!(kept.plan.playback_only());
    let file = ask("/download?tags=0").await.unwrap();
    assert_eq!(file.status(), StatusCode::OK);
    assert!(file.bytes().await.unwrap().len() > 1000);
    let kept = service.stream.cached_plan(&key).unwrap();
    assert!(!kept.plan.playback_only());
    assert!(matches!(&kept.plan.origin, Origin::File(path) if path == FsPath::new(&own)));
    guest.daemon.shutdown().await;
}

/// The owner's page over HTTP: making the next song ready is not listening, and a link made for
/// one source does not serve another under its name.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_prepares_without_the_ai_and_hears_only_the_source_it_was_told() {
    let guest = Guest::new().await;
    let service = &guest.daemon.service;
    let Some(_) = wav(guest.dir.path()) else {
        return;
    };
    // Its own file is gone, so a new lookup finds nothing and asks no site.
    let id = "local:gone";
    let track = Track {
        id: id.into(),
        provider: "local".into(),
        provider_id: "gone".into(),
        title: "Blue Paper Boat".into(),
        artist: "Han Seo-Bin".into(),
        ..Track::default()
    };
    service
        .ctx
        .store
        .cache_missing_tracks(std::slice::from_ref(&track))
        .unwrap();
    let (_, owner) = guest
        .daemon
        .devices
        .create("phone", crate::tokens::Tier::Control)
        .unwrap();
    let client = reqwest::Client::new();
    let base = format!("http://{}", guest.daemon.addr);
    let sign = |preload: bool| {
        let request = client
            .post(format!("{base}/v1/stream/sign"))
            .header("cookie", format!("burrata_session={owner}"))
            .header("origin", &base[..])
            .header("x-burrata-request", "1")
            .json(&serde_json::json!({"trackId":id,"probe":true,"preload":preload}));
        async move {
            let answer = request.send().await.unwrap();
            assert_eq!(answer.status(), StatusCode::OK);
            answer.json::<serde_json::Value>().await.unwrap()
        }
    };
    let get = |url: String| {
        let request = client.get(format!("{base}{url}"));
        async move { request.send().await.unwrap() }
    };
    let link = |signed: &serde_json::Value| signed["url"].as_str().unwrap().to_owned();
    let looked_up_for = || std::mem::take(&mut *service.stream.purposes.lock().unwrap());

    let ready = sign(true).await;
    assert_eq!(ready["probeError"]["status"], 404, "{ready}");
    let ahead = get(link(&ready)).await;
    assert_eq!(ahead.status(), StatusCode::NOT_FOUND);
    assert_eq!(looked_up_for(), [Purpose::OwnerWithoutAsking; 2]);
    // It is really played now. The link itself asks nothing: it can be passed on.
    let played = get(link(&sign(false).await)).await;
    assert_eq!(played.status(), StatusCode::NOT_FOUND);
    let both = [Purpose::OwnerListens, Purpose::OwnerWithoutAsking];
    assert_eq!(looked_up_for(), both);

    let mut chosen = plan(song("http://127.0.0.1:1/"));
    chosen.origin = Origin::File(guest.dir.path().join("tones.wav"));
    chosen.duration = Some(12.);
    chosen.candidate = Some(Arc::new(Candidate {
        id: "youtube:bbbbbbbbbbb".into(),
        provider: "youtube".into(),
        source_metadata: Some(serde_json::json!({"aiMatched":true,"playbackOnly":true})),
        ..Candidate::default()
    }));
    let mut verified = chosen.clone();
    verified.candidate = Some(Arc::new(Candidate::default()));
    let track = service.ctx.store.get_track(id).unwrap().unwrap();
    let key = format!("false:{id}");
    let found = |plan: &Plan| service.stream.remember_plan(&key, &track, plan, None);

    found(&chosen);
    let by_ai = sign(false).await;
    assert_eq!(by_ai["info"]["unverified"]["id"], "youtube:bbbbbbbbbbb");
    assert_eq!(get(link(&by_ai)).await.status(), StatusCode::OK);
    // A verified source took its place, and then the other way round.
    found(&verified);
    let replaced = get(link(&by_ai)).await;
    assert_eq!(replaced.status(), StatusCode::CONFLICT);
    let by_rules = sign(false).await;
    assert!(by_rules["info"].get("unverified").is_none(), "{by_rules}");
    assert_eq!(get(link(&by_rules)).await.status(), StatusCode::OK);
    found(&chosen);
    let replaced = get(link(&by_rules)).await;
    assert_eq!(replaced.status(), StatusCode::CONFLICT);
    guest.daemon.shutdown().await;
}

#[test]
fn a_page_learns_which_upload_is_not_verified_and_who_found_it() {
    let mut candidate = Candidate {
        id: "youtube:bbbbbbbbbbb".into(),
        provider: "youtube".into(),
        title: "x".repeat(1000),
        ..Candidate::default()
    };
    assert_eq!(unverified_facts(&candidate), None);
    candidate.source_metadata = Some(serde_json::json!({"aiMatched":true}));
    let facts = unverified_facts(&candidate).unwrap();
    assert_eq!(facts["id"], "youtube:bbbbbbbbbbb");
    assert_eq!(facts["title"].as_str().unwrap().len(), 300);
    let marks = &facts["sourceMetadata"];
    assert_eq!(
        marks,
        &serde_json::json!({"aiMatched":true,"playbackOnly":true})
    );
    let source = serde_json::json!({"kind":"playlist","id":"PLabcdefghijkl","title":"Whole album"});
    candidate.source_metadata =
        Some(serde_json::json!({"albumSongSource":source,"playbackOnly":true,"channel":"x"}));
    let marks = unverified_facts(&candidate).unwrap()["sourceMetadata"].clone();
    assert_eq!(
        marks,
        serde_json::json!({"albumSongSource":source,"playbackOnly":true})
    );
}

#[tokio::test]
async fn equal_sections_of_different_album_uploads_do_not_share_converted_audio() {
    let job = |id: &str| {
        let mut plan = online(&format!("https://media.example/{id}"), Container::WebmOpus);
        plan.range = Some((10., 130.));
        plan.candidate = Some(Arc::new(Candidate {
            id: format!("youtube:{id}"),
            source_metadata: Some(
                serde_json::json!({"albumSongSource":{"kind":"video","id":id},"playbackOnly":true}),
            ),
            ..Default::default()
        }));
        converted::Job {
            plan,
            start: 0.,
            save: None,
        }
    };
    assert_ne!(
        converted::key(SONG, false, &job("aaaaaaaaaaa")).await,
        converted::key(SONG, false, &job("bbbbbbbbbbb")).await
    );
}

/// A link names the album's playlist or video and the part of it, so that neither another source
/// nor another part plays under its name.
#[test]
fn a_link_names_the_part_of_the_album_it_was_made_for() {
    let by = |source: serde_json::Value, range: Option<(f64, f64)>| {
        let mut plan = online("https://media.example/a", Container::WebmOpus);
        plan.range = range;
        plan.candidate = Some(Arc::new(Candidate {
            id: "youtube:bbbbbbbbbbb".into(),
            source_metadata: Some(source),
            ..Default::default()
        }));
        plan.source_tag()
    };
    let album = |id: &str| serde_json::json!({"albumSongSource":{"kind":"video","id":id},"playbackOnly":true});
    let first = by(album("a"), Some((0., 200.)));
    assert!(first.starts_with("album-"));
    assert_eq!(first, by(album("a"), Some((0., 200.))));
    assert_ne!(first, by(album("a"), Some((200., 400.))));
    assert_ne!(first, by(album("b"), Some((0., 200.))));
    let ai = by(
        serde_json::json!({"aiMatched":true,"playbackOnly":true}),
        None,
    );
    assert!(ai != "rules" && !ai.starts_with("album-"));
    assert_eq!(by(serde_json::json!({}), None), "rules");
}
