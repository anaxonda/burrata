import { describe, expect, it } from "vitest";
import { playlistOrigin, rememberRemoteOrigins } from "./playlist-origin";
import type { Track } from "./types";

const track = (entry: string | null): Track => ({ id: "youtube:x", provider: "youtube", title: "Goose", artist: "Yogi", provenance: entry ? { remoteEntryId: entry } : {} }) as Track;
const origin = { provider: "youtube" as const, url: "https://www.youtube.com/playlist?list=PL1", name: "Yust Go Nuts at Christmas" };

describe("playlistOrigin", () => {
  it("names own playlists without a service", () => {
    expect(playlistOrigin({ playlistId: "p", track: track(null), remote: new Map(), playlists: [{ id: "p", name: "Road trip" }] }))
      .toEqual({ name: "Road trip", service: null, target: { kind: "library", id: "p" } });
  });
  it("belongs to the playlist row, not the song, and can be forgotten", () => {
    const known = rememberRemoteOrigins(new Map(), [track("PL1_1")], origin);
    const lookup = (entry: string | null, remote = known) => playlistOrigin({ playlistId: null, track: track(entry), remote, playlists: [] });
    expect(lookup("PL1_1")?.name).toBe("Yust Go Nuts at Christmas");
    expect(lookup("PL1_1")?.service).toBe("YouTube");
    expect(lookup(null)).toBeNull();
    expect(lookup("PL2_4")).toBeNull();
    expect(lookup("PL1_1", rememberRemoteOrigins(known, [track("PL1_1")], null))).toBeNull();
  });
});
