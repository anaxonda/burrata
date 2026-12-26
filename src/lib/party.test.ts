import { describe, expect, it } from "vitest";
import { addBlockedReason, isKioskHash, limitText, partyCodeFromHash, skipText, trackLine, waitText } from "./party";

describe("party helpers", () => {
  it("words the limits the way guests see them", () => {
    expect(limitText({ queued: 2, limit: 3 })).toBe("2 of 3 queued");
    expect(waitText(12)).toBe("You can add again in 12 s");
    expect(waitText(0)).toBeNull();
    expect(skipText({ votes: 3, needed: 5 })).toBe("3 of 5 want to skip");
  });
  it("tells why adding is blocked: the queue limit first, then the wait", () => {
    const you = { name: "Ann", queued: 3, limit: 3, nextAddInSeconds: 5, canAdd: false, reason: null, votedToSkip: false };
    expect(addBlockedReason(you, 5)).toContain("3 of 3 queued");
    expect(addBlockedReason({ ...you, queued: 1 }, 5)).toBe("You can add again in 5 s");
    expect(addBlockedReason({ ...you, queued: 1 }, 0)).toBeNull();
    expect(addBlockedReason(undefined, 0)).toBeNull();
  });
  it("reads party and kiosk hashes", () => {
    expect(partyCodeFromHash("#party=ABCD1234")).toBe("ABCD1234");
    expect(partyCodeFromHash("#pair=X")).toBeNull();
    expect(isKioskHash("#kiosk")).toBe(true);
    expect(isKioskHash("#party=A")).toBe(false);
  });
  it("shows title and artist", () => {
    expect(trackLine({ id: "1", title: "Song", artist: "Band" })).toBe("Song · Band");
    expect(trackLine({ id: "1" })).toBe("Unknown");
  });
});

describe("what a party shares, in words", () => {
  it("names exactly what is shared", async () => {
    const { sharingText } = await import("./party");
    expect(sharingText(undefined)).toBe("Online search only");
    expect(sharingText({ savedMusic: false, playlists: 0 })).toBe("Online search only");
    expect(sharingText({ savedMusic: false, playlists: 3 })).toBe("Online search and 3 playlists");
    expect(sharingText({ savedMusic: true, playlists: 1 })).toBe("Online search, saved music and 1 playlist");
    expect(sharingText({ savedMusic: false, playlists: "all" })).toBe("Online search and all playlists");
    expect(sharingText({ savedMusic: true, playlists: "all" })).toBe("Online search and your library");
  });
});
