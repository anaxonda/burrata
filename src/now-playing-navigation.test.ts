// @ts-nocheck -- reads App.svelte from disk; the node types are not part of the app tsconfig
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

// Source-level guard (the full App integration harness cannot open the real full-screen view): every in-app navigation entry
// that Now Playing, Track info, Lyrics and Queue links use must first leave the full-screen / Now Playing view.
const app = readFileSync(new URL("./App.svelte", import.meta.url), "utf8");
const body = (signature: string) => { const start = app.indexOf(signature); expect(start, signature).toBeGreaterThan(-1); return app.slice(start, app.indexOf("\n  }\n", start)); };

describe("navigation from Now Playing leaves full screen", () => {
  for (const signature of ["async function openTrackAlbum(", "async function discoverArtist(", "async function discoverArtistRef(", "async function openSharedArtistByName(", "async function browseRecordingRelease("]) {
    it(`${signature.trim()} leaves Now Playing first`, () => { expect(body(signature)).toContain("leaveNowPlaying();"); });
  }
  it("route navigation leaves Now Playing, on phone through the player close path", () => {
    expect(body("async function navigate(")).toContain("if (recordRoute) leaveNowPlaying();");
    const leave = body("function leaveNowPlaying()");
    expect(leave).toContain("if (phone) closePhonePlayer(); else showFullNowPlaying = false;");
  });
});
