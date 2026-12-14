//! Fixture for `scripts/dev/remote-latency.py`: seeds one local track
//! (`local:lat1`, a fake FLAC) into the data directory named by
//! `BURRATA_LATENCY_SEED_DIR`, then exits so any daemon build can serve it.
//!
//!   BURRATA_LATENCY_SEED_DIR=/tmp/x cargo test -p burrata-daemon \
//!       --test latency_seed -- --ignored
use burrata_core::models::{LocalAsset, Track};
use burrata_daemon::{start, DaemonConfig};
use sha2::{Digest, Sha256};

#[tokio::test]
#[ignore = "fixture generator, run by hand"]
async fn seed_latency_fixture() {
    let Some(dir) = std::env::var_os("BURRATA_LATENCY_SEED_DIR") else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut config = DaemonConfig::new(dir.clone());
    config.use_memory_credentials();
    config.start_playback = false;
    let daemon = start(config).await.unwrap();
    let mut bytes = b"fLaC".to_vec();
    bytes.extend((0..1_000_000usize).map(|i| (i % 251) as u8));
    let path = dir.join("lat1.flac");
    std::fs::write(&path, &bytes).unwrap();
    let path = path.to_string_lossy().into_owned();
    let item = Track {
        id: "local:lat1".into(),
        provider: "local".into(),
        provider_id: "lat1".into(),
        source_url: "local:lat1".into(),
        title: "Latency".into(),
        artist: "Fixture".into(),
        duration_seconds: Some(60.0),
        local_path: Some(path.clone()),
        local_availability: "available".into(),
        ..Default::default()
    };
    let store = &daemon.service.ctx.store;
    store.save_track(&item).unwrap();
    store
        .save_asset(&LocalAsset {
            id: "asset-lat1".into(),
            recording_id: "local:lat1".into(),
            path,
            hash: format!("{:x}", Sha256::digest(&bytes)),
            source_codec: "flac".into(),
            final_codec: "flac".into(),
            source_bitrate: None,
            final_bitrate: None,
            sample_rate: None,
            channels: None,
            bit_depth: None,
            duration_seconds: Some(60.0),
            size_bytes: Some(bytes.len() as u64),
            bitrate_origin: None,
            processing: "none".into(),
            track: item,
        })
        .unwrap();
    daemon.shutdown().await;
}
