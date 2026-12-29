//! Track detection for a client that plays the audio itself (a browser): the call names the
//! `position` and the host reads the slice from the track's source. A stub slice host stands in
//! for the network, so nothing here fetches or recognizes anything.
mod contract;

use burrata_core::models::Track;
use burrata_daemon::{start, DaemonConfig};
use burrata_service::{BoxFuture, SourceSliceHost};
use contract::Target;
use serde_json::json;
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

#[derive(Default)]
struct Stub(Mutex<Vec<(String, f64, f64)>>);

// Each daemon writes its own setting to the process-wide recognition pause.
static DETECTION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

impl SourceSliceHost for Stub {
    fn capture_slice<'a>(
        &'a self,
        track_id: &'a str,
        start: f64,
        seconds: f64,
        _output: &'a Path,
    ) -> BoxFuture<'a, Result<f64, String>> {
        self.0
            .lock()
            .unwrap()
            .push((track_id.to_owned(), start, seconds));
        Box::pin(async { Err("stub source has no audio".to_owned()) })
    }
}

async fn setup() -> (
    tempfile::TempDir,
    burrata_daemon::RunningDaemon,
    Arc<Stub>,
    Target,
) {
    let dir = tempfile::tempdir().unwrap();
    let stub = Arc::new(Stub::default());
    let mut config = DaemonConfig::new(dir.path().to_path_buf());
    config.use_memory_credentials();
    config.source_slice_host = Some(stub.clone());
    config.remote_manage = true;
    let daemon = start(config).await.unwrap();
    daemon
        .service
        .ctx
        .store
        .save_track(&Track {
            id: "youtube:mix1".into(),
            provider: "youtube".into(),
            provider_id: "mix1".into(),
            title: "Long mix".into(),
            artist: "DJ".into(),
            duration_seconds: Some(7821.0),
            ..Default::default()
        })
        .unwrap();
    let target = Target {
        base: format!("http://{}", daemon.addr),
        full_token: daemon.tokens.full.clone(),
        read_token: daemon.tokens.read_only.clone(),
        headless: true,
    };
    (dir, daemon, stub, target)
}

fn detect(position: f64) -> serde_json::Value {
    json!({"trackId":"youtube:mix1","generation":1,"seekSerial":0,
        "captureId":"11111111-1111-4111-8111-111111111111","position":position})
}

#[tokio::test(flavor = "multi_thread")]
async fn position_reads_the_twelve_seconds_before_it_from_the_source() {
    let _guard = DETECTION.lock().await;
    let (_dir, _daemon, stub, t) = setup().await;
    t.call(
        &t.full_token,
        "set_track_detection_enabled",
        json!({"trackId":"youtube:mix1","generation":1,"seekSerial":0,"enabled":true}),
    )
    .await
    .unwrap();
    let failure = t
        .call(
            &t.full_token,
            "detect_playing_track_segment",
            detect(1190.5),
        )
        .await
        .unwrap_err();
    assert!(!failure.is_empty());
    assert_eq!(
        *stub.0.lock().unwrap(),
        vec![("youtube:mix1".to_owned(), 1178.5, 12.0)]
    );
    // Near the start the slice begins at zero.
    let _ = t
        .call(&t.full_token, "detect_playing_track_segment", detect(4.0))
        .await;
    assert_eq!(
        stub.0.lock().unwrap()[1],
        ("youtube:mix1".to_owned(), 0.0, 12.0)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn disabled_detection_never_touches_the_source() {
    let _guard = DETECTION.lock().await;
    let (_dir, _daemon, stub, t) = setup().await;
    let failure = t
        .call(&t.full_token, "detect_playing_track_segment", detect(300.0))
        .await
        .unwrap_err();
    assert!(!failure.is_empty());
    assert!(stub.0.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_invalid_position_is_refused() {
    let _guard = DETECTION.lock().await;
    let (_dir, _daemon, stub, t) = setup().await;
    let mut args = detect(0.0);
    args["position"] = json!(-5.0);
    assert!(t
        .call(&t.full_token, "detect_playing_track_segment", args)
        .await
        .is_err());
    assert!(stub.0.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_host_uses_the_chosen_pause_after_a_refusal() {
    let _guard = DETECTION.lock().await;
    let (_dir, daemon, stub, t) = setup().await;
    t.call(
        &t.full_token,
        "set_track_detection_enabled",
        json!({"trackId":"youtube:mix1","generation":1,"seekSerial":0,"enabled":true}),
    )
    .await
    .unwrap();
    let store = &daemon.service.ctx.store;
    for (index, minutes) in [1, 15, 30, 5].into_iter().enumerate() {
        let mut settings = store.settings().unwrap();
        settings.recognition_pause_minutes = minutes;
        store.save_settings(&settings).unwrap();
        t.call(&t.full_token, "detect_playing_track_segment", detect(300.0))
            .await
            .unwrap_err();
        assert_eq!(stub.0.lock().unwrap().len(), index + 1);
        assert_eq!(
            burrata_providers::recognition_pause::chosen_pause().as_secs(),
            60 * u64::from(minutes)
        );
    }
}
