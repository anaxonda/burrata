import { describe, expect, it } from "vitest";
import recorded from "../../crates/burrata-service/data/recorded-results.json";
import { COMMAND_TOOLS } from "./http-commands";

// A shared tool's recorded result goes through the web transport's mapper and must come out in the shape the
// UI types read. The same file is decoded into the desktop structs by the Rust guard.
const results = recorded.results as Record<string, unknown>;
const mapped = Object.entries(COMMAND_TOOLS).filter(([, mapping]) => mapping.result);

const NOT_YET_RECORDED = [
  "search_tracks",
  "prepare_search_result_sources",
  "get_autotag_jobs",
  "get_analysis_status",
  "review_autotag_candidate",
  "request_browser_import",
  "delete_track_bookmark",
  "list_track_bookmarks",
  "add_custom_radio_station",
  "add_radio_station",
  "edit_radio_station_url",
  "remove_radio_station",
  "rename_radio_station",
  "get_chart_memberships",
  "resolve_portable_playback_candidate",
  "start_slskd_search",
  "list_download_watches",
  "queue_download_watch",
  "public_spotify_duration_repair_running",
  "cancel_public_spotify_duration_repair",
  "remove_missing_downloads",
  "get_active_backup_job",
  "list_deleted_collections",
  "list_remote_playlist_bindings",
  "render_portable_playlist_export",
  "render_history_playlist_export",
  "start_loudness_analysis",
  "start_local_waveform_analysis",
  "get_local_waveform_analysis",
  "get_jellyfin_track_artwork",
  "get_subsonic_track_artwork",
  "enqueue_download",
  "update_track",
  "get_backup_job",
];

describe("recorded shared results through the web transport", () => {
  it("has a recorded result for every tool whose result the transport reshapes", () => {
    const missing = mapped.filter(([, mapping]) => !(mapping.tool in results)).map(([command]) => command);
    // Mappers with no recorded result yet are the ledger above; it may only shrink.
    expect(missing.sort()).toEqual([...NOT_YET_RECORDED].sort());
  });

  it.each(mapped.filter(([, mapping]) => mapping.tool in results))("%s reads the recorded %s result", (command, mapping) => {
    const out = mapping.result!(results[mapping.tool]) as unknown;
    expect(out, `${command} produced nothing`).not.toBeUndefined();
    expect(out).not.toBeNull();
    if (command === "list_directory_browser_roots") {
      expect(out).toEqual([{ id: "root-1", name: "Music", displayPath: "Music", path: "" }]);
    } else if (command === "add_directory_browser_root") {
      expect(out).toEqual({ id: "root-1", name: "Music", displayPath: "Music", path: "" });
    } else if (command === "browse_directory_browser") {
      expect((out as { files: { path: string }[] }).files[0].path).toBe("a/b.flac");
    } else if (command === "move_playlist_entry") {
      expect(out).toBe("pl-1");
    } else if (command === "find_download_candidates") {
      expect(out).toEqual([{ id: "c1", title: "T" }]);
    } else if (command === "inspect_candidate") {
      expect(out).toEqual({ id: "c1", title: "T" });
    } else {
      // Wrapper-key tools: the UI gets the array.
      expect(Array.isArray(out), `${command} should unwrap to a list`).toBe(true);
    }
  });

  it("the artist page's catalogSearchAvailable is present in the recorded page", () => {
    expect((results.get_artist_tracks as { catalogSearchAvailable?: boolean }).catalogSearchAvailable).toBe(false);
  });
});
