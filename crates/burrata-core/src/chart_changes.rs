use crate::models::Chart;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};

pub fn changes(previous: Option<&Chart>, next: &Chart, complete: bool) -> Value {
    fn positions(chart: Option<&Chart>) -> HashMap<&str, BTreeSet<u64>> {
        let mut result: HashMap<&str, BTreeSet<u64>> = HashMap::new();
        for (index, track) in chart.into_iter().flat_map(|c| c.tracks.iter().enumerate()) {
            let positions = result.entry(track.id.as_str()).or_default();
            if let Some(values) = track.provenance["occurrencePositions"].as_array() {
                positions.extend(values.iter().filter_map(Value::as_u64));
            } else {
                positions.insert(index as u64 + 1);
            }
        }
        result
    }
    let old = positions(previous);
    let new = positions(Some(next));
    let added = new.keys().filter(|id| !old.contains_key(**id)).count();
    let absent = old.keys().filter(|id| !new.contains_key(**id)).count();
    let moved = new
        .iter()
        .filter(|(id, pos)| old.get(**id).is_some_and(|old| old != *pos))
        .count();
    json!({"added":added,"removed":if complete {absent} else {0},"retainedFromEarlierCapture":if complete {0} else {absent},"moved":if complete {moved} else {0},"partial":!complete,"comparison":"previousCapture"})
}
