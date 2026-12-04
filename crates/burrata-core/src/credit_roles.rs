//! Provider performer-role normalization and classification.

/// Normalize provider role labels once before deciding whether a credit names
/// a performer, a primary act, a guest, or a non-performance contributor.
pub fn normalize_credit_role(role: &str) -> String {
    role.trim()
        .to_ascii_lowercase()
        .replace('_', " ")
        .replace('-', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn is_primary_performer_role(role: &str) -> bool {
    matches!(
        normalize_credit_role(role).as_str(),
        "artist"
            | "artist credit"
            | "primary"
            | "primary artist"
            | "main"
            | "main artist"
            | "performer"
    )
}

pub fn is_guest_performer_role(role: &str) -> bool {
    matches!(
        normalize_credit_role(role).as_str(),
        "featured" | "featured artist" | "guest" | "guest artist" | "additional performer"
    )
}

pub fn is_performer_credit_role(role: &str) -> bool {
    is_primary_performer_role(role) || is_guest_performer_role(role)
}

pub fn is_non_performer_credit_role(role: &str) -> bool {
    matches!(
        normalize_credit_role(role).as_str(),
        "composer" | "conductor" | "lyricist" | "writer" | "producer" | "remixer"
    )
}
