"""Exact named stock fixtures required before Step C runtime qualification."""
import re

CORE = (
    "models::wire_compatibility_tests::candidate_chapter_origin_round_trip",
    "models::date_added_compatibility_tests::date_added_round_trips_valid_and_invalid_legacy_json_without_string_errors",
    "models::date_added_compatibility_tests::null_or_absent_date_added_stays_omitted_like_the_unknown_field_behavior",
    "models::date_added_compatibility_tests::manual_date_added_override_survives_the_hydration_serialize_merge_deserialize_shape",
)
APP = (
    "models::core_model_identity_tests::app_facade_has_core_type_identity",
    "playback::tests::checkpoint_restore_preserves_the_exact_duplicate_occurrence",
    "playback::tests::checkpoint_restore_rejects_mixed_revisions_and_invalid_occurrences",
    "playback::tests::checkpoint_restore_accepts_legacy_split_queue_and_session",
    "storage::tests::playback_checkpoint_write_failure_rolls_back_both_components",
)


def require_passes(text, names):
    for name in names:
        if re.findall(rf"(?m)^test {re.escape(name)} \.\.\. (.+)$", text) != ["ok"]:
            raise ValueError(f"expected one exact passing line: {name}")
