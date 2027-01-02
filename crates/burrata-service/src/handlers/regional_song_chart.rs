use crate::{BoxFuture, CommandError, ServiceCtx};
use burrata_providers::regional_song_chart::{regional_song_chart, ChartError};
use serde::Deserialize;
use serde_json::Value;

pub(super) const NAMES: &[&str] = &["get_regional_song_chart"];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Args {
    country_code: String,
    /// `false` returns the country's list without waiting for the worldwide chart.
    world_ranks: Option<bool>,
}

pub(super) fn call<'a>(
    _: &'a ServiceCtx,
    _: &'a str,
    value: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let args: Args = serde_json::from_value(value).map_err(|_| {
            CommandError::invalid_argument("Provide a supported uppercase country code")
        })?;
        let chart = regional_song_chart(&args.country_code, args.world_ranks.unwrap_or(true)).await.map_err(|error| match error {
            ChartError::UnsupportedCountry => CommandError::invalid_argument("Provide a supported uppercase country code"),
            ChartError::Unavailable => CommandError::failed("Shazam's matching country and worldwide 7-day charts are unavailable. Try again later."),
        })?;
        serde_json::to_value(chart)
            .map_err(|_| CommandError::failed("Could not return the regional song chart"))
    })
}
