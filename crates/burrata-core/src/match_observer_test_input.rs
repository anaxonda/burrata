use crate::models::{Candidate, Track};
use serde_json::json;

pub(crate) fn input() -> (Track, Candidate) {
    (
        Track {
            title: "Song".into(),
            artist: "Artist".into(),
            duration_seconds: Some(200.),
            ..Default::default()
        },
        Candidate {
            provider: "youtube".into(),
            id: "video1".into(),
            title: "Artist - Song".into(),
            duration_seconds: Some(207.),
            source_metadata: Some(
                json!({"provider":"youtube","track":"Song","catalogTitle":"Song","artists":["Artist"],"artistCount":1}),
            ),
            ..Default::default()
        },
    )
}
