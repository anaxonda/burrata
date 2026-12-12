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
        false,
        meta(start),
        &HeaderMap::new(),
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
    let file = dir.join("converted");
    std::fs::write(&file, &bytes).unwrap();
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
