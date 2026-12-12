use super::*;
use burrata_providers::{
    playback_sources_host::MediaServerPlayback, resolved_source::ResolvedSource,
};
use tokio::io::AsyncWriteExt;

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
        origin: Origin::Http(remote),
        ffmpeg: "ffmpeg".into(),
        direct: None,
        range: None,
        duration: None,
        gain_db: None,
    }
}

fn station(url: String) -> Remote {
    Remote::Web {
        policy: crate::net_policy::NetPolicy::default().for_station(&url),
        url,
        headers: vec![],
        radio: true,
        hls: false,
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
    let direct = plan.direct;
    transcode(
        limits,
        &track,
        plan,
        Target::Opus,
        direct,
        download,
        Some(true),
        head_only,
        meta(start),
        headers,
    )
    .await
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
        socket.read(&mut buf).await.unwrap();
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

/// A tiny upstream: optional Range support with a per-response cap, ETag per
/// request, a request that lands one byte off, and a gate that holds back the
/// tail of a full response.
struct Object {
    data: Vec<u8>,
    ranges: bool,
    cap: usize,
    hits: AtomicUsize,
    etag: Box<dyn Fn(usize) -> Option<String> + Send + Sync>,
    /// Request index whose body starts this many bytes off what was asked.
    shift_at: Option<(usize, i64)>,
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
            etag: Box::new(|_| Some("\"v1\"".into())),
            shift_at: None,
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
        let index = object.hits.fetch_add(1, Ordering::SeqCst);
        let len = object.data.len() as u64;
        let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
        let mut builder = Response::builder();
        if let Some(etag) = (object.etag)(index) {
            builder = builder.header(header::ETAG, etag);
        }
        match parse_range(range.filter(|_| object.ranges), len) {
            ByteRange::Part(mut a, b) => {
                let b = b.min(a.saturating_add(object.cap as u64 - 1).min(len - 1));
                if let Some((at, delta)) = object.shift_at {
                    if at == index {
                        a = a.saturating_add_signed(delta).min(b);
                    }
                }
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
    std::fs::write(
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
    for case in ["etag changes", "gap", "overlap", "validator disappears"] {
        let mut object = Object::new(data.clone());
        object.cap = 100_000;
        match case {
            "etag changes" => {
                object.etag = Box::new(|n| Some(format!("\"v{}\"", usize::from(n >= 3))))
            }
            "gap" => object.shift_at = Some((3, 1)),
            "overlap" => object.shift_at = Some((3, -1)),
            _ => object.etag = Box::new(|n| (n < 3).then(|| "\"v1\"".into())),
        }
        let (_object, url, task) = object.serve().await;
        let response = convert(&limits, lease_plan(&url, None), true, 0.).await;
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY, "{case}");
        assert_eq!(
            std::fs::read_dir(&limits.tmp_dir).unwrap().count(),
            0,
            "{case}"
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

    // 1. The file hits its cap: a failure, not a truncated file.
    let small = StreamLimits::new(dir.path()).with_output_budget(total, 16 * 1024);
    let response = convert(&small, lease_plan(&url, None), true, 0.).await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(std::fs::read_dir(&small.tmp_dir).unwrap().count(), 0);
    assert_eq!(small.output.available_permits(), full);

    // 2. A delivery still being read holds the whole budget: the next
    //    download waits (503), even though the conversion slot is free.
    let limits = StreamLimits::new(dir.path()).with_output_budget(total, total);
    let first = convert(&limits, lease_plan(&url, None), true, 0.).await;
    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(limits.active_transcodes(MAX_TRANSCODES), 0);
    let busy = convert(&limits, lease_plan(&url, None), true, 0.).await;
    assert_eq!(busy.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(std::fs::read_dir(&limits.tmp_dir).unwrap().count() <= 1);

    // 3. Dropping the response (a cancelled delivery) frees the file and budget.
    drop(first);
    assert_eq!(std::fs::read_dir(&limits.tmp_dir).unwrap().count(), 0);
    assert_eq!(limits.output.available_permits(), full);
    let again = convert(&limits, lease_plan(&url, None), true, 0.).await;
    audible(again, dir.path(), 12., 330.).await;
    assert_eq!(limits.output.available_permits(), full);
    task.abort();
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
