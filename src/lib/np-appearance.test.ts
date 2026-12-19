import { describe, expect, it } from "vitest";
import { loadNpAppearance, parseArtworkBackground, parseArtworkStyle, recordPlayState } from "./np-appearance";

describe("Now Playing appearance", () => {
  it("defaults to ambient background and square cover", () => {
    expect(loadNpAppearance({ getItem: () => null })).toEqual({ background: "ambient", style: "square" });
    expect(parseArtworkBackground("junk")).toBe("ambient");
    expect(parseArtworkStyle("junk")).toBe("square");
  });
  it("reads saved choices and survives unreadable storage", () => {
    const store: Record<string, string> = { "burrata.np-background.v1": "black", "burrata.np-artwork-style.v1": "record" };
    expect(loadNpAppearance({ getItem: k => store[k] ?? null })).toEqual({ background: "black", style: "record" });
    expect(loadNpAppearance({ getItem: () => { throw new Error("denied"); } })).toEqual({ background: "ambient", style: "square" });
  });
  it("runs the disc only while playing in a visible page", () => {
    expect(recordPlayState(true, false)).toBe("running");
    expect(recordPlayState(false, false)).toBe("paused");
    expect(recordPlayState(true, true)).toBe("paused");
  });
});

import { RECORD_RPM, spinRpm, trackTempo, parseSpinSpeed } from "./np-appearance";
describe("spin speed", () => {
  it("defaults to record speed and falls back when tempo is unknown or weak", () => {
    expect(parseSpinSpeed(null)).toBe("record");
    expect(spinRpm("bar", null)).toBe(RECORD_RPM);
    expect(spinRpm("bar", { bpm: 120, confidence: 0.1 })).toBe(RECORD_RPM);
    expect(spinRpm("record", { bpm: 120 })).toBe(RECORD_RPM);
  });
  it("follows tempo per bar or per beat, preferring the live source", () => {
    expect(spinRpm("bar", { bpm: 120 })).toBe(30);
    expect(spinRpm("beat", { bpm: 120 })).toBe(120);
    expect(trackTempo({ bpm: 100 }, { bpm: 128 })?.bpm).toBe(128);
    expect(trackTempo({ bpm: 100 })?.bpm).toBe(100);
    expect(trackTempo({ bpm: null })).toBeNull();
  });
});

import { driftSeconds, parseBackgroundMovement, parseBeatStrength, pulseLimits, pulseEveryBeats } from "./np-appearance";
describe("background movement and beat settings", () => {
  it("defaults to slow drift and is still when asked or when reduce-motion is on", () => {
    expect(parseBackgroundMovement(undefined)).toBe("drift");
    expect(driftSeconds("drift", false)).toBeGreaterThan(driftSeconds("lively", false));
    expect(driftSeconds("still", false)).toBe(0);
    expect(driftSeconds("lively", true)).toBe(0);
  });
  it("beat effects default to off, stay small, and halve subtle pulses only above 180 BPM", () => {
    expect(parseBeatStrength(null)).toBe("off");
    expect(pulseLimits("off", false)).toEqual({ scale: 0, opacity: 0 });
    expect(pulseLimits("strong", true)).toEqual({ scale: 0, opacity: 0 });
    expect(pulseLimits("strong", false).scale).toBeLessThanOrEqual(0.04);
    expect(pulseEveryBeats("subtle", 170)).toBe(1);
    expect(pulseEveryBeats("subtle", 200)).toBe(2);
    expect(pulseEveryBeats("strong", 200)).toBe(1);
  });
});

import { sideBySideActive, parseSideBySide } from "./np-appearance";
describe("side-by-side lyrics", () => {
  it("is off by default and needs a wide desktop window", () => {
    expect(parseSideBySide(null)).toBe(false);
    expect(sideBySideActive(true, false, 1640)).toBe(true);
    expect(sideBySideActive(true, false, 1280)).toBe(true);
    expect(sideBySideActive(true, false, 900)).toBe(false);
    expect(sideBySideActive(true, true, 1640)).toBe(false);
    expect(sideBySideActive(false, false, 1640)).toBe(false);
  });
});
