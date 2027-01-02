import tauriLib from "../../src-tauri/src/lib.rs?raw";
import parityRaw from "./http-commands-parity.ts?raw";
import commands from "../../crates/burrata-service/data/commands.json";
import { describe, expect, it } from "vitest";
import {
  COMMAND_TOOLS,
  CORE_COMMANDS,
  WEB_LOCAL_COMMANDS,
  missingCoreCommands,
  supportsOnWeb,
  toolFor,
} from "./http-commands";
import { DESKTOP_ONLY_BY_REASON, DESKTOP_ONLY_COMMANDS } from "./http-commands-parity";
import { PARITY_UI_REQUESTS, PARITY_UNSENT } from "./http-commands-parity.fixtures";
import { WEB_EMPTY_RESULTS } from "./http-commands";
import { withoutNulls } from "./http-transport";

interface Entry {
  name: string;
  scope: string;
  effects?: string[];
  inputSchema: Schema;
}
type Schema = {
  type?: string | string[];
  properties?: Record<string, Schema>;
  required?: string[];
  additionalProperties?: boolean;
  items?: Schema;
  enum?: unknown[];
  anyOf?: Schema[];
  minimum?: number;
  maximum?: number;
  minLength?: number;
  maxLength?: number;
  maxItems?: number;
  minItems?: number;
};
const registry = new Map((commands as Entry[]).map((entry) => [entry.name, entry]));

const handlerSources = import.meta.glob("../../crates/burrata-service/src/handlers/*.rs", {
  query: "?raw",
  import: "default",
  eager: true,
}) as Record<string, string>;

/** The registry's tools of the desktop window alone, read from the service's own `window_only`. No browser is offered them. */
function windowOnlyTools(): Set<string> {
  const source = (module: string) => handlerSources[`../../crates/burrata-service/src/handlers/${module}.rs`];
  const groups = /pub fn window_only\([\s\S]*?\n}/.exec(source("mod"))![0];
  return new Set(
    [...groups.matchAll(/(\w+)::NAMES/g)].flatMap(([, module]) => {
      const names = /const NAMES: &\[&str\] = &\[([\s\S]*?)\];/.exec(source(module))![1];
      return [...names.matchAll(/"(\w+)"/g)].map((match) => match[1]);
    }),
  );
}
const windowOnly = windowOnlyTools();

/** The subset of JSON Schema the catalog uses; returns the first violation or null. */
function violation(value: unknown, schema: Schema, at = "$"): string | null {
  if (schema.anyOf) {
    return schema.anyOf.some((option) => violation(value, option, at) === null) ? null : `${at}: matches no anyOf option`;
  }
  const types = schema.type === undefined ? [] : Array.isArray(schema.type) ? schema.type : [schema.type];
  const actual = value === null ? "null" : Array.isArray(value) ? "array" : Number.isInteger(value) ? "integer" : typeof value;
  const ok = (type: string) => type === actual || (type === "number" && actual === "integer");
  if (types.length && !types.some(ok)) return `${at}: expected ${types.join("|")}, got ${actual}`;
  if (schema.enum && !schema.enum.includes(value)) return `${at}: ${JSON.stringify(value)} is not allowed`;
  if (typeof value === "string") {
    if (schema.minLength !== undefined && value.length < schema.minLength) return `${at}: too short`;
    if (schema.maxLength !== undefined && value.length > schema.maxLength) return `${at}: too long`;
  }
  if (typeof value === "number") {
    if (schema.minimum !== undefined && value < schema.minimum) return `${at}: below ${schema.minimum}`;
    if (schema.maximum !== undefined && value > schema.maximum) return `${at}: above ${schema.maximum}`;
  }
  if (Array.isArray(value)) {
    if (schema.maxItems !== undefined && value.length > schema.maxItems) return `${at}: too many items`;
    if (schema.minItems !== undefined && value.length < schema.minItems) return `${at}: too few items`;
    for (const [index, item] of value.entries()) {
      const found = schema.items ? violation(item, schema.items, `${at}[${index}]`) : null;
      if (found) return found;
    }
  }
  if (actual === "object") {
    const object = value as Record<string, unknown>;
    for (const key of schema.required ?? []) if (!(key in object)) return `${at}: missing ${key}`;
    for (const [key, child] of Object.entries(object)) {
      const property = schema.properties?.[key];
      if (!property) {
        if (schema.additionalProperties === false) return `${at}: unexpected property ${key}`;
        continue;
      }
      const found = violation(child, property, `${at}.${key}`);
      if (found) return found;
    }
  }
  return null;
}

