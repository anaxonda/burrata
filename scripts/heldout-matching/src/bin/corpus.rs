//! Offline replay of the live matching regression corpus
//! (docs/fixtures/matching-corpus/corpus-v1.json).
//!
//! Every case holds a sanitised request track and one candidate captured from
//! the running app, plus the judged expectation per stage and mode. The binary
//! calls the production `recording_match` policy for each cell and prints one
//! line per difference and a summary by polarity, mode, genre and entry point.
//! See docs/fixtures/matching-corpus/README.md for the format.
#![allow(dead_code)]
#[path = "../../../../src-tauri/src/classical_movement_title.rs"]
mod classical_movement_title;
#[path = "../../../../src-tauri/src/diagnostic_metrics.rs"]
mod diagnostic_metrics;
#[path = "../../../../src-tauri/src/legacy_discogs_credit.rs"]
mod legacy_discogs_credit;
#[path = "../../../../src-tauri/src/matching.rs"]
mod matching;
#[path = "../../../../src-tauri/src/models.rs"]
mod models;
#[path = "../../../standalone_playback_diagnostics.rs"]
mod playback_diagnostics;
#[path = "../../../../src-tauri/src/recording_filename.rs"]
mod recording_filename;
#[path = "../../../../src-tauri/src/recording_identity.rs"]
mod recording_identity;
#[path = "../../../../src-tauri/src/recording_match.rs"]
mod recording_match;
#[path = "../../../../src-tauri/src/search_plan.rs"]
mod search_plan;
#[path = "../../../../src-tauri/src/spotify_catalog_identity.rs"]
mod spotify_catalog_identity;
#[path = "../../../../src-tauri/src/spotify_role_context.rs"]
mod spotify_role_context;
#[path = "../../../../src-tauri/src/youtube_recording_metadata.rs"]
mod youtube_recording_metadata;

use models::{Candidate, Track};
use recording_match::{FlexibleMatchingOptions, MatchAction, MatchLevel, MatchStage};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::{env, fs, path::PathBuf};

fn overlay<T: DeserializeOwned + Serialize + Default>(value: &Value) -> Result<T, String> {
    let mut merged = serde_json::to_value(T::default()).map_err(|e| e.to_string())?;
    let target = merged.as_object_mut().ok_or("default is not an object")?;
    for (key, field) in value.as_object().ok_or("fixture model is not an object")? {
        target.insert(key.clone(), field.clone());
    }
    serde_json::from_value(merged).map_err(|e| e.to_string())
}

fn mode(name: &str) -> Result<MatchLevel, String> {
    match name {
        "Exact" => Ok(MatchLevel::Exact),
        "Balanced" | "Strict" => Ok(MatchLevel::Balanced),
        "Flexible" => Ok(MatchLevel::Flexible),
        other => Err(format!("unknown mode {other}")),
    }
}

fn stage(name: &str) -> Result<MatchStage, String> {
    match name {
        "Search" => Ok(MatchStage::Search),
        "Resolved" => Ok(MatchStage::Resolved),
        other => Err(format!("unknown stage {other}")),
    }
}

/// Expected outcome of one cell. `accept`: Resolved action is Accept.
/// `reject`: Resolved action is anything else. `pass`: Search admits the
/// candidate (Inspect or Accept). `block`: Search action is Reject.
/// `any`: recorded but not checked.
fn satisfied(expected: &str, stage: MatchStage, action: MatchAction) -> Result<bool, String> {
    Ok(match (expected, stage) {
        ("any", _) => true,
        ("accept", MatchStage::Resolved) => action == MatchAction::Accept,
        ("reject", MatchStage::Resolved) => action != MatchAction::Accept,
        ("pass", MatchStage::Search) => {
            matches!(action, MatchAction::Inspect | MatchAction::Accept)
        }
        ("block", MatchStage::Search) => action == MatchAction::Reject,
        (other, _) => return Err(format!("expectation {other} is not valid for {stage:?}")),
    })
}

#[derive(Default)]
struct Tally {
    checked: usize,
    differences: usize,
    known_failures: usize,
}

fn bump(map: &mut BTreeMap<String, Tally>, key: String, differs: bool) {
    let entry = map.entry(key).or_default();
    entry.checked += 1;
    entry.differences += usize::from(differs);
}

