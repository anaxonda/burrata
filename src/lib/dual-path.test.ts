import { describe, expect, it } from "vitest";
import { compareFlow, descriptorLoss, DUAL_PATH_FIXTURES, httpRequest, UI_REQUESTS } from "./dual-path";
import { toolFor } from "./http-commands";
import { PARITY_UI_REQUESTS, PARITY_UNSENT } from "./http-commands-parity.fixtures";

/** Commands whose HTTP adapter still sends only a track id; owned by the one-path batches that remove them. */
const KNOWN_LOSSY = new Set([
  // Id-only adapters found by this harness: batch lists of tracks the server must already hold.
  "prepare_search_result_sources"]);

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
    const result = compareFlow([["resolve_track_album", { track: radio }], ["open_in_file_manager", {}], ["prepare_search_result_sources", { tracks: [radio] }]], new Set());
    expect(result.unsupported).toEqual(["open_in_file_manager"]);
    expect(result.lossy.some((entry) => entry.startsWith("prepare_search_result_sources"))).toBe(true);
    expect(result.lossy.some((entry) => entry.startsWith("resolve_track_album"))).toBe(false);
  });
});

describe("flow: radio recognition on a phone", () => {
  it("reaches the shared tools with the station and the setting intact", () => {
    const flow: Array<[string, Record<string, unknown>]> = [
      ["get_release_setup", {}],
      ["set_radio_recognition", { enabled: true }],
      ["get_radio_history_setting", {}],
      ["set_radio_history_setting", { enabled: false }],
      ["poll_radio_station", { stationId: "mansionnet", recognize: true }],
      ["identify_radio_station", { stationId: "mansionnet", captureId: "c1c1c1c1-c1c1-4c1c-81c1-c1c1c1c1c1c1" }],
    ];
    const result = compareFlow(flow, new Set());
    expect(result.unsupported).toEqual([]);
    expect(result.lossy).toEqual([]);
    expect(httpRequest("poll_radio_station", { stationId: "mansionnet", recognize: true })?.args).toEqual({ stationId: "mansionnet", recognize: true });
    expect(httpRequest("set_radio_recognition", { enabled: false })?.args).toEqual({ enabled: false });
  });
});

/** The requests in `ui-requests.json` (shared with the Rust service test) reach the tool unchanged, for every track kind. */
type Case = { tool: string; perTrack: boolean; args: Record<string, unknown> };
const expand = (value: unknown, track: unknown): unknown => {
  if (value === "$track") return track;
  if (value === "$candidate") return UI_REQUESTS.candidate;
  if (value === "$playlist") return "c1";
  if (Array.isArray(value)) return value.map((item) => expand(item, track));
  if (value && typeof value === "object") return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, expand(item, track)]));
  return value;
};
describe("one code path: the web transport passes the UI's arguments through", () => {
  const cases = Object.entries(UI_REQUESTS.commands as unknown as Record<string, Case>).flatMap(([command, entry]) =>
    (entry.perTrack ? DUAL_PATH_FIXTURES.map((fixture) => [fixture.name, fixture.track] as const) : [["-", null] as const]).map(([kind, track]) => ({ command, kind, entry, request: expand(entry.args, track) as Record<string, unknown> })),
  );
  it.each(cases)("$command ($kind)", ({ command, entry, request }) => {
    const mapping = toolFor(command)!;
    expect(mapping.tool).toBe(entry.tool);
    expect(mapping.shape).not.toBe("adapted");
    expect(mapping.args, "the request is sent as is").toBeUndefined();
    expect(descriptorLoss(command, request, new Set())).toEqual([]);
  });
});
