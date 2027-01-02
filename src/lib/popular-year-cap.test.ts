import { expect, it } from "vitest";
import { defaultPopularFilters, periodLabel, popularArgs, thisYear } from "./popular-albums";

it("never asks for years after this one, and still names the running decade", () => {
  expect(popularArgs(defaultPopularFilters(), 0).toYear).toBe(Math.min(2029, thisYear()));
  expect(periodLabel({ ...defaultPopularFilters(), toYear: thisYear() })).toBe("2020s");
});