const artist = { provider: "musicbrainz", id: "5b11f4ce-a62d-471e-81fc-a69a8278c7da" };
const track = { id: "t1", title: "Song", artist: "Band", provider: "musicbrainz", sourceUrl: "https://example.test", provenance: {} };
const release = {
  release: artist, title: "Album", year: 1999, releaseDate: "1999-01-01", country: null, label: null, catalogNumber: null,
  format: null, primaryType: "Album", trackCount: 10, tracks: [{ position: "1", title: "Song", sourceUrl: "https://example.test" }],
  sourceUrl: "https://example.test", credits: [], artworkUrls: ["https://example.test/a.jpg"], identityLinks: [],
};
const historyOptions = {
  availability: "all", query: "", provider: null, stationId: null, from: null, to: null, sort: "newest",
  sortField: "sourceOrder", direction: "desc", minDurationSeconds: null, maxDurationSeconds: null, limit: 200, offset: 0,
};
const note = { kind: "track", targetKey: "t1" };

/** The request each command sends from the UI (taken from its call sites). */
const UI_REQUESTS: Record<string, Record<string, unknown>> = {
  count_assets: {},
  create_share_invite: { role: "guest" },
  get_network_share: {},
  list_saf_library_folders: {},
  scan_saf_library_folder: { folderId: "f1" },
  import_saf_library_folder: { folderId: "f1", limit: 100 },
  remove_saf_library_folder: { folderId: "f1" },
  get_device_sync_status: {},
  get_device_name: {},
  set_device_name: { name: "Studio" },
  sync_playlists: {},
  start_device_sync: { action: "request", peer: "p1" },
  stop_device_sync: { peer: "p1" },
  create_collection: { name: "Mix" },
  delete_collection: { collectionId: "c1" },
  get_artist_artwork: { artist },
  get_artist_collaborations: { artist, cursor: null },
  get_artist_discography: { artist, cursor: "abc" },
  get_artist_profile: { artist },
  get_artist_releases: { artist, cursor: null },
  get_artist_top_tracks: { artist, cursor: null },
  get_artist_tracks: { artist, cursor: null, query: "love" },
  get_asset_by_id: { assetId: "a1" },
  get_connections: {},
  get_library_entity: { id: "artist:1", includeDerived: true },
  get_live_playback_estimates: {},
  get_loudness_settings: {},
  get_playback_snapshot: {},
  playback_state: {offset: 50, limit: 50},
  get_playlist_artwork: { collectionIds: ["c1", "c2"] },
  get_playlist_hierarchy: {},
  get_settings: {},
  get_sidebar_layout: {},
  get_station_details: { stationId: "s1" },
  get_track_details: { track },
  get_track_library_summary: { trackId: "t1", songArtist: "Band", songTitle: "Song" },
  get_tracks: { ids: ["t1", "t2"] },
  list_assets: {},
  list_assets_by_ids: { assetIds: ["a1"] },
  list_collections: {},
  list_favorite_track_ids: {},
  list_genres: { providerId: "beatport" },
  list_library_albums_for_track: { listingId: "t1" },
  list_library_entity_tracks: { id: "album:1", limit: 200, offset: 0, query: "", sort: "sourceOrder", descending: false, availability: "all", minDuration: null, maxDuration: null, savedOnly: true },
  list_search_sources: {},
  list_track_files_for_recordings: { recordingIds: ["t1"] },
  list_track_info_files: { trackId: "t1" },
  notes_markers: { rows: [{ trackId: "t1", title: "Song", artist: "Band", album: null, albumArtist: null, position: 0 }], playlistId: null },
  list_library_entities: { kind: "artist", query: "", sort: "name", descending: false, limit: 200, offset: 0, artistId: null, artistGrouping: null, source: null, addedFrom: null, year: null },
  list_tracks: { view: "library", collectionId: null },
  playback_command: { command: { type: "pause" } },
  poll_search_source: { searchId: "s", sourceId: "soulseek" },
  remove_from_collection: { collectionId: "c1", trackIds: ["t1"] },
  rename_collection: { collectionId: "c1", name: "New" },
  save_sidebar_layout: { layout: { sections: [], assignments: {}, names: {} } },
  search_albums: { query: "band album", page: 1, candidateOnly: true },
  search_source: { query: "band", sourceIds: ["musicbrainz"], kinds: ["track"], cursor: null, limit: 25, isrc: null, searchId: null, requestId: "r1", exactVideoUrl: false, uploaded: null },
  set_favorite: { track, value: true },
  list_tracks_page: { view: "library", collectionId: null, limit: 200, offset: 0, query: "needle", sortField: "bpm", direction: "asc", minDurationSeconds: null, maxDurationSeconds: 600, availability: null, provider: null, addedFrom: null, hasNote: false },
  list_directory_browser_roots: {},
  list_directory_browser_children: { rootId: "r1", relativePath: "" },
  browse_directory_browser: { rootId: "r1", relativePath: "", offset: 0, limit: 50, query: "", sortField: "name", sortDirection: "asc" },
  notes_get: { args: note },
  notes_list: { args: { kind: "track" } },
  notes_set: { args: { ...note, body: "hello" } },
  notes_delete: { args: note },
  move_playlist_entry: { collectionId: "c1", from: 1, to: 3 },
  search_artists: { query: "band", page: 2, pageSize: 25 },
  get_release_editions: { release, artist, cursor: null },
  get_release_tracks: { release },
  search_playback_history: { options: historyOptions },
  get_radio_stations: {},
  find_candidates: { track, providerIds: ["youtube", "slskd"] },
  find_download_candidates: { track, providerId: "youtube", requestId: "r2" },
  inspect_candidate: { track, candidate: { id: "youtube:abc", provider: "youtube" } },
  cancel_download: { jobId: "j1" },
  retry_download: { jobId: "j1" },
  remove_download_job: { jobId: "j1" },
  search_radio_stations: { query: "jazz", country: null, tag: "jazz", limit: 20 },
};

