/**
 * Dual-path harness: the desktop calls a command with the UI's own arguments; the web and Android client sends the
 * mapped tool's arguments. The two paths must give the service the same information, or the same flow gives a
 * different outcome (a radio song whose album the server never stored, found nowhere by id).
 *
 * `descriptorLoss` checks one UI request: every track it names that the server may not hold must reach the tool with
 * the fields a lookup needs. `compareFlow` runs it over the calls a UI flow made. Reuse it from any flow test:
 * record `[command, args]` pairs from the transport mock, then pass them with the ids the server stores.
 */
import fixtures from "../../crates/burrata-service/data/ui-requests.json";
import { toolFor } from "./http-commands";
import { withoutNulls } from "./http-transport";

export interface DualPathFixture {
  name: "library track" | "catalog-only track" | "radio song" | "local file";
  /** The server holds this listing, so its id alone identifies it. */
  stored: boolean;
  track: Record<string, unknown>;
}

/** One fixture source for both sides: the Rust service test (`crates/burrata-daemon/tests/one_path.rs`) reads the same file. */
export const UI_REQUESTS = fixtures;
export const DUAL_PATH_FIXTURES: readonly DualPathFixture[] = (Object.keys(fixtures.kinds) as (keyof typeof fixtures.kinds)[]).map((key) => ({
  name: fixtures.kinds[key].name as DualPathFixture["name"],
  stored: fixtures.kinds[key].stored,
  track: fixtures.tracks[key] as Record<string, unknown>,
}));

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
