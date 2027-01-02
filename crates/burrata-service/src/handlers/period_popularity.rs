//! Releases popular now among those first released in a chosen period. Public data only.
use crate::{BoxFuture, CommandError, ErrorCode, ServiceCtx};
use burrata_providers::artists::{PeriodError, PeriodKind, PeriodQuery};
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;

pub(super) const NAMES: &[&str] = &["get_period_popularity"];
const DEFAULT_PAGE: u32 = 20;
const LOAD_FAILED: &str = "The popular releases list could not be loaded.";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Args {
    from_year: u16,
    to_year: u16,
    country_code: Option<String>,
    genre: Option<String>,
    #[serde(default, rename = "type")]
    kind: PeriodKind,
    #[serde(default)]
    include_compilations: bool,
    offset: Option<u32>,
    limit: Option<u32>,
}

fn invalid() -> CommandError {
    CommandError::invalid_argument("Check the years, country, genre or page.")
}

pub(super) fn call<'a>(
    ctx: &'a ServiceCtx,
    _: &'a str,
    value: Value,
) -> BoxFuture<'a, Result<Value, CommandError>> {
    Box::pin(async move {
        let args: Args = serde_json::from_value(value).map_err(|_| invalid())?;
        static IN_FLIGHT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
        let _permit = IN_FLIGHT
            .try_acquire()
            .map_err(|_| CommandError::new(ErrorCode::Busy, LOAD_FAILED))?;
        let query = PeriodQuery {
            from_year: args.from_year,
            to_year: args.to_year,
            country_code: args.country_code,
            genre: args.genre,
            kind: args.kind,
            include_compilations: args.include_compilations,
            offset: args.offset.unwrap_or(0),
            limit: args.limit.unwrap_or(DEFAULT_PAGE),
        };
        let page = tokio::time::timeout(
            Duration::from_secs(85),
            ctx.artists.period_popularity(&query),
        )
        .await
        .map_err(|_| CommandError::new(ErrorCode::Timeout, LOAD_FAILED))?
        .map_err(|error| match error {
            PeriodError::Invalid => invalid(),
            PeriodError::Unavailable => CommandError::failed(LOAD_FAILED),
        })?;
        let mut result =
            serde_json::to_value(page).map_err(|_| CommandError::failed(LOAD_FAILED))?;
        result["provider"] = json!("listenbrainz");
        Ok(result)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_default_to_albums_and_refuse_unknown_ones() {
        let args: Args = serde_json::from_value(json!({"fromYear":1970,"toYear":1979})).unwrap();
        assert_eq!(
            (args.kind, args.include_compilations),
            (PeriodKind::Album, false)
        );
        let args: Args =
            serde_json::from_value(json!({"fromYear":1970,"toYear":1979,"type":"ep"})).unwrap();
        assert_eq!(args.kind, PeriodKind::Ep);
        for bad in [
            json!({"fromYear":1970}),
            json!({"fromYear":1970,"toYear":1979,"type":"song"}),
            json!({"fromYear":1970,"toYear":1979,"country":"DE"}),
        ] {
            assert!(serde_json::from_value::<Args>(bad).is_err());
        }
    }
}
