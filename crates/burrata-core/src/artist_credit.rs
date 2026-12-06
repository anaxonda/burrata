//! Artist-credit joiner canonicalization.

/// Canonicalize common artist-credit joiners. Catalog services vary between
/// `&`, `and`, and `feat.` when they flatten a multi-artist credit, while the
/// order and the credited names still identify the same act.
pub fn normalize_artist_credit(raw: &str) -> String {
    let normalized = raw
        .to_lowercase()
        .replace('&', " and ")
        .replace(',', " and ");
    let normalized = crate::matching::normalize(&normalized);
    normalized
        .split_whitespace()
        .map(|word| match word {
            "feat" | "featuring" | "ft" => "and",
            other => other,
        })
        .collect::<Vec<_>>()
        .join(" ")
}
