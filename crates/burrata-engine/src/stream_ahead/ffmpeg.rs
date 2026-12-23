//! FFmpeg owns its playback input. Feed an independent, non-seekable pipe
//! from the same resolved URL, never a new provider resolution.
use super::*;
use crate::native_output::AudioSource;
use std::process::Stdio;
use stream_download::http::reqwest as http;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub(crate) fn start(
    job: Weak<Job>,
    cancel: Arc<AtomicBool>,
    reserve: Reserve,
    source: AudioSource,
    #[cfg(test)] fixture: Option<std::path::PathBuf>,
) -> Option<thread::JoinHandle<()>> {
    demand().timer.get()?;
    start_with(
        job,
        cancel,
        reserve,
        source,
        demand().clone(),
        #[cfg(test)]
        fixture,
    )
}

fn start_with(
    job: Weak<Job>,
    cancel: Arc<AtomicBool>,
    reserve: Reserve,
    source: AudioSource,
    views: Arc<Demand>,
    #[cfg(test)] fixture: Option<std::path::PathBuf>,
) -> Option<thread::JoinHandle<()>> {
    let length = source.decoder_hint.as_ref()?.content_length?;
    worker(job, cancel, reserve, views, move |owner, lowered| {
        if owner
            .job
            .upgrade()?
            .remote_started
            .swap(true, Ordering::AcqRel)
        {
            return None;
        }
        if !(1..=64 * 1024 * 1024).contains(&length) {
            return None;
        }
        // Claim both lanes before opening the URL or starting the child.
        let mut progress = Progress::new(owner, lowered)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()?;
        let mut hash = owner.media_hash();
        runtime.block_on(decode_stream(
            &source,
            length,
            owner,
            &mut progress,
            &mut hash,
            #[cfg(test)]
            fixture.as_deref(),
        ))?;
        progress.finish(KEY_PCM_RATE, hash)
    })
}

/// How long the server may send nothing, and how long the whole pass may take.
const STALL_LIMIT: Duration = Duration::from_secs(15);
const DECODE_LIMIT: Duration = Duration::from_secs(180);

impl Owner {
    fn stall_limit(&self) -> Duration {
        #[cfg(test)]
        if let Some(limit) = self.demand.stall_limit {
            return limit;
        }
        STALL_LIMIT
    }
}

/// `Owner::wait` holds this whole thread while playback is paused, and a plain
/// timeout would count that. Count polled seconds instead: any hold adds one.
async fn within<T>(limit: Duration, work: impl std::future::Future<Output = T>) -> Result<T, ()> {
    tokio::pin!(work);
    for _ in 0..limit.as_secs() {
        if let Ok(done) = tokio::time::timeout(Duration::from_secs(1), &mut work).await {
            return Ok(done);
        }
    }
    Err(())
}

async fn feed(
    source: &AudioSource,
    length: u64,
    mut input: tokio::process::ChildStdin,
    owner: &Owner,
    hash: &mut Option<sha2::Sha256>,
    #[cfg(test)] fixture: Option<&std::path::Path>,
) -> Result<(), ()> {
    #[cfg(test)]
    let response = if let Some(path) = fixture {
        let data = tokio::fs::read(path).await.map_err(|_| ())?;
        http::Response::from(axum::http::Response::new(data))
    } else {
        request_media(source, owner).await?
    };
    #[cfg(not(test))]
    let response = request_media(source, owner).await?;
    let mut response = response;
    if response.status() != http::StatusCode::OK || response.content_length() != Some(length) {
        return Err(());
    }
    let mut remaining = length;
    while let Some(bytes) = within(owner.stall_limit(), response.chunk())
        .await?
        .map_err(|_| ())?
    {
        if !owner.wait() {
            return Err(());
        }
        remaining = remaining.checked_sub(bytes.len() as u64).ok_or(())?;
        if let Some(h) = hash.as_mut() {
            sha2::Digest::update(h, &bytes);
        }
        input.write_all(&bytes).await.map_err(|_| ())?;
    }
    (remaining == 0).then_some(()).ok_or(())
}

