//! Explicit-network diagnostic only: production access checks and the native
//! output's decoder PCM collector for three public IDs. Split out of
//! `burrata_providers::youtube_direct_experiment` (the PCM collector lives in
//! `native_output`).
use burrata_providers::youtube_direct_experiment::{
    fail, DirectExperiment, DirectFailure, Request,
};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::{sync::watch, time::Instant};

#[tokio::test]
#[ignore = "explicit public-network opt-in; existing access checks and decoder PCM, no device/catalog proof"]
async fn live_three_public_ids_existing_decoder_pcm() {
    assert_eq!(
        std::env::var("BURRATA_NATIVE_DIRECT_PCM_LIVE").as_deref(),
        Ok("1"),
        "requires explicit PCM live opt-in"
    );
    let corpus: Value = serde_json::from_str(include_str!(
        "../../scripts/performance/innertube/fixtures/transport-music-tracks.json"
    ))
    .unwrap();
    let experiment = DirectExperiment::new().unwrap();
    let outer_deadline = Instant::now() + Duration::from_secs(58);
    let ffmpeg = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("resources/tools")
        .join(crate::tools::target_triple())
        .join(if cfg!(windows) {
            "ffmpeg.exe"
        } else {
            "ffmpeg"
        });
    assert!(ffmpeg.is_file(), "bundled decoder asset is required");
    let mut succeeded = 0;
    for row in corpus.as_array().unwrap() {
        let request: Request = serde_json::from_value(json!({"videoId":row["videoId"],"expectedVideoId":row["videoId"],"hl":"en","gl":"US",
            "visitorMode":"anonymous-source","expectedMetadata":{"titleNeedle":row["titleNeedle"],"channelNeedle":row["channelNeedle"],"durationSeconds":row["durationSeconds"]}})).unwrap();
        let started = std::time::Instant::now();
        let deadline = outer_deadline.min(Instant::now() + Duration::from_secs(19));
        let (_stop, cancel) = watch::channel(false);
        let work = async {
            let selected = experiment
                .resolve(&request, deadline, cancel.clone())
                .await?;
            let (audio, metadata) = selected.into_preview_audio();
            let access_started = std::time::Instant::now();
            let audio = crate::acquisition::diagnostic_validate_prepared_preview_audio(
                audio,
                cancel.clone(),
                burrata_providers::playback_util::PlaybackDeadline::at(deadline),
            )
            .await
            .map_err(|error| {
                let code = if *cancel.borrow() || error == "Cancelled" {
                    "CANCELLED"
                } else if Instant::now() >= deadline {
                    "TIMEOUT"
                } else {
                    "ACCESS_VALIDATION_FAILED"
                };
                fail(code, "access")
            })?;
            let access_ms = access_started.elapsed().as_secs_f64() * 1000.0;
            let source = burrata_core::audio_source::AudioSource {
                input: audio.url,
                ffmpeg: ffmpeg.clone(),
                headers: audio.headers,
                decoder_hint: Some(burrata_core::audio_source::AudioSourceDecoderHint {
                    mime_type: Some(audio.mime_type),
                    codec: audio.codec,
                    duration_seconds: audio.duration_seconds,
                    content_length: audio.expected_content_length,
                    has_video: false,
                    decode_policy: burrata_core::audio_source::AudioSourceDecodePolicy::Automatic,
                    decoder_fingerprint: None,
                }),

                cenc: None,
                transport: Default::default(),
            };
            let before_decode_ms = started.elapsed().as_secs_f64() * 1000.0;
            let pcm = burrata_engine::native_output::direct_pcm_experiment::collect_until(
                source,
                0.0,
                5.0,
                deadline.into_std(),
                cancel,
            )
            .await;
            let pcm = serde_json::to_value(pcm)
                .map_err(|_| fail("INVALID_DECODER_DIAGNOSTICS", "decode"))?;
            let ok = pcm["ok"] == true
                && pcm["decodedFrames"]
                    .as_u64()
                    .is_some_and(|frames| frames >= 240_000);
            let first_pcm_ms = pcm["firstPcmMs"]
                .as_f64()
                .map(|first| first + before_decode_ms);
            Ok::<_, DirectFailure>(
                json!({"experiment":"native-direct-existing-decoder-v1","ok":ok,"metadata":metadata,
                "accessMs":access_ms,"pcm":pcm,"firstPcmFromRequestMs":first_pcm_ms,
                "wallMs":started.elapsed().as_secs_f64()*1000.0,"qualification":false,
                "scope":"explicit public provider ID; production access validation and existing decoder PCM only; no mixer/device/catalog/acoustic proof"}),
            )
        };
        match work.await {
            Ok(report) => {
                if report["ok"] == true {
                    succeeded += 1;
                }
                eprintln!("{report}");
            }
            Err(error) => eprintln!(
                "{}",
                json!({"experiment":"native-direct-existing-decoder-v1","ok":false,
                "videoId":request.video_id,"failure":error.code,"stage":error.stage,"httpStatus":error.http_status,
                "wallMs":started.elapsed().as_secs_f64()*1000.0,"qualification":false})
            ),
        }
    }
    assert_eq!(
        succeeded, 3,
        "failures retained above; decoder PCM is not device or catalog qualification"
    );
}
