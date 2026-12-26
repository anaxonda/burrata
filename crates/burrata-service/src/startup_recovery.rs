//! Finishing file work a crash interrupted, shared by the desktop app and the daemon.
//!
//! Hosts run this before they serve requests or start workers that touch the same files. Nothing here
//! stops a host: each problem comes back as a line for its log or diagnostics.
use burrata_core::models::Settings;
use burrata_engine::{analysis, autotag};
use burrata_providers::media;
use burrata_store::storage::Store;

/// Download moves, then publications, then tag writes.
pub fn recover_interrupted_files(store: &Store, settings: &Settings) -> Vec<String> {
    let mut issues = Vec::new();
    match media::recover_download_moves(store, settings) {
        Ok(errors) => issues.extend(
            errors
                .into_iter()
                .map(|error| format!("Download move needs review: {error}")),
        ),
        Err(error) => issues.push(format!("Download move recovery needs review: {error}")),
    }
    if let Err(error) = media::recover_download_publications(store, settings) {
        issues.push(format!("Publication recovery needs review: {error}"));
    }
    match media::recover_retag_journals(settings) {
        Ok(recovered) => {
            for (id, asset) in recovered {
                if let Err(error) = record_retag(store, settings, &id, &asset) {
                    issues.push(format!("Tag recovery needs review: {error}"));
                }
            }
        }
        Err(error) => issues.push(format!("Tag recovery needs review: {error}")),
    }
    issues
}

/// Record the hash of a recovered tag write in the library, then drop its journal.
fn record_retag(
    store: &Store,
    settings: &Settings,
    journal_id: &str,
    asset: &burrata_core::models::LocalAsset,
) -> Result<(), String> {
    let previous = store
        .get_asset_by_id(&asset.id)?
        .ok_or("Retag recovery asset is missing from the library")?;
    let provenance = &asset.track.provenance;
    if provenance["retagKind"] == "autotag" {
        let mut job = store
            .list_autotag_records()?
            .into_iter()
            .find(|row| row["assetId"] == asset.id && row["inputHash"] == previous.hash)
            .map(|row| row["payload"].clone())
            .unwrap_or_else(|| {
                serde_json::json!({
                    "assetId": asset.id, "version": autotag::VERSION, "attempts": 0,
                    "nextAttemptAt": null, "message": "Recovered tag write", "candidates": [],
                    "chosen": null, "approvedFields": [], "excerptOnly": false
                })
            });
        job["inputHash"] = serde_json::json!(asset.hash);
        job["status"] = serde_json::json!("applied");
        job["updatedAt"] = serde_json::json!(chrono::Utc::now().to_rfc3339());
        store.save_autotagged_asset(asset, &previous.hash, autotag::VERSION, &job)?;
    } else if provenance["retagKind"] == "lyrics" {
        store.save_lyric_asset(asset, &previous.hash)?;
    } else {
        let payload = serde_json::json!({
            "bpm": asset.track.bpm, "key": asset.track.key,
            "bpmAnalysis": provenance.get("bpmAnalysis"), "keyAnalysis": provenance.get("keyAnalysis")
        });
        store.save_analyzed_asset(asset, &previous.hash, analysis::VERSION, &payload)?;
    }
    media::acknowledge_retag_journal(settings, journal_id)
}
