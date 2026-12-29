import { describe, expect, it, vi } from "vitest";
import { createRadioSongResolver, RADIO_SONG_CACHE_LIMIT, RADIO_SONG_LOOKUP_TIMEOUT_MS, RADIO_SONG_RESOLVE_LIMIT, radioSongNeedsSource, radioSongPlayFailed } from "./radio-song";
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

  it("separates pending and cached matches when recognition changes on the same row", async () => {
    const identified = (isrc: string) => song("same", { provenance: { recognitionIdentifiers: { isrc } } });
    const resolve = createRadioSongResolver(async track => ({
      status: "resolved", track: { ...track, id: (track.provenance as { recognitionIdentifiers: { isrc: string } }).recognitionIdentifiers.isrc },
    }));
    const first = identified("USAAA2600001"), second = identified("USAAA2600002"), third = identified("USAAA2600003");
    expect((await resolve([first, second])).map(t => t.id)).toEqual(["USAAA2600001", "USAAA2600002"]);
    expect((await resolve([second, third], 0, false)).map(t => t.id)).toEqual(["USAAA2600002", "same"]);
    expect((await resolve([third]))[0].id).toBe("USAAA2600003");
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

  it("asks for a chosen song before the backlog, also when the backlog already holds it, and skips a dropped one", async () => {
    const h = held();
    const backlog = Array.from({ length: 8 }, (_, i) => song(`s${i}`));
    const all = h.resolve(backlog);
    const turn = new AbortController();
    const dropped = h.resolve([song("dropped")], 0, false, turn.signal);
    const shared = h.resolve([song("s5")], 0, false, turn.signal);
    const chosen = h.resolve([song("chosen")], 0, false);
    const moved = h.resolve([song("s7")], 0, false);
    turn.abort();
    expect((await dropped)[0]!.id).toBe("dropped");
    await h.drain();
    expect(h.asked).toEqual(["s0", "s1", "s2", "s3", "s7", "chosen", "s5", "s4", "s6"]);
    expect([(await chosen)[0]!.id, (await moved)[0]!.id, (await shared)[0]!.id]).toEqual(["mb:chosen", "mb:s7", "mb:s5"]);
    expect((await all).map(t => t.id)).toEqual(backlog.map(t => `mb:${t.id}`));
    expect(h.peak()).toBe(RADIO_SONG_RESOLVE_LIMIT);
    // Asked for again after it was dropped, it is looked up as usual.
    const again = h.resolve([song("dropped")], 0, false);
    await h.drain();
    expect((await again)[0]!.id).toBe("mb:dropped");
  });

  it("goes on without a match when lookups never end, and frees their slots", async () => {
    vi.useFakeTimers();
    try {
      const asked: string[] = [];
      const resolve = createRadioSongResolver(track => { asked.push(track.id); return new Promise(() => {}); });
      const stuck = resolve(Array.from({ length: RADIO_SONG_RESOLVE_LIMIT }, (_, i) => song(`s${i}`)));
      await vi.advanceTimersByTimeAsync(RADIO_SONG_LOOKUP_TIMEOUT_MS / 2);
      const chosen = resolve([song("chosen")], 0, false);
      await vi.advanceTimersByTimeAsync(RADIO_SONG_LOOKUP_TIMEOUT_MS / 2);
      expect((await stuck).map(t => t.id)).toEqual(["s0", "s1", "s2", "s3"]);
      expect(asked).toEqual(["s0", "s1", "s2", "s3", "chosen"]);
      await vi.advanceTimersByTimeAsync(RADIO_SONG_LOOKUP_TIMEOUT_MS / 2);
      expect((await chosen)[0]!.id).toBe("chosen");
    } finally { vi.useRealTimers(); }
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
