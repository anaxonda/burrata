import { expect, it } from "vitest";
import countrySlugs from "../../crates/burrata-service/data/regional-song-chart-countries.json";
import { chartSourceUrl, isRegionalChart } from "./regional-song-chart";
import type { RegionalChart } from "./regional-song-chart-types";

it("accepts only canonical Shazam sources for the selected country and world", () => {
  const chile = "https://www.shazam.com/charts/top-200/chile";
  expect(chartSourceUrl(chile, "CL")).toBe(chile);
  expect(chartSourceUrl("https://www.shazam.com/charts/top-200/world", "world")).toContain("/world");
  expect(chartSourceUrl(chile, "AR")).toBeUndefined();
  expect(chartSourceUrl(`${chile}?redirect=1`, "CL")).toBeUndefined();
  expect(chartSourceUrl("https://www.shazam.com@elsewhere.test/charts/top-200/chile", "CL")).toBeUndefined();
});

it("accepts every shared country chart URL and rejects double-encoded Türkiye", () => {
  const source = "https://www.shazam.com/charts/top-200/";
  expect(Object.keys(countrySlugs)).toHaveLength(70);
  for (const [country, slug] of Object.entries(countrySlugs)) {
    expect(chartSourceUrl(`${source}${slug}`, country), country).toBe(`${source}${slug}`);
  }
  expect(chartSourceUrl(`${source}t%C3%BCrkiye`, "TR")).toBe(`${source}t%C3%BCrkiye`);
  expect(chartSourceUrl(`${source}t%25C3%25BCrkiye`, "TR")).toBeUndefined();
});

it("rejects incomplete charts and unsafe comparison claims", () => {
  const valid: RegionalChart = {
    countryCode: "CL", asOf: "2026-12-30", windowDays: 7, countryUrl: "", worldUrl: "",
    entries: Array.from({ length: 200 }, (_, index) => ({
      rank: index + 1, artist: "Fixture Artist", title: `Fixture ${index + 1}`,
      comparison: "unmatched", worldRank: null,
    })),
  };
  expect(isRegionalChart(valid, "CL")).toBe(true);
  expect(isRegionalChart(valid, "AR")).toBe(false);
  expect(isRegionalChart({ ...valid, asOf: "2026-02-30" }, "CL")).toBe(false);
  expect(isRegionalChart({ ...valid, entries: valid.entries.slice(1) }, "CL")).toBe(false);
  expect(isRegionalChart({ ...valid, entries: [{ ...valid.entries[0]!, worldRank: 15 }, ...valid.entries.slice(1)] }, "CL")).toBe(false);
});
