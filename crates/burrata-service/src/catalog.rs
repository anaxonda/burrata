//! Metadata of the built-in automation tools (S1).
//!
//! `data/commands.json` is the single source for each tool's name,
//! description, scope, effects, MCP timeout and input schema, in the order
//! `/automation/tools` lists them. The app's `tool_definitions()` and
//! `tool_scope()` read from here; handlers stay in `AutomationService::execute`.
//!
//! The data file is hand-maintained JSON (one entry per line) while schemas
//! are hand-written; after S3 typed args can generate the schemas instead.

use std::sync::OnceLock;

use serde::Deserialize;
use serde_json::Value;

use crate::{CommandSpec, Effect, Effects, Registry, Scope, Surfaces};

const COMMANDS_JSON: &str = include_str!("../data/commands.json");

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Entry {
    name: String,
    description: String,
    scope: String,
    effects: Vec<String>,
    #[serde(default)]
    timeout_ms: Option<u32>,
    #[serde(default)]
    idempotent: bool,
    #[serde(default)]
    dry_run: bool,
    input_schema: Value,
}

impl Entry {
    fn into_spec(self) -> Result<CommandSpec, String> {
        let scope = Scope::parse(&self.scope)
            .ok_or_else(|| format!("{}: unknown scope {:?}", self.name, self.scope))?;
        let mut effects = Vec::new();
        for name in &self.effects {
            effects.push(
                Effect::parse(name)
                    .ok_or_else(|| format!("{}: unknown effect {name:?}", self.name))?,
            );
        }
        let mut spec = CommandSpec::new(self.name, self.description, scope);
        spec.effects = Effects::of(&effects);
        spec.surfaces = Surfaces::AUTOMATION;
        spec.input_schema = self.input_schema;
        spec.idempotent = self.idempotent;
        spec.dry_run = self.dry_run;
        if let Some(timeout_ms) = self.timeout_ms {
            spec.timeout_ms = timeout_ms;
        }
        Ok(spec)
    }
}

/// Parse the bundled catalog into a fresh registry.
pub fn load() -> Result<Registry, String> {
    let entries: Vec<Entry> =
        serde_json::from_str(COMMANDS_JSON).map_err(|error| error.to_string())?;
    let mut registry = Registry::new();
    for entry in entries {
        registry
            .register(entry.into_spec()?)
            .map_err(|error| error.to_string())?;
    }
    Ok(registry)
}

