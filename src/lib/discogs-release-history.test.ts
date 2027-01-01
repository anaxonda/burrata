import { describe, expect, it } from "vitest";
import {
  discogsHistoryMaster, readDiscogsHistoryPage, summarizeDiscogsHistory, type DiscogsHistoryVersion,
} from "./discogs-release-history";

const item = (id: string, fields: Partial<DiscogsHistoryVersion> = {}): DiscogsHistoryVersion => ({
  id, title: `Version ${id}`, sourceUrl: `https://www.discogs.com/release/${id}`,
  year: 1975, market: "UK", label: "Example", catalogNumber: "EX-1", format: "Vinyl", ...fields,
});

describe("Discogs history identities and summary", () => {
  it("requires the exact URL of the Discogs master, independent of artist credits", () => {
    const release = { provider: "discogs" as const, id: "18" };
    const canonical = "https://www.discogs.com/master/18";
    expect(discogsHistoryMaster({ release, sourceUrl: canonical })).toEqual({ masterId: "18", sourceUrl: canonical });
    for (const sourceUrl of [
      "http://www.discogs.com/master/18", "https://www.discogs.com/release/18", "https://www.discogs.com/master/180",
      "https://www.discogs.com.evil.invalid/master/18", "https://www.discogs.com/master/18?next=1",
      "https://www.discogs.com/master/18#versions", "https://user@www.discogs.com/master/18",
    ]) expect(discogsHistoryMaster({ release, sourceUrl })).toBeNull();
    expect(discogsHistoryMaster({ release: { ...release, provider: "musicbrainz" }, sourceUrl: canonical })).toBeNull();
    expect(discogsHistoryMaster({ release: { ...release, id: "18446744073709551616" }, sourceUrl: "https://www.discogs.com/master/18446744073709551616" })).toBeNull();
  });

  it("groups conservative formatting variants and keeps date and market uncertainty visible", () => {
    const page = readDiscogsHistoryPage({
      items: [
        item("1"), item("2", { catalogNumber: "ex 1", label: "  example  ", market: "United Kingdom" }),
        item("3", { catalogNumber: "EX-1-2" }),
        item("4", { market: "Unknown" }), item("5", { market: "Unknown" }),
        item("6", { market: "Germany", year: 2008 }),
        item("7", { market: "France", year: 0 }),
        item("8", { year: 1979, label: "Not On Label" }),
        item("9", { year: 1979, label: "Not On Label" }),
      ],
      nextCursor: null, total: 9, partial: false,
    });
    const summary = summarizeDiscogsHistory(page.items);
    expect(summary.firstYear).toBe(1975);
    expect(summary.firstMarkets).toEqual(["United Kingdom"]);
    expect(summary.markets).toEqual(["France", "Germany", "United Kingdom"]);
    expect(summary.unknownMarket).toBe(2);
    expect(summary.undated).toBe(1);
    expect(summary.decades).toEqual([
      { year: 1970, groups: 6, markets: ["United Kingdom"] },
      { year: 2000, groups: 1, markets: ["Germany"] },
    ]);
    expect(page.items).toHaveLength(9);
  });

  it("uses the provider contract for valid numeric years and retains unknown years", () => {
    const page = readDiscogsHistoryPage({
      items: [item("1", { year: 1 }), item("2", { year: 9999 }), item("3", { year: 0 }), item("4", { year: 10000 })],
      nextCursor: null, total: 4, partial: false,
    });
    expect(page.items.map(row => row.year)).toEqual([1, 9999, null, null]);
  });

  it("rejects malformed pages and removes unsafe or mismatched version links", () => {
    const page = readDiscogsHistoryPage({
      items: [item("1"), item("2", { sourceUrl: "https://www.discogs.com/release/3" }), item("3", { sourceUrl: "https://evil.invalid/release/3" })],
      nextCursor: null, total: 3, partial: false,
    });
    expect(page.items.map(row => row.id)).toEqual(["1"]);
    expect(page.partial).toBe(true);
    expect(() => readDiscogsHistoryPage({ ...page, nextCursor: "x".repeat(513) })).toThrow("Invalid Discogs history response");
  });
});
