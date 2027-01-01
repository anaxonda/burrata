import { describe, expect, it, vi } from "vitest";
import { resolveNameOnlyArtist, type NameFallbackDeps } from "./artist-name-fallback";
import type { ArtistProvider, ArtistSearchResult } from "./artist-types";

const row = (provider: ArtistProvider, id: string, name: string): ArtistSearchResult => ({ artist: { provider, id }, name, sourceUrl: `https://example.test/${provider}/${id}` });
const signal = new AbortController().signal;
function deps(search: Partial<Record<ArtistProvider, ArtistSearchResult[]>>, titles: Record<string, string[]> = {}): NameFallbackDeps {
  return {
    providers: ["musicbrainz", "youtube-music", "monochrome"],
    musicbrainz: async () => search.musicbrainz ?? [],
    suggest: async provider => search[provider] ?? [],
    titles: async artist => titles[`${artist.provider}:${artist.id}`] ?? [],
  };
}

describe("resolveNameOnlyArtist", () => {
  it("does not upgrade a guest artist from one matching song title", async () => {
    const candidate = row("musicbrainz", "mb1", "Ruby Waters");
    const d = deps({ musicbrainz: [candidate] });
    const catalog = vi.fn(async () => ({ trackTitles: ["Lights Along the Highway"] }));
    d.guestEvidence = { anchor: { trackTitles: ["Lights Along the Highway"] }, catalog };
    expect((await resolveNameOnlyArtist("Ruby Waters", "Lights Along the Highway", d, signal)).status).toBe("none");
    expect(catalog).not.toHaveBeenCalled();
  });

  it("requires an independent distinctive release or two distinct recordings for a guest", async () => {
    const wanted = row("musicbrainz", "right", "Ruby Waters");
    const namesake = row("musicbrainz", "other", "Ruby Waters");
    const d = deps({ musicbrainz: [wanted, namesake] });
    const release = "Lights Along the Highway";
    const second = "Across the Deep Water";
    d.guestEvidence = {
      anchor: { releaseTitles: [release, "Greatest Hits"] },
      catalog: async artist => artist.id === "right" ? { releaseTitles: [release] }
        : { trackTitles: [release], releaseTitles: ["Greatest Hits"] },
    };
    expect(await resolveNameOnlyArtist("Ruby Waters", release, d, signal)).toEqual({
      status: "resolved", artist: wanted.artist, name: wanted.name, linked: [],
    });
    d.guestEvidence = {
      anchor: { trackTitles: [release, second] },
      catalog: async artist => artist.id === "right" ? { trackTitles: [release, second] }
        : { trackTitles: [release, release], releaseTitles: [second] },
    };
    expect(await resolveNameOnlyArtist("Ruby Waters", release, d, signal)).toMatchObject({ status: "resolved", artist: wanted.artist, linked: [] });
  });

  it("accepts shared public ISRC evidence but does not merge competing candidates", async () => {
    const wanted = row("musicbrainz", "right", "Ruby Waters");
    const namesake = row("youtube-music", "other", "Ruby Waters");
    const d = deps({ musicbrainz: [wanted], "youtube-music": [namesake] });
    d.guestEvidence = {
      anchor: { isrcs: ["US-ABC-12-34567"] },
      catalog: async artist => ({ isrcs: artist.id === "right" ? ["USABC1234567"] : [] }),
    };
    expect(await resolveNameOnlyArtist("Ruby Waters", null, d, signal)).toMatchObject({ status: "resolved", artist: wanted.artist, linked: [] });
    d.guestEvidence.catalog = async () => ({ isrcs: ["USABC1234567"] });
    expect((await resolveNameOnlyArtist("Ruby Waters", null, d, signal)).status).toBe("ambiguous");
  });

  it("checks official homonyms even if only one typing suggestion matched", async () => {
    const first = row("musicbrainz", "a", "Ruby Waters");
    const d = deps({ musicbrainz: [first, row("musicbrainz", "b", "Ruby Waters")] });
    d.providers = ["musicbrainz"];
    d.suggest = async () => [first];
    expect((await resolveNameOnlyArtist("Ruby Waters", null, d, signal)).status).toBe("ambiguous");
  });
  it("accepts the lone exact-name YouTube Music artist (case and spacing normalised)", async () => {
    const result = await resolveNameOnlyArtist("Ruby Waters", "6 Feet Under", deps({ "youtube-music": [row("youtube-music", "UC1", "ruby  waters"), row("youtube-music", "UC2", "Ruby Waters Band")] }), signal);
    expect(result).toMatchObject({ status: "resolved", artist: { provider: "youtube-music", id: "UC1" }, linked: [] });
  });
  it("accepts the lone exact MusicBrainz match", async () => {
    const result = await resolveNameOnlyArtist("Ruby Waters", null, deps({ musicbrainz: [row("musicbrainz", "mb1", "Ruby Waters")] }), signal);
    expect(result).toMatchObject({ status: "resolved", artist: { provider: "musicbrainz", id: "mb1" } });
  });
  it("homonyms: the song title picks the right one", async () => {
    const result = await resolveNameOnlyArtist("Ruby Waters", "6 Feet Under", deps(
      { "youtube-music": [row("youtube-music", "A", "Ruby Waters"), row("youtube-music", "B", "Ruby Waters")] },
      { "youtube-music:B": ["6 feet under", "Other"] }), signal);
    expect(result).toMatchObject({ status: "resolved", artist: { id: "B" } });
  });
  it("homonyms without a corroborating title stay unresolved (negative)", async () => {
    const result = await resolveNameOnlyArtist("Ruby Waters", "6 Feet Under", deps({ "youtube-music": [row("youtube-music", "A", "Ruby Waters"), row("youtube-music", "B", "Ruby Waters")] }), signal);
    expect(result.status).toBe("ambiguous");
  });
  it("two providers with lone unverified matches are not linked together", async () => {
    const result = await resolveNameOnlyArtist("Ruby Waters", "6 Feet Under", deps({ musicbrainz: [row("musicbrainz", "mb", "Ruby Waters")], "youtube-music": [row("youtube-music", "UC", "Ruby Waters")] }), signal);
    expect(result.status).toBe("ambiguous");
  });
  it("two providers link when both are corroborated by the song", async () => {
    const result = await resolveNameOnlyArtist("Ruby Waters", "6 Feet Under", deps(
      { musicbrainz: [row("musicbrainz", "mb", "Ruby Waters")], "youtube-music": [row("youtube-music", "UC", "Ruby Waters")] },
      { "musicbrainz:mb": ["6 Feet Under"], "youtube-music:UC": ["6 Feet Under"] }), signal);
    expect(result).toMatchObject({ status: "resolved", artist: { provider: "musicbrainz" }, linked: [{ provider: "youtube-music", id: "UC" }] });
  });
  it("ignores near names and returns none", async () => {
    const result = await resolveNameOnlyArtist("Ruby Waters", null, deps({ musicbrainz: [row("musicbrainz", "x", "Ruby Water")] }), signal);
    expect(result.status).toBe("none");
  });
  it("a failing provider does not block the others", async () => {
    const d = deps({ "youtube-music": [row("youtube-music", "UC", "Ruby Waters")] });
    d.musicbrainz = async () => { throw new Error("down"); };
    expect((await resolveNameOnlyArtist("Ruby Waters", null, d, signal)).status).toBe("resolved");
  });
});
