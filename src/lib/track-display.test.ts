import { describe, expect, it } from "vitest";
import { displayAlbum, sharedTrackContextName } from "./track-display";
import type { Track } from "./types";

const base: Track = { id: "a", provider: "library", providerId: "a", sourceUrl: "", artist: "Yo-Yo Ma", title: "Prélude", favorite: false, provenance: {} };

describe("displayAlbum", () => {
  it("hides missing and placeholder album names", () => {
    for (const value of [null, undefined, "", "  ", "[Unknown Album]", "Unknown Album", "unknown", "<Unknown>", "(No Album)"]) {
      expect(displayAlbum(value)).toBeNull();
    }
  });
  it("keeps real album names, trimmed", () => {
    expect(displayAlbum(" Six Suites for Unaccompanied Cello ")).toBe("Six Suites for Unaccompanied Cello");
    expect(displayAlbum("Unknown Pleasures")).toBe("Unknown Pleasures");
  });
});

describe("sharedTrackContextName", () => {
  it("names the shared album, then the shared artist, and ignores placeholder albums", () => {
    expect(sharedTrackContextName([{ ...base, album: "Suites" }, { ...base, id: "b", album: "suites" }])).toBe("Suites");
    expect(sharedTrackContextName([{ ...base, album: "[Unknown Album]" }, { ...base, id: "b", album: "Other" }])).toBe("Yo-Yo Ma");
    expect(sharedTrackContextName([base, { ...base, id: "b", artist: "Someone" }])).toBeNull();
    expect(sharedTrackContextName([])).toBeNull();
  });
});
