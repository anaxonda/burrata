import { describe, expect, it } from "vitest";
import { editionArtist, editionLabel, otherEditions, releaseGroupRef } from "./other-editions";
import type { ArtistReleaseRef } from "./artist-types";

const GROUP = "11111111-1111-4111-8111-111111111111";
const ed = (id: string, extra: Partial<ArtistReleaseRef> = {}): ArtistReleaseRef => ({
  release: { provider: "musicbrainz", id }, title: "Album", sourceUrl: `https://musicbrainz.org/release/${id}`, tracks: [],
  credits: [{ name: "A", role: "artist", artist: { provider: "musicbrainz", id: "artist" }, sourceUrl: "" }], ...extra,
});

describe("other editions", () => {
  it("derives the exact release group from an edition's releaseGroupId", () => {
    expect(releaseGroupRef(ed("e1", { releaseGroupId: GROUP }))?.release.id).toBe(GROUP);
    expect(releaseGroupRef(ed("e1"))).toBeNull();
    expect(releaseGroupRef({ ...ed("e1", { releaseGroupId: GROUP }), release: { provider: "spotify", id: "x" } })).toBeNull();
  });
  it("uses the MusicBrainz credit as the edition artist", () => {
    expect(editionArtist(ed("e1"))).toEqual({ provider: "musicbrainz", id: "artist" });
  });
  it("lists other editions only, oldest first, without the current one or group rows", () => {
    const current = ed("cur");
    const list = otherEditions(current, [ed("b", { year: 2010 }), current, ed("a", { year: 2001 }), ed("b", { year: 2010 }), ed("g", { sourceUrl: "https://musicbrainz.org/release-group/g" })]);
    expect(list.map(item => item.release.id)).toEqual(["a", "b"]);
  });
  it("labels an edition as year · format · label · country", () => {
    expect(editionLabel(ed("x", { releaseDate: "2009-05-01", format: "CD", label: "Parlophone", country: "GB" }))).toBe("2009 · CD · Parlophone · GB");
  });
});
