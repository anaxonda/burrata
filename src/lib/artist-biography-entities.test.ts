import { biographySegments } from "./artist-biography";
import { describe, expect, it } from "vitest";
import { biographyResolutionId, hasUnresolvedDiscogsRefs, mergeBiographyEntities, resolveBiographyEntities } from "./artist-biography-entities";

const profile = (overrides: Record<string, unknown> = {}) => ({
  artist: { artist: { provider: "discogs", id: "10" }, name: "A" },
  biography: "See [a1] and [r2].", biographySource: "Discogs", biographyEntities: { a1: "One" },
  sourceCoverage: [], ...overrides,
}) as never;

describe("biography entity resolution", () => {
  it("detects unresolved references", () => {
    expect(hasUnresolvedDiscogsRefs("[a1] [L9]", { a1: "x" })).toBe(true);
    expect(hasUnresolvedDiscogsRefs("[a1] [l9]", { a1: "x", l9: "y" })).toBe(false);
    expect(hasUnresolvedDiscogsRefs("plain", null)).toBe(false);
  });
  it("requests names for title-only master and release references", () => {
    const biography = "[a=808] [l=123] [m=1161996] [M=3830298] [r=15703]";
    const biographyEntities = { m1161996: "Lamomali", m3830298: "Totem", r15703: "Domina" };
    expect(biographyResolutionId(profile({ biography }))).toBe("10");
    expect(biographyResolutionId(profile({ biography, biographyEntities }))).toBeNull();
  });
  it("picks the Discogs id only when something is unresolved", () => {
    expect(biographyResolutionId(profile())).toBe("10");
    expect(biographyResolutionId(profile({ biographyEntities: { a1: "x", r2: "y" } }))).toBeNull();
    expect(biographyResolutionId(profile({ biographySource: "Wikipedia" }))).toBeNull();
    expect(biographyResolutionId(profile({
      artist: { artist: { provider: "musicbrainz", id: "m" }, name: "A" },
      sourceCoverage: [{ provider: "discogs", status: "ok", detail: "", sourceUrl: "https://www.discogs.com/artist/77" }],
    }))).toBe("77");
    expect(biographyResolutionId(profile({ artist: { artist: { provider: "musicbrainz", id: "m" }, name: "A" } }))).toBeNull();
  });
  it("merges resolved names over the shipped ones", () => {
    expect(mergeBiographyEntities({ a1: "One" }, { r2: "Two", a1: "Uno" })).toEqual({ a1: "Uno", r2: "Two" });
    expect(mergeBiographyEntities(null, undefined)).toEqual({});
  });
  it("returns names while current and drops stale or failed responses", async () => {
    let current = true;
    expect(await resolveBiographyEntities("10", async () => ({ r2: "Two" }), () => current)).toEqual({ r2: "Two" });
    const stale = resolveBiographyEntities("10", async () => { current = false; return { r2: "Two" }; }, () => current);
    expect(await stale).toBeNull();
    expect(await resolveBiographyEntities("10", async () => { throw new Error("no"); }, () => true)).toBeNull();
  });
  it("requests names for the live Herb Alpert shape and maps them back with the same keys", () => {
    const text = "Married to [a104680], father of [a10092640]. Co-founder of [l=A&M Records].";
    const overrides = { biography: text, biographySource: "Discogs", artist: { artist: { provider: "discogs", id: "35022" }, name: "Herb Alpert" } };
    const shown = profile(overrides);
    expect(biographyResolutionId(shown)).toBe("35022");
    const names = { a104680: "Lani Hall", a10092640: "Eden Alpert-DeVries" };
    expect(biographyResolutionId(profile({ ...overrides, biographyEntities: names }))).toBeNull();
    const text2 = biographySegments(text, "Discogs", mergeBiographyEntities(null, names)).map(segment => segment.text).join("");
    expect(text2).toContain("Lani Hall");
    expect(text2).toContain("Eden Alpert-DeVries");
    expect(text2).not.toContain("Artist on Discogs");
  });
});
