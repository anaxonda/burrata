import { expect, it, vi } from "vitest";
import { performerChoices, resolveSongArtist, provenArtist, storedArtist } from "./song-artist";
import type { ArtistRef, ArtistReleasePage, ArtistSearchPage } from "./artist-types";
import type { Track } from "./types";

const song: Track = { id: "local:1", provider: "local", providerId: "1", sourceUrl: "", favorite: false,
  title: "Windowlicker", artist: "Aphex Twin", provenance: {} };
const first: ArtistRef = { provider: "musicbrainz", id: "1" }, second = { ...first, id: "2" };
const page = (artists: ArtistRef[]) => ({ results: artists.map(artist => ({ artist, name: song.artist, sourceUrl: "" })), hasMore: true } as ArtistSearchPage);
const releases = (...titles: string[]) => ({ items: titles.map(title => ({ title, tracks: [] })), warnings: [] } as unknown as ArtistReleasePage);
const none = async () => null;
const reads = {
  radio: none, recording: none, library: none, search: async () => page([first, second]),
  releases: async (artist: ArtistRef) => artist === first ? releases("Selected Ambient Works") : releases(),
};
const signal = new AbortController().signal;

it("opens the one active namesake even on a full results page", async () => {
  expect(await resolveSongArtist(song, reads, signal)).toEqual({ artist: first });
});
it("uses aliases and accents, with a matching track on a release to break a tie", async () => {
  const results = page([first, second]);
  results.results[0].name = "Áphex Twin";
  results.results[1].name = "エイフェックス・ツイン";
  results.results[1].nameAliases = [{ name: "APHEX TWIN", primary: true }];
  const albums = releases("A");
  albums.items[0].tracks = [{ title: song.title, sourceUrl: "" }];
  const resolve = (match: boolean) => resolveSongArtist(song, { ...reads, search: async () => results,
    releases: async artist => match && artist === second ? albums : releases("B") }, signal);
  expect(await resolve(false)).toMatchObject({ choices: [{ id: "1" }, { id: "2" }] });
  expect(await resolve(true)).toEqual({ artist: second });
});
it("does not count a failed release lookup as an empty discography", async () => {
  expect(await resolveSongArtist(song, { ...reads, releases: async artist => {
    if (artist === second) throw new Error("offline");
    return releases("A");
  } }, signal)).toMatchObject({ choices: [{ id: "1" }, { id: "2" }] });
});
it("uses the confirmed radio artist even if search fails", async () => {
  const search = async () => { throw new Error("offline"); };
  expect(await resolveSongArtist(song, { ...reads, search, radio: async () => second }, signal)).toEqual({ artist: second });
  expect(await resolveSongArtist(song, { ...reads, search }, signal)).toBeNull();
});
it("prefers a late recording over a release match and retains the release at the deadline", async () => {
  vi.useFakeTimers();
  try {
    const resolve = (delay: number) => resolveSongArtist(song, { ...reads,
      recording: () => new Promise<ArtistRef>(done => setTimeout(() => done(second), delay)),
    }, signal);
    const late = resolve(2100), expired = resolve(3100);
    await vi.advanceTimersByTimeAsync(2900);
    expect(await late).toEqual({ artist: second });
    expect(await expired).toEqual({ artist: first });
  } finally { vi.useRealTimers(); }
});
it("falls back within three seconds when providers never answer", async () => {
  vi.useFakeTimers();
  try {
    const hang = () => new Promise<never>(() => {});
    const result = resolveSongArtist(song, { ...reads, search: hang, recording: hang }, signal);
    await vi.advanceTimersByTimeAsync(3000);
    expect(await result).toBeNull();
  } finally { vi.useRealTimers(); }
});
it("keeps a group intact and offers each credited performer separately", async () => {
  const artist = "Earth, Wind & Fire";
  const group = page([first]);
  group.results[0].name = artist;
  expect(await resolveSongArtist({ ...song, artist }, { ...reads, search: async () => group }, signal)).toEqual({ artist: first });
  const pair = { ...song, artist: "One feat. Two" };
  expect(await resolveSongArtist(pair, { ...reads, search: async () => page([]) }, signal)).toMatchObject({ choices: [{ name: "One" }, { name: "Two" }] });
  expect(performerChoices({ ...pair, provenance: { artistCredits: [{ name: "One", artist: first }, { name: "Two", artist: second }] } }, []))
    .toMatchObject([{ name: "One", id: "1" }, { name: "Two", id: "2" }]);
});
it("uses the catalog identity when the structured credit array is empty", () => {
  expect(storedArtist({ ...song, provenance: { artistCredits: [], catalog: { artists: [{ name: song.artist, ...first }] } } }, [])).toEqual(first);
});
it.each(["local", "youtube", "jellyfin"])("uses stored %s credits", provider => {
  expect(storedArtist({ ...song, provider, provenance: { catalog: { artists: [{ name: song.artist, ...first }] } } }, [])).toEqual(first);
});
it("uses an earlier library identity for a missing name but never to pick among namesakes", async () => {
  const library = async () => second;
  expect(await resolveSongArtist(song, { ...reads, library, search: async () => page([]) }, signal)).toEqual({ artist: second });
  expect(await resolveSongArtist(song, { ...reads, library, releases: async () => releases("Album") }, signal))
    .toMatchObject({ choices: [{ id: "1" }, { id: "2" }] });
});

it("takes a record's performer only when a recording proves the artist", async () => {
  const track = { id: "t", provider: "archive78", title: "Night Drive", artist: "The Harbour Band" } as never;
  const artist = { provider: "musicbrainz" as const, id: "1" };
  const search = async () => ({ results: [{ artist, name: "The Harbour Band" }] }) as never;
  expect(await provenArtist(track, { search, recording: async () => null })).toBeNull();
  expect(await provenArtist(track, { search, recording: async candidates => candidates[0]! })).toEqual(artist);
});
