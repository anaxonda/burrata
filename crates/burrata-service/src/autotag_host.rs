//! The engine's auto-tagger as the service's `AutoTagHost` (shared by the app
//! and the headless daemon).
use serde_json::{json, Value};

impl crate::AutoTagHost for burrata_engine::autotag::AutoTagger {
    fn shutdown(&self) -> crate::BoxFuture<'_, ()> {
        Box::pin(Self::shutdown(self))
    }
    fn records(&self) -> Result<Vec<Value>, String> {
        Ok(Self::records(self)?
            .into_iter()
            .map(|job| serde_json::to_value(job).unwrap_or(Value::Null))
            .collect())
    }
    fn queue_new_download(&self, asset_id: &str) -> Result<bool, String> {
        Self::queue_new_download(self, asset_id)
    }
    fn settings(&self) -> Result<Value, String> {
        Self::settings(self).map(|settings| serde_json::to_value(settings).unwrap_or(Value::Null))
    }
    fn save_settings(&self, enabled: bool, shazam_fallback: bool) -> Result<Value, String> {
        Self::save_settings(self, enabled, shazam_fallback)
            .map(|settings| serde_json::to_value(settings).unwrap_or(Value::Null))
    }
    fn retry(&self, asset_id: &str) -> Result<bool, String> {
        Self::retry(self, asset_id)
    }
    fn repair_download_source_tags<'a>(
        &'a self,
        asset_id: &'a str,
    ) -> crate::BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move {
            let result = Self::repair_download_source_tags(self, asset_id).await?;
            Ok(json!({
                "assetId": result.asset_id,
                "changed": result.changed,
                "fields": result.fields,
                "identityStatus": result.identity_status,
            }))
        })
    }
    fn review(&self, asset_id: &str, provider_id: &str) -> Result<Value, String> {
        Self::review(self, asset_id, provider_id)
            .map(|job| serde_json::to_value(job).unwrap_or(Value::Null))
    }
    fn apply_recognition_review<'a>(
        &'a self,
        asset_id: &'a str,
        field_keys: &'a [String],
    ) -> crate::BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move {
            let asset = Self::apply_recognition_review(self, asset_id, field_keys).await?;
            Ok(serde_json::to_value(asset).unwrap_or_else(|_| json!({})))
        })
    }
    fn apply_review<'a>(
        &'a self,
        asset_id: &'a str,
        field_keys: &'a [String],
    ) -> crate::BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move {
            let asset = Self::apply_review(self, asset_id, field_keys).await?;
            Ok(serde_json::to_value(asset).unwrap_or_else(|_| json!({})))
        })
    }
}
