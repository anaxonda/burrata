//! Shared recording-match policy settings and their wire representation.

use serde::{Deserialize, Serialize};

/// Independently selected categories of alternatives for Flexible matching.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct FlexibleMatchingOptions {
    pub version: u8,
    pub allow_other_releases: bool,
    pub allow_other_performances: bool,
    pub allow_other_mixes: bool,
    pub allow_other_artists: bool,
    pub allow_different_lengths: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub allow_unknown_length: bool,
    /// Maximum runtime difference when the candidate is shorter than requested.
    pub max_shorter_by_seconds: u16,
    /// Maximum runtime difference when the candidate is longer than requested.
    pub max_longer_by_seconds: u16,
}

impl Default for FlexibleMatchingOptions {
    fn default() -> Self {
        Self {
            version: 1,
            allow_other_releases: true,
            allow_other_performances: false,
            allow_other_mixes: false,
            allow_other_artists: false,
            allow_different_lengths: false,
            allow_unknown_length: false,
            max_shorter_by_seconds: 30,
            max_longer_by_seconds: 30,
        }
    }
}

/// What playback does when only another performance of the song by the same
/// artist is found. Playback only: downloads and libraries keep to the
/// requested recording.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum IfExactNotFound {
    /// Play it and say so.
    #[default]
    Play,
    /// Show the failure with "Play anyway".
    Offer,
}

/// Recording match policy. Users choose between two modes: Strict
/// (`Balanced`, serialized "balanced" and also accepted as "strict") and
/// Flexible. `Exact` is internal: callers that must prove the exact
/// recording (download verification, excerpt proofs, tests) use it
/// explicitly; it is no longer a user setting.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum MatchLevel {
    Exact,
    #[default]
    #[serde(alias = "strict")]
    Balanced,
    Flexible,
}

impl MatchLevel {
    /// The user-selectable mode for a stored or requested level: the retired
    /// Exact choice becomes Strict.
    pub fn user_mode(self) -> Self {
        match self {
            Self::Exact | Self::Balanced => Self::Balanced,
            Self::Flexible => Self::Flexible,
        }
    }
}
/// Product policy, separate from the observed comparisons. Flexible inherits
/// Balanced eligibility while explicitly admitting identified alternatives.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MatchPolicy {
    pub require_structured_credits: bool,
    pub allow_missing_guest_evidence: bool,
    pub allow_identified_alternatives: bool,
    pub allow_catalog_runtime_exception: bool,
}
impl MatchLevel {
    pub fn policy(self) -> MatchPolicy {
        match self {
            Self::Exact => MatchPolicy {
                require_structured_credits: true,
                allow_missing_guest_evidence: false,
                allow_identified_alternatives: false,
                allow_catalog_runtime_exception: false,
            },
            Self::Balanced => MatchPolicy {
                require_structured_credits: false,
                allow_missing_guest_evidence: false,
                allow_identified_alternatives: false,
                allow_catalog_runtime_exception: true,
            },
            Self::Flexible => MatchPolicy {
                require_structured_credits: false,
                allow_missing_guest_evidence: true,
                allow_identified_alternatives: true,
                allow_catalog_runtime_exception: true,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    #[test]
    fn match_policy_wire_names_and_flags_are_stable() {
        assert_eq!(MatchLevel::default(), MatchLevel::Balanced);
        assert_eq!(
            serde_json::from_value::<MatchLevel>(json!("strict")).unwrap(),
            MatchLevel::Balanced
        );
        for (level, wire, user, flags) in [
            (
                MatchLevel::Exact,
                "exact",
                MatchLevel::Balanced,
                [true, false, false, false],
            ),
            (
                MatchLevel::Balanced,
                "balanced",
                MatchLevel::Balanced,
                [false, false, false, true],
            ),
            (
                MatchLevel::Flexible,
                "flexible",
                MatchLevel::Flexible,
                [false, true, true, true],
            ),
        ] {
            assert_eq!(serde_json::to_value(level).unwrap(), json!(wire));
            assert_eq!(
                serde_json::from_value::<MatchLevel>(json!(wire)).unwrap(),
                level
            );
            assert_eq!(level.user_mode(), user);
            let [structured, missing_guest, alternatives, runtime_exception] = flags;
            let policy = json!({
                "requireStructuredCredits": structured,
                "allowMissingGuestEvidence": missing_guest,
                "allowIdentifiedAlternatives": alternatives,
                "allowCatalogRuntimeException": runtime_exception
            });
            assert_eq!(serde_json::to_value(level.policy()).unwrap(), policy);
            assert_eq!(
                serde_json::from_value::<MatchPolicy>(policy).unwrap(),
                level.policy()
            );
        }
        for invalid in [Value::Null, json!("loose")] {
            assert!(serde_json::from_value::<MatchLevel>(invalid).is_err());
        }
        assert!(serde_json::from_value::<MatchPolicy>(json!({})).is_err());
    }

    #[test]
    fn flexible_options_keep_defaults_omission_and_stored_version() {
        let expected = json!({
            "version": 1,
            "allowOtherReleases": true,
            "allowOtherPerformances": false,
            "allowOtherMixes": false,
            "allowOtherArtists": false,
            "allowDifferentLengths": false,
            "maxShorterBySeconds": 30,
            "maxLongerBySeconds": 30
        });
        let default: FlexibleMatchingOptions = serde_json::from_value(json!({})).unwrap();
        assert_eq!(default, FlexibleMatchingOptions::default());
        assert_eq!(serde_json::to_value(default).unwrap(), expected);
        let partial =
            json!({"version": 9, "allowDifferentLengths": true, "allowUnknownLength": true});
        let options: FlexibleMatchingOptions = serde_json::from_value(partial.clone()).unwrap();
        let mut merged = expected;
        merged
            .as_object_mut()
            .unwrap()
            .extend(partial.as_object().unwrap().clone());
        assert_eq!(serde_json::to_value(options).unwrap(), merged);
        for invalid in [
            Value::Null,
            json!({"allowUnknownLength": null}),
            json!({"maxShorterBySeconds": null}),
        ] {
            assert!(serde_json::from_value::<FlexibleMatchingOptions>(invalid).is_err());
        }
    }
}
