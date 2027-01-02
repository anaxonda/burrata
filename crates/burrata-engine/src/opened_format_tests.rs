//! Formats reported by both decoder paths for small generated files, without any codec hint.
use super::*;
use serde_json::json;
use std::process::Command;

struct Fixture(&'static str, &'static str, &'static [&'static str]);

const FLAC_16: Fixture = Fixture("16.flac", "44100", &["-c:a", "flac", "-sample_fmt", "s16"]);
const FLAC_24: Fixture = Fixture(
    "24.flac",
    "96000",
    &[
        "-c:a",
        "flac",
        "-sample_fmt",
        "s32",
        "-bits_per_raw_sample",
        "24",
    ],
);
const MP3: Fixture = Fixture("cbr.mp3", "44100", &["-c:a", "libmp3lame", "-b:a", "128k"]);
const MP2: Fixture = Fixture("a.mp2", "44100", &["-c:a", "mp2", "-b:a", "128k"]);
const AAC: Fixture = Fixture("a.m4a", "44100", &["-c:a", "aac", "-b:a", "128k"]);
const OPUS: Fixture = Fixture("o.webm", "48000", &["-c:a", "libopus", "-b:a", "96k"]);

fn generate(directory: &std::path::Path, fixture: &Fixture) -> AudioSource {
    let path = directory.join(fixture.0);
    let status = Command::new("ffmpeg")
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y"])
        .args(["-f", "lavfi", "-i", "sine=frequency=440:duration=1"])
        .args(["-ac", "2", "-ar", fixture.1])
        .args(fixture.2)
        .arg(&path)
        .status()
        .expect("ffmpeg is required for this test");
    assert!(status.success());
    AudioSource {
        input: path.to_string_lossy().into_owned(),
        ffmpeg: "ffmpeg".into(),
        headers: vec![],
        decoder_hint: None,
        cenc: None,
        transport: Default::default(),
    }
}

/// Decode to a 48 kHz mono device, so a source value can not be the output's.
fn open(source: AudioSource, force_ffmpeg: bool) -> DecoderDiagnostics {
    let (result, samples, diagnostics) = decode(source, force_ffmpeg, false);
    result.expect("fixture decodes");
    assert!(samples > 40_000);
    diagnostics.unwrap()
}

/// The decoder's result, how many samples it handed out, and what it says it opened.
fn decode(
    source: AudioSource,
    force_ffmpeg: bool,
    lossless_only: bool,
) -> (Result<(), String>, usize, Option<DecoderDiagnostics>) {
    let (tx, rx) = std_mpsc::sync_channel(4096);
    let out = Arc::new(std::sync::Mutex::new(None));
    let (rate, channels) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)));
    let duration = Arc::new(AtomicU64::new(f64::NAN.to_bits()));
    let cancelled = Arc::new(AtomicBool::new(false));
    let session = Arc::new(DecoderSession::default());
    session
        .lossless_only
        .store(lossless_only, Ordering::Release);
    let result = if force_ffmpeg {
        prepare_ffmpeg_fallback_diagnostics(Some(&out), &source, 48_000, 1, None);
        decode_ffmpeg_with_diagnostics(
            source,
            0.0,
            None,
            48_000,
            1,
            tx,
            &session,
            rate,
            channels,
            duration,
            cancelled,
            Some(out.clone()),
            Instant::now(),
        )
    } else {
        decode_with_session_and_diagnostics(
            source,
            0.0,
            None,
            48_000,
            1,
            tx,
            Arc::new(AtomicU64::new(0)),
            rate,
            channels,
            duration,
            Some(out.clone()),
            cancelled,
            session,
        )
    };
    let samples = rx.into_iter().flatten().count();
    let diagnostics = out.lock().unwrap().clone();
    (result, samples, diagnostics)
}

fn quality(mut claims: serde_json::Value, opened: &DecoderDiagnostics) -> serde_json::Value {
    crate::opened_format::apply(
        &mut claims,
        opened.opened.as_ref(),
        opened.decoder_kind == "ffmpeg",
        opened.sample_rate,
        opened.channels,
    );
    claims
}

