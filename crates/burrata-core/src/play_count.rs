//! Play counts shown on top-track lists. A count is stored in the track's provenance as `playCount` (u64) with a
//! `playCountSource` naming where it came from; nothing is stored when a provider reports no count.

use serde_json::{json, Value};

pub const MAX_PLAY_COUNT: u64 = (1 << 53) - 1;

/// Parses a displayed count such as "1.2M", "34,567" or "950K" (an optional trailing "plays"/"play" is allowed).
/// Returns None for anything that is not a plain count.
pub fn parse_count_label(label: &str) -> Option<u64> {
    let label = label.split_whitespace().collect::<Vec<_>>().join(" ");
    if label.is_empty() || label.len() > 32 || label.chars().any(char::is_control) {
        return None;
    }
    let lower = label.to_ascii_lowercase();
    let body = lower
        .strip_suffix(" plays")
        .or_else(|| lower.strip_suffix(" play"))
        .or_else(|| lower.strip_suffix("plays"))
        .unwrap_or(&lower)
        .trim();
    let (digits, multiplier) = match body.chars().last()? {
        'k' => (&body[..body.len() - 1], 1_000f64),
        'm' => (&body[..body.len() - 1], 1_000_000f64),
        'b' => (&body[..body.len() - 1], 1_000_000_000f64),
        _ => (body, 1f64),
    };
    let digits = digits.trim();
    if digits.is_empty()
        || !digits
            .chars()
            .all(|c| c.is_ascii_digit() || c == ',' || c == '.')
    {
        return None;
    }
    let cleaned = if multiplier == 1.0 {
        digits.replace(',', "")
    } else {
        digits.to_owned()
    };
    if cleaned.matches('.').count() > 1 || (multiplier == 1.0 && cleaned.contains('.')) {
        return None;
    }
    let value: f64 = cleaned.parse().ok()?;
    let count = (value * multiplier).round();
    (count.is_finite() && count >= 0.0 && count <= MAX_PLAY_COUNT as f64).then_some(count as u64)
}

/// Like `parse_count_label`, but the label must say "plays" ("1.2M plays"), so a view or subscriber count is never read as plays.
pub fn parse_plays_label(label: &str) -> Option<u64> {
    let trimmed = label.trim().to_ascii_lowercase();
    (trimmed.ends_with(" plays") || trimmed.ends_with(" play"))
        .then(|| parse_count_label(label))
        .flatten()
}

/// Records the count on a provenance object (created when it is null).
pub fn set_play_count(provenance: &mut Value, count: u64, source: &str) {
    if provenance.is_null() {
        *provenance = json!({});
    }
    if let Some(object) = provenance.as_object_mut() {
        object.insert("playCount".into(), json!(count));
        object.insert("playCountSource".into(), json!(source));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_displayed_counts() {
        assert_eq!(parse_count_label("1.2M plays"), Some(1_200_000));
        assert_eq!(parse_count_label("950K"), Some(950_000));
        assert_eq!(parse_count_label("34,567"), Some(34_567));
        assert_eq!(parse_count_label("2.5B plays"), Some(2_500_000_000));
        assert_eq!(parse_count_label("12 play"), Some(12));
        assert_eq!(parse_count_label("1.5"), None);
        assert_eq!(parse_count_label("plays"), None);
        assert_eq!(parse_count_label("12 views"), None);
        assert_eq!(parse_count_label(""), None);
    }

    #[test]
    fn plays_label_requires_the_word_plays() {
        assert_eq!(parse_plays_label("1.2M plays"), Some(1_200_000));
        assert_eq!(parse_plays_label("1.2M"), None);
        assert_eq!(parse_plays_label("1.2M views"), None);
    }

    #[test]
    fn set_play_count_writes_count_and_source() {
        let mut provenance = Value::Null;
        set_play_count(&mut provenance, 42, "lastfm");
        assert_eq!(
            provenance,
            json!({"playCount": 42, "playCountSource": "lastfm"})
        );
    }
}
