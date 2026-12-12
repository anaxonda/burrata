import { describe, expect, it } from "vitest";
import { compareFlow, descriptorLoss, DUAL_PATH_FIXTURES, httpRequest } from "./dual-path";
import { PARITY_UI_REQUESTS, PARITY_UNSENT } from "./http-commands-parity.fixtures";

/** Commands whose HTTP adapter still sends only a track id; owned by the one-path batches that remove them. */
const KNOWN_LOSSY = new Set(["enrich_search_result", "set_disposition", "get_saved_track_detections", "assess_download_candidate", "create_track_bookmark", "list_track_bookmarks", "get_song_radio", "resolve_portable_playback_candidate", "prepare_download_match_identity",
  // Id-only adapters found by this harness: batch lists of tracks the server must already hold.
  "add_to_collection", "append_playlist_entries", "queue_download_watch", "save_library_album", "save_library_tracks", "prepare_search_result_sources"]);

function withTrack(value: unknown, track: Record<string, unknown>): unknown {
  if (Array.isArray(value)) return value.map((item) => withTrack(item, track));
  if (value && typeof value === "object") {
    const object = value as Record<string, unknown>;
    if (typeof object.title === "string" && typeof object.artist === "string" && object.sourceUrl !== undefined) return { ...track };
    return Object.fromEntries(Object.entries(object).map(([key, item]) => [key, withTrack(item, track)]));
  }
  return value;
}

describe.each(DUAL_PATH_FIXTURES)("dual path: $name", (fixture) => {
  const stored = new Set(fixture.stored ? [String(fixture.track.id)] : []);
  const commands = Object.keys(PARITY_UI_REQUESTS).filter((command) => !PARITY_UNSENT.has(command) && JSON.stringify(PARITY_UI_REQUESTS[command]).includes('"sourceUrl"'));

  it("sends every command that names the track with what the service needs to find it", () => {
    const lossy = commands.flatMap((command) => descriptorLoss(command, withTrack(PARITY_UI_REQUESTS[command], fixture.track) as Record<string, unknown>, stored));
    const unexpected = lossy.filter((entry) => !KNOWN_LOSSY.has(entry.split(":")[0]));
    expect(unexpected).toEqual([]);
  });

  it("covers the album, artist and metadata lookups", () => {
    for (const command of ["resolve_track_album", "get_cached_track_album", "resolve_recording_metadata", "verify_spotify_album_membership"]) {
      const request = httpRequest(command, withTrack(PARITY_UI_REQUESTS[command], fixture.track) as Record<string, unknown>)!;
      expect(request.args.trackId, command).toBe(fixture.track.id);
      expect(request.args.track, command).toMatchObject({ title: fixture.track.title, artist: fixture.track.artist });
    }
  });
});

describe("compareFlow", () => {
  it("reports an unsent command and a track whose names are dropped", () => {
    const radio = DUAL_PATH_FIXTURES[2].track;
    const result = compareFlow([["resolve_track_album", { track: radio }], ["open_in_file_manager", {}], ["set_disposition", { track: radio, value: "shortlist" }]], new Set());
    expect(result.unsupported).toEqual(["open_in_file_manager"]);
    expect(result.lossy.some((entry) => entry.startsWith("set_disposition"))).toBe(true);
    expect(result.lossy.some((entry) => entry.startsWith("resolve_track_album"))).toBe(false);
  });
});
