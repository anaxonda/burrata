// @ts-nocheck -- reads a source file as text
import { describe, expect, it } from "vitest";
import app from "./App.svelte?raw";

describe("mini player artwork for a radio station", () => {
  it("uses the station artwork before any track cover, and the station logo (initials at worst) instead of the note glyph", () => {
    const art = app.slice(app.indexOf("{#snippet miniArt()}"), app.indexOf("{/snippet}", app.indexOf("{#snippet miniArt()}")));
    expect(art.indexOf("segmentDisplayArtwork")).toBeGreaterThanOrEqual(0);
    expect(art.indexOf("radioStationCover")).toBeGreaterThan(art.indexOf("segmentDisplayArtwork"));
    expect(art.indexOf("radioStationCover")).toBeLessThan(art.indexOf("playingDisplayCover"));
    expect(art).toContain("<StationLogo stationId={playingRadioStation.id}");
    expect(art.indexOf("<StationLogo")).toBeLessThan(art.lastIndexOf("♫"));
  });
});

describe("playback bar sharing chip", () => {
  it("opens the party screen while a party runs and Devices & Sharing otherwise", () => {
    expect(app).toMatch(/onOpen=\{\(\) => \{ if \(sharing === "party"\) window\.dispatchEvent\(new CustomEvent\("burrata:open-kiosk"\)\); else openShareSettings\(\); \}\}/);
  });
});