fn fixture_path() -> PathBuf {
    env::args_os().nth(1).map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/fixtures/matching-corpus/corpus-v1.json")
    })
}

fn run() -> Result<usize, String> {
    let path = fixture_path();
    let root: Value =
        serde_json::from_slice(&fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?)
            .map_err(|e| e.to_string())?;
    if root["fixtureId"] != "burrata.matching-corpus.v1" {
        return Err("unsupported corpus fixture".into());
    }
    let verbose = env::var_os("CORPUS_VERBOSE").is_some();
    let cases = root["cases"].as_array().ok_or("cases missing")?;
    let mut by_group: BTreeMap<String, Tally> = BTreeMap::new();
    let mut total = Tally::default();
    let mut differing_cases = 0;
    for case in cases {
        let id = case["id"].as_str().ok_or("case id missing")?;
        let request =
            overlay::<Track>(&case["request"]).map_err(|e| format!("{id}: request {e}"))?;
        let candidate =
            overlay::<Candidate>(&case["candidate"]).map_err(|e| format!("{id}: candidate {e}"))?;
        let options = match case.get("flexibleOptions") {
            Some(value) if value.is_object() => {
                serde_json::from_value::<FlexibleMatchingOptions>(value.clone())
                    .map_err(|e| format!("{id}: flexibleOptions {e}"))?
            }
            _ => FlexibleMatchingOptions::default(),
        };
        let polarity = case["polarity"].as_str().unwrap_or("?");
        // A documented, not-yet-fixed gap: its differences are reported as
        // XFAIL and do not fail the run; a passing cell prints XPASS so the
        // marker can be removed.
        let known_failure = case["knownFailure"].as_str();
        let mut case_differs = false;
        let expected = case["expected"].as_object().ok_or("expected missing")?;
        for (stage_name, modes) in expected {
            let selected_stage = stage(stage_name)?;
            for (mode_name, want) in modes.as_object().ok_or("expected modes missing")? {
                let want = want.as_str().ok_or("expectation must be a string")?;
                if want == "any" {
                    continue;
                }
                let level = mode(mode_name)?;
                let actual = recording_match::assess_with_options(
                    &request,
                    &candidate,
                    level,
                    selected_stage,
                    &options,
                );
                let ok = satisfied(want, selected_stage, actual.action)?;
                total.checked += 1;
                if known_failure.is_some() {
                    total.known_failures += usize::from(!ok);
                    println!(
                        "{} case={id} polarity={polarity} stage={stage_name} mode={mode_name} expected={want} actual={:?}/{:?} knownFailure={:?}",
                        if ok { "XPASS" } else { "XFAIL" },
                        actual.relationship,
                        actual.action,
                        known_failure.unwrap_or_default()
                    );
                    continue;
                }
                total.differences += usize::from(!ok);
                case_differs |= !ok;
                let mode_key = if mode_name == "Balanced" {
                    "Strict"
                } else {
                    mode_name.as_str()
                };
                bump(
                    &mut by_group,
                    format!("mode/{stage_name}/{mode_key}/{polarity}"),
                    !ok,
                );
                for field in ["genre", "entryPoint"] {
                    if let Some(value) = case[field].as_str() {
                        bump(&mut by_group, format!("{field}/{value}"), !ok);
                    }
                }
                if !ok || verbose {
                    println!(
                        "{} case={id} polarity={polarity} stage={stage_name} mode={mode_name} expected={want} actual={:?}/{:?} reasons={:?}",
                        if ok { "PASS" } else { "DIFF" },
                        actual.relationship,
                        actual.action,
                        actual.reasons
                    );
                }
            }
        }
        differing_cases += usize::from(case_differs);
    }
    for (group, tally) in &by_group {
        println!(
            "group={group} checked={} differences={}",
            tally.checked, tally.differences
        );
    }
    println!(
        "fixture={} cases={} cellsChecked={} cellDifferences={} knownFailureCells={} casesWithDifferences={differing_cases}",
        root["fixtureId"],
        cases.len(),
        total.checked,
        total.differences,
        total.known_failures
    );
    Ok(total.differences)
}

fn main() {
    match run() {
        Ok(0) => {}
        Ok(differences) => {
            eprintln!("{differences} corpus expectations differ");
            std::process::exit(1);
        }
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
    }
}
