use crate::models::Track;

pub fn hydrate_chapter_range(track: &mut Track) -> Result<(), String> {
    hydrate_with_diagnostics(track, crate::playback_diagnostics::is_enabled, |message| {
        eprintln!("{message}");
    })
}

fn hydrate_with_diagnostics(
    track: &mut Track,
    enabled: impl FnOnce() -> bool,
    emit: impl FnOnce(String),
) -> Result<(), String> {
    track.hydrate_chapter_range_with(|tolerance_seconds| {
        if enabled() {
            emit(format!(
                "Chapter provenance differs from saved playback bounds by more than {tolerance_seconds} s; keeping saved bounds"
            ));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::PlaybackRange;
    use serde_json::Value;

    #[test]
    fn chapter_hydration_preserves_wire_values_and_diagnostic_thresholds() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../src-tauri/tests/fixtures/step-b-chapter-hydration.json"
        ))
        .unwrap();

        for case in fixture["cases"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let decoded = serde_json::from_value::<Track>(case["track"].clone());
            assert_eq!(
                decoded.is_ok(),
                case["expectDecode"].as_bool().unwrap(),
                "{name}"
            );
            let Ok(original) = decoded else { continue };
            let original_wire = serde_json::to_value(&original).unwrap();
            let expected = &case["expected"];
            let mut pure = original.clone();
            let mut thresholds = Vec::new();
            let pure_result =
                pure.hydrate_chapter_range_with(|threshold| thresholds.push(threshold));
            assert_eq!(
                serde_json::to_value(thresholds).unwrap(),
                expected["callbackThresholds"],
                "{name}"
            );
            assert_eq!(
                pure_result.as_ref().err().map(String::as_str),
                expected["error"].as_str(),
                "{name}"
            );

            for (enabled, diagnostic_key) in [
                (false, "disabledDiagnosticLines"),
                (true, "enabledDiagnosticLines"),
            ] {
                let mut hydrated = original.clone();
                let mut lines = Vec::new();
                let gate_reads = std::cell::Cell::new(0);
                let result = hydrate_with_diagnostics(
                    &mut hydrated,
                    || {
                        gate_reads.set(gate_reads.get() + 1);
                        enabled
                    },
                    |line| lines.push(line),
                );
                assert_eq!(
                    gate_reads.get(),
                    expected["callbackThresholds"].as_array().unwrap().len(),
                    "{name}"
                );
                assert_eq!(result, pure_result, "{name}");
                assert_eq!(
                    serde_json::to_value(lines).unwrap(),
                    expected[diagnostic_key],
                    "{name}"
                );

                let mut wire = serde_json::to_value(&hydrated).unwrap();
                let pure_wire = serde_json::to_value(&pure).unwrap();
                assert_eq!(wire, pure_wire, "{name}");
                assert_eq!(
                    wire["durationSeconds"].as_f64(),
                    expected["durationSeconds"].as_f64(),
                    "{name}"
                );
                if expected["playbackRange"].is_null() {
                    assert!(wire.get("playbackRange").is_none(), "{name}");
                } else {
                    let expected_range: PlaybackRange =
                        serde_json::from_value(expected["playbackRange"].clone()).unwrap();
                    assert_eq!(
                        wire["playbackRange"],
                        serde_json::to_value(expected_range).unwrap(),
                        "{name}"
                    );
                }
                for key in expected["wireAbsentKeys"].as_array().into_iter().flatten() {
                    assert!(wire.get(key.as_str().unwrap()).is_none(), "{name}: {key}");
                }
                for (key, value) in expected["wireValues"].as_object().into_iter().flatten() {
                    assert_eq!(wire.get(key), Some(value), "{name}: {key}");
                }
                let reread: Track = serde_json::from_value(wire.clone()).unwrap();
                assert_eq!(serde_json::to_value(reread).unwrap(), wire, "{name}");

                let mut unchanged = original_wire.clone();
                for key in ["playbackRange", "durationSeconds"] {
                    wire.as_object_mut().unwrap().remove(key);
                    unchanged.as_object_mut().unwrap().remove(key);
                }
                assert_eq!(wire, unchanged, "{name}");
            }
        }
    }
}
