//! Tool parity of the Android app's embedded daemon: every registry tool is listed in
//! `android_tool_parity.json` as supported or unsupported-on-Android with the reason.
//!
//! Tools that are safe to call with `{}` in a throwaway data directory are probed for real
//! (an UNSUPPORTED answer is read as "unsupported", other answers as "supported"); the few
//! that would reach the network or change host state are classified by the ledger only.
//! Run with `BURRATA_UPDATE_PARITY=1` to rewrite the ledger from the probe.
use burrata_daemon::{start, DaemonConfig};
use burrata_service::{catalog, Effect};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

const LEDGER: &str = include_str!("android_tool_parity.json");

/// Answers that only mean "no playback engine in this test" (the app has one).
const ENGINE_REASONS: &[&str] = &[
    "Playback control is unavailable on this host",
    "Lyrics follow native playback, which is not running on this host",
    "The server speakers are not available",
    "The server speakers are turned off",
    "Native playback is unavailable on this host",
    "Playback is unavailable on this host",
];

fn probe_unsafe(spec: &burrata_service::CommandSpec) -> bool {
    // Opens the microphone for several seconds: never probed.
    if spec.name == "measure_output_delay" {
        return true;
    }
    let required = spec.input_schema["required"].as_array().map_or(0, Vec::len);
    required == 0
        && [
            Effect::Network,
            Effect::Downloads,
            Effect::Destructive,
            Effect::ProviderAccount,
            Effect::Playback,
            Effect::Filesystem,
            Effect::Settings,
        ]
        .iter()
        .any(|effect| spec.effects.contains(*effect))
}

async fn probe() -> BTreeMap<String, (String, String)> {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().join("data"));
    config.use_memory_credentials();
    config.start_playback = false;
    config.remote_manage = true;
    config.share_toggle = true;
    let daemon = start(config).await.unwrap();
    let client = reqwest::Client::new();
    let base = format!("http://{}", daemon.addr);
    let mut out = BTreeMap::new();
    for spec in catalog::registry().list() {
        if probe_unsafe(spec) && !spec.drives_ui() {
            continue;
        }
        let response = client
            .post(format!("{base}/v1/call"))
            .bearer_auth(&daemon.tokens.full)
            .json(&json!({"name": spec.name, "arguments": {}}))
            .send()
            .await
            .unwrap();
        let body: Value = response.json().await.unwrap();
        let error = &body["structuredContent"]["error"];
        let outcome = if body["isError"] == json!(true) && error["code"] == "UNSUPPORTED" {
            let message = error["message"].as_str().unwrap_or("").to_owned();
            if ENGINE_REASONS.iter().any(|reason| message.contains(reason)) {
                (
                    "supported".to_owned(),
                    "needs the playback engine (present in the app)".to_owned(),
                )
            } else {
                ("unsupported".to_owned(), message)
            }
        } else {
            ("supported".to_owned(), String::new())
        };
        out.insert(spec.name.clone(), outcome);
    }
    daemon.shutdown().await;
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn every_tool_is_classified_for_android() {
    let probed = probe().await;
    let registry = catalog::registry();
    let ledger: Value = serde_json::from_str(LEDGER).unwrap();
    let tools = ledger["tools"].as_object().cloned().unwrap_or_default();

    if std::env::var_os("BURRATA_UPDATE_PARITY").is_some() {
        let mut next = Map::new();
        for spec in registry.list() {
            let entry = match probed.get(&spec.name) {
                Some((status, reason)) => json!({"status": status, "reason": reason}),
                // Not probed: keep the reviewed entry, else it needs a human classification.
                None => tools
                    .get(&spec.name)
                    .cloned()
                    .unwrap_or_else(|| json!({"status": "supported", "reason": "not probed: reaches the network or host state; review"})),
            };
            next.insert(spec.name.clone(), entry);
        }
        let text = serde_json::to_string_pretty(&json!({"tools": next})).unwrap() + "\n";
        std::fs::write(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/android_tool_parity.json"
            ),
            text,
        )
        .unwrap();
        return;
    }

    let names: Vec<_> = registry
        .list()
        .iter()
        .map(|spec| spec.name.clone())
        .collect();
    let missing: Vec<_> = names
        .iter()
        .filter(|name| !tools.contains_key(*name))
        .collect();
    assert!(
        missing.is_empty(),
        "tools missing from android_tool_parity.json: {missing:?}"
    );
    let stale: Vec<_> = tools.keys().filter(|name| !names.contains(name)).collect();
    assert!(
        stale.is_empty(),
        "ledger lists tools that no longer exist: {stale:?}"
    );
    for (name, entry) in &tools {
        let status = entry["status"].as_str().unwrap();
        assert!(
            matches!(status, "supported" | "unsupported"),
            "{name}: bad status"
        );
        if status == "unsupported" {
            assert!(
                !entry["reason"].as_str().unwrap_or("").is_empty(),
                "{name}: unsupported needs a reason"
            );
        }
        if let Some((actual, _)) = probed.get(name) {
            assert_eq!(
                actual, status,
                "{name}: the probe says {actual}, the ledger says {status}"
            );
        }
    }
}
