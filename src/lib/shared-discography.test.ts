import { describe, expect, it } from "vitest";
import type { ArtistCredit, ArtistProvider, ArtistRef, ArtistReleaseRef } from "./artist-types";
import { foldedTitle, linkedAlbumEditionProofs } from "./shared-discography";

const mb: ArtistRef = { provider: "musicbrainz", id: "9fac430f-d8e5-4965-9dc9-4da8b38b4219" };
const discogsArtist: ArtistRef = { provider: "discogs", id: "1" };
const monoArtist: ArtistRef = { provider: "monochrome", id: "2" };
const bandcampArtist: ArtistRef = { provider: "bandcamp", id: "https://ruibal.bandcamp.com" };
const linked = [mb, discogsArtist, monoArtist, bandcampArtist];
const names = ["Javier Ruibal"];

const credit = (name: string, artist?: ArtistRef, role = "artist"): ArtistCredit =>
  ({ name, artist: artist ?? null, role, sourceUrl: "" });
function rel(provider: ArtistProvider, id: string, title: string, year: number | null, extra: Partial<ArtistReleaseRef> = {}): ArtistReleaseRef {
  const own = provider === "musicbrainz" ? mb : provider === "discogs" ? discogsArtist : provider === "monochrome" ? monoArtist : bandcampArtist;
  return {
    release: { provider, id }, title, year, primaryType: "Album", tracks: [], sourceUrl: `https://${provider}.invalid/${id}`,
    credits: [credit("Javier Ruibal", own)], ...extra,
  };
}
const merged = (items: ArtistReleaseRef[], ...urls: ArtistReleaseRef[]) => {
  const proofs = linkedAlbumEditionProofs(items, linked, names);
  const values = urls.map(item => proofs.get(item.sourceUrl));
  return values.every(Boolean) && new Set(values).size === 1;
};

