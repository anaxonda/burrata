import { describe, expect, it } from "vitest";
import { canonicalArtist, dropDuplicateArtistRoute, sameArtistPage } from "./canonical-artist";
import type { ArtistRef } from "./artist-types";

const mb: ArtistRef = { provider: "musicbrainz", id: "db76f244-049f-440e-be53-cc5f3c0cdfb6" };
const discogs: ArtistRef = { provider: "discogs", id: "35022" };
const ytm: ArtistRef = { provider: "youtube-music", id: "UCherb" };
const monochrome: ArtistRef = { provider: "monochrome", id: "123" };
const discogs2: ArtistRef = { provider: "discogs", id: "999" };
const otherMb: ArtistRef = { provider: "musicbrainz", id: "11111111-2222-3333-4444-555555555555" };

describe("canonicalArtist", () => {
  it("resolves every proven-linked entry point to the same MusicBrainz key and linked set", () => {
    const proven = [mb, discogs, monochrome];
    const fromDiscogs = canonicalArtist(discogs, [mb, monochrome]);
    const fromYtm = canonicalArtist(ytm, proven);
    expect(fromDiscogs.artist).toEqual(mb);
    expect(fromYtm.artist).toEqual(mb);
    expect(fromYtm.linked).toEqual(expect.arrayContaining([ytm, discogs, monochrome]));
    expect(fromDiscogs.linked).toEqual(expect.arrayContaining([discogs, monochrome]));
  });
  it("keeps a MusicBrainz entry and never lists it as its own link", () => {
    const result = canonicalArtist(mb, [discogs, mb]);
    expect(result.artist).toEqual(mb);
    expect(result.linked).toEqual([discogs]);
  });
  it("keeps the entry identity when nothing is proven (same-name Discogs (2))", () => {
    expect(canonicalArtist(discogs2, []).artist).toEqual(discogs2);
    expect(canonicalArtist(discogs2, [monochrome]).artist).toEqual(discogs2);
  });
  it("does not choose between ambiguous MusicBrainz candidates", () => {
    expect(canonicalArtist(ytm, [mb, otherMb]).artist).toEqual(ytm);
  });
  it("is independent of entry point order for photo/bio: the canonical ref is the loaded profile key", () => {
    const keys = [discogs, ytm, monochrome].map(entry => canonicalArtist(entry, [mb, discogs, ytm, monochrome]).artist);
    expect(new Set(keys.map(ref => `${ref.provider}:${ref.id}`)).size).toBe(1);
  });
});

describe("history dedupe", () => {
  const route = (artistRef: ArtistRef | null, extra = {}) => ({ view: "artist", artistRef, artistSection: "overview", ...extra });
  it("sameArtistPage recognises linked identities and not unproven ones", () => {
    expect(sameArtistPage(mb, [discogs, ytm], ytm)).toBe(true);
    expect(sameArtistPage(mb, [discogs, ytm], discogs2)).toBe(false);
  });
  it("drops the previous entry when it is the same canonical page", () => {
    const back = [{ view: "library", artistRef: null }, route(mb)];
    expect(dropDuplicateArtistRoute(back, mb, "overview")).toEqual([back[0]]);
  });
  it("keeps entries for another artist, section, provider-only view or other view", () => {
    expect(dropDuplicateArtistRoute([route(otherMb)], mb, "overview")).toHaveLength(1);
    expect(dropDuplicateArtistRoute([route(mb, { artistSection: "releases" })], mb, "overview")).toHaveLength(1);
    expect(dropDuplicateArtistRoute([route(mb, { artistProviderOnly: true })], mb, "overview")).toHaveLength(1);
    expect(dropDuplicateArtistRoute([{ view: "library", artistRef: mb }], mb, "overview")).toHaveLength(1);
  });
});

describe("automation catalog-artist target", () => {
  it("treats the canonical page as the requested entry when the entry is in its proven linked set", () => {
    const { artist, linked } = canonicalArtist(discogs, [mb]);
    expect(sameArtistPage(artist, linked, discogs)).toBe(true);
    expect(sameArtistPage(artist, linked, discogs2)).toBe(false);
  });
});
