import { describe, expect, it } from "vitest";
import { createRadioSongResolver, RADIO_SONG_CACHE_LIMIT, RADIO_SONG_RESOLVE_LIMIT, radioSongNeedsSource, radioSongPlayFailed } from "./radio-song";
import type { Track } from "./types";

const radio = (provenance: unknown, provider = "radio_song") => ({ provider, provenance }) as never;

describe("radio song needs-a-source rule", () => {
  it("is shown only after a play attempt found no source", () => {
    expect(radioSongNeedsSource(radio({ radioPlayback: { failed: true } }))).toBe(true);
  });
  it("shows nothing for an unconfirmed song that has not failed to play (Jah Glory: review-confidence match)", () => {
    expect(radioSongNeedsSource(radio({ catalogVerified: false }))).toBe(false);
    expect(radioSongNeedsSource(radio({ catalog: { verified: false } }))).toBe(false);
    expect(radioSongNeedsSource(radio(null))).toBe(false);
  });
  it("clears once the song plays or is matched to a confirmed recording", () => {
    expect(radioSongNeedsSource(radio({ radioPlayback: { failed: false } }))).toBe(false);
    expect(radioSongNeedsSource(radio({ catalog: { verified: true }, radioPlayback: { failed: true } }))).toBe(false);
  });
  it("never applies to other providers", () => {
    expect(radioSongNeedsSource(radio({ radioPlayback: { failed: true } }, "youtube"))).toBe(false);
    expect(radioSongPlayFailed(radio({ radioPlayback: { failed: true } }, "youtube"))).toBe(true);
  });
});

describe("radio song resolver", () => {
  const song = (id: string, extra: Partial<Track> = {}) => ({ id, provider: "radio_song", title: id, artist: "A", ...extra }) as Track;
  function held() {
    const asked: string[] = [], release: (() => void)[] = [];
    let open = 0, peak = 0;
    const resolve = createRadioSongResolver(track => new Promise(done => {
      asked.push(track.id); peak = Math.max(peak, ++open);
      release.push(() => { open--; done(track.id.startsWith("none") ? { status: "unresolved" } : { status: "resolved", track: { ...track, id: `mb:${track.id}`, provider: "musicbrainz" } }); });
    }));
    const drain = async () => { while (release.length) { release.shift()!(); for (let i = 0; i < 10; i++) await Promise.resolve(); } };
    return { resolve, asked, drain, peak: () => peak };
  }

  it("asks for the chosen song first, once per song, a few at a time, and keeps the order", async () => {
    const h = held();
    const tracks = [...Array.from({ length: 98 }, (_, i) => song(`s${i % 49}`)), song("none"), song("none")];
    const done = h.resolve(tracks, 40);
    expect(h.asked[0]).toBe("s40");
    await h.drain();
    const result = await done;
    expect(h.asked).toHaveLength(50);
    expect(h.peak()).toBe(RADIO_SONG_RESOLVE_LIMIT);
    expect(result.map(t => t.id)).toEqual([...Array.from({ length: 98 }, (_, i) => `mb:s${i % 49}`), "none", "none"]);
  });

  it("caches matches, asks again for a song without one, and leaves other tracks alone", async () => {
    const h = held();
    const other = song("x", { provider: "local" }), verified = song("v", { provenance: { catalog: { verified: true } } });
    for (let round = 0; round < 2; round++) {
      const done = h.resolve([other, verified, song("a"), song("none")]);
      await h.drain();
      expect((await done).map(t => t.id)).toEqual(["x", "v", "mb:a", "none"]);
    }
    expect(h.asked).toEqual(["a", "none", "none"]);
  });

  it("waits only for the chosen song when the rest is left for later, and swaps the ones it knows", async () => {
    const h = held();
    const known = h.resolve([song("b")]);
    await h.drain(); await known;
    const tracks = [song("a"), song("b"), song("chosen"), song("a"), song("chosen")];
    const done = h.resolve(tracks, 2, false);
    expect(h.asked).toEqual(["b", "chosen"]);
    await h.drain();
    expect((await done).map(t => t.id)).toEqual(["a", "mb:b", "mb:chosen", "a", "mb:chosen"]);
    expect(h.asked).toEqual(["b", "chosen"]);
  });

  it("keeps a limited number of matches, the recently used ones, and still asks once per song", async () => {
    const asked: string[] = [];
    const resolve = createRadioSongResolver(async track => { asked.push(track.id); return { status: "resolved", track: { ...track, id: `mb:${track.id}` } }; });
    const many = Array.from({ length: 10_000 }, (_, i) => song(`s${i}`));
    expect((await resolve([...many, ...many])).map(t => t.id)).toEqual([...many, ...many].map(t => `mb:${t.id}`));
    expect(asked).toHaveLength(10_000);
    const last = many.slice(-RADIO_SONG_CACHE_LIMIT), oldest = last[0]!;
    // Used again, so the next new song pushes out the second oldest.
    await resolve([oldest]); await resolve([song("new")]);
    asked.length = 0;
    expect((await resolve([oldest, ...last.slice(2), song("new")])).every(t => t.id.startsWith("mb:"))).toBe(true);
    expect(asked).toEqual([]);
    await resolve([last[1]!, many[0]!]);
    expect(asked).toEqual([last[1]!.id, "s0"]);
  });

  it("keeps the song when the request fails", async () => {
    const resolve = createRadioSongResolver(async () => { throw new Error("offline"); });
    expect((await resolve([song("a")]))[0].id).toBe("a");
  });
});
