//! Merging of page-derived import evidence with previously saved metadata.

use serde_json::{json, Value};

/// Fill gaps without replacing richer evidence or explicit user changes.
pub fn merge_evidence(old: &Value, incoming: &mut Value) {
    let Some(new) = incoming.as_object_mut() else {
        return;
    };
    let Some(previous) = old.as_object() else {
        return;
    };
    for (key, value) in previous {
        if key == "provenance" {
            continue;
        }
        let edited = old["provenance"]["manualFields"][key].as_bool() == Some(true);
        let missing = new
            .get(key)
            .is_none_or(|v| v.is_null() || v.as_str() == Some(""));
        if edited || (missing && !value.is_null()) {
            new.insert(key.clone(), value.clone());
        }
    }
    let evidence = new.entry("provenance").or_insert_with(|| json!({}));
    if !evidence.is_object() {
        *evidence = json!({});
    }
    if old["provenance"]["manualFields"]["playbackMode"] == true {
        evidence["playbackMode"] = old["provenance"]["playbackMode"].clone();
    }
    for key in ["manualFields", "importMetadata", "fieldSources"] {
        let mut merged = old["provenance"][key]
            .as_object()
            .cloned()
            .unwrap_or_default();
        if let Some(fields) = evidence[key].as_object() {
            for (field, value) in fields {
                if !value.is_null()
                    && !(key == "fieldSources" && old["provenance"]["manualFields"][field] == true)
                    && (key != "manualFields" || !merged.contains_key(field))
                {
                    merged.insert(field.clone(), value.clone());
                }
            }
        }
        if !merged.is_empty() {
            evidence[key] = Value::Object(merged);
        }
    }
}