describe("command to tool table", () => {
  it("only maps to tools that exist in the daemon registry", () => {
    const unknown = Object.entries(COMMAND_TOOLS).filter(([, mapping]) => !registry.has(mapping.tool));
    expect(unknown).toEqual([]);
    expect(Object.values(COMMAND_TOOLS).filter((mapping) => windowOnly.has(mapping.tool))).toEqual([]);
  });

  it("has a recorded UI request for every mapped command", () => {
    const parityMapped = Object.keys(PARITY_UI_REQUESTS).filter((command) => !PARITY_UNSENT.has(command));
    expect(Object.keys(COMMAND_TOOLS).sort()).toEqual([...Object.keys(UI_REQUESTS), ...parityMapped].sort());
  });

  it.each(Object.keys(PARITY_UI_REQUESTS).filter((command) => !PARITY_UNSENT.has(command)))(
    "%s: the request the UI sends satisfies the tool's input schema",
    (command) => {
      const mapping = toolFor(command)!;
      const request = PARITY_UI_REQUESTS[command];
      const sent = withoutNulls(mapping.args ? mapping.args(request) : request);
      expect(violation(sent, registry.get(mapping.tool)!.inputSchema), JSON.stringify(sent)).toBeNull();
    },
  );

  it.each([...PARITY_UNSENT])("%s: is answered in the browser, not sent to a tool", (command) => {
    expect(supportsOnWeb(command)).toBe(true);
    expect(toolFor(command)).toBeUndefined();
  });

  it.each(Object.keys(UI_REQUESTS))("%s: the request the UI sends satisfies the tool's input schema", (command) => {
    const mapping = toolFor(command)!;
    const sent = withoutNulls(mapping.args ? mapping.args(UI_REQUESTS[command]) : UI_REQUESTS[command]);
    expect(violation(sent, registry.get(mapping.tool)!.inputSchema)).toBeNull();
  });

  it("rejects what the schema check should reject (the validator is not vacuous)", () => {
    const schema = registry.get("ui_list_tracks_page")!.inputSchema;
    // view, limit and offset all have defaults now, so an empty request is valid and a wrong type is not.
    expect(violation({}, schema)).toBeNull();
    expect(violation({ view: "library", limit: "many" }, schema)).not.toBeNull();
    expect(violation({ view: "library", limit: 1, offset: 0, bogus: 1 }, schema)).toMatch(/unexpected property/);
    // The automation-shaped tool refuses the UI's filter fields.
    expect(violation(UI_REQUESTS.list_tracks_page, registry.get("list_tracks_page")!.inputSchema)).not.toBeNull();
  });

  it("unwraps the results the UI reads as plain arrays or ids", () => {
    expect(toolFor("get_radio_stations")!.result!({ stations: [{ id: "s" }] })).toEqual([{ id: "s" }]);
    expect(toolFor("search_radio_stations")!.result!({ stations: [], count: 0 })).toEqual([]);
    expect(toolFor("get_release_tracks")!.result!({ tracks: [{ id: "t" }], total: 1 })).toEqual([{ id: "t" }]);
    expect(toolFor("move_playlist_entry")!.result!({ playlistId: "c2", changed: true })).toBe("c2");
    expect(toolFor("move_playlist_entry")!.args).toBeUndefined();
    const history = toolFor("search_playback_history")!.args!(UI_REQUESTS.search_playback_history);
    expect(history.limit).toBe(200);
    expect("availability" in history).toBe(false);
  });

  it("tells the host which playing source a detection setting belongs to", () => {
    const owner = { trackId: "t1", generation: 3, seekSerial: 2 };
    expect(toolFor("set_playing_track_detection_enabled")!.args!({ ...owner, enabled: true })).toEqual({ ...owner, enabled: true });
    expect(toolFor("get_playing_track_detections")!.args!(owner)).toEqual(owner);
    expect(toolFor("get_playing_track_detections")!.args!({ trackId: "t1" })).toEqual({ trackId: "t1" });
  });

  it("sends the download picker's requests as the UI does and reads the candidates from the rows", () => {
    const rows = { items: [{ rank: 1, candidate: { id: "a" } }, { rank: 2, candidate: { id: "b" } }] };
    for (const command of ["find_candidates", "find_download_candidates", "inspect_candidate"]) expect(toolFor(command)!.args, command).toBeUndefined();
    expect(toolFor("find_candidates")!.tool).toBe("search_audio_sources");
    expect(toolFor("find_candidates")!.result!({ items: [{ id: "a" }] })).toEqual([{ id: "a" }]);
    expect(toolFor("find_download_candidates")!.result!(rows)).toEqual([{ id: "a" }, { id: "b" }]);
    expect(toolFor("inspect_candidate")!.result!({ candidate: { id: "c" } })).toEqual({ id: "c" });
    expect(supportsOnWeb("list_jobs")).toBe(true);
  });

  it("keeps write tools out of the read scope and effects honest", () => {
    const writes = ["set_favorite", "create_collection", "rename_collection", "delete_collection", "remove_from_collection", "save_sidebar_layout", "playback_command"];
    for (const name of writes) expect(registry.get(name)!.scope).toBe("control");
    for (const [command, mapping] of Object.entries(COMMAND_TOOLS)) {
      const entry = registry.get(mapping.tool)!;
      if (entry.scope === "read") expect(entry.effects ?? [], command).not.toContain("LibraryWrite");
    }
  });

  it("reports the core-subset commands that still lack a registry tool", () => {
    const missing = missingCoreCommands();
    console.info(`core commands without a web mapping (${missing.length}/${CORE_COMMANDS.length}): ${missing.join(", ")}`);
    expect(missing.every((command) => !supportsOnWeb(command))).toBe(true);
    expect(new Set(CORE_COMMANDS).size).toBe(CORE_COMMANDS.length);
    expect(missing).toEqual([]);
  });

  it("answers open_external_url in the browser, not on the server", () => {
    expect(WEB_LOCAL_COMMANDS).toContain("open_external_url");
    expect(supportsOnWeb("open_external_url")).toBe(true);
    expect(toolFor("open_external_url")).toBeUndefined();
  });

  it("never maps prototype keys", () => {
    expect(supportsOnWeb("constructor")).toBe(false);
    expect(supportsOnWeb("__proto__")).toBe(false);
  });
});


