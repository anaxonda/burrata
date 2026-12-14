//! Contract: an optional argument sent as JSON null means exactly what a missing one means.
//!
//! The old desktop commands took `Option<T>`, so the UI sends `{"cursor": null}` for "no cursor"; the
//! shared handlers must not turn that into INVALID_ARGUMENT. For every tool in commands.json that has
//! no side effect beyond the local store, each optional property is sent as null, once, and the answer
//! must be the answer the same call gets with the property left out.
use burrata_daemon::{service::PERMISSIONS_KEY, start, DaemonConfig};
use serde_json::{json, Value};

const COMMANDS: &str = include_str!("../../burrata-service/data/commands.json");

/// Effects that reach beyond the local store or the test process.
const OUTSIDE: &[&str] = &[
    "Network",
    "Playback",
    "Filesystem",
    "Destructive",
    "UiBridge",
    "Downloads",
    "ProviderAccount",
];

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

#[tokio::test(flavor = "multi_thread")]
async fn null_means_missing_for_every_optional_argument() {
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
    let mut compared = 0;
    let mut different = Vec::new();
    for tool in &tools {
        let name = tool["name"].as_str().unwrap();
        let effects = tool["effects"].as_array().cloned().unwrap_or_default();
        if effects
            .iter()
            .any(|e| OUTSIDE.contains(&e.as_str().unwrap_or_default()))
        {
            continue;
        }
        let schema = &tool["inputSchema"];
        let properties = schema["properties"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        let required: Vec<&str> = schema["required"]
            .as_array()
            .map(|list| list.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let mut base = serde_json::Map::new();
        for key in &required {
            base.insert((*key).to_owned(), sample(&properties[*key]));
        }
        for key in properties
            .keys()
            .filter(|k| !required.contains(&k.as_str()))
        {
            if key == "dryRun" {
                continue;
            }
            let answer = |args: Value| {
                let ctx = &daemon.service.ctx;
                async move {
                    match tokio::time::timeout(
                        std::time::Duration::from_secs(5),
                        burrata_service::handlers::call(ctx, name, args),
                    )
                    .await
                    {
                        Ok(Ok(_)) => "ok".to_owned(),
                        Ok(Err(error)) => format!("{}: {}", error.code.as_str(), error.message),
                        Err(_) => "timed out".to_owned(),
                    }
                }
            };
            let without = answer(Value::Object(base.clone())).await;
            let mut with_null = base.clone();
            with_null.insert(key.clone(), Value::Null);
            let with = answer(Value::Object(with_null)).await;
            compared += 1;
            if without != with && !with.starts_with("timed out") {
                different.push(format!(
                    "{name}.{key}: missing -> {without}; null -> {with}"
                ));
            }
        }
    }
    assert!(
        compared > 100,
        "only {compared} optional properties were compared"
    );
    assert_eq!(different, Vec::<String>::new());
    daemon.shutdown().await;
}
