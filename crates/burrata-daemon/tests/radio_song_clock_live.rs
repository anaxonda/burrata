//! A public station through the real engine, silently: how far the predicted place in the song is
//! from the next recognition, and how soon a new song is known. Needs a network and `songrec`:
//!
//! BURRATA_LIVE_STATION=<stream url> [BURRATA_LIVE_CHECK=8] [BURRATA_LIVE_LYRICS=1]
//! [BURRATA_LIVE_MINUTES=10] cargo test -p burrata-daemon --test radio_song_clock_live -- --ignored --nocapture
#![cfg(not(windows))]
mod contract;

use contract::Target;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

async fn play(settings: Value) -> (burrata_daemon::RunningDaemon, tempfile::TempDir, Target) {
    // No sound: the engine plays into nothing.
    burrata_engine::native_output::use_null_output_for_tests();
    let url = env("BURRATA_LIVE_STATION").expect("BURRATA_LIVE_STATION");
    let dir = tempfile::tempdir().unwrap();
    let mut config = burrata_daemon::DaemonConfig::new(dir.path().to_path_buf());
    config.use_memory_credentials();
    config.start_playback = true;
    let daemon = burrata_daemon::start(config).await.unwrap();
    daemon
        .service
        .ctx
        .store
        .set_json_preference(
            burrata_daemon::service::PERMISSIONS_KEY,
            &json!({"read": true, "control": true, "manage": true}),
        )
        .unwrap();
    let target = Target {
        base: format!("http://{}", daemon.addr),
        full_token: daemon.tokens.full.clone(),
        read_token: daemon.tokens.read_only.clone(),
        headless: true,
    };
    let token = &target.full_token;
    target
        .call(token, "update_settings", json!({"settings": settings}))
        .await
        .unwrap();
    let station = target
        .call(
            token,
            "add_custom_radio_station",
            json!({"name": "Live", "url": url}),
        )
        .await
        .unwrap();
    // The answer is the whole list with the new station in it.
    let id = station["stations"]
        .as_array()
        .and_then(|all| all.iter().find(|one| one["isCustom"] == true))
        .and_then(|one| one["id"].as_str())
        .unwrap_or_else(|| panic!("{station}"));
    target
        .call(token, "play_radio_station", json!({"stationId": id}))
        .await
        .unwrap();
    (daemon, dir, target)
}

fn number(name: &str, default: u64) -> u64 {
    env(name).map_or(default, |value| value.parse::<u64>().expect("a number"))
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "listens to a public radio station for minutes"]
async fn a_live_station_is_followed_through_its_songs() {
    let lyrics = env("BURRATA_LIVE_LYRICS").is_some();
    let (daemon, _dir, target) = play(json!({
        "radioLyricsTiming": true,
        "radioRecognitionEnabled": true,
        "radioCheckSeconds": number("BURRATA_LIVE_CHECK", 8),
    }))
    .await;
    let token = &target.full_token;
    let started = Instant::now();
    let (mut shown, mut last, mut asked) = (Value::Null, Value::Null, None::<Instant>);
    while started.elapsed() < Duration::from_secs(60 * number("BURRATA_LIVE_MINUTES", 10)) {
        if lyrics && asked.is_none_or(|at| at.elapsed() > Duration::from_secs(12)) {
            asked = Some(Instant::now());
            target
                .call(
                    token,
                    "get_live_playback_estimates",
                    json!({"lyrics": true}),
                )
                .await
                .unwrap();
        }
        let state = target
            .call(&target.read_token, "get_playback_snapshot", json!({}))
            .await
            .unwrap();
        let report = |what: &str, value: &Value| {
            println!(
                "LIVE {}",
                json!({"what": what, "at": started.elapsed().as_secs_f64(), "status": state["status"], "position": state["position"], "value": value})
            );
        };
        let name = json!([
            state["radioNowPlaying"]["artist"],
            state["radioNowPlaying"]["title"]
        ]);
        if name != shown {
            // The whole song as the screens get it, so that a run can be replayed through them.
            report("song", &state["radioNowPlaying"]);
            shown = name;
        }
        if state["radioLyrics"] != last {
            last = state["radioLyrics"].clone();
            report("clock", &last);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    target.call(token, "stop_playback", json!({})).await.ok();
    daemon.shutdown().await;
}

/// Processor time and memory of this process while a station plays and its BPM number is shown.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "listens to a public radio station for minutes; only a release build says something"]
async fn the_bpm_number_on_radio_costs() {
    let (daemon, _dir, target) = play(json!({
        "radioRecognitionEnabled": false,
        "liveBpmEnabled": true,
        "beatDetectionMode": "accurate",
    }))
    .await;
    let token = &target.full_token;
    let ticks = || {
        let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
        let fields: Vec<&str> = stat
            .rsplit(')')
            .next()
            .unwrap()
            .split_whitespace()
            .collect();
        fields[11].parse::<f64>().unwrap() + fields[12].parse::<f64>().unwrap()
    };
    let memory = || {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let line = status.lines().find(|l| l.starts_with("VmRSS")).unwrap();
        line.split_whitespace()
            .nth(1)
            .unwrap()
            .parse::<u64>()
            .unwrap()
            / 1024
    };
    tokio::time::sleep(Duration::from_secs(20)).await;
    for round in 0..number("BURRATA_LIVE_ROUNDS", 1) {
        for (method, every) in [("nothing", 0), ("light", 6), ("small0", 1)] {
            let (from, began, mut numbers) = (ticks(), Instant::now(), vec![]);
            let mut second = 0;
            while began.elapsed() < Duration::from_secs(number("BURRATA_LIVE_SECONDS", 180)) {
                if every > 0 && second % every == 0 {
                    let small0 = method == "small0";
                    if small0 && second % 5 == 0 {
                        let state = target
                            .call(&target.read_token, "get_playback_snapshot", json!({}))
                            .await
                            .unwrap();
                        let client = format!("beats-{}-accurate-cost", state["generation"]);
                        target
                            .call(
                                token,
                                "set_waveform_demand",
                                json!({"active": true, "clientId": client}),
                            )
                            .await
                            .unwrap();
                    }
                    let found = target
                        .call(
                            token,
                            "get_live_playback_estimates",
                            json!({"beats": small0}),
                        )
                        .await
                        .unwrap();
                    if let Some(bpm) = found["bpm"]["bpm"].as_f64() {
                        numbers.push((bpm.round() as u64, found["bpm"]["modelGrid"] == true));
                    }
                }
                second += 1;
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            let load = std::fs::read_to_string("/proc/loadavg").unwrap();
            println!(
                "COST {}",
                json!({"round": round, "method": method, "cpuPercentOfOneCore": (ticks() - from) / began.elapsed().as_secs_f64(), "memoryMiB": memory(), "load": load.trim(), "numbers": numbers})
            );
        }
    }
    target.call(token, "stop_playback", json!({})).await.ok();
    daemon.shutdown().await;
}
