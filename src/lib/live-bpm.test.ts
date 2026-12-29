import { describe, expect, it } from "vitest";
import { tempoPair, pairLabel, isCurrentLiveBpmEstimate, isCurrentLiveKeyEstimate, liveBpmLabel, bpmAlternativeHint, bpmNumber } from "./live-bpm";
import type { LiveBpmEstimate, LiveKeyEstimate } from "./types";

const owner = { generation: 8, seekSerial: 3, trackId: "song-a" };
const estimate: LiveBpmEstimate = { ...owner, bpm: 123.4, confidence: 0.82, relatedTempoAlternativeBpm: 61.7, windowSeconds: 8 };

describe("live BPM response ownership", () => {
  it("accepts only a finite native estimate for the current generation, seek, and track", () => {
    expect(isCurrentLiveBpmEstimate(estimate, owner)).toBe(true);
    expect(isCurrentLiveBpmEstimate({ ...estimate, generation: 7 }, owner)).toBe(false);
    expect(isCurrentLiveBpmEstimate({ ...estimate, seekSerial: 2 }, owner)).toBe(false);
    expect(isCurrentLiveBpmEstimate({ ...estimate, trackId: "song-b" }, owner)).toBe(false);
    expect(isCurrentLiveBpmEstimate({ ...estimate, bpm: Number.NaN }, owner)).toBe(false);
    expect(isCurrentLiveBpmEstimate({ ...estimate, confidence: 1.2 }, owner)).toBe(false);
  });
});

describe("live key response ownership", () => {
  const keyEstimate: LiveKeyEstimate = { ...owner, key: "Am", profileFit: 0.34, profileMargin: 0.08, windowSeconds: 12 };
  it("accepts only a qualified key for the exact generation, seek and track", () => {
    expect(isCurrentLiveKeyEstimate(keyEstimate, owner)).toBe(true);
    expect(isCurrentLiveKeyEstimate({ ...keyEstimate, generation: 7 }, owner)).toBe(false);
    expect(isCurrentLiveKeyEstimate({ ...keyEstimate, seekSerial: 2 }, owner)).toBe(false);
    expect(isCurrentLiveKeyEstimate({ ...keyEstimate, trackId: "song-b" }, owner)).toBe(false);
    expect(isCurrentLiveKeyEstimate({ ...keyEstimate, key: "H" }, owner)).toBe(false);
    expect(isCurrentLiveKeyEstimate({ ...keyEstimate, profileFit: 0.1 }, owner)).toBe(false);
    expect(isCurrentLiveKeyEstimate({ ...keyEstimate, profileMargin: Number.NaN }, owner)).toBe(false);
    expect(isCurrentLiveKeyEstimate({ ...keyEstimate, windowSeconds: 13 }, owner)).toBe(false);
  });
});

describe("live BPM presentation", () => {
  it("shows supported octave alternatives in ascending order without a strength percentage", () => {
    expect(liveBpmLabel({bpm:172,relatedTempoAlternativeBpm:86})).toBe("172 BPM");
    expect(liveBpmLabel({bpm:86,relatedTempoAlternativeBpm:172,confidence:.3})).toBe("≈86 BPM");
    expect(liveBpmLabel({bpm:84.6,relatedTempoAlternativeBpm:null})).toBe("85 BPM");
    expect(liveBpmLabel({bpm:84.6},{precise:true})).toBe("84.6 BPM");
    expect(bpmAlternativeHint({bpm:86,relatedTempoAlternativeBpm:172})).toContain("172 BPM");
    expect(liveBpmLabel({bpm:86,relatedTempoAlternativeBpm:NaN})).toBe("86 BPM");
    expect(liveBpmLabel({bpm:86,relatedTempoAlternativeBpm:92})).toBe("86 BPM");
  });
});

describe("shown tempo number", () => {
  it("is never the raw float", () => {
    expect(bpmNumber(119.99385593061558)).toBe("120");
    expect(bpmNumber(100.00089280149002, true)).toBe("100.0");
    expect(bpmNumber(121.46, true)).toBe("121.5");
    expect(bpmNumber(120, true)).toBe("120");
    expect(liveBpmLabel({ bpm: 119.99385593061558 })).toBe("120 BPM");
  });
});

it("holds the detected octave through dropouts and rounds from the beat rate", () => {
  expect(pairLabel(tempoPair(146.2, { relatedTempoAlternativeBpm: 73.6 })!)).toBe("146 / 73 BPM");
  expect(pairLabel(tempoPair(73)!, true)).toBe("73 / 146");
  expect(tempoPair(100)).toBeNull();
  expect(tempoPair(100, { relatedTempoAlternativeBpm: 150 })).toBeNull();
  const pair = tempoPair(100, { relatedTempoAlternativeBpm: 200 });
  expect(tempoPair(101, null, pair)?.other).toBe(202);
  expect(tempoPair(119.9, null, tempoPair(120.1))?.other).toBe(59.95);
  expect(tempoPair(90, null, pair)).toBeNull();
});