async fn decode_stream(
    source: &AudioSource,
    length: u64,
    owner: &Owner,
    progress: &mut Progress<'_>,
    hash: &mut Option<sha2::Sha256>,
    #[cfg(test)] fixture: Option<&std::path::Path>,
) -> Option<()> {
    let demuxer = crate::native_output::ahead_demuxer(source)?;
    let mut command = tokio::process::Command::new(&source.ffmpeg);
    burrata_providers::tools::configure_no_console_tokio(&mut command);
    let mut child = command
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .args([
            "-nostdin",
            "-v",
            "error",
            "-xerror",
            "-threads",
            "1",
            "-filter_threads",
            "1",
            "-max_alloc",
            "16777216",
            "-probesize",
            "2000000",
            "-analyzeduration",
            "3000000",
            "-protocol_whitelist",
            "pipe",
            "-f",
            demuxer,
            "-i",
            "pipe:0",
            "-map",
            "0:a:0",
            "-vn",
            "-ac",
            "1",
            "-ar",
            &KEY_PCM_RATE.to_string(),
            "-threads",
            "1",
            "-f",
            "f32le",
            "pipe:1",
        ])
        .spawn()
        .ok()?;
    let input = child.stdin.take()?;
    let mut output = child.stdout.take()?;
    let read = async {
        let mut bytes = [0u8; 4096];
        let mut pcm = Vec::with_capacity(1024);
        let mut carry = 0;
        loop {
            if !owner.wait() {
                return Err(());
            }
            let count = output.read(&mut bytes[carry..]).await.map_err(|_| ())?;
            if count == 0 {
                return (carry == 0).then_some(()).ok_or(());
            }
            let total = carry + count;
            pcm.clear();
            pcm.extend(
                bytes[..total]
                    .chunks_exact(4)
                    .map(|b| f32::from_le_bytes(b.try_into().unwrap())),
            );
            carry = total % 4;
            bytes.copy_within(total - carry..total, 0);
            if !pcm.is_empty() {
                progress.push(&pcm, KEY_PCM_RATE, 1).ok_or(())?;
            }
        }
    };
    // Poll retirement even if the network or the child stalls. Dropping both
    // pipe futures closes the descriptors before the child is reaped.
    let success = tokio::select! {
        result=within(DECODE_LIMIT, async {
            tokio::try_join!(feed(source,length,input,owner,hash,#[cfg(test)] fixture),read)?;
            child.wait().await.map_err(|_|()).map(|s|s.success())
        }) => matches!(result, Ok(Ok(true))),
        _=async {
            while owner.wait(){tokio::time::sleep(POLL).await;}
        }=>false,
    };
    if !success {
        let _ = child.kill().await;
        return None;
    }
    owner.wait().then_some(())
}

async fn request_media(source: &AudioSource, owner: &Owner) -> Result<http::Response, ()> {
    let mut builder = http::Client::builder()
        .redirect(http::redirect::Policy::none())
        .retry(http::retry::never());
    if source.input.starts_with("http://") {
        builder = builder.no_proxy();
    }
    #[cfg(target_os = "android")]
    {
        builder = crate::native_output::android_tls_roots(builder);
    }
    let mut request = builder.build().map_err(|_| ())?.get(&source.input);
    for (name, value) in &source.headers {
        if !name.eq_ignore_ascii_case("range") {
            request = request.header(name, value);
        }
    }

    if source.input.starts_with("http://") {
        request = request.header("x-burrata-stream-analysis", "1");
    }
    within(owner.stall_limit(), request.send())
        .await?
        .map_err(|_| ())
}

#[cfg(test)]
#[tokio::test]
async fn a_held_thread_does_not_use_up_a_time_limit() {
    let limit = Duration::from_secs(2);
    assert!(within(limit, std::future::pending::<()>()).await.is_err());
    let (tx, rx) = tokio::sync::oneshot::channel();
    let held = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        thread::sleep(limit * 2); // As Owner::wait does during a pause.
        tokio::time::sleep(Duration::from_millis(100)).await;
        tx.send(7).unwrap();
    };
    assert_eq!(tokio::join!(within(limit, rx), held).0, Ok(Ok(7)));
}

/// The server sends half the song and the rest only after a pause that is
/// longer than the time limit for a silent server.
#[cfg(all(test, target_os = "linux"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_pause_keeps_the_look_ahead() {
    use crate::native_output::{AudioSourceDecodePolicy, AudioSourceDecoderHint, DecoderSession};
    let media = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i"])
        .arg("sine=frequency=440:duration=12")
        .args(["-c:a", "libopus", "-f", "webm", "pipe:1"])
        .output()
        .unwrap()
        .stdout;
    let length = media.len();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (half, half_sent) = tokio::sync::oneshot::channel();
    let (resume, resumed) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(socket.read_u8().await.unwrap());
        }
        let head =
            format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n");
        socket.write_all(head.as_bytes()).await.unwrap();
        socket.write_all(&media[..length / 2]).await.unwrap();
        half.send(()).unwrap();
        resumed.await.unwrap();
        socket.write_all(&media[length / 2..]).await.unwrap();
    });
    let source = AudioSource {
        input: format!("http://{addr}/jellyfin-audio/{}", "a".repeat(32)),
        headers: vec![],
        ffmpeg: "ffmpeg".into(),
        cenc: None,
        decoder_hint: Some(AudioSourceDecoderHint {
            mime_type: Some("audio/webm".into()),
            codec: None,
            duration_seconds: Some(12.),
            content_length: Some(length as u64),
            has_video: false,
            decode_policy: AudioSourceDecodePolicy::Automatic,
            decoder_fingerprint: None,
        }),
    };
    let id = "b".repeat(64);
    let slots = Slots::default();
    slots.register(
        7,
        &id,
        AnalysisResource::Stream {
            recording_id: "fixture".into(),
            provider: "jellyfin".into(),
            source_identity_sha256: stream_source_identity_digest("jellyfin", &id).unwrap(),
            audio_variant_sha256: None,
        },
        12.,
        Weak::new(),
        None,
    );
    let session = Arc::new(DecoderSession::default());
    let cancel = Arc::new(AtomicBool::new(false));
    session.bind(&cancel);
    session.set_ahead_reserve(Arc::new(|| (500, 0, 0)));
    slots.bind_session(7, &session);
    let worker = start_with(
        slots.pending(7).unwrap(),
        cancel.clone(),
        Arc::new(|| (500, 0, 0)),
        source,
        Arc::new(Demand {
            always: true,
            stall_limit: Some(Duration::from_secs(2)),
            ..Default::default()
        }),
        None,
    )
    .unwrap();
    half_sent.await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    session.set_paused(true);
    tokio::time::sleep(Duration::from_secs(5)).await;
    session.set_paused(false);
    resume.send(()).unwrap();
    tokio::task::spawn_blocking(move || worker.join().unwrap())
        .await
        .unwrap();
    server.await.unwrap();
    assert!(slots.preview(7, 12.).is_some_and(|p| p.complete));
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn ffmpeg_demand_then_track_change_reaps_stalled_child() {
    use crate::native_output::{AudioSourceDecodePolicy, AudioSourceDecoderHint};
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let ffmpeg = dir.path().join("ffmpeg");
    let marker = dir.path().join("started");
    let media = dir.path().join("fixture");
    std::fs::write(&media, [0; 32]).unwrap();
    std::fs::write(
        &ffmpeg,
        r#"#!/bin/sh
echo $$ > "$(dirname "$0")/started"
exec sleep 20
"#,
    )
    .unwrap();
    std::fs::set_permissions(&ffmpeg, std::fs::Permissions::from_mode(0o700)).unwrap();
    let source = AudioSource {
        ffmpeg,
        input: "https://media.invalid".into(),
        headers: vec![],
        cenc: None,
        decoder_hint: Some(AudioSourceDecoderHint {
            mime_type: Some("audio/webm".into()),
            codec: Some("opus".into()),
            duration_seconds: Some(32.),
            content_length: Some(32),
            has_video: false,
            decode_policy: AudioSourceDecodePolicy::Automatic,
            decoder_fingerprint: None,
        }),
    };
    let slots = Slots::default();
    let resource = AnalysisResource::Stream {
        recording_id: "fixture".into(),
        provider: "youtube".into(),
        source_identity_sha256: stream_source_identity_digest("youtube", "fixture").unwrap(),
        audio_variant_sha256: None,
    };
    slots.register(7, "fixture", resource.clone(), 32., Weak::new(), None);
    let views = Arc::new(Demand::default());
    let job = slots.pending(7).unwrap();
    let worker = start_with(
        job.clone(),
        Arc::default(),
        Arc::new(|| (500, 0, 0)),
        source,
        views.clone(),
        Some(media),
    )
    .unwrap();
    thread::sleep(Duration::from_millis(300));
    assert!(!job
        .upgrade()
        .unwrap()
        .remote_started
        .load(Ordering::Acquire));
    assert!(!marker.exists());
    views.set("fixture", true, Instant::now());
    let deadline = Instant::now() + Duration::from_secs(30);
    while !marker.exists() {
        assert!(!worker.is_finished() && Instant::now() < deadline);
        thread::sleep(POLL);
    }
    let start = Instant::now();
    slots.register(7, "replacement", resource, 32., Weak::new(), None);
    worker.join().unwrap();
    assert!(start.elapsed() < Duration::from_secs(2));
    let pid = std::fs::read_to_string(marker).unwrap();
    assert!(!std::path::Path::new("/proc").join(pid.trim()).exists());
    assert!(slots.preview(7, 32.).is_none());
}

