//! YouTube upload-date helpers for search rows: server-side "uploaded since"
//! search parameters and approximate dates from InnerTube's relative
//! `publishedTimeText` ("3 years ago").

use chrono::{DateTime, Datelike, Duration, Utc};
use serde_json::Value;

pub fn validate_window(window: Option<&str>) -> Result<Option<String>, String> {
    match window {
        None | Some("any" | "") => Ok(None),
        Some(value) if upload_filter_param(value).is_some() => Ok(Some(value.to_owned())),
        _ => Err("uploaded must be any, hour, today, week, month or year".into()),
    }
}

/// InnerTube `sp` values that combine an upload-date filter with the
/// "Video" type filter (protobuf `{2: {1: upload_date, 2: 1}}`).
pub fn upload_filter_param(filter: &str) -> Option<&'static str> {
    match filter {
        "hour" => Some("EgQIARAB"),
        "today" => Some("EgQIAhAB"),
        "week" => Some("EgQIAxAB"),
        "month" => Some("EgQIBBAB"),
        "year" => Some("EgQIBRAB"),
        _ => None,
    }
}

/// An upload date for a search row. `approximate` is true when it was derived
/// from a relative age such as "3 years ago".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadDate {
    /// ISO `YYYY-MM-DD`.
    pub date: String,
    pub approximate: bool,
}

/// Parse an English relative age ("Streamed 3 years ago", "2 weeks ago").
/// Unknown or non-English text yields `None`.
pub fn parse_relative_age(text: &str, now: DateTime<Utc>) -> Option<UploadDate> {
    let lower = text.trim().to_ascii_lowercase();
    let lower = lower
        .trim_start_matches("streamed")
        .trim_start_matches("premiered")
        .trim();
    let lower = lower.strip_suffix("ago")?.trim();
    let mut parts = lower.split_whitespace();
    let amount: i64 = parts.next()?.parse().ok()?;
    let unit = parts.next()?;
    if parts.next().is_some() || !(0..=10_000).contains(&amount) {
        return None;
    }
    let unit = unit.strip_suffix('s').unwrap_or(unit);
    let delta = match unit {
        // Sub-day ages use the real elapsed time so "2 hours ago" just after
        // midnight lands on the previous calendar day.
        "second" => Duration::seconds(amount),
        "minute" => Duration::minutes(amount),
        "hour" => Duration::hours(amount),
        "day" => Duration::days(amount),
        "week" => Duration::weeks(amount),
        "month" => Duration::days(amount * 30),
        "year" => Duration::days(amount * 365),
        _ => return None,
    };
    let date = (now - delta).date_naive();
    Some(UploadDate {
        date: format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day()),
        approximate: true,
    })
}

fn iso_from_compact(value: &str) -> Option<String> {
    (value.len() == 8 && value.bytes().all(|b| b.is_ascii_digit()))
        .then(|| format!("{}-{}-{}", &value[..4], &value[4..6], &value[6..]))
}

/// Upload date for one search entry: an exact `upload_date` when present,
/// else an approximate date from `timestamp` or the relative age text.
pub fn upload_date_from_entry(entry: &Value, now: DateTime<Utc>) -> Option<UploadDate> {
    if let Some(date) = entry["upload_date"].as_str().and_then(iso_from_compact) {
        return Some(UploadDate {
            date,
            approximate: false,
        });
    }
    if let Some(stamp) = entry["timestamp"]
        .as_i64()
        .or_else(|| entry["timestamp"].as_f64().map(|v| v as i64))
    {
        let date = DateTime::<Utc>::from_timestamp(stamp, 0)?.date_naive();
        return Some(UploadDate {
            date: format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day()),
            approximate: true,
        });
    }
    let text = entry["publishedTimeText"]
        .as_str()
        .or_else(|| entry["publishedTimeText"]["simpleText"].as_str())?;
    parse_relative_age(text, now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use serde_json::json;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 9, 12, 0, 0).unwrap()
    }

    #[test]
    fn parses_english_relative_ages() {
        let d = |text| parse_relative_age(text, now()).map(|v| v.date);
        assert_eq!(d("3 years ago").as_deref(), Some("2023-12-10"));
        assert_eq!(d("1 year ago").as_deref(), Some("2025-12-09"));
        assert_eq!(d("2 weeks ago").as_deref(), Some("2026-11-25"));
        assert_eq!(d("5 days ago").as_deref(), Some("2026-12-04"));
        assert_eq!(d("4 months ago").as_deref(), Some("2026-08-11"));
        assert_eq!(d("Streamed 2 days ago").as_deref(), Some("2026-12-07"));
        assert_eq!(d("3 hours ago").as_deref(), Some("2026-12-09"));
        assert!(
            parse_relative_age("3 years ago", now())
                .unwrap()
                .approximate
        );
    }

    #[test]
    fn sub_day_ages_use_elapsed_time_across_midnight() {
        let just_after_midnight = Utc.with_ymd_and_hms(2026, 12, 9, 0, 30, 0).unwrap();
        let d = |text| parse_relative_age(text, just_after_midnight).map(|v| v.date);
        assert_eq!(d("2 hours ago").as_deref(), Some("2026-12-08"));
        assert_eq!(d("20 minutes ago").as_deref(), Some("2026-12-09"));
        assert_eq!(d("45 minutes ago").as_deref(), Some("2026-12-08"));
    }

    #[test]
    fn unknown_text_is_none() {
        for text in [
            "",
            "hace 3 años",
            "yesterday",
            "3 fortnights ago",
            "ago",
            "x years ago",
            "3 years",
            "1 2 years ago",
        ] {
            assert_eq!(parse_relative_age(text, now()), None, "{text}");
        }
    }

    #[test]
    fn entry_prefers_exact_date_then_timestamp_then_text() {
        let exact = upload_date_from_entry(
            &json!({"upload_date":"20261012","publishedTimeText":"1 day ago"}),
            now(),
        )
        .unwrap();
        assert_eq!(
            exact,
            UploadDate {
                date: "2026-10-12".into(),
                approximate: false
            }
        );
        let stamp = upload_date_from_entry(&json!({"timestamp": 1_700_000_000}), now()).unwrap();
        assert_eq!(
            stamp,
            UploadDate {
                date: "2023-11-14".into(),
                approximate: true
            }
        );
        let text = upload_date_from_entry(
            &json!({"publishedTimeText":{"simpleText":"2 days ago"}}),
            now(),
        )
        .unwrap();
        assert_eq!(text.date, "2026-12-07");
        assert_eq!(
            upload_date_from_entry(&json!({"upload_date":"bad"}), now()),
            None
        );
    }

    #[test]
    fn maps_filters_to_search_params() {
        assert_eq!(upload_filter_param("hour"), Some("EgQIARAB"));
        assert_eq!(upload_filter_param("today"), Some("EgQIAhAB"));
        assert_eq!(upload_filter_param("week"), Some("EgQIAxAB"));
        assert_eq!(upload_filter_param("month"), Some("EgQIBBAB"));
        assert_eq!(upload_filter_param("year"), Some("EgQIBRAB"));
        assert_eq!(upload_filter_param("any"), None);
        assert_eq!(upload_filter_param("bogus"), None);
    }
}