#[test]
fn both_decoder_paths_report_the_opened_format_without_a_hint() {
    let directory = tempfile::tempdir().unwrap();
    for (fixture, codec, rate, depth) in [
        (FLAC_16, "flac", 44_100, Some(16)),
        (FLAC_24, "flac", 96_000, Some(24)),
        (MP3, "mp3", 44_100, None),
        (AAC, "aac", 44_100, None),
        (OPUS, "opus", 48_000, None),
    ] {
        let source = generate(directory.path(), &fixture);
        for force_ffmpeg in [false, true] {
            let opened = open(source.clone(), force_ffmpeg);
            // Without the optional decoder, Opus falls back to FFmpeg by itself.
            #[cfg(not(feature = "experimental-opus"))]
            assert_eq!(
                opened.decoder_kind == "ffmpeg",
                force_ffmpeg || codec == "opus",
                "{}",
                fixture.0
            );
            let quality = quality(json!({}), &opened);
            let case = format!("{} ffmpeg={force_ffmpeg}: {quality}", fixture.0);
            assert_eq!(quality["codec"], codec, "{case}");
            assert_eq!(quality["lossless"], codec == "flac", "{case}");
            assert_eq!(quality["sampleRate"], rate, "{case}");
            assert_eq!(quality["channels"], 2, "{case}");
            assert_eq!(quality["bitDepth"].as_u64(), depth, "{case}");
            match codec {
                "mp3" => assert_eq!(quality["bitrateKbps"], 128.0, "{case}"),
                "aac" => {
                    let kbps = quality["bitrateKbps"].as_f64().expect(&case);
                    assert!((60.0..200.0).contains(&kbps), "{case}");
                    assert_eq!(quality["bitrateOrigin"], "format_average", "{case}");
                }
                _ => assert!(quality["bitrateKbps"].is_null(), "{case}"),
            }
        }
    }
}

#[test]
fn a_promised_lossless_stream_that_is_aac_is_reported_as_aac() {
    let directory = tempfile::tempdir().unwrap();
    // The Monochrome play route: lossless was asked for, no codec is named.
    let promise = json!({"provider":"monochrome","protocol":"play","quality":"lossless"});
    let source = generate(directory.path(), &AAC);
    for force_ffmpeg in [false, true] {
        let opened = open(source.clone(), force_ffmpeg);
        let once = quality(promise.clone(), &opened);
        assert_eq!(once["codec"], "aac");
        assert_eq!(once["lossless"], false);
        assert!(once["qualityNote"]
            .as_str()
            .unwrap()
            .starts_with("Lossless unavailable from this source — playing AAC"));
        // Reported again after buffering: nothing changes.
        assert_eq!(quality(once.clone(), &opened), once);
    }
    // A source that names a codec and bitrate it does not deliver.
    let claim = json!({"codec":"flac","lossless":true,"bitDepth":24,"bitrateKbps":900});
    let corrected = quality(claim, &open(source, false));
    assert_eq!(corrected["codec"], "aac");
    assert!(corrected["bitDepth"].is_null());
    assert!(corrected["bitrateKbps"].as_f64().unwrap() < 200.0);

    let flac = open(generate(directory.path(), &FLAC_16), false);
    let kept = quality(promise, &flac);
    assert_eq!(kept["lossless"], true);
    assert!(kept["qualityNote"].is_null());
}

#[test]
fn claims_stay_only_where_the_decoder_cannot_tell() {
    let claims = json!({"codec":"mp4a.40.2","bitrateKbps":129.5,"sampleRateHz":44100});
    // FFmpeg said nothing: the device's rate is not the source's.
    let mut unknown = claims.clone();
    crate::opened_format::apply(&mut unknown, None, true, 48_000, 2);
    assert_eq!(unknown["codec"], "mp4a.40.2");
    assert_eq!(unknown["sampleRate"], 44_100);
    assert!(unknown["channels"].is_null());
    assert!(unknown["lossless"].is_null());
    // The same codec under the source's name, with its better bitrate.
    let directory = tempfile::tempdir().unwrap();
    let confirmed = quality(claims, &open(generate(directory.path(), &AAC), false));
    assert_eq!(confirmed["codec"], "mp4a.40.2");
    assert_eq!(confirmed["bitrateKbps"], 129.5);
    assert_eq!(confirmed["lossless"], false);
}

