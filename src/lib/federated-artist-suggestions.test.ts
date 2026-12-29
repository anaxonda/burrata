import { describe, expect, it, vi } from "vitest";
import { createArtistSuggestionSearch, mergeArtistSuggestions } from "./federated-artist-suggestions";
import type { ArtistProvider } from "./artist-types";

function artist(provider: ArtistProvider, id: string) {
  return { artist: { provider, id }, name: "Same artist name", sourceUrl: "https://example.test" };
}

describe("federated artist suggestions", () => {
  it("keeps a row in place when a verified provider relation arrives and keeps namesakes separate", () => {
    const selected = artist("musicbrainz", "selected");
    const neighbor = artist("musicbrainz", "neighbor");
    const linked = artist("youtube-music", "verified");
    const namesake = artist("youtube-music", "unverified");
    expect(mergeArtistSuggestions([selected, neighbor], [
      { ...linked, verifiedLinks: [selected.artist] },
      namesake,
    ])).toEqual([{ ...selected, verifiedLinks: [linked.artist] }, neighbor, namesake]);
  });

  it("keeps conflicting links out of existing rows", () => {
    const selected = artist("musicbrainz", "selected");
    const neighbor = artist("musicbrainz", "neighbor");
    const ambiguous = artist("youtube-music", "ambiguous");
    expect(mergeArtistSuggestions([selected, neighbor], [
      { ...ambiguous, verifiedLinks: [selected.artist, neighbor.artist] },
    ])).toEqual([selected, neighbor]);
  });

  it("publishes a fast provider immediately, bounds a slow one, and caches per account", async () => {
    vi.useFakeTimers();
    try {
      const start = createArtistSuggestionSearch();
      const publish = vi.fn();
      const slow = vi.fn((_term: string, _signal: AbortSignal) => new Promise<never>(() => {}));
      const fast = vi.fn(async () => Array.from({ length: 7 }, (_, id) => artist("musicbrainz", String(id))));
      const sources = [
        { provider: "musicbrainz" as const, scope: "public", lookup: fast },
        { provider: "spotify" as const, scope: "account-a", lookup: slow },
      ];
      const finished = start("Fixture", sources, new AbortController().signal, publish);
      await vi.advanceTimersByTimeAsync(0);
      expect(publish).toHaveBeenCalledExactlyOnceWith("musicbrainz", Array.from({ length: 5 }, (_, id) => artist("musicbrainz", String(id))));
      await vi.advanceTimersByTimeAsync(1500);
      await finished;
      expect(slow.mock.calls[0]![1].aborted).toBe(true);

      const spotify = vi.fn(async () => [artist("spotify", "1")]);
      const account = { provider: "spotify" as const, scope: "account-a", lookup: spotify };
      await start("fixture", [account, sources[0]!], new AbortController().signal, publish);
      await start("FIXTURE", [account], new AbortController().signal, publish);
      expect(fast).toHaveBeenCalledTimes(1);
      expect(spotify).toHaveBeenCalledTimes(1);
      await start("fixture", [{ ...account, scope: "account-b" }], new AbortController().signal, publish);
      expect(spotify).toHaveBeenCalledTimes(2);
      await vi.advanceTimersByTimeAsync(24 * 60 * 60 * 1000);
      await start("fixture", [account], new AbortController().signal, publish);
      expect(spotify).toHaveBeenCalledTimes(3);
    } finally {
      vi.useRealTimers();
    }
  });

  it.each(["failure", "timeout"])("pauses MusicBrainz after %s while other rows keep arriving", async mode => {
    vi.useFakeTimers();
    try {
      const search = createArtistSuggestionSearch();
      const lookup = vi.fn(async (_term: string, signal: AbortSignal) => {
        if (mode === "failure") throw new Error("OPERATION_FAILED");
        return new Promise<never>((_, reject) => signal.addEventListener("abort", () => reject()));
      });
      const publish = vi.fn();
      const run = (term: string) => search(term, [
        { provider: "musicbrainz", scope: "public", lookup },
        { provider: "bandcamp", scope: "public", lookup: async () => [artist("bandcamp", term)] },
      ], new AbortController().signal, publish);
      const first = run("ab");
      await vi.advanceTimersByTimeAsync(0);
      expect(publish).toHaveBeenCalledExactlyOnceWith("bandcamp", [artist("bandcamp", "ab")]);
      await vi.advanceTimersByTimeAsync(1500);
      await first;
      await run("abc");
      expect(lookup).toHaveBeenCalledTimes(1);
      expect(publish).toHaveBeenCalledTimes(2);
      await vi.advanceTimersByTimeAsync(15_000);
      const retry = run("abcd");
      await vi.advanceTimersByTimeAsync(1500);
      await retry;
      expect(lookup).toHaveBeenCalledTimes(2);
    } finally { vi.useRealTimers(); }
  });

  it.each([0, 16_000])("backs off after cancellation and waits for the actual request (%i ms)", async delay => {
    vi.useFakeTimers();
    try {
      const search = createArtistSuggestionSearch();
      const controller = new AbortController();
      let finish!: () => void;
      const lookup = vi.fn(() => new Promise<never[]>(resolve => { finish = () => resolve([]); }));
      const run = (term: string, signal = new AbortController().signal) =>
        search(term, [{ provider: "musicbrainz", scope: "public", lookup }], signal, vi.fn());
      const first = run("ab", controller.signal);
      await vi.advanceTimersByTimeAsync(350);
      controller.abort();
      await first;
      if (!delay) finish();
      await vi.advanceTimersByTimeAsync(delay);
      const next = run("abc");
      await vi.advanceTimersByTimeAsync(0);
      expect(lookup).toHaveBeenCalledTimes(1);
      finish();
      await next;
      await vi.advanceTimersByTimeAsync(15_000);
      const retry = run("abcd");
      await vi.advanceTimersByTimeAsync(0);
      expect(lookup).toHaveBeenCalledTimes(2);
      finish();
      await retry;
    } finally { vi.useRealTimers(); }
  });

  it("ignores a stale provider reply after query cancellation", async () => {
    const search = createArtistSuggestionSearch();
    const controller = new AbortController();
    const publish = vi.fn();
    let resolve!: (rows: ReturnType<typeof artist>[]) => void;
    const lookup = () => new Promise<ReturnType<typeof artist>[]>(ready => { resolve = ready; });
    const finished = search("Fixture", [{ provider: "musicbrainz", scope: "public", lookup }], controller.signal, publish);
    await Promise.resolve();
    controller.abort();
    resolve([artist("musicbrainz", "stale")]);
    await finished;
    expect(publish).not.toHaveBeenCalled();
  });
});
