/**
 * Dual-path harness: the desktop calls a command with the UI's own arguments; the web and Android client sends the
 * mapped tool's arguments. The two paths must give the service the same information, or the same flow gives a
 * different outcome (a radio song whose album the server never stored, found nowhere by id).
 *
 * `descriptorLoss` checks one UI request: every track it names that the server may not hold must reach the tool with
 * the fields a lookup needs. `compareFlow` runs it over the calls a UI flow made. Reuse it from any flow test:
 * record `[command, args]` pairs from the transport mock, then pass them with the ids the server stores.
 */
import { toolFor } from "./http-commands";
import { withoutNulls } from "./http-transport";

export interface DualPathFixture {
  name: "library track" | "catalog-only track" | "radio song" | "local file";
  /** The server holds this listing, so its id alone identifies it. */
  stored: boolean;
  track: Record<string, unknown>;
}

export const DUAL_PATH_FIXTURES: readonly DualPathFixture[] = [
  { name: "library track", stored: true, track: { id: "lib-1", provider: "musicbrainz", providerId: "lib-1", title: "Song", artist: "Band", album: "Record", durationSeconds: 200, sourceUrl: "https://example.test/1", provenance: {} } },
  { name: "catalog-only track", stored: false, track: { id: "spotify:cat-1", provider: "spotify", providerId: "cat-1", title: "Catalog Song", artist: "Catalog Band", album: "Catalog Record", durationSeconds: 180, isrc: "USRC17607839", sourceUrl: "https://open.spotify.com/track/cat-1", provenance: {} } },
  { name: "radio song", stored: false, track: { id: "radio_song:abc", provider: "radio_song", providerId: "abc", title: "Thick As Thieves", artist: "Natalie Merchant", album: "Ophelia", sourceUrl: "https://radio.example/live", provenance: { radioMetadata: { stationId: "main" } } } },
  { name: "local file", stored: true, track: { id: "local-1", provider: "local", providerId: "local-1", title: "Local Song", artist: "Local Band", album: "Local Record", localPath: "/music/Local.flac", assetId: "asset-1", localAvailability: "available", sourceUrl: "", provenance: {} } },
];

/** The fields a catalog lookup reads from a track. */
export const DESCRIPTOR_KEYS = ["title", "artist", "album", "durationSeconds", "isrc", "version"] as const;

type Args = Record<string, unknown>;

/** What the HTTP client sends for a UI command, or null when it is not sent to a tool. */
export function httpRequest(command: string, args: Args): { tool: string; args: Args } | null {
  const mapping = toolFor(command);
  return mapping ? { tool: mapping.tool, args: withoutNulls(mapping.args ? mapping.args(args) : args) } : null;
}

function tracksIn(value: unknown, found: Args[] = []): Args[] {
  if (Array.isArray(value)) value.forEach((item) => tracksIn(item, found));
  else if (value && typeof value === "object") {
    const object = value as Args;
    if (typeof object.title === "string" && typeof object.artist === "string") found.push(object);
    else Object.values(object).forEach((item) => tracksIn(item, found));
  }
  return found;
}

/** Descriptor fields of unstored tracks the UI sent that do not reach the tool. Empty when the paths agree. */
export function descriptorLoss(command: string, uiArgs: Args, storedIds: ReadonlySet<string>): string[] {
  const request = httpRequest(command, uiArgs);
  if (!request) return [];
  const sent = JSON.stringify(request.args);
  const loss: string[] = [];
  for (const track of tracksIn(uiArgs)) {
    if (typeof track.id === "string" && storedIds.has(track.id)) continue;
    for (const key of DESCRIPTOR_KEYS) {
      const value = track[key];
      if (value !== undefined && value !== null && value !== "" && !sent.includes(JSON.stringify(value))) loss.push(`${command}: ${String(track.id)} loses ${key}`);
    }
  }
  return loss;
}

/** Run a recorded flow through the HTTP mapping: commands that cannot be sent, and information lost on the way. */
export function compareFlow(calls: readonly (readonly [string, Args | undefined])[], storedIds: ReadonlySet<string>): { unsupported: string[]; lossy: string[] } {
  const unsupported = new Set<string>();
  const lossy: string[] = [];
  for (const [command, args] of calls) {
    if (!toolFor(command)) unsupported.add(command);
    lossy.push(...descriptorLoss(command, args ?? {}, storedIds));
  }
  return { unsupported: [...unsupported], lossy };
}