#[test]
fn other_containers_and_leading_artwork_are_recognized() {
    let directory = tempfile::tempdir().unwrap();
    for (fixture, codec, depth) in [
        (
            Fixture("v.mp3", "44100", &["-c:a", "libmp3lame", "-q:a", "2"]),
            "mp3",
            None,
        ),
        (Fixture("a.aac", "44100", &["-c:a", "aac"]), "aac", None),
        (
            // FFmpeg's own encoder: not every Windows build has libvorbis.
            Fixture("v.ogg", "44100", &["-c:a", "vorbis", "-strict", "-2"]),
            "vorbis",
            None,
        ),
        (
            Fixture("f.oga", "44100", &["-c:a", "flac", "-sample_fmt", "s16"]),
            "flac",
            Some(16),
        ),
        (
            Fixture("f.mka", "44100", &["-c:a", "flac", "-sample_fmt", "s16"]),
            "flac",
            Some(16),
        ),
        (
            // FFmpeg 4.4 (Ubuntu 22.04) writes FLAC in MP4 only when asked to be experimental.
            Fixture(
                "f.mp4",
                "44100",
                &["-c:a", "flac", "-sample_fmt", "s16", "-strict", "-2"],
            ),
            "flac",
            Some(16),
        ),
        (
            Fixture("l.m4a", "44100", &["-c:a", "alac", "-sample_fmt", "s16p"]),
            "alac",
            Some(16),
        ),
        (
            Fixture("w.wav", "44100", &["-c:a", "pcm_s24le"]),
            "pcm",
            Some(24),
        ),
        (
            Fixture("i.aiff", "44100", &["-c:a", "pcm_s16be"]),
            "pcm",
            Some(16),
        ),
    ] {
        let source = generate(directory.path(), &fixture);
        for force_ffmpeg in [false, true] {
            let format = open(source.clone(), force_ffmpeg).opened.expect(fixture.0);
            assert_eq!(format.codec, codec, "{} {force_ffmpeg}", fixture.0);
            assert_eq!(format.bit_depth, depth, "{} {force_ffmpeg}", fixture.0);
        }
    }
    let mut source = generate(directory.path(), &MP3);
    let audio = std::fs::read(&source.input).unwrap();
    // A 3 MB tag in front of the first frame.
    let size = 3 * 1024 * 1024usize;
    let mut tagged = b"ID3\x04\x00\x00".to_vec();
    tagged.extend([21, 14, 7, 0].map(|shift| (size >> shift & 0x7f) as u8));
    tagged.resize(10 + size, 0);
    tagged.extend(audio);
    let path = directory.path().join("tagged.mp3");
    std::fs::write(&path, tagged).unwrap();
    source.input = path.to_string_lossy().into_owned();
    let format = open(source, false).opened.expect("tagged file");
    assert_eq!(
        (format.codec.as_str(), format.bitrate_kbps),
        ("mp3", Some(128.0))
    );
}

#[test]
fn ffmpeg_information_lines_never_reach_the_failure_text() {
    let log = b"[info] Input #0, mov, from 'https://media.example/a?s=secret':\n\
[info]   Metadata:\n\
[info]     comment         : read error\n                    : more secret\n\
[info]   Stream #0:0[0x1](und): Video: mjpeg, yuvj420p, 600x600\n\
[info]   Stream #0:1[0x2](und): Audio: eac3, 48000 Hz, 5.1(side), fltp, 640 kb/s (default)\n\
[info]   Stream #0:2[0x3](und): Audio: aac (LC), 44100 Hz, mono, fltp\n\
[info] Stream mapping:\n[info]   Stream #0:1 -> #0:0 (eac3 (native) -> pcm_f32le (native))\n\
[info] Output #0, f32le, to 'pipe:1':\n[info]   Stream #0:0: Audio: pcm_f32le, 48000 Hz, stereo, flt\n\
[http @ 0x5] [error] HTTP error 403 Forbidden\n[in#0/mov,mp4 @ 0x6] [fatal] Error during demuxing: x";
    for size in [1, 7, log.len()] {
        let mut parser = FfmpegLog::default();
        let mut errors = Vec::new();
        let mut opened = Vec::new();
        for part in log.chunks(size) {
            parser.push(
                part,
                |line| errors.extend_from_slice(line),
                |f| opened.push(f),
            );
        }
        parser.finish(|line| errors.extend_from_slice(line));
        assert_eq!(
            String::from_utf8(errors).unwrap(),
            "[http @ 0x5] HTTP error 403 Forbidden\n[in#0/mov,mp4 @ 0x6] Error during demuxing: x"
        );
        assert_eq!(opened.len(), 1);
        assert_eq!(opened[0].codec, "eac3");
        assert_eq!(
            (opened[0].sample_rate, opened[0].channels),
            (Some(48_000), Some(6))
        );
    }
}

