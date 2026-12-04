#[path = "../../crates/burrata-core/src/match_observer_test_input.rs"]
mod test_input;
use test_input::input;

use crate::models::{Candidate, Track};
use crate::recording_match::{
    assess, assess_prepared, assess_with_lexical_credit_override_and_options, assess_with_options,
    assess_with_scoped_occurrence_title_and_credit_and_options, compare_prepared, prepare,
    FlexibleMatchingOptions, MatchLevel, MatchStage,
};
use serde::Serialize;
use serde_json::Value;

fn assert_observer_parity<T: std::fmt::Debug + PartialEq>(
    phases: &[burrata_core::match_observation::MatchPhase],
    operation: impl Fn() -> T,
) -> T {
    use crate::diagnostic_metrics::match_observer_fixture::{capture, Mode};
    use std::time::Duration;

    let (offline, trace) = capture(Mode::Offline, &operation);
    assert_eq!(trace.phases.as_slice(), phases);
    assert!(trace.wall.is_empty());
    assert!(trace.cpu.is_empty());
    let (disabled, trace) = capture(Mode::Disabled, &operation);
    assert_eq!(disabled, offline);
    assert_eq!(trace.phases.as_slice(), phases);
    assert!(trace.wall.is_empty());
    assert!(trace.cpu.is_empty());
    let (enabled, trace) = capture(Mode::Enabled, operation);
    assert_eq!(enabled, offline);
    assert_eq!(trace.phases.as_slice(), phases);
    assert_eq!(
        trace.wall,
        phases
            .iter()
            .map(|phase| (*phase, Duration::from_millis(3)))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        trace.cpu,
        phases.iter().map(|phase| (*phase, 7)).collect::<Vec<_>>()
    );
    offline
}

#[test]
fn observed_preparation_and_reuse_keep_full_evidence_and_assessments() {
    use burrata_core::match_observation::MatchPhase::{Assess, Prepare};

    let (track, candidate) = input();
    for level in [
        MatchLevel::Exact,
        MatchLevel::Balanced,
        MatchLevel::Flexible,
    ] {
        assert_observer_parity(&[Prepare, Assess, Assess], || {
            let prepared = prepare(&track, &candidate);
            let evidence = compare_prepared(&prepared);
            let search = assess_prepared(&prepared, level, MatchStage::Search);
            let resolved = assess_prepared(&prepared, level, MatchStage::Resolved);
            (evidence, search, resolved)
        });
    }

    let credits = ["Artist".to_owned()];
    let options = FlexibleMatchingOptions::default();
    assert_observer_parity(&[Prepare, Assess], || {
        assess_with_lexical_credit_override_and_options(
            &track,
            &candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
            &credits,
            &options,
        )
    });
    assert_observer_parity(&[Prepare, Assess], || {
        assess_with_scoped_occurrence_title_and_credit_and_options(
            &track,
            &candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
            &credits,
            &options,
        )
    });
}

#[test]
fn observed_stage5_cases_keep_full_assessment_and_phase_order() {
    use burrata_core::match_observation::MatchPhase::{Assess, Prepare};

    fn overlay<T: serde::de::DeserializeOwned + Serialize + Default>(input: &Value) -> T {
        let mut value = serde_json::to_value(T::default()).unwrap();
        value
            .as_object_mut()
            .unwrap()
            .extend(input.as_object().unwrap().clone());
        serde_json::from_value(value).unwrap()
    }

    let matrix: Value = serde_json::from_str(include_str!(
        "../tests/fixtures/recording-match-stage5-matrix-v1.json"
    ))
    .unwrap();
    for id in [
        "metadata-agreement-without-recording-binding",
        "nested-request-isrc-conflicts-with-candidate",
        "remix-alternative-requires-explicit-policy",
    ] {
        let row = matrix["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == id)
            .unwrap();
        let track = overlay::<Track>(&row["request"]);
        let candidate = overlay::<Candidate>(&row["candidate"]);
        for (stage, stage_name) in [
            (MatchStage::Search, "Search"),
            (MatchStage::Resolved, "Resolved"),
        ] {
            for (level, level_name) in [
                (MatchLevel::Exact, "Exact"),
                (MatchLevel::Balanced, "Balanced"),
                (MatchLevel::Flexible, "Flexible"),
            ] {
                let options = &row["policyInputs"][stage_name][level_name];
                if options.is_object() {
                    let options: FlexibleMatchingOptions =
                        serde_json::from_value(options.clone()).unwrap();
                    assert_observer_parity(&[Prepare, Assess], || {
                        assess_with_options(&track, &candidate, level, stage, &options)
                    });
                } else {
                    assert_observer_parity(&[Prepare, Assess], || {
                        assess(&track, &candidate, level, stage)
                    });
                }
            }
        }
    }
}
