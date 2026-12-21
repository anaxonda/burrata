//! Provider release dates as ISO text, so sorting and year filtering work.

use chrono::{DateTime, NaiveDate};

/// ISO-leading values are kept as sent. Written dates (Bandcamp's
/// "21 Oct 2022 00:00:00 GMT") become `YYYY-MM-DD`. Anything without a
/// readable date is `None`.
pub fn normalize_release_date(value: &str) -> Option<String> {
    let value = value.trim();
    let bytes = value.as_bytes();
    if bytes.len() >= 4
        && bytes[..4].iter().all(u8::is_ascii_digit)
        && bytes.get(4).is_none_or(|byte| !byte.is_ascii_digit())
    {
        return Some(value.to_owned());
    }
    DateTime::parse_from_rfc2822(value)
        .ok()
        .map(|date| date.date_naive())
        .or_else(|| {
            ["%d %B %Y", "%B %d, %Y", "%Y%m%d"]
                .iter()
                .find_map(|format| NaiveDate::parse_from_str(value, format).ok())
        })
        .map(|date| date.format("%Y-%m-%d").to_string())
}

#[cfg(test)]
mod tests {
    use super::normalize_release_date as normalize;

    #[test]
    fn written_provider_dates_become_iso_and_iso_is_kept() {
        for (raw, expected) in [
            ("21 Oct 2022 00:00:00 GMT", "2022-10-21"),
            ("27 May 2016 00:00:00 GMT", "2016-05-27"),
            ("3 June 2024", "2024-06-03"),
            ("June 14, 2024", "2024-06-14"),
            ("20241014", "2024-10-14"),
            ("2024-06", "2024-06"),
            ("1998", "1998"),
        ] {
            assert_eq!(normalize(raw).as_deref(), Some(expected), "{raw}");
        }
        assert_eq!(normalize("soon"), None);
        assert_eq!(normalize("21 Oct"), None);
        assert_eq!(normalize(""), None);
    }
}
