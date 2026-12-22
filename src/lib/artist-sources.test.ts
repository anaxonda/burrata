// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from "vitest";
import { biographySegments } from "./artist-biography";
import { biographyResolutionId, mergeBiographyEntities } from "./artist-biography-entities";
import { releaseArtist,
  applyArtistSources, DEFAULT_BIOGRAPHY_ORDER, DEFAULT_IMAGE_ORDER, artistSourceLabel, effectiveOrder,
  readArtistSourceChoice, saveArtistSourceChoice, selectBiography, selectImage, wikipediaUrl,
} from "./artist-sources";
import type { ArtistProfile } from "./artist-types";

const base = (extra: Partial<ArtistProfile> = {}): ArtistProfile => ({
  artist: { artist: { provider: "musicbrainz", id: "mb1" }, name: "Herb", sourceUrl: "https://musicbrainz.org/artist/mb1" },
  biography: "Discogs text", biographySource: "Discogs", imageUrl: "https://i/discogs",
  biographies: [
    { source: "lastfm", text: "Lastfm text" },
    { source: "discogs", text: "Married to [a35022]." },
    { source: "wikipedia", text: "Wikipedia text", url: "https://en.wikipedia.org/wiki/Herb_Alpert" },
  ],
  images: [{ source: "lastfm", url: "https://i/lastfm" }, { source: "discogs", url: "https://i/discogs" }, { source: "wikimedia", url: "https://i/wm" }],
  genres: [], tags: [], sourceTags: [], aliases: [], links: [], topTracks: [],
  releases: { artist: { provider: "musicbrainz", id: "mb1" }, items: [], nextCursor: null, sourceCoverage: [], warnings: [] },
  discogsAvailable: true, lastfmAvailable: true, sourceCoverage: [], warnings: [], ...extra,
});

const stub=()=>{const stored=new Map<string,string>();vi.stubGlobal("localStorage",{getItem:(k:string)=>stored.get(k)??null,setItem:(k:string,v:string)=>stored.set(k,v),removeItem:(k:string)=>stored.delete(k),clear:()=>stored.clear()});};
beforeEach(() => stub());

describe("artist source selection", () => {
  it("defaults to MusicBrainz-linked Wikipedia then the previous Discogs, Last.fm order", () => {
    expect(DEFAULT_BIOGRAPHY_ORDER.slice(0, 3)).toEqual(["wikipedia", "discogs", "lastfm"]);
    expect(DEFAULT_IMAGE_ORDER.slice(0, 3)).toEqual(["wikimedia", "discogs", "lastfm"]);
    expect(selectBiography(base(), undefined).selected?.source).toBe("wikipedia");
    expect(selectBiography(base({ biographies: base().biographies!.filter(b => b.source !== "wikipedia") }), undefined).selected?.source).toBe("discogs");
    expect(selectImage(base(), undefined).selected?.source).toBe("wikimedia");
    expect(selectImage(base({ images: base().images!.filter(i => i.source !== "wikimedia") }), undefined).selected?.source).toBe("discogs");
  });

  it("follows the user's order and skips sources without data", () => {
    expect(selectBiography(base(), ["lastfm", "discogs"]).selected?.text).toBe("Lastfm text");
    expect(selectBiography(base(), ["youtube-music", "discogs"]).selected?.source).toBe("discogs");
    expect(selectImage(base(), ["lastfm"]).selected?.url).toBe("https://i/lastfm");
    expect(effectiveOrder(["a", "a", "b"], ["b", "c"])).toEqual(["a", "b", "c"]);
  });

  it("lets a per-artist choice override the order, and falls back when the source disappears", () => {
    expect(selectBiography(base(), ["wikipedia"], "lastfm").selected?.source).toBe("lastfm");
    expect(selectBiography(base(), ["wikipedia"], "monochrome").selected?.source).toBe("wikipedia");
    expect(selectImage(base(), ["wikimedia"], "lastfm").selected?.url).toBe("https://i/lastfm");
  });

  it("switches the displayed biography, source label and photo", () => {
    const a = applyArtistSources(base(), { biographyOrder: ["wikipedia"] })!;
    expect([a.biography, a.biographySource, a.imageUrl]).toEqual(["Wikipedia text", "Wikipedia", "https://i/wm"]);
    const b = applyArtistSources(base(), { biographyChoice: "lastfm", imageChoice: "lastfm" })!;
    expect([b.biography, b.biographySource, b.imageUrl]).toEqual(["Lastfm text", "Last.fm", "https://i/lastfm"]);
  });

  it("leaves profiles without alternatives unchanged", () => {
    const old = base({ biographies: undefined, images: undefined, biography: "Only", biographySource: "YouTube Music", imageUrl: "https://i/y" });
    expect(applyArtistSources(old, { biographyOrder: ["discogs"] })).toMatchObject({ biography: "Only", biographySource: "YouTube Music", imageUrl: "https://i/y" });
  });

  it("still renders Discogs entity names after switching to the Discogs biography", () => {
    const shown = applyArtistSources(base({ biographyEntities: { a35022: "Lani Hall" } }), { biographyChoice: "discogs" })!;
    expect(shown.biographySource).toBe("Discogs");
    const text = biographySegments(shown.biography!, shown.biographySource, mergeBiographyEntities(shown.biographyEntities, null)).map(s => s.text).join("");
    expect(text).toContain("Lani Hall");
    expect(text).not.toContain("Artist on Discogs");
    const unresolved = applyArtistSources(base({ sourceCoverage: [{ provider: "discogs", status: "available", detail: "", sourceUrl: "https://www.discogs.com/artist/35022" }] }), { biographyChoice: "discogs" });
    expect(biographyResolutionId(unresolved)).toBe("35022");
  });

  it("labels MusicBrainz-linked sources", () => {
    expect(artistSourceLabel("wikipedia")).toBe("Wikipedia (via MusicBrainz)");
    expect(artistSourceLabel("discogs")).toBe("Discogs");
  });
});

