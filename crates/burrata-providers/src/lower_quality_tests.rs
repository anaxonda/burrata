//! "Skip lower quality" refuses only automatic online choices known to be lossy.
use super::*;
use burrata_core::audio_quality::{HiResCap, QualityFallback, QualityTarget, StreamingQuality};

fn source(input: &str, quality: Value) -> ResolvedSource {
    ResolvedSource {
        origin: ResolvedSourceOrigin::Existing,
        source: AudioSource {
            input: input.into(),
            ffmpeg: "ffmpeg".into(),
            headers: Vec::new(),
            decoder_hint: None,
            cenc: None,
            transport: Default::default(),
        },
        candidate: None,
        quality,
        station: None,
        duration: None,
    }
}

fn skip(quality: StreamingQuality) -> QualityTarget {
    QualityTarget::resolve(quality, None, false, QualityFallback::Skip, HiResCap::None)
}

const ONLINE: &str = "https://media.example.test/song";

#[test]
fn a_lossy_online_source_is_refused_only_when_the_owner_asked_for_it() {
    let lossy = source(ONLINE, json!({"codec": "opus"}));
    let lossless = skip(StreamingQuality::LosslessMax);
    let error = refuse_lower_quality(&lossy, lossless).unwrap_err();
    assert!(error.contains("OPUS"), "{error}");
    let wrapped = format!("audio decoder rejected input (x); ffmpeg fallback failed: {error}");
    assert_eq!(find_lower_quality_refusal(&wrapped), Some(error.as_str()));
    assert_eq!(find_lower_quality_refusal("Cancelled"), None);
    let allow = QualityTarget::resolve(
        StreamingQuality::LosslessMax,
        None,
        false,
        QualityFallback::AllowLower,
        HiResCap::None,
    );
    assert!(refuse_lower_quality(&lossy, allow).is_ok());
    assert!(refuse_lower_quality(&lossy, skip(StreamingQuality::High)).is_ok());
    // What promises lossless is left to the decoder, which must then open lossless audio.
    let promised = source(ONLINE, json!({"codec": "flac", "lossless": true}));
    assert!(skips_lower_quality(&promised, lossless));
    assert!(!skips_lower_quality(&promised, allow));
    assert!(!skips_lower_quality(
        &promised,
        skip(StreamingQuality::High)
    ));
    for quality in [json!({"codec": "flac"}), json!({}), json!({"codec": ""})] {
        assert!(refuse_lower_quality(&source(ONLINE, quality), lossless).is_ok());
    }
}

#[test]
fn own_files_media_servers_and_radio_always_play() {
    let lossless = skip(StreamingQuality::LosslessMax);
    let mp3 = json!({"codec": "mp3"});
    let file = source("/music/song.mp3", mp3.clone());
    assert!(refuse_lower_quality(&file, lossless).is_ok());
    let mut server = source("http://192.0.2.4/stream", mp3);
    server.origin = ResolvedSourceOrigin::MediaServer;
    assert!(refuse_lower_quality(&server, lossless).is_ok());
    let mut radio = source(ONLINE, json!({"codec": "aac"}));
    radio.station = Some(
        serde_json::from_value(json!({
            "id": "station", "name": "Station", "streamUrl": ONLINE, "sourceUrl": ONLINE
        }))
        .unwrap(),
    );
    assert!(refuse_lower_quality(&radio, lossless).is_ok());
    for own in [&file, &server, &radio] {
        assert!(!skips_lower_quality(own, lossless));
    }
}
