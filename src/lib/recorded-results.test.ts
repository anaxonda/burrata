import { describe, expect, it } from "vitest";
import recorded from "../../crates/burrata-service/data/recorded-results.json";
import { COMMAND_TOOLS } from "./http-commands";

// A shared tool's recorded result goes through the web transport's mapper and must come out in the shape the
// UI types read. The same file is decoded into the desktop structs by the Rust guard.
const results = recorded.results as Record<string, unknown>;
const mapped = Object.entries(COMMAND_TOOLS).filter(([, mapping]) => mapping.result);

const directoryStation = {
  id: "rb:71a61cd2-c9f7-47d8-aba8-6379ccc16698",
  isCustom: false,
  name: "Fixture Station",
  provider: "radio_browser",
  sourceUrl: "https://stream.example.test/radio.mp3",
  streamUrl: "https://stream.example.test/radio.mp3",
};
const customStation = {
  id: "custom:97df258fd650907e",
  isCustom: true,
  name: "Custom Fixture",
  provider: "custom",
  sourceUrl: "https://stream.example.test/custom.mp3",
  streamUrl: "https://stream.example.test/custom.mp3",
};
const editedStation = { ...customStation, streamUrl: "https://stream.example.test/replacement.mp3" };

// Expected client values for the checked-in recordings, including empty lists and
// projections that must not expose a native path or retain the server wrapper.
const expected: Record<string, unknown> = {
  burrata_update_status: { enabled: true, version: null, tag: null },
  get_autotag_jobs: [],
  get_analysis_status: [],
  list_track_bookmarks: [],
  list_download_watches: [],
  public_spotify_duration_repair_running: false,
  get_active_backup_job: null,
  list_deleted_collections: [],
  list_remote_playlist_bindings: [],
  get_backup_job: null,
  list_directory_browser_roots: [{ id: "root-1", name: "Music", displayPath: "Music", path: "" }],
  add_directory_browser_root: { id: "root-1", name: "Music", displayPath: "Music", path: "" },
  browse_directory_browser: {
    files: [{ relativePath: "a/b.flac", path: "a/b.flac", name: "b.flac", size: 10 }],
    nextCursor: null,
  },
  move_playlist_entry: "pl-1",
  find_candidates: [{ id: "c1", title: "T" }],
  find_download_candidates: [{ id: "c1", title: "T" }],
  inspect_candidate: { id: "c1", title: "T" },
  get_radio_stations: [{ id: "main", name: "Radio Paradise", streamUrl: "https://example.test/s" }],
  search_radio_stations: [],
  add_radio_station: [directoryStation],
  rename_radio_station: [{ ...directoryStation, name: "Renamed Fixture" }],
  add_custom_radio_station: [customStation],
  edit_radio_station_url: [editedStation],
  remove_radio_station: [editedStation],
  get_release_tracks: [{ id: "t1", title: "T" }],
  search_tracks: [],
  cancel_public_spotify_duration_repair: false,
  get_chart_memberships: [],
  render_history_playlist_export: "#EXTM3U\n#PLAYLIST:Listening History\n#BURRATA-PLAYLIST:{\"createdAt\":null,\"description\":null,\"folderAncestry\":[],\"id\":\"p1\",\"name\":\"Listening History\",\"purpose\":\"share\",\"schemaVersion\":1,\"sections\":[],\"updatedAt\":null}\n",
  render_portable_playlist_export: "#EXTM3U\n#PLAYLIST:Fixture Playlist\n#BURRATA-PLAYLIST:{\"createdAt\":null,\"description\":null,\"folderAncestry\":[],\"id\":\"p1\",\"name\":\"Fixture Playlist\",\"purpose\":\"share\",\"schemaVersion\":1,\"sections\":[],\"updatedAt\":null}\n",
  get_jellyfin_track_artwork: null,
  request_browser_import: "cd1a031f-0f0e-4950-9737-c67796c6ca80",
  review_autotag_candidate: expect.objectContaining({
    status: "approved",
    chosen: expect.objectContaining({ providerId: "fixture-provider" }),
  }),
  prepare_search_result_sources: 0,
  delete_track_bookmark: false,
  resolve_portable_playback_candidate: null,
  start_slskd_search: {id: "9dfb2c02-b05f-4d42-99a9-ba2994319981"},
  queue_download_watch: expect.objectContaining({ kind: "waiting", state: "waiting" }),
  remove_missing_downloads: 0,
  start_loudness_analysis: "2ca3cbaa-353f-4880-b7a9-041aeb26b6a6",
  start_local_waveform_analysis: "244920d4-663f-4f4a-bb1c-f116ddcdd47e",
  get_local_waveform_analysis: null,
  get_relocate_assets_undo: null,
  get_subsonic_track_artwork: null,
  enqueue_download: expect.objectContaining({ destination: "server", state: "queued" }),
  update_track: expect.objectContaining({ artist: "Fixture Artist", title: "Renamed Fixture", trackNumber: 1 }),
};

describe("recorded shared results through the web transport", () => {
  it("has a recorded result for every tool whose result the transport reshapes", () => {
    const missing = mapped.filter(([, mapping]) => !(mapping.tool in results)).map(([command]) => command);
    expect(missing).toEqual([]);
  });

  it.each(mapped.filter(([, mapping]) => mapping.tool in results))("%s reads the recorded %s result", (command, mapping) => {
    expect(expected).toHaveProperty(command);
    expect(mapping.result!(results[mapping.tool])).toEqual(expected[command]);
  });

  it("the artist page's catalogSearchAvailable is present in the recorded page", () => {
    expect((results.get_artist_tracks as { catalogSearchAvailable?: boolean }).catalogSearchAvailable).toBe(false);
  });
});