describe("linkedAlbumEditionProofs", () => {
  it("merges 35 Aniversario across Live, Comp and Album types and a year gap", () => {
    const a = rel("musicbrainz", "a", "35 aniversario", 2016, { secondaryTypes: ["Live"], releaseGroupId: "g" });
    const b = rel("discogs", "b", "35 Aniversario", 2016, { primaryType: null, format: "2xCD, Comp + 2xDVD", credits: [credit("Javier Ruibal")] });
    const c = rel("monochrome", "c", "35 Aniversario", 2016, { trackCount: 33 });
    const d = rel("bandcamp", "d", "35 Aniversario", 2018);
    expect(merged([a, b, c, d], a, b, c, d)).toBe(true);
  });

  it("merges Quédate Conmigo across a 3-year gap with a digital edition", () => {
    const a = rel("discogs", "a", "Quédate Conmigo", 2013, { primaryType: null, format: "CD, Album, Dig", trackCount: 12 });
    const b = rel("monochrome", "b", "Quedate Conmigo", 2016, { trackCount: 14 });
    expect(merged([a, b], a, b)).toBe(true);
  });

  it("does not use the year tolerance when track counts differ and neither side is reissue or digital", () => {
    const a = rel("musicbrainz", "a", "Quédate Conmigo", 2013, { trackCount: 12 });
    const b = rel("discogs", "b", "Quédate Conmigo", 2015, { trackCount: 14, format: "CD, Album" });
    expect(merged([a, b], a, b)).toBe(false);
  });

  it("merges Sueño when a joint credit string names a linked artist", () => {
    const a = rel("musicbrainz", "a", "Sueño", 2011, {
      credits: [credit("Javier Ruibal", mb), credit("Orquesta de Córdoba", { provider: "musicbrainz", id: "orq" })] });
    const b = rel("discogs", "b", "Sueño", 2011, { credits: [credit("Javier Ruibal Y La Orquesta de Córdoba")] });
    expect(merged([a, b], a, b)).toBe(true);
  });

  it("does not merge a short title across years or with a different credit set", () => {
    const a = rel("musicbrainz", "a", "Drift", 2011);
    const b = rel("discogs", "b", "Drift", 2016);
    const c = rel("discogs", "c", "Drift", 2012);
    const d = rel("bandcamp", "d", "Drift", 2011, { credits: [credit("Javier Ruibal", bandcampArtist), credit("Someone Else")] });
    expect(merged([a, b], a, b)).toBe(false);
    expect(merged([a, c], a, c)).toBe(false);
    expect(merged([a, d], a, d)).toBe(false);
  });

  it("merges a Bandcamp edition whose credit has a different Bandcamp ref but the same name", () => {
    const otherRef: ArtistRef = { provider: "bandcamp", id: "https://label.bandcamp.com" };
    const dl = [mb, bandcampArtist];
    const mk = (provider: ArtistProvider, id: string, c: ArtistCredit) =>
      rel(provider, id, "Drift", 2018, { credits: [c] });
    const a = mk("musicbrainz", "a", credit("Duende Libre", mb));
    const b = mk("spotify" as ArtistProvider, "b", credit("Duende Libre"));
    const d = mk("bandcamp", "d", credit("DUENDE LIBRE", otherRef));
    const proofs = linkedAlbumEditionProofs([a, b, d], dl, ["Duende Libre"]);
    expect(proofs.get(d.sourceUrl)).toBeTruthy();
    expect(proofs.get(d.sourceUrl)).toBe(proofs.get(a.sourceUrl));
  });

  it("does not merge a Bandcamp album by a different-named artist with the same title", () => {
    const otherRef: ArtistRef = { provider: "bandcamp", id: "https://other.bandcamp.com" };
    const a = rel("musicbrainz", "a", "Drift", 2018, { credits: [credit("Duende Libre", mb)] });
    const d = rel("bandcamp", "d", "Drift", 2018, { credits: [credit("Someone Else", otherRef)] });
    const proofs = linkedAlbumEditionProofs([a, d], [mb, bandcampArtist], ["Duende Libre"]);
    expect(proofs.get(d.sourceUrl)).toBeUndefined();
  });

  it.each([
    ["Sahara", "Sáhara", 2003],
    ["Pension Triana (En Directo)", "Pensión Triana (En Directo)", 1994],
    ["Lo que me dice tu boca (grabado en directo)", "Lo Que Me Dice Tu Boca (Grabado En Directo)", 2000],
  ])("folds accents and case: %s", (x, y, year) => {
    expect(foldedTitle(x)).toBe(foldedTitle(y));
    const long = x === "Sahara" ? [rel("musicbrainz", "a", x, year), rel("discogs", "b", y, year)]
      : [rel("musicbrainz", "a", x, year, { secondaryTypes: ["Live"] }), rel("discogs", "b", y, year, { primaryType: null, format: "CD, Album" })];
    // Sahara is a short title, so it also needs the matching credit set, which both share.
    expect(merged(long, ...long)).toBe(true);
  });

  it("merges Trifonov titles with a composer prefix and mixed separators", () => {
    const composer = credit("Pyotr Ilyich Tchaikovsky", { provider: "musicbrainz", id: "tch" }, "composer");
    const a = rel("musicbrainz", "a", "The Sleeping Beauty / Children's Album / Piano Sonata, op. 80 / Theme and Variations, op. 19/6", 2023, {
      credits: [credit("Javier Ruibal", mb), composer] });
    const b = rel("monochrome", "b", "Tchaikovsky: The Sleeping Beauty; Children's Album; Piano Sonata, Op. 80; Theme and Variations, Op. 19/6", 2023, {
      credits: [credit("Javier Ruibal", monoArtist), credit("Tchaikovsky", undefined, "composer")] });
    expect(merged([a, b], a, b)).toBe(true);
  });

  it("keeps different titles, singles versus albums and unlinked artists apart", () => {
    const album = rel("musicbrainz", "a", "Noche Larga", 2010);
    const live = rel("discogs", "b", "Noche Larga (Live)", 2010);
    const single = rel("discogs", "c", "Noche Larga", 2010, { primaryType: "Single" });
    const other = rel("discogs", "d", "Noche Larga", 2010, { credits: [credit("Another Artist", { provider: "discogs", id: "other" })] });
    expect(merged([album, live], album, live)).toBe(false);
    expect(merged([album, single], album, single)).toBe(false);
    expect(merged([album, other], album, other)).toBe(false);
    // A same-title album from an unlinked artist 4 years away never uses the year tolerance.
    const farUnnamed = rel("discogs", "e", "Noche Larga", 2014, { credits: [credit("Another Artist")] });
    expect(merged([album, farUnnamed], album, farUnnamed)).toBe(false);
  });

  it("keeps different albums of five years apart separate", () => {
    const a = rel("musicbrainz", "a", "Noche Larga", 2005);
    const b = rel("discogs", "b", "Noche Larga", 2010);
    expect(merged([a, b], a, b)).toBe(false);
  });
});
