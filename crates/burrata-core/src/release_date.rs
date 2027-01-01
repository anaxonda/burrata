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

/// Inclusive calendar keys (YYYYMMDD). No active bounds are represented by
/// None so the ordinary list paths never need to parse a date.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReleaseWindow {
    pub first: u32,
    pub last: u32,
}

impl ReleaseWindow {
    pub fn parse(from: Option<&str>, to: Option<&str>) -> Result<Option<Self>, String> {
        let bound = |field: &str, raw: Option<&str>| {
            raw.map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| {
                    calendar(s).ok_or_else(|| {
                        format!("{field} must be a valid YYYY, YYYY-MM or YYYY-MM-DD date")
                    })
                })
                .transpose()
        };
        let from = bound("releaseFrom", from)?;
        let to = bound("releaseTo", to)?;
        if from.is_none() && to.is_none() {
            return Ok(None);
        }
        let first = from.map_or(10101, |d| d.first);
        let last = to.map_or(99991231, |d| d.last);
        if first > last {
            return Err("releaseFrom cannot be later than releaseTo".into());
        }
        Ok(Some(Self { first, last }))
    }

    pub fn matches(self, date: Option<&str>) -> bool {
        date.and_then(provider_period)
            .is_some_and(|song| song.first <= self.last && song.last >= self.first)
    }
}

fn calendar(text: &str) -> Option<ReleaseWindow> {
    if !matches!(text.len(), 4 | 7 | 10)
        || !text.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 4 | 7) {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
    {
        return None;
    }
    let year: u32 = text[..4].parse().ok()?;
    if year == 0 {
        return None;
    }
    let base = year * 10000;
    if text.len() == 4 {
        return Some(ReleaseWindow {
            first: base + 101,
            last: base + 1231,
        });
    }
    let month: u32 = text[5..7].parse().ok()?;
    let end = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if NaiveDate::from_ymd_opt(year as i32, 2, 29).is_some() => 29,
        2 => 28,
        _ => return None,
    };
    let base = base + month * 100;
    if text.len() == 7 {
        return Some(ReleaseWindow {
            first: base + 1,
            last: base + end,
        });
    }
    let day: u32 = text[8..].parse().ok()?;
    (1..=end).contains(&day).then_some(ReleaseWindow {
        first: base + day,
        last: base + day,
    })
}

fn provider_period(raw: &str) -> Option<ReleaseWindow> {
    let text = raw.trim();
    if text.is_empty() || text.len() > 128 {
        return None;
    }
    if let Some(period) = calendar(text) {
        return Some(period);
    }
    // Discogs marks unknown month/day components with zeroes.
    if text.len() == 10 && text.ends_with("-00") {
        return calendar(
            text.strip_suffix("-00-00")
                .or_else(|| text.strip_suffix("-00"))?,
        );
    }
    if text.as_bytes().get(10) == Some(&b'T') {
        // Preserve the provider's calendar day even across a UTC day boundary.
        if !text.get(17..19).is_some_and(|seconds| seconds < "60") {
            return None;
        }
        DateTime::parse_from_rfc3339(text).ok()?;
        return calendar(text.get(..10)?);
    }
    if text.len() != 8 && text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let iso = normalize_release_date(text)?;
    calendar(&iso)
}

#[cfg(test)]
mod tests {
    use super::normalize_release_date as normalize;

    #[test]
    fn release_window_rejects_invalid_or_reversed_bounds() {
        use super::ReleaseWindow;
        assert_eq!(ReleaseWindow::parse(Some(" "), None).unwrap(), None);
        for invalid in [
            "0000",
            "2024-00",
            "2024-00-00",
            "198503",
            "20240102",
            "2023-02-29",
            "2000-2",
            "2020-04-31",
            "2020-x",
            "１９９０",
            "10000",
        ] {
            assert!(
                ReleaseWindow::parse(Some(invalid), None).is_err(),
                "{invalid}"
            );
            assert!(
                ReleaseWindow::parse(None, Some(invalid)).is_err(),
                "{invalid}"
            );
        }
        assert!(ReleaseWindow::parse(Some("2024-03"), Some("2024-02")).is_err());
        assert!(ReleaseWindow::parse(Some("2024-02-29"), Some("2024")).is_ok());
    }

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
