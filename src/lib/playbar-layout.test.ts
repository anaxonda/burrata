import { expect, it } from "vitest";
// @ts-expect-error Node built-ins are available to Vitest, not to the app's types.
import { readFileSync } from "node:fs";
import { miniProgress, miniProgressTransform, playbarInline, playbarInOverflow, playbarTier, type PlaybarControl } from "./playbar-layout";

const all: PlaybarControl[] = ["shuffle","autoplayRadio","previous","playPause","next","repeat","waveform","display","fullscreen","heart","queue","volume","lyrics","info"];

it("maps widths to tiers and treats unmeasured widths as wide", () => {
  for (const [width, tier] of [[0,"wide"],[NaN,"wide"],[1400,"wide"],[900,"wide"],[899,"medium"],[630,"medium"],[560,"medium"],[559,"narrow"],[320,"narrow"]] as const) expect(playbarTier(width)).toBe(tier);
});
it("keeps every control inline at wide widths", () => {
  expect(all.every(c => playbarInline("wide", c))).toBe(true);
});
it("keeps transport, full-screen, heart and queue inline at medium widths (tablets) and moves the rest to overflow", () => {
  expect(all.filter(c => playbarInline("medium", c))).toEqual(["previous","playPause","next","fullscreen","heart","queue"]);
  expect(playbarInOverflow("medium", "volume")).toBe(true);
  expect(playbarInOverflow("medium", "shuffle")).toBe(true);
});
it("keeps only play/pause and next inline at narrow widths", () => {
  expect(all.filter(c => playbarInline("narrow", c))).toEqual(["playPause","next"]);
  expect(all.filter(c => playbarInOverflow("narrow", c)).length).toBe(all.length - 2);
});
it("never loses a control: inline and overflow partition the set in every tier", () => {
  for (const tier of ["wide","medium","narrow"] as const) for (const c of all) expect(playbarInline(tier, c)).not.toBe(playbarInOverflow(tier, c));
});

it("bounds the phone mini-player line and clears it for an unknown duration", () => {
  expect(miniProgress(30, 120)).toBe(25);
  expect(miniProgress(121, 120)).toBe(100);
  expect(miniProgress(-1, 120)).toBe(0);
  expect(miniProgress(30, 0)).toBe(0);
  expect(miniProgress(NaN, 120)).toBe(0);
});

it("moves the mini progress bar in whole device pixels", () => {
  expect(miniProgressTransform(0, 200, 1000)).toBe("scaleX(0)");
  expect(miniProgressTransform(100, 200, 1000)).toBe("scaleX(0.5)");
  expect(miniProgressTransform(300, 200, 1000)).toBe("scaleX(1)");
  expect(miniProgressTransform(5, 0, 1000)).toBe("scaleX(0)");
  // Ten reports a second for ten seconds of a 200 s track on a 1000 px bar: 50 px, so about 50 redraws and not 600.
  const drawn = new Set(Array.from({ length: 101 }, (_, i) => miniProgressTransform(20 + i / 10, 200, 1000)));
  expect(drawn.size).toBe(51);
});

it("gives neither mini progress bar a transition that every position report restarts", () => {
  for (const file of ["src/phone-layout.css", "src/PartyGuest.svelte"]) {
    const rules = readFileSync(file, "utf8").match(/^.*\.mini-progress > span \{[^}]*\}/gm) ?? [];
    expect(rules, file).toHaveLength(1);
    expect(rules[0], file).not.toMatch(/transition|animation/);
  }
});
