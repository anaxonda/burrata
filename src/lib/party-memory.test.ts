import { describe, expect, it, vi } from "vitest";

import replay from "../../crates/burrata-daemon/tests/party-replay.json";
import { lastParty, partyPlaylistText, rememberParty } from "./party";
describe("the party remembers", () => {
  it("writes a playlist file naming who added each track", () => {
    const text = partyPlaylistText({ name: "Lena's party", date: "2026-12-13", tracks: [{ id: "1", title: "Song", artist: "Band", addedBy: "Maria" }, { id: "2", title: "Other", artist: "", addedBy: null }] });
    expect(text).toContain("#PLAYLIST:Lena's party 2026-12-13");
    expect(text).toContain("#EXTINF:-1,Band - Song (added by Maria)");
    expect(text).toContain("#EXTINF:-1,Other\n");
  });
  it("exports both public plays after the guest who queued them is blocked", () => {
    const text = partyPlaylistText({ name: "Party", date: "2026-12-13", tracks: replay });
    expect(text.split("\n").slice(2)).toEqual([
      "#EXTINF:-1,Public artist - Public title (added by Ann)",
      "#EXTINF:-1,Public artist - Public title (added by Ann)",
      "",
    ]);
  });
  it("keeps the last party's tracks only when there are some", () => {
    const mem = new Map<string, string>();
    vi.stubGlobal("localStorage", { getItem: (k: string) => mem.get(k) ?? null, setItem: (k: string, v: string) => mem.set(k, v), removeItem: (k: string) => mem.delete(k) });
    rememberParty("X", []);
    expect(lastParty()).toBeNull();
    rememberParty("X", [{ id: "1", title: "S", artist: "A", addedBy: null }]);
    expect(lastParty()?.tracks).toHaveLength(1);
    vi.unstubAllGlobals();
  });
});
