/**
 * Dual-path check, HTTP side. `crates/burrata-service/data/ui-requests.json`
 * holds the arguments the UI sends to each desktop command, for a library
 * track, a catalog-only track, a radio song and a local file. The same file
 * drives `crates/burrata-daemon/tests/one_path.rs`, which sends those requests
 * through the HTTP route and through the in-process call the desktop makes,
 * and compares the outcome. Here: the web transport must reach the same tool
 * with the arguments unchanged (nulls dropped, as for every call).
 */
import fixtures from "../../crates/burrata-service/data/ui-requests.json";
import { describe, expect, it } from "vitest";
import { toolFor } from "./http-commands";


type Case = { tool: string; perTrack: boolean; args: Record<string, unknown> };
const expand = (value: unknown, track: unknown): unknown => {
  if (value === "$track") return track;
  if (value === "$candidate") return fixtures.candidate;
  if (value === "$playlist") return "c1";
  if (Array.isArray(value)) return value.map((item) => expand(item, track));
  if (value && typeof value === "object") return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, expand(item, track)]));
  return value;
};

describe("one code path: the web transport passes the UI's arguments through", () => {
  const cases = Object.entries(fixtures.commands as Record<string, Case>).flatMap(([command, entry]) =>
    (entry.perTrack ? Object.entries(fixtures.tracks) : [["-", null]]).map(([kind, track]) => ({ command, kind, entry, request: expand(entry.args, track) as Record<string, unknown> })),
  );
  it.each(cases)("$command ($kind)", ({ command, entry, request }) => {
    const mapping = toolFor(command)!;
    expect(mapping.tool).toBe(entry.tool);
    expect(mapping.shape).not.toBe("adapted");
    expect(mapping.args, "the request is sent as is").toBeUndefined();
  });
});