#[cfg(all(test, target_os = "linux"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server_lookahead_uses_one_request_and_rejects_failed_or_incomplete_media() {
    use crate::native_output::{AudioSourceDecodePolicy, AudioSourceDecoderHint};
    use std::sync::atomic::AtomicUsize;
    let media = std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=12",
            "-c:a",
            "libopus",
            "-f",
            "webm",
            "pipe:1",
        ])
        .output()
        .unwrap();
    assert!(media.status.success());
    let length = media.stdout.len();
    for (status, short) in [(200, false), (401, false), (404, false), (200, true)] {
        let count = Arc::new(AtomicUsize::new(0));
        let requests = count.clone();
        let data = media.stdout[..if short { length / 2 } else { length }].to_vec();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                requests.fetch_add(1, Ordering::SeqCst);
                let mut buf = Vec::new();
                while !buf.ends_with(b"\r\n\r\n") && buf.len() < 4096 {
                    buf.push(socket.read_u8().await.unwrap());
                }
                assert!(String::from_utf8_lossy(&buf)
                    .to_lowercase()
                    .contains("x-burrata-stream-analysis: 1"));
                socket.write_all(format!("HTTP/1.1 {status} Test\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
                let _ = socket.write_all(&data).await;
            }
        });
        let source = AudioSource {
            input: format!("http://{addr}/jellyfin-audio/{}", "a".repeat(32)),
            headers: vec![],
            ffmpeg: "ffmpeg".into(),
            cenc: None,
            decoder_hint: Some(AudioSourceDecoderHint {
                mime_type: Some("audio/webm".into()),
                codec: None,
                duration_seconds: Some(12.),
                content_length: Some(length as u64),
                has_video: false,
                decode_policy: AudioSourceDecodePolicy::Automatic,
                decoder_fingerprint: None,
            }),
        };
        let slots = Slots::default();
        let id = "b".repeat(64);
        slots.register(
            7,
            &id,
            AnalysisResource::Stream {
                recording_id: "fixture".into(),
                provider: "jellyfin".into(),
                source_identity_sha256: stream_source_identity_digest("jellyfin", &id).unwrap(),
                audio_variant_sha256: None,
            },
            12.,
            Weak::new(),
            None,
        );
        let worker = start_with(
            slots.pending(7).unwrap(),
            Arc::default(),
            Arc::new(|| (500, 0, 0)),
            source,
            Demand::always(),
            None,
        )
        .unwrap();
        tokio::task::spawn_blocking(move || worker.join().unwrap())
            .await
            .unwrap();
        server.abort();
        assert_eq!(count.load(Ordering::SeqCst), 1);
        let preview = slots.preview(7, 12.);
        assert_eq!(
            preview.as_ref().is_some_and(|p| p.complete),
            status == 200 && !short
        );
        if let Some(p) = preview.filter(|p| p.complete) {
            assert!(p
                .bins
                .iter()
                .all(|b| b.is_some_and(|v| v.rms.is_some_and(|r| r > 0.))));
        }
    }
}