#[test]
fn skip_lower_quality_refuses_what_the_decoder_finds_before_any_sound() {
    let directory = tempfile::tempdir().unwrap();
    for (fixture, lossy) in [(FLAC_16, false), (AAC, true), (MP3, true), (MP2, true)] {
        let source = generate(directory.path(), &fixture);
        for force_ffmpeg in [false, true] {
            // MP2 always goes through FFmpeg here.
            if fixture.0 == MP2.0 && !force_ffmpeg {
                continue;
            }
            let case = format!("{} ffmpeg={force_ffmpeg}", fixture.0);
            let (result, samples, _) = decode(source.clone(), force_ffmpeg, true);
            if lossy {
                let error = result.expect_err(&case);
                assert!(
                    burrata_providers::playback_sources::find_lower_quality_refusal(&error)
                        .is_some(),
                    "{case}: {error}"
                );
                assert_eq!(samples, 0, "{case}");
            } else {
                assert!(result.is_ok() && samples > 40_000, "{case}: {result:?}");
            }
            // Lower quality allowed, or not an automatic online source.
            let (result, samples, _) = decode(source.clone(), force_ffmpeg, false);
            assert!(result.is_ok() && samples > 40_000, "{case}: {result:?}");
        }
    }
}

#[test]
fn ffmpeg_samples_wait_for_the_description_when_lower_quality_is_skipped() {
    let source = AudioSource {
        input: "none".into(),
        ffmpeg: "ffmpeg".into(),
        headers: vec![],
        decoder_hint: None,
        cenc: None,
        transport: Default::default(),
    };
    // The description comes after `delay_ms`, or never; the reading thread ends right after it, or never.
    let check = |guarded: bool, codec: Option<&'static str>, delay_ms: u64, ends: bool| {
        let session = DecoderSession::default();
        session.lossless_only.store(guarded, Ordering::Release);
        let out = Arc::new(std::sync::Mutex::new(None));
        prepare_ffmpeg_fallback_diagnostics(Some(&out), &source, 48_000, 1, None);
        let started = Instant::now();
        let reader = {
            let out = out.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(delay_ms));
                if let Some(codec) = codec {
                    let format = OpenedFormat {
                        codec: codec.into(),
                        ..Default::default()
                    };
                    out.lock().unwrap().as_mut().unwrap().opened = Some(format);
                }
            })
        };
        let refusal = refused_ffmpeg_format(&session, Some(&out), &AtomicBool::new(false), || {
            ends && reader.is_finished()
        });
        let took = started.elapsed();
        reader.join().unwrap();
        (refusal.is_some(), took)
    };
    for delay_ms in [0, 600] {
        for codec in ["mp3", "mp2", "mp1", "wmav2"] {
            assert!(
                check(true, Some(codec), delay_ms, true).0,
                "{codec} {delay_ms}"
            );
        }
        for codec in ["flac", "dts", "something_new"] {
            assert!(
                !check(true, Some(codec), delay_ms, true).0,
                "{codec} {delay_ms}"
            );
        }
    }
    // No description: played, at once when none can come any more, else after the bounded wait.
    let (refused, took) = check(true, None, 0, true);
    assert!(!refused && took < FFMPEG_FORMAT_WAIT, "{took:?}");
    let (refused, took) = check(true, None, 0, false);
    assert!(!refused && took >= FFMPEG_FORMAT_WAIT, "{took:?}");
    // Other playbacks never wait.
    let (refused, took) = check(false, Some("mp3"), 800, true);
    assert!(!refused && took < Duration::from_millis(700), "{took:?}");
}

#[test]
fn the_lossless_requirement_belongs_to_one_playback_until_it_is_heard() {
    let required = crate::opened_format::LosslessOnly::default();
    required.set(1, true);
    required.set(2, true);
    required.set(3, false);
    assert!(required.applies(1) && required.applies(2) && !required.applies(3));
    required.set(1, false);
    assert!(!required.applies(1) && required.applies(2));
    for generation in 10..100 {
        required.set(generation, true);
    }
    assert!(!required.applies(2) && required.applies(99));
}
