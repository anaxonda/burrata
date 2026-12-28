import { expect, it } from "vitest";
import { radioRecordingKey, radioSongPosition } from "./radio-lyrics";

it("follows the station's speed and lets a correction glide", () => {
  const clock = { position: 100, songSeconds: 30, speed: 1.018, easeSeconds: 0.2, easeOver: 5 };
  expect(radioSongPosition(clock, 100)).toBeCloseTo(30.2);
  expect(radioSongPosition(clock, 105)).toBeCloseTo(30 + 5 * 1.018);
  expect(radioSongPosition(clock, 140)).toBeCloseTo(30 + 40 * 1.018);
});

it("names a recording only with its length", () => {
  const radio = { artist: "A", title: "B", durationSeconds: null, clock: null };
  expect(radioRecordingKey(radio)).toBe("");
  expect(radioRecordingKey({ ...radio, durationSeconds: 200 })).not.toBe("");
  expect(radioRecordingKey(undefined)).toBe("");
});
