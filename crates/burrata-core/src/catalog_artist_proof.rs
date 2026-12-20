//! Catalog proof rule kinds recorded for automatic artist linking.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "rule")]
pub enum Proof {
    X {
        sources: Vec<String>,
    },
    #[serde(alias = "E1")]
    I {
        isrcs: Vec<String>,
    },
    R1 {
        releases: Vec<String>,
    },
    #[serde(alias = "E2")]
    R2 {
        releases: Vec<String>,
    },
    T2 {
        recordings: Vec<String>,
    },
    #[serde(alias = "E3")]
    T3 {
        recordings: Vec<String>,
    },
    U {
        reason: String,
    },
    /// Name-independent link: several releases, track lists or recordings match by
    /// title, duration and year although the artist names differ or are in another script.
    M {
        matches: Vec<String>,
    },
}

impl Proof {
    pub fn kind_code(&self) -> &'static str {
        match self {
            Self::X { .. } => "X",
            Self::I { .. } => "I",
            Self::R1 { .. } => "R1",
            Self::R2 { .. } => "R2",
            Self::T2 { .. } => "T2",
            Self::T3 { .. } => "T3",
            Self::U { .. } => "U",
            Self::M { .. } => "M",
        }
    }
}
