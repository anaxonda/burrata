import { expect, it } from "vitest";
import { shortPlayTime } from "./play-time";

const now = new Date(2027, 0, 2, 12);

it("says the hour, without the year, for a play of the last twelve months", () => {
  const label = shortPlayTime(new Date(2026, 11, 31, 23, 28).toISOString(), now);
  expect(label).toMatch(/\d{1,2}:28/);
  expect(label).not.toContain("2026");
});

it("says date and year, without an hour, for an older play", () => {
  const label = shortPlayTime(new Date(2025, 11, 31, 23, 28).toISOString(), now);
  expect(label).toContain("2025");
  expect(label).toContain("31");
  expect(label).not.toContain(":");
});