/// The process-wide registry of built-in tools. The bundled data is validated
/// by tests, so a parse failure is a build defect.
pub fn registry() -> &'static Registry {
    static REGISTRY: OnceLock<Registry> = OnceLock::new();
    REGISTRY.get_or_init(|| load().expect("bundled burrata-service catalog is valid"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn bundled_catalog_loads_with_unique_names() {
        let registry = load().unwrap();
        assert_eq!(registry.len(), 529);
        assert!(std::ptr::eq(registry_ref(), registry_ref()));
    }

    fn registry_ref() -> &'static Registry {
        registry()
    }

    #[test]
    fn scope_counts_are_pinned() {
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for spec in registry().list() {
            *counts.entry(spec.scope.as_str()).or_default() += 1;
        }
        assert_eq!(counts["read"], 262);
        assert_eq!(counts["control"], 139);
        assert_eq!(counts["manage"], 128);
    }

    #[test]
    fn regional_chart_schema_uses_the_shared_country_directory() {
        let countries: BTreeMap<String, String> =
            serde_json::from_str(include_str!("../data/regional-song-chart-countries.json"))
                .unwrap();
        let chart = registry().lookup("get_regional_song_chart").unwrap();
        assert_eq!(
            chart.input_schema["properties"]["countryCode"]["enum"],
            serde_json::json!(countries.into_keys().collect::<Vec<_>>())
        );
    }

    /// Same golden snapshot the app test uses (generated from the
    /// pre-registry `tool_definitions()`): the registry must reproduce it
    /// byte for byte.
    #[test]
    fn tool_definitions_are_byte_identical_to_the_golden_snapshot() {
        let golden = include_str!("../../../src-tauri/tests/fixtures/automation_tools.golden.json");
        let actual = serde_json::to_string(
            &registry()
                .list()
                .iter()
                .map(CommandSpec::tool_definition)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        if std::env::var_os("BURRATA_UPDATE_GOLDEN").is_some() {
            std::fs::write(
                concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../src-tauri/tests/fixtures/automation_tools.golden.json"
                ),
                &actual,
            )
            .unwrap();
            return;
        }
        assert!(actual == golden, "registry output differs from the golden");
    }

    #[test]
    fn ui_driving_commands_say_so_and_others_do_not() {
        let ui: Vec<_> = registry().list().iter().filter(|s| s.drives_ui()).collect();
        assert_eq!(ui.len(), 16);
        for spec in ui {
            assert!(
                spec.description.starts_with(crate::UI_CONTROL_PREFIX),
                "{} must start with the UI notice",
                spec.name
            );
        }
        assert!(registry()
            .list()
            .iter()
            .filter(|s| !s.drives_ui())
            .all(|s| !s.description.starts_with("Changes what the user sees")));
    }

    #[test]
    fn schemas_are_objects() {
        for spec in registry().list() {
            assert_eq!(spec.input_schema["type"], "object", "{}", spec.name);
        }
    }

    /// Backlog item 36: these read tools write to the track cache.
    #[test]
    fn cache_writing_read_tools_declare_it() {
        for name in [
            "get_artist_tracks",
            "get_artist_profile",
            "get_song_radio",
            "resolve_youtube_link",
            "search_tracks",
            "discover_music",
            "inspect_source_chapters",
            "search_audio_sources",
            "browse_soulseek_directory",
            "get_release_tracks",
        ] {
            let spec = registry().lookup(name).unwrap();
            assert_eq!(spec.scope, Scope::Read, "{name}");
            assert!(spec.effects.contains(Effect::CacheWrite), "{name}");
        }
    }

    #[test]
    fn read_tools_never_declare_user_data_writes() {
        for spec in registry().list().iter().filter(|s| s.scope == Scope::Read) {
            for forbidden in [
                Effect::LibraryWrite,
                Effect::Playback,
                Effect::Settings,
                Effect::Destructive,
                Effect::Downloads,
            ] {
                assert!(
                    !spec.effects.contains(forbidden),
                    "{} is read-scoped but declares {}",
                    spec.name,
                    forbidden.as_str()
                );
            }
        }
    }

    /// Per-tool timeouts the MCP bridge now receives from the registry.
    #[test]
    fn timeouts_match_the_mcp_bridge() {
        let overrides: BTreeMap<&str, u32> = registry()
            .list()
            .iter()
            .filter(|spec| spec.timeout_ms != crate::DEFAULT_TIMEOUT_MS)
            .map(|spec| (spec.name.as_str(), spec.timeout_ms))
            .collect();
        assert_eq!(
            overrides,
            BTreeMap::from([
                ("create_verification_playlist", 110_000),
                ("enrich_youtube_track", 120_000),
                ("export_lyrics", 120_000),
                ("get_artist_popularity", 12_000),
                ("get_discogs_master_versions", 12_000),
                ("get_period_popularity", 90_000),
                ("get_regional_song_chart", 12_000),
                ("get_youtube_transcript", 60_000),
                ("list_artists_by_area", 12_000),
                ("lookup_word_online", 60_000),
                ("resolve_youtube_display_artist", 60_000),
                ("preview_collection_import", 120_000),
                ("repair_spotify_durations_public", 75_000),
                ("retry_import_failures", 120_000),
                ("apply_portable_playlist_import", 120_000),
                ("preview_portable_playlist_import", 120_000),
                ("resolve_youtube_link", 60_000),
                ("resolve_portable_playback_candidate", 60_000),
                ("search_artist_areas", 12_000),
                ("sync_playlists", 120_000),
                ("translate_lyrics", 120_000),
                ("translate_lyrics_phrase", 120_000),
                ("explain_lyrics_word", 120_000),
            ])
        );
        // The bridge no longer hardcodes timeouts: it reads `timeoutMs` from
        // `GET /v1/commands`, so only the default must agree.
        let server = include_str!("../../../mcp/server.js");
        assert!(server.contains("CALL_TIMEOUT_MS = 65_000"));
        assert!(!server.contains("return 110_000"));
    }

    #[test]
    fn detailed_listing_adds_metadata_without_touching_the_tool_listing() {
        for spec in registry().list() {
            let tool = spec.tool_definition();
            let detail = spec.command_definition();
            for key in ["name", "description", "scope", "inputSchema"] {
                assert_eq!(tool[key], detail[key]);
            }
            assert!(tool.as_object().unwrap().len() == 4);
            assert_eq!(detail["timeoutMs"], spec.timeout_ms);
            let annotations = &detail["annotations"];
            if spec.scope == Scope::Read {
                assert_eq!(annotations, &serde_json::json!({"readOnlyHint": true}));
            } else {
                assert_eq!(annotations["readOnlyHint"], false);
                assert_eq!(
                    annotations["destructiveHint"],
                    spec.scope == Scope::Manage
                        || spec.effects.contains(crate::Effect::Destructive)
                );
                assert_eq!(annotations["idempotentHint"], spec.idempotent);
            }
        }
    }
}