describe("remembered per-artist choices", () => {
  it("persists by artist key, per kind, and can be cleared", () => {
    saveArtistSourceChoice("musicbrainz:mb1", "biography", "lastfm");
    saveArtistSourceChoice("musicbrainz:mb1", "image", "discogs");
    expect(readArtistSourceChoice("musicbrainz:mb1", "biography")).toBe("lastfm");
    expect(readArtistSourceChoice("musicbrainz:mb2", "biography")).toBeNull();
    saveArtistSourceChoice("musicbrainz:mb1", "biography", null);
    expect(readArtistSourceChoice("musicbrainz:mb1", "biography")).toBeNull();
    expect(readArtistSourceChoice("musicbrainz:mb1", "image")).toBe("discogs");
  });
  it("ignores corrupt storage", () => {
    localStorage.setItem("burrata.artist.source-choices.v1", "{nope");
    expect(readArtistSourceChoice("x", "image")).toBeNull();
  });
});

describe("wikipediaUrl", () => {
  it("is found from the Wikipedia biography even when another source is displayed", () => {
    expect(wikipediaUrl(base())).toBe("https://en.wikipedia.org/wiki/Herb_Alpert");
  });
  it("is found from a direct MusicBrainz Wikipedia link", () => {
    const profile = base({ biographies: [], links: [{ label: "wikipedia", url: "https://de.wikipedia.org/wiki/Herb_Alpert", provider: "de.wikipedia.org" }] });
    expect(wikipediaUrl(profile)).toBe("https://de.wikipedia.org/wiki/Herb_Alpert");
  });
  it("is hidden when no Wikipedia URL exists or the URL is unsafe", () => {
    expect(wikipediaUrl(base({ biographies: [], links: [{ label: "x", url: "https://example.com/wikipedia.org" }, { label: "y", url: "http://en.wikipedia.org/x" }] }))).toBeNull();
    expect(wikipediaUrl(null)).toBeNull();
  });
});

describe("releaseArtist", () => {
  const artist = { provider: "monochrome" as const, id: "42" };
  const release = (provider: string) => ({ release: { provider, id: "7" }, title: "Album", sourceUrl: "", credits: [{ name: "Guest", role: "featured", sourceUrl: "" }, { name: "Band", role: "artist", sourceUrl: "", artist }] }) as never;

  it("takes a Monochrome release's artist from its credits when the page has none", () => {
    expect(releaseArtist(release("monochrome"))).toEqual(artist);
  });

  it("keeps the given artist, and adds none for other providers", () => {
    const given = { provider: "monochrome" as const, id: "1" };
    expect(releaseArtist(release("monochrome"), given)).toEqual(given);
    expect(releaseArtist(release("musicbrainz"))).toBeUndefined();
  });
});
