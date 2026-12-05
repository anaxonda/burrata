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
});
