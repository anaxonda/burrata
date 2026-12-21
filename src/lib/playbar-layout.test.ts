import { expect, it } from "vitest";
import { miniProgress, playbarInline, playbarInOverflow, playbarTier, type PlaybarControl } from "./playbar-layout";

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
