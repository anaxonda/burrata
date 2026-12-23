import { describe, expect, it } from "vitest";
import { gridTempo, listTempo, loadPlayerTempos, rememberPlayerTempo, PLAYER_TEMPO_KEY } from "./preferred-tempo";
import type { Track } from "./types";

const grid = (bpm: number, extra: Record<string, unknown> = {}) => ({ bpmAnalysis: { bpm, confidence: 0.9, beatGrid: { firstBeatMs: 0, beatsPerBar: 4, sections: [{ startMs: 0, bpm }] }, ...extra } });
const track = (bpm: number, provenance: unknown = {}) => ({ id: "a", bpm, provenance }) as unknown as Track;
const store = () => { const map = new Map<string, string>(); return { map, getItem: (k: string) => map.get(k) ?? null, setItem: (k: string, v: string) => void map.set(k, v) }; };

describe("list tempo", () => {
  it("shows the player's value instead of an older estimate, and keeps it across restarts", () => {
    const storage = store();
    const known = rememberPlayerTempo({}, "a", 125, storage);
    expect(rememberPlayerTempo(known, "a", 125, storage)).toBe(known);
    expect(listTempo(track(62.4), true, loadPlayerTempos(storage))).toEqual({ bpm: 125, estimated: true });
    expect(storage.map.has(PLAYER_TEMPO_KEY)).toBe(true);
  });
  it("prefers the saved grid, with the person's correction, over the estimate", () => {
    expect(listTempo(track(62, grid(125)), true, {})?.bpm).toBe(125);
    const corrected = grid(125, { beatCorrection: { referenceMs: 0, periodMs: 960 } });
    expect(gridTempo(corrected)).toBeCloseTo(62.5);
    expect(listTempo(track(125, corrected), true, {})?.bpm).toBeCloseTo(62.5);
  });
  it("leaves a file tag or typed value alone", () => {
    expect(listTempo(track(62, grid(125)), false, { a: 125 })).toEqual({ bpm: 62, estimated: false });
  });
  it("survives unreadable storage", () => {
    expect(loadPlayerTempos({ getItem: () => "{nope" })).toEqual({});
  });
});
