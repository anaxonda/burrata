//! Contract: a tool that returns a list names it the same way.
//!
//! Convention: a list result is `{items, total, hasMore, ...}`. Results written before the convention
//! use another wrapper (`{stations}`, `{tracks, total}`, a bare array); they are recorded in
//! `crates/burrata-service/data/result-shapes.json` and the ledger may only shrink. A new list tool that
//! is not `items` fails here. Run with `UPDATE_RESULT_SHAPES=1` after converting one to rewrite the ledger.
use burrata_daemon::{service::PERMISSIONS_KEY, start, DaemonConfig};
use serde_json::{json, Value};

const COMMANDS: &str = include_str!("../../burrata-service/data/commands.json");

fn sample(schema: &Value) -> Value {
    if let Some(choices) = schema.get("enum").and_then(Value::as_array) {
        return choices[0].clone();
    }
    match schema.get("type").and_then(Value::as_str) {
        Some("integer") | Some("number") => {
            json!(schema.get("minimum").cloned().unwrap_or(json!(1)))
        }
        Some("boolean") => json!(false),
        Some("array") => json!([]),
        Some("object") => json!({}),
        _ => json!("x"),
    }
}

fn list_shape(value: &Value) -> Option<String> {
    match value {
        Value::Array(_) => Some("array".to_owned()),
        Value::Object(map) => {
            let arrays: Vec<&String> = map
                .iter()
                .filter(|(_, v)| v.is_array())
                .map(|(k, _)| k)
                .collect();
            let paged = map.contains_key("total") || map.contains_key("hasMore");
            if arrays.len() == 1 && (paged || map.len() == 1) {
                Some(arrays[0].clone())
            } else {
                None
            }
        }
        _ => None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn list_results_are_named_items_except_the_recorded_legacy_ones() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = DaemonConfig::new(dir.path().join("data"));
    config.start_playback = false;
    config.use_memory_credentials();
    let daemon = start(config).await.unwrap();
    daemon
        .service
        .ctx
        .store
        .set_json_preference(
            PERMISSIONS_KEY,
            &json!({"read":true,"control":true,"manage":true}),
        )
        .unwrap();
    let tools: Vec<Value> = serde_json::from_str(COMMANDS).unwrap();
    let mut legacy = std::collections::BTreeMap::new();
    for tool in &tools {
        let name = tool["name"].as_str().unwrap();
        if !tool["effects"]
            .as_array()
            .map(|e| e.is_empty())
            .unwrap_or(true)
        {
            continue;
        }
        let schema = &tool["inputSchema"];
        let props = schema["properties"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        let mut args = serde_json::Map::new();
        for key in schema["required"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .filter_map(Value::as_str)
        {
            args.insert(key.to_owned(), sample(&props[key]));
        }
        let answer = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            burrata_service::handlers::call(&daemon.service.ctx, name, Value::Object(args)),
        )
        .await;
        if let Ok(Ok(value)) = answer {
            if let Some(shape) = list_shape(&value) {
                if shape != "items" {
                    legacy.insert(name.to_owned(), shape);
                }
            }
        }
    }
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../burrata-service/data/result-shapes.json");
    if std::env::var("UPDATE_RESULT_SHAPES").is_ok() {
        let text = serde_json::to_string_pretty(&json!({
            "convention": "List results are {items, total, hasMore}. Tools below predate it; each maps to the key its list uses ('array' is a bare array). The list may only shrink.",
            "legacy": legacy,
        }))
        .unwrap();
        std::fs::write(&path, text + "\n").unwrap();
    }
    let ledger: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let recorded: std::collections::BTreeMap<String, String> =
        serde_json::from_value(ledger["legacy"].clone()).unwrap();
    let added: Vec<_> = legacy
        .iter()
        .filter(|(k, v)| recorded.get(*k) != Some(*v))
        .collect();
    assert!(
        added.is_empty(),
        "these list results are not {{items, total, hasMore}} (name the list `items`, or convert): {added:?}"
    );
    daemon.shutdown().await;
}