/** The UI's source files (tests, fixtures and typings excluded), as text. */
const uiSources = import.meta.glob(["../**/*.ts", "../**/*.svelte", "!../**/*.test.ts", "!../**/*.fixtures.ts", "!../**/*.d.ts", "!../lib/http-commands*.ts"], {
  query: "?raw",
  import: "default",
  eager: true,
}) as Record<string, string>;

/** Every Tauri command the app registers that the UI names as a string literal (the UI calls a command by literal name). */
function uiCommands(): string[] {
  const start = tauriLib.indexOf("generate_handler![");
  const handlers = new Set([...tauriLib.slice(start, tauriLib.indexOf("]", start)).matchAll(/(?:[\w:]+::)?(\w+)\s*,/g)].map((match) => match[1]));
  const literals = new Set<string>();
  for (const source of Object.values(uiSources)) {
    for (const match of source.matchAll(/["'`]([a-z][a-z0-9]*(?:_[a-z0-9]+)+)["'`]/g)) literals.add(match[1]);
  }
  return [...handlers].filter((name) => literals.has(name)).sort();
}

describe("web parity: every UI command is supported on the web or explicitly desktop-only", () => {
  const commandsOfTheUi = uiCommands();

  it("finds the UI's commands", () => {
    expect(commandsOfTheUi.length).toBeGreaterThan(300);
    expect(commandsOfTheUi).toContain("get_current_track_lyrics");
  });

  it("has no UI command that is neither supported on the web nor listed in DESKTOP_ONLY_COMMANDS", () => {
    const gaps = commandsOfTheUi.filter((command) => !supportsOnWeb(command) && !DESKTOP_ONLY_COMMANDS.includes(command));
    // A new UI command must be mapped in http-commands-parity.ts or declared desktop-only with a reason.
    expect(gaps).toEqual([]);
  });

  it("does not list a supported or unused command as desktop-only", () => {
    const wrong = DESKTOP_ONLY_COMMANDS.filter((command) => supportsOnWeb(command) || !commandsOfTheUi.includes(command));
    expect(wrong).toEqual([]);
    expect(new Set(DESKTOP_ONLY_COMMANDS).size).toBe(DESKTOP_ONLY_COMMANDS.length);
    expect(Object.keys(DESKTOP_ONLY_BY_REASON).length).toBeGreaterThan(3);
  });

  it("does not hide a working server tool behind an empty answer", () => {
    // Read at startup and in Settings; a server's own tool check is not shown there.
    const byChoice = ["check_dependencies"];
    expect(windowOnly).toContain("get_diagnostics");
    expect(Object.keys(WEB_EMPTY_RESULTS).filter((command) => registry.has(command) && !windowOnly.has(command))).toEqual(byChoice);
  });

  it("never answers a desktop-only command with a tool or an empty result", () => {
    for (const command of DESKTOP_ONLY_COMMANDS) {
      expect(toolFor(command), command).toBeUndefined();
      expect(command in WEB_EMPTY_RESULTS, command).toBe(false);
    }
  });
});

describe("web parity adapters", () => {
  it("sends only server identities for album resolution and artist corroboration", () => {
    const track = { id: "listing", localPath: "/private", provenance: { albumBrowseId: "forged" } };
    expect(toolFor("resolve_track_album")!.args!({ track, spotifyOnly: true })).toEqual({ trackId: "listing", track: {}, spotifyOnly: true });
    const seed = { artist, catalog: { externalUrls: ["https://example.test/forged"] } };
    expect(toolFor("catalog_artist_corroborate")!.args!({ seed, provider: "discogs" })).toEqual({ seed: { artist }, provider: "discogs" });
  });

  it("sends a radio song's visible names so the server can look its album up without a stored id", () => {
    const radio = { id: "radio-1", provider: "radio_song", title: "Thick As Thieves", artist: "Natalie Merchant", album: "Ophelia", localPath: "/private", provenance: { x: 1 } };
    const sent = toolFor("resolve_track_album")!.args!({ track: radio, requestId: "r" });
    expect(sent).toEqual({ trackId: "radio-1", track: { provider: "radio_song", title: "Thick As Thieves", artist: "Natalie Merchant", album: "Ophelia" }, requestId: "r" });
    expect(toolFor("get_cached_track_album")!.args!({ track: radio })).toMatchObject({ track: { album: "Ophelia" } });
    expect(JSON.stringify(sent)).not.toContain("private");
    // Name-only artist opening goes through the mapped catalog search tools.
    expect(supportsOnWeb("search_artists")).toBe(true);
    expect(supportsOnWeb("search_source")).toBe(true);
  });

  it("names the shown track for the lyrics tools and drops the app's file path and detection claim", () => {
    const sent = toolFor("get_current_track_lyrics")!.args!(PARITY_UI_REQUESTS.get_current_track_lyrics);
    expect(sent).toEqual({
      visibleTrack: { provider: "musicbrainz", trackId: "t1", trackName: "Song", artistName: "Band", albumName: null, durationSeconds: 200, playbackRange: null, radio: false },
    });
  });

  it("sends the bookmark requests exactly as the UI does", () => {
    for (const command of ["create_track_bookmark", "list_all_track_bookmarks", "assess_download_candidate", "prepare_download_match_identity"]) {
      expect(toolFor(command)!.args, command).toBeUndefined();
    }
    expect(toolFor("list_all_track_bookmarks")!.tool).toBe("list_track_bookmarks");
    expect(toolFor("list_track_bookmarks")!.result!({ items: [{ id: "b" }], total: 1 })).toEqual([{ id: "b" }]);
  });

  it("unwraps results the UI reads as plain values", () => {
    expect(toolFor("add_radio_station")!.result!({ stations: [{ id: "s" }] })).toEqual([{ id: "s" }]);
    expect(toolFor("delete_track_bookmark")!.result!({ id: "b", deleted: true })).toBe(true);
    expect(toolFor("save_connections")!.args).toBeUndefined();
    expect(toolFor("start_slskd_search")!.result!({ searchId: "s1" })).toEqual({ id: "s1" });
    expect(toolFor("get_chart_memberships")!.result!({ memberships: [{ chart: "x" }] })).toEqual([{ chart: "x" }]);
    expect(toolFor("get_local_waveform_analysis")!.result!({ cached: false })).toBeNull();
    expect(toolFor("get_local_waveform_analysis")!.result!({ bins: [1] })).toEqual({ bins: [1] });
    expect(toolFor("start_loudness_analysis")!.result!({ jobId: "j" })).toBe("j");
    expect(toolFor("render_portable_playlist_export")!.result!({ fileName: "p.m3u8", text: "#EXTM3U" })).toBe("#EXTM3U");
  });

  it("sends the UI's own track objects to the playlist tools", () => {
    expect(toolFor("add_to_collection")!.args).toBeUndefined();
    expect(toolFor("append_playlist_entries")!.args).toBeUndefined();
    expect(toolFor("get_song_radio")!.args!(PARITY_UI_REQUESTS.get_song_radio)).toMatchObject({ trackId: "t1", limit: 25 });
    expect(toolFor("get_song_radio")!.args!(PARITY_UI_REQUESTS.get_song_radio)).not.toHaveProperty("persist");
  });

  it("keys directory files by their root-relative path", () => {
    const result = toolFor("browse_directory_browser")!.result!({ files: [{ relativePath: "a.flac" }, { relativePath: "b/c.flac" }] });
    expect(result).toEqual({ files: [{ relativePath: "a.flac", path: "a.flac" }, { relativePath: "b/c.flac", path: "b/c.flac" }] });
  });

  it("reads the connected server notice without comparing the web client version", () => {
    const mapping = toolFor("burrata_update_status")!;
    expect(mapping.tool).toBe("get_app_status");
    expect(mapping.args!({})).toEqual({detail:"summary"});
    const notice = {enabled:true,version:"0.1.69",tag:"v0.1.69"};
    expect(mapping.result!({version:"0.1.68",burrataUpdate:notice})).toEqual(notice);
  });

  it("keeps destructive local-only tools off the web", () => {
    for (const command of ["factory_reset", "reset_application_settings", "clear_playback_history", "restore_backup", "set_network_share"]) {
      expect(supportsOnWeb(command), command).toBe(false);
    }
  });
});


describe("one path: every UI command reaches a shared tool or is desktop-only by nature", () => {
  const ui = uiCommands();
  const nature = ["watches the machine running Burrata (browser companion, playlist folder watcher); the UI asks only when supported", "uses file paths of the machine running Burrata (a web client never holds them)", "opens a provider sign-in window on the machine running Burrata", "native file or folder dialogs", "operating system integration", "test and automation hooks of the desktop app", "desktop remote mode plumbing (a browser is already a remote client)", "destructive or local-only (the server refuses them from the network)"];
  /** Adapters that still reduce a track to its id and so lose a name-only row. The list may only shrink. */
  const LOSSY_ADAPTERS: string[] = [];

  it("counts the commands by path", () => {
    const shared = ui.filter((command) => supportsOnWeb(command));
    const byNature = nature.flatMap((reason) => DESKTOP_ONLY_BY_REASON[reason]);
    const remaining = DESKTOP_ONLY_COMMANDS.filter((command) => !byNature.includes(command) && !(DESKTOP_ONLY_BY_REASON["called through partyTool(), which reaches the tools directly on the web"] ?? []).includes(command));
    console.info(`one-path: ui=${ui.length} shared=${shared.length} desktop-only-by-nature=${byNature.length} remaining=${remaining.length}`);
    console.info("one-path-remaining: " + remaining.join(","));
    expect(shared.length + byNature.length + remaining.length + 5).toBeGreaterThanOrEqual(ui.length);
  });

  it("does not add an adapter that reduces a track to its id", () => {
    const lossy = [...parityRaw.matchAll(/^  (\w+): adapted\([^\n]*idOf\(/gm)].map((match) => match[1]);
    expect(lossy.filter((name) => !LOSSY_ADAPTERS.includes(name))).toEqual([]);
    expect(LOSSY_ADAPTERS.filter((name) => !lossy.includes(name))).toEqual([]);
  });
});

it("unwraps the daemon's relink undo summary", () => {
  const mapping = toolFor("get_relocate_assets_undo")!;
  expect(mapping.result!({ undo: null })).toBeNull();
  expect(mapping.result!({ undo: { movedCount: 2 } })).toEqual({ movedCount: 2 });
});
