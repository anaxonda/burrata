import { afterEach, describe, expect, it, vi } from "vitest";
import { chapterOrigin } from "./chapter-origin";
import type { NativePlaybackSnapshot, Track } from "./types";
import { onPlaybackTakeover } from "./playback-claim";
import { BEAT_MAX_POLLS, BUSY_RETRY_MS, HOST_BUSY_TEXT, LOOKUP_SLOW_TEXT, STATIONS_BUSY_TEXT, WebPlaybackBackend, playsOpus, webBeatKey, watchWebBeats, wantsAac, worthTryingAgain, type WebPlaybackDeps } from "./web-playback";

class FakeAudio {
  src = "";
  currentTime = 0;
  duration = NaN;
  paused = true;
  volume = 1;
  preload = "";
  readyState = 4;
  private handlers = new Map<string, Set<() => void>>();
  addEventListener(name: string, handler: () => void) {
    if (!this.handlers.has(name)) this.handlers.set(name, new Set());
    this.handlers.get(name)!.add(handler);
  }
  fire(name: string) { for (const handler of this.handlers.get(name) ?? []) handler(); }
  async play() { this.paused = false; this.fire("playing"); }
  pause() { this.paused = true; }
  load() {}
  removeAttribute(name: string) { if (name === "src") this.src = ""; }
}

const track = (id: string, extra: Partial<Track> = {}): Track =>
  ({ id, provider: "local", providerId: id, sourceUrl: id, title: `Title ${id}`, artist: "Artist", favorite: false, provenance: null, durationSeconds: 100, ...extra }) as Track;

function setup(options: { stationDetails?: WebPlaybackDeps["stationDetails"]; transcoded?: boolean; mediaSession?: unknown; onPlayed?: WebPlaybackDeps["onPlayed"]; preferAac?: boolean; nativeOpus?: boolean; mimeType?: string; getStatus?: number; getError?: string } = {}) {
  const audios: FakeAudio[] = [];
  const fetchCalls: string[] = [];
  const signStream = vi.fn(async (id: string) => ({ url: `/v1/stream/${id}?dev=d&exp=1&sig=s`, downloadUrl: `/v1/stream/${id}/download?dev=d`, expiresInSeconds: 3600 }));
  const backend = new WebPlaybackBackend({
    signStream, stationDetails: options.stationDetails, artworkUrl: track => track.artworkUrl ?? null,
    createAudio: () => { const audio = new FakeAudio(); audios.push(audio); return audio as unknown as HTMLAudioElement; },
    fetch: (async (url: string, init?: RequestInit) => {
      fetchCalls.push(`${init?.method} ${url}`);
      return new Response(null, { status: init?.method ? 200 : options.getStatus ?? 200, headers: { "accept-ranges": options.transcoded ? "none" : "bytes", "x-burrata-duration": "100", "content-type": options.mimeType ?? "audio/flac", ...(options.getError ? { "x-burrata-error": options.getError } : {}) } });
    }) as unknown as typeof fetch,
    mediaSession: (options.mediaSession ?? null) as MediaSession | null,
    onPlayed: options.onPlayed,
    preferAac: options.preferAac,
    nativeOpus: options.nativeOpus,
  });
  const states: NativePlaybackSnapshot[] = [];
  backend.on("native-playback-state", (payload) => states.push(payload as NativePlaybackSnapshot));
  return { backend, audios, fetchCalls, signStream, states };
}
const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

describe("WebPlaybackBackend", () => {
  it("never exports a station tuned without saving it, so it is neither saved nor handed over", async () => {
    const { backend } = setup();
    const station = track("radio:rb:temp", { provider: "radio", provenance: { sourceKind: "radio", temporaryRadio: true } });
    await backend.command({ action: "play", tracks: [station], index: 0 });
    await settle();
    expect(backend.exportSession()).toMatchObject({ queue: [], index: 0, position: 0 });
    await backend.command({ action: "play", tracks: [track("a"), station, track("b")], index: 2 });
    await settle();
    expect(backend.exportSession().queue.map(row => row.id)).toEqual(["a", "b"]);
    expect(backend.exportSession().index).toBe(1);
    backend.dispose();
  });

  it("asks a guest's relisting after a refused song and signs once more only when it was listed again", async () => {
    for (const listed of [true, false]) {
      const { backend, signStream } = setup();
      const relist = vi.fn(async () => listed);
      (backend as unknown as { deps: WebPlaybackDeps }).deps.relist = relist;
      signStream.mockRejectedValueOnce(Object.assign(new Error("not allowed"), { status: 403 }));
      await backend.command({ action: "play", tracks: [track("a")], index: 0 });
      await settle();
      expect(relist).toHaveBeenCalledTimes(1);
      expect(signStream).toHaveBeenCalledTimes(listed ? 2 : 1);
      backend.dispose();
    }
  });

  describe("fade out and pause", () => {
    const playing = async () => {
      const made = setup();
      await made.backend.command({ action: "play", tracks: [track("a")], index: 0 });
      await settle();
      await made.backend.command({ action: "volume", volume: 0.8 });
      vi.useFakeTimers();
      return made;
    };
    afterEach(() => vi.useRealTimers());

    it("fades the sound out, then pauses, and leaves the volume setting alone", async () => {
      const { backend, audios } = await playing();
      await backend.command({ action: "pause", fade: true, fadeSeconds: 1 });
      await vi.advanceTimersByTimeAsync(500);
      expect(backend.snapshot()).toMatchObject({ paused: false, fading: true, volume: 0.8 });
      expect(audios[0].volume).toBeLessThan(0.5);
      await vi.advanceTimersByTimeAsync(700);
      expect(backend.snapshot()).toMatchObject({ paused: true, fading: false, volume: 0.8 });
      expect(audios[0].volume).toBeCloseTo(0.8);
      backend.dispose();
    });

    it("comes back on resume and pauses at once on a second press", async () => {
      const { backend, audios } = await playing();
      await backend.command({ action: "pause", fade: true, fadeSeconds: 3 });
      await vi.advanceTimersByTimeAsync(1500);
      await backend.command({ action: "resume" });
      await vi.advanceTimersByTimeAsync(400);
      expect(backend.snapshot()).toMatchObject({ paused: false, fading: false });
      expect(audios[0].volume).toBeCloseTo(0.8);
      await backend.command({ action: "pause", fade: true, fadeSeconds: 3 });
      await backend.command({ action: "pause" });
      expect(backend.snapshot()).toMatchObject({ paused: true, fading: false });
      expect(audios[0].volume).toBeCloseTo(0.8);
      backend.dispose();
    });

    it("leaves the next song, or the finished queue, paused when the song ends first", async () => {
      for (const queue of [["a", "b"], ["a"]]) {
        const { backend, audios } = setup();
        await backend.command({ action: "play", tracks: queue.map(id => track(id)), index: 0 });
        await settle();
        await backend.command({ action: "pause", fade: true, fadeSeconds: 10 });
        const audio = audios.find(element => element.src.includes("/a?"))!;
        Object.assign(audio, { ended: true });
        audio.fire("ended");
        await settle();
        expect(backend.snapshot()).toMatchObject({ paused: true, fading: false, currentIndex: queue.length - 1, position: 0 });
        expect(audios.every(element => element.paused)).toBe(true);
        backend.dispose();
      }
    });

    it("pauses after the marked song as before, also after a fade that was called off", async () => {
      for (const calledOff of [false, true]) {
        const { backend, audios } = setup();
        await backend.command({ action: "play", tracks: [track("a"), track("b"), track("c")], index: 0 });
        await settle();
        vi.useFakeTimers();
        if (calledOff) {
          await backend.command({ action: "pause", fade: true, fadeSeconds: 3 });
          await vi.advanceTimersByTimeAsync(500);
          await backend.command({ action: "resume" });
          await vi.advanceTimersByTimeAsync(500);
        }
        vi.useRealTimers();
        const end = async (id: string) => {
          const audio = audios.find(element => element.src.includes(`/${id}?`))!;
          Object.assign(audio, { ended: true });
          audio.fire("ended");
          await settle();
          Object.assign(audio, { ended: false });
        };
        const marked = backend.snapshot().entryId!;
        await backend.command({ action: "pause_after", entryId: marked });
        expect(backend.snapshot().pauseAfterEntryId).toBe(marked);
        await end("a");
        expect(backend.snapshot()).toMatchObject({ paused: true, currentIndex: 1, position: 0, pauseAfterEntryId: null });
        // Without a mark the queue goes on by itself.
        await backend.command({ action: "resume" });
        await settle();
        await end("b");
        expect(backend.snapshot()).toMatchObject({ paused: false, currentIndex: 2 });
        backend.dispose();
      }
    });

    it("pauses normally where the volume cannot be changed", async () => {
      const made = setup();
      // An iPhone: the volume reads 1 whatever is written.
      for (const audio of made.audios) Object.defineProperty(audio, "volume", { get: () => 1, set: () => {} });
      await made.backend.command({ action: "play", tracks: [track("a")], index: 0 });
      await settle();
      expect(made.audios.length).toBeGreaterThan(0);
      expect(made.backend.snapshot().canFade).toBe(false);
      await made.backend.command({ action: "pause", fade: true, fadeSeconds: 3 });
      expect(made.backend.snapshot()).toMatchObject({ paused: true });
      made.backend.dispose();
    });
  });

  describe("pause after a queue entry", () => {
    it("rejects a stale current request after repeat-all wraps, while explicit upcoming IDs remain valid", async () => {
      const { backend } = setup();
      await backend.command({ action: "play", tracks: [track("a"), track("a")], index: 1 });
      await backend.command({ action: "repeat", mode: "all" });
      const [first, last] = backend.snapshot().queueEntryIds!;
      await backend.command({ action: "next" });
      await backend.command({ action: "pause_after", entryId: first, expectedEntryId: first });
      for (const expectedEntryId of [last, first]) {
        await expect(backend.command({ action: "pause_after", entryId: last, expectedEntryId })).rejects.toThrow();
      }
      expect(backend.snapshot().pauseAfterEntryId).toBe(first);
      await backend.command({ action: "pause_after", entryId: last });
      expect(backend.snapshot().pauseAfterEntryId).toBe(last);
      backend.dispose();
    });

    it("withdraws the ready standby and waits for actual EOF, then resumes the successor once", async () => {
      const { backend, audios } = setup();
      await backend.command({ action: "play", tracks: [track("a"), track("b")], index: 0 });
      await settle();
      expect(audios[1].src).toContain("/b?");
      const [a, b] = backend.snapshot().queueEntryIds!;
      await backend.command({ action: "pause_after", entryId: a });
      expect(audios[1].src).toBe("");
      await backend.command({ action: "pause" });
      audios[0].fire("ended");
      await backend.command({ action: "seek", position: 99 });
      await backend.command({ action: "resume" });
      audios[0].currentTime = 101;
      audios[0].fire("timeupdate");
      expect(backend.snapshot()).toMatchObject({ pauseAfterEntryId: a, entryId: a, paused: false });
      audios[0].fire("ended");
      audios[0].fire("ended");
      expect(backend.snapshot()).toMatchObject({
        pauseAfterEntryId: null, entryId: b, position: 0, paused: true, status: "paused", naturalQueueEnd: false,
      });
      expect(audios.every(audio => audio.paused && !audio.src)).toBe(true);
      audios[0].currentTime = 0; // A real element resets its clock on load().
      await backend.command({ action: "resume" });
      expect(backend.snapshot()).toMatchObject({ entryId: b, paused: false });
      await backend.command({ action: "previous" });
      expect(backend.snapshot().entryId).toBe(a);
      backend.dispose();
    });

    it("follows a reordered duplicate, moves and cancels the marker and clears it on removal", async () => {
      const { backend, audios } = setup();
      await backend.command({ action: "play", tracks: [track("a"), track("a"), track("b")], index: 0 });
      const [first, second, b] = backend.snapshot().queueEntryIds!;
      await backend.command({ action: "pause_after", entryId: first });
      await backend.command({ action: "pause_after", entryId: second });
      await backend.command({ action: "reorder", from: 1, to: 2 });
      expect(backend.snapshot()).toMatchObject({ pauseAfterEntryId: second, queueEntryIds: [first, b, second] });
      await backend.command({ action: "remove", index: 2 });
      expect(backend.snapshot().pauseAfterEntryId).toBeNull();
      await backend.command({ action: "pause_after", entryId: first });
      await backend.command({ action: "pause_after", entryId: null });
      audios[0].fire("ended");
      await settle();
      expect(backend.snapshot()).toMatchObject({ entryId: b, paused: false });
      backend.dispose();
    });

    it("keeps the shuffle plan, skips repeat-one once and suppresses final radio continuation", async () => {
      const { backend, audios } = setup();
      await backend.command({ action: "play", tracks: [track("a"), track("b")], index: 0 });
      const [first, second] = backend.snapshot().queueEntryIds!;
      await backend.command({ action: "shuffle", enabled: true });
      await backend.command({ action: "repeat", mode: "one" });
      await backend.command({ action: "pause_after", entryId: first });
      audios[0].fire("ended");
      expect(backend.snapshot()).toMatchObject({ entryId: second, paused: true, repeat: "one" });
      await backend.command({ action: "repeat", mode: "off" });
      await backend.command({ action: "resume" });
      await settle();
      expect(backend.diagnostics().standbySrc).toBe("");
      await backend.command({ action: "pause_after", entryId: second });
      audios.find(audio => !audio.paused)!.fire("ended");
      expect(backend.snapshot()).toMatchObject({ entryId: second, paused: true, naturalQueueEnd: false, position: 0 });
      backend.dispose();
    });

    it("drops pending preparation, invalidates old events and skips explicitly without consuming a boundary", async () => {
      const { backend, audios, signStream } = setup();
      let resolve!: (signed: Awaited<ReturnType<typeof signStream>>) => void;
      signStream.mockImplementationOnce(async () => ({ url: "/a", downloadUrl: "", expiresInSeconds: 3600 }))
        .mockImplementationOnce(() => new Promise(done => { resolve = done; }));
      await backend.command({ action: "play", tracks: [track("a"), track("b")], index: 0 });
      const [a, b] = backend.snapshot().queueEntryIds!;
      await backend.command({ action: "pause_after", entryId: a });
      resolve({ url: "/stale", downloadUrl: "", expiresInSeconds: 3600 });
      await settle();
      expect(audios[1].src).toBe("");
      await backend.command({ action: "next" });
      expect(backend.snapshot()).toMatchObject({ entryId: b, paused: false, pauseAfterEntryId: null });
      await backend.command({ action: "pause_after", entryId: b });
      await backend.command({ action: "play", tracks: [track("b")], index: 0 });
      Object.assign(audios[0], { ended: false }).fire("ended");
      expect(backend.snapshot()).toMatchObject({ paused: false, pauseAfterEntryId: null });
      await expect(backend.command({ action: "pause_after", entryId: b })).rejects.toThrow();
      backend.dispose();
    });

    it.each(["next", "previous"] as const)("clears the marker when manual %s restarts the same entry", async action => {
      const { backend, audios } = setup();
      try {
        await backend.command({ action: "play", tracks: [track("a")], index: 0 });
        await backend.command({ action: "repeat", mode: "all" });
        const [entryId] = backend.snapshot().queueEntryIds!;
        await backend.command({ action: "pause_after", entryId });
        await backend.command({ action: "seek", position: 20 });
        expect(backend.snapshot().pauseAfterEntryId).toBe(entryId);

        await backend.command({ action });
        expect(backend.snapshot()).toMatchObject({ entryId, pauseAfterEntryId: null, position: 0, paused: false });
        audios[0].fire("ended");
        await settle();
        expect(backend.snapshot()).toMatchObject({ entryId, pauseAfterEntryId: null, paused: false });
      } finally {
        backend.dispose();
      }
    });

    it("publishes actual upcoming shuffle IDs independently of row position", async () => {
      const { backend } = setup();
      const random = vi.spyOn(Math, "random").mockReturnValue(0.99);
      try {
        await backend.command({ action: "play", tracks: [track("a"), track("b"), track("c")], index: 0 });
        const [a, b, c] = backend.snapshot().queueEntryIds!;
        await backend.command({ action: "shuffle", enabled: true });
        await backend.command({ action: "next" });
        expect(backend.snapshot()).toMatchObject({ entryId: c, pauseAfterUpcomingEntryIds: [b] });
        await backend.command({ action: "pause_after", entryId: b });
        await expect(backend.command({ action: "pause_after", entryId: a })).rejects.toThrow();
        expect(backend.snapshot().pauseAfterEntryId).toBe(b);

        await backend.command({ action: "repeat", mode: "all" });
        expect(backend.snapshot().pauseAfterUpcomingEntryIds).toEqual([a, b]);
        await backend.command({ action: "shuffle", enabled: false });
        expect(backend.snapshot().pauseAfterUpcomingEntryIds).toBeUndefined();
      } finally {
        random.mockRestore();
        backend.dispose();
      }
    });

    it("clears an unreachable marker on non-looping queue exhaustion", async () => {
      const { backend, audios } = setup();
      try {
        await backend.command({ action: "play", tracks: [track("a"), track("b")], index: 0 });
        const [a, b] = backend.snapshot().queueEntryIds!;
        await backend.command({ action: "pause_after", entryId: b });
        await backend.command({ action: "reorder", from: 1, to: 0 });
        expect(backend.snapshot()).toMatchObject({ entryId: a, queueEntryIds: [b, a], pauseAfterEntryId: b });

        audios[0].fire("ended");
        expect(backend.snapshot()).toMatchObject({ entryId: a, status: "ended", naturalQueueEnd: true, pauseAfterEntryId: null });
      } finally {
        backend.dispose();
      }
    });

    it("does not arm an indefinite station or confuse failed lookup with EOF", async () => {
      const { backend, signStream } = setup();
      const station = track("radio:rb:x", { provider: "radio", provenance: { sourceKind: "radio" } });
      await backend.command({ action: "restore", tracks: [track("a"), station], index: 0,
        volume: 1, position: 0, repeat: "off", shuffle: false });
      const [a, live] = backend.snapshot().queueEntryIds!;
      await expect(backend.command({ action: "pause_after", entryId: live })).rejects.toThrow();
      await backend.command({ action: "pause_after", entryId: a });
      expect(signStream).not.toHaveBeenCalled();
      signStream.mockRejectedValueOnce(new Error("no source"));
      await backend.command({ action: "resume" });
      expect(backend.snapshot()).toMatchObject({ pauseAfterEntryId: null, entryId: live, paused: false });
      backend.dispose();
    });
  });

  describe("the silence under the songs on iOS", () => {
    const start = async () => {
      vi.useFakeTimers();
      const silence = new FakeAudio(), songs: FakeAudio[] = [];
      const signStream = vi.fn(async (id: string) => {
        if (id.startsWith("bad")) throw new Error("no source");
        return { url: `/v1/stream/${id}?sig=s`, downloadUrl: "", expiresInSeconds: 3600 };
      });
      const keys: Record<string, () => void> = {};
      const mediaSession = { setActionHandler: (name: string, handler: () => void) => { keys[name] = handler; }, metadata: null, playbackState: "none" } as unknown as MediaSession;
      vi.stubGlobal("MediaMetadata", class {});
      const backend = new WebPlaybackBackend({
        signStream, mediaSession,
        createAudio: () => { const audio = new FakeAudio(); songs.push(audio); return audio as unknown as HTMLAudioElement; },
        createSilence: () => silence as unknown as HTMLAudioElement,
        fetch: (async () => new Response(null, { headers: { "accept-ranges": "bytes", "x-burrata-duration": "100" } })) as unknown as typeof fetch,
      });
      const pauses = vi.spyOn(silence, "pause"), plays = vi.spyOn(silence, "play");
      const play = async (...ids: string[]) => { await backend.command({ action: "play", tracks: ids.map(id => track(id)), index: 0 }); await vi.advanceTimersByTimeAsync(0); };
      const end = async () => {
        const playing = songs.find(audio => !audio.paused)!;
        playing.paused = true; playing.fire("ended");
        await vi.advanceTimersByTimeAsync(0);
      };
      return { backend, silence, songs, pauses, plays, play, end, keys };
    };
    afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals(); });

    it("goes on through every change of song and rests when the queue has ended", async () => {
      const { backend, silence, pauses, plays, play, end } = await start();
      await play("a", "b", "c");
      expect(silence.paused).toBe(false);
      await end(); await end();
      await vi.advanceTimersByTimeAsync(5000);
      expect(backend.snapshot()).toMatchObject({ trackId: "c", paused: false });
      expect(plays).toHaveBeenCalledTimes(1);
      expect(pauses).not.toHaveBeenCalled();
      await end();
      await vi.advanceTimersByTimeAsync(1000);
      expect(silence.paused).toBe(true);
      backend.dispose();
    });

    it("stops at once with a pause and starts again with the song", async () => {
      const { backend, silence, play } = await start();
      await play("a");
      await backend.command({ action: "pause" });
      expect(silence.paused).toBe(true);
      await backend.command({ action: "resume" });
      expect(silence.paused).toBe(false);
      await backend.command({ action: "stop" });
      expect(silence.paused).toBe(true);
      await vi.advanceTimersByTimeAsync(5000);
      expect(silence.paused).toBe(true);
      backend.dispose();
    });

    it("keeps a locked iPhone awake for ten minutes after a pause", async () => {
      vi.stubGlobal("document", { hidden: true });
      try {
        const { backend, silence, play } = await start();
        await play("a");
        await backend.command({ action: "pause" });
        await vi.advanceTimersByTimeAsync(9 * 60_000);
        expect(silence.paused).toBe(false);
        expect(backend.snapshot().paused).toBe(true);
        await backend.command({ action: "resume" });
        await vi.advanceTimersByTimeAsync(2 * 60_000);
        expect(silence.paused).toBe(false);
        await backend.command({ action: "pause" });
        await vi.advanceTimersByTimeAsync(10 * 60_000);
        expect(silence.paused).toBe(true);
        backend.dispose();
      } finally { vi.unstubAllGlobals(); }
    });

    it("lets a paused station go and plays it live again from the lock screen", async () => {
      vi.stubGlobal("document", { hidden: true });
      const { backend, silence, songs, keys } = await start();
      const connected = () => songs.filter(audio => audio.src).length;
      await backend.command({ action: "play", tracks: [track("radio:rb:x", { provider: "radio", provenance: { sourceKind: "radio" } })], index: 0 });
      await vi.advanceTimersByTimeAsync(0);
      expect(connected()).toBe(1);
      keys.pause();
      expect(connected()).toBe(0);
      expect(backend.snapshot()).toMatchObject({ status: "paused", paused: true, trackId: "radio:rb:x" });
      await vi.advanceTimersByTimeAsync(9 * 60_000);
      expect(silence.paused).toBe(false);
      keys.play();
      await vi.advanceTimersByTimeAsync(0);
      expect(connected()).toBe(1);
      expect(backend.snapshot()).toMatchObject({ status: "playing", paused: false });
      expect(silence.paused).toBe(false);
      // After ten minutes it may sleep; Play in the app still works.
      keys.pause();
      await vi.advanceTimersByTimeAsync(11 * 60_000);
      expect(silence.paused).toBe(true);
      await backend.command({ action: "resume" });
      expect(connected()).toBe(1);
      expect(silence.paused).toBe(false);
      backend.dispose();
    });

    it("takes the lock screen's Pause for Play only after a pause of the user", async () => {
      const { backend, silence, play, end, keys } = await start();
      vi.stubGlobal("document", { hidden: true });
      await play("a");
      keys.pause();
      keys.pause();
      await vi.advanceTimersByTimeAsync(0);
      expect(backend.snapshot().paused).toBe(false);
      // The queue ended: the silence still sounds for a moment, but nothing may start.
      await end();
      keys.pause();
      keys.pause();
      await vi.advanceTimersByTimeAsync(0);
      expect(backend.snapshot().paused).toBe(true);
      expect(silence.paused).toBe(true);
      // The same when a song breaks off, while the silence still sounds.
      await play("a");
      await (backend as unknown as { onFailure(message: string): Promise<void> }).onFailure("broken");
      expect(silence.paused).toBe(false);
      keys.pause();
      keys.pause();
      await vi.advanceTimersByTimeAsync(0);
      expect(backend.snapshot().paused).toBe(true);
      // Another device's paused queue takes the place of the paused song.
      await play("a");
      keys.pause();
      await backend.adopt({ ...backend.exportSession(), queue: [track("z")], index: 0 }, false);
      keys.pause();
      await vi.advanceTimersByTimeAsync(0);
      expect(backend.snapshot()).toMatchObject({ trackId: "z", paused: true });
      backend.dispose();
    });

    it("does not break off while a song without a source is skipped, but rests when nothing plays", async () => {
      const { backend, silence, pauses, play, end } = await start();
      await play("a", "bad1", "b", "bad2", "bad3");
      await end();
      expect(backend.snapshot()).toMatchObject({ trackId: "b", paused: false });
      await vi.advanceTimersByTimeAsync(5000);
      expect(pauses).not.toHaveBeenCalled();
      expect(silence.paused).toBe(false);
      await end();
      await vi.advanceTimersByTimeAsync(5000);
      expect(backend.snapshot().paused).toBe(true);
      expect(silence.paused).toBe(true);
      backend.dispose();
    });
  });

  it.each([["audio/flac", false, "flac"], ["audio/webm", true, "opus"], ["audio/mp4", false, "aac"], ["audio/x-other", false, undefined]] as const)("reports the format the browser gets (%s)", async (mimeType, transcoded, codec) => {
    const { backend } = setup({ mimeType, transcoded });
    await backend.command({ action: "play", tracks: [track("a")], index: 0 });
    await settle();
    expect(backend.snapshot().quality).toMatchObject({ mimeType, sourceKind: "stream" });
    expect(backend.snapshot().quality.codec).toBe(codec);
  });

  describe("a loaded song that stands still while it plays", () => {
    const start = async () => {
      vi.useFakeTimers();
      const made = setup();
      await made.backend.command({ action: "play", tracks: [track("a"), track("b")], index: 0 });
      await vi.advanceTimersByTimeAsync(0);
      const active = () => made.audios.find(audio => audio.src.includes("/a?") && !audio.paused)!;
      return { ...made, active };
    };
    afterEach(() => { vi.useRealTimers(); });

    it("gets a push first, and goes on in the other element at the same place if that does not help", async () => {
      const { backend, audios, active } = await start();
      const first = active();
      first.currentTime = 0.28;
      const play = vi.spyOn(first, "play");
      await vi.advanceTimersByTimeAsync(3000);
      expect(play).not.toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(1000);
      expect(play).toHaveBeenCalledTimes(1);
      expect(first.currentTime).toBe(0.28);
      await vi.advanceTimersByTimeAsync(5000);
      const second = active();
      expect(second).not.toBe(first);
      expect(first.src).not.toContain("/a?");
      second.fire("loadedmetadata");
      expect(second.currentTime).toBe(0.28);
      expect(backend.snapshot()).toMatchObject({ trackId: "a", paused: false });
      // It plays: nothing more happens, and the next song is prepared again.
      for (let time = 1; time < 40; time++) { second.currentTime = time; await vi.advanceTimersByTimeAsync(1000); }
      expect(active()).toBe(second);
      expect(audios.some(audio => audio.src.includes("/b?"))).toBe(true);
      backend.dispose();
    });

    it("is left alone longer at the end of a song whose length Safari guessed too short", async () => {
      const { backend, active } = await start();
      const audio = active();
      audio.duration = audio.currentTime = 56.9;
      const play = vi.spyOn(audio, "play");
      await vi.advanceTimersByTimeAsync(14_000);
      expect(play).not.toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(3000);
      expect(play).toHaveBeenCalledTimes(1);
      const renewals = vi.spyOn(backend as unknown as { unfreeze(attempt: number): Promise<void> }, "unfreeze").mockResolvedValue();
      await vi.advanceTimersByTimeAsync(3_600_000);
      expect(renewals).toHaveBeenCalledTimes(4);
      backend.dispose();
    });

    it("is left alone while it loads, is paused, or the system paused it", async () => {
      const { backend, active } = await start();
      const audio = active();
      audio.currentTime = 5;
      audio.readyState = 2;
      const play = vi.spyOn(audio, "play");
      await vi.advanceTimersByTimeAsync(20_000);
      audio.readyState = 4; audio.paused = true;
      await vi.advanceTimersByTimeAsync(20_000);
      audio.paused = false;
      await backend.command({ action: "pause" });
      await vi.advanceTimersByTimeAsync(20_000);
      expect(play).not.toHaveBeenCalled();
      expect(vi.getTimerCount()).toBe(0);
      backend.dispose();
    });

    it("changes songs with the screen off without touching the ended element at once", async () => {
      const { backend, audios, active } = await start();
      const page = Object.assign(new EventTarget(), { hidden: true });
      vi.stubGlobal("document", page);
      try {
        const first = active(), other = audios.find(audio => audio !== first)!;
        expect(other.src).toContain("/b?");
        await backend.command({ action: "queue", mode: "append", tracks: [track("c")] });
        Object.assign(first, { paused: true, ended: true });
        first.fire("ended");
        await vi.advanceTimersByTimeAsync(0);
        expect(backend.snapshot()).toMatchObject({ trackId: "b", paused: false });
        expect(first.src).toContain("/a?");
        for (let time = 1; time < 6; time++) { other.currentTime = time; await vi.advanceTimersByTimeAsync(1000); }
        expect(first.src).toContain("/c?");
        expect(other.paused).toBe(false);
      } finally { vi.unstubAllGlobals(); backend.dispose(); }
    });

    it("keeps the shown song when the system starts the prepared one instead", async () => {
      const { backend, audios, active } = await start();
      const first = active(), other = audios.find(audio => audio !== first)!;
      first.currentTime = 7;
      await other.play();
      await vi.advanceTimersByTimeAsync(0);
      other.fire("loadedmetadata");
      expect(backend.snapshot()).toMatchObject({ trackId: "a", paused: false });
      expect(active()).toBe(other);
      expect(other.currentTime).toBe(7);
      expect(first.paused).toBe(true);
      backend.dispose();
    });

    it("stays paused when the system starts the prepared song", async () => {
      const { backend, audios, active } = await start();
      const first = active(), other = audios.find(audio => audio !== first)!;
      await backend.command({ action: "pause" });
      await other.play();
      await vi.advanceTimersByTimeAsync(5000);
      expect(backend.snapshot()).toMatchObject({ trackId: "a", paused: true });
      expect([first.paused, other.paused]).toEqual([true, true]);
      backend.dispose();
    });

    it("is given up after a few tries", async () => {
      const { backend, signStream, active } = await start();
      active().currentTime = 5;
      await vi.advanceTimersByTimeAsync(120_000);
      const asked = signStream.mock.calls.length;
      await vi.advanceTimersByTimeAsync(600_000);
      expect(signStream.mock.calls.length).toBe(asked);
      expect(asked).toBeLessThan(14);
      backend.dispose();
    });
  });

  it("keeps each entry's playlist: songs added later do not claim it", async () => {
    const { backend } = setup();
    await backend.command({ action: "play", tracks: [track("a"), track("b")], index: 0, queueSource: { playlistId: "p1", positions: [0, null] } });
    await settle();
    expect(backend.snapshot().queueSource).toEqual({ playlistId: "p1", occurrenceId: "" });
    await backend.command({ action: "queue", mode: "next", tracks: [track("c")] });
    await backend.command({ action: "next" });
    await settle();
    expect(backend.snapshot().trackId).toBe("c");
    expect(backend.snapshot().queueSource).toBeNull();
    await backend.command({ action: "previous" });
    await settle();
    expect(backend.snapshot().queueSource?.playlistId).toBe("p1");
    await backend.command({ action: "play", tracks: [track("a")], index: 0 });
    await settle();
    expect(backend.snapshot().queueSource).toBeNull();
  });

  describe("a station", () => {
    const station = track("radio:rb:x", { provider: "radio", providerId: "rb:x", durationSeconds: null, provenance: { sourceKind: "radio" } } as Partial<Track>);

    it("is connected only while it plays, and counts as one play", async () => {
      const onPlayed = vi.fn();
      const { backend, audios, signStream } = setup({ onPlayed, transcoded: true });
      await backend.command({ action: "play", tracks: [station], index: 0 });
      const element = audios.find(audio => audio.src)!;
      element.currentTime = 6; element.fire("timeupdate");
      expect(onPlayed).toHaveBeenCalledTimes(1);
      await backend.command({ action: "pause" });
      expect(audios.every(audio => !audio.src && audio.paused)).toBe(true);
      expect(backend.snapshot()).toMatchObject({ status: "paused", paused: true, currentIndex: 0 });
      element.currentTime = 0;
      await backend.command({ action: "resume" });
      expect(audios.filter(audio => audio.src && !audio.paused)).toHaveLength(1);
      expect(backend.snapshot()).toMatchObject({ status: "playing", paused: false });
      element.currentTime = 6; element.fire("timeupdate");
      expect(onPlayed).toHaveBeenCalledTimes(1);
      expect(signStream).toHaveBeenCalledTimes(1);
      backend.dispose();
    });

    it("paused while it is signed never connects until Play", async () => {
      const { backend, audios, signStream } = setup();
      let answer!: () => void;
      signStream.mockImplementationOnce((id) => new Promise(resolve => { answer = () => resolve({ url: `/v1/stream/${id}`, downloadUrl: "", expiresInSeconds: 3600 }); }));
      const playing = backend.command({ action: "play", tracks: [station], index: 0 });
      await settle();
      await backend.command({ action: "pause" });
      answer();
      await playing;
      expect(audios.every(audio => !audio.src)).toBe(true);
      expect(backend.snapshot()).toMatchObject({ status: "paused", paused: true });
      await backend.command({ action: "resume" });
      expect(audios.filter(audio => audio.src && !audio.paused)).toHaveLength(1);
      backend.dispose();
    });

    it("next in the queue is not opened before its turn", async () => {
      const { backend, audios } = setup();
      await backend.command({ action: "play", tracks: [track("a"), station], index: 0 });
      await settle();
      expect(audios.filter(audio => audio.src)).toHaveLength(1);
      await backend.command({ action: "next" });
      expect(backend.snapshot()).toMatchObject({ trackId: "radio:rb:x", status: "playing" });
      backend.dispose();
    });

    it("says so when too many guests listen to radio", async () => {
      vi.useFakeTimers();
      try {
        const { backend, audios } = setup({ transcoded: true, getStatus: 503, getError: "STATIONS_BUSY" });
        await backend.command({ action: "play", tracks: [station], index: 0 });
        const current = audios.find(audio => audio.src)!;
        current.play = async function (this: FakeAudio) { this.fire("error"); throw new DOMException("no", "NotSupportedError"); };
        current.fire("error");
        await vi.advanceTimersByTimeAsync(BUSY_RETRY_MS * 10);
        expect(backend.snapshot()).toMatchObject({ status: "failed", playerMessage: STATIONS_BUSY_TEXT });
        expect(worthTryingAgain(STATIONS_BUSY_TEXT)).toBe(true);
        backend.dispose();
      } finally { vi.useRealTimers(); }
    });
  });

  it("follows station songs without changing the queue and ignores late metadata after leaving", async () => {
    vi.useFakeTimers();
    const station = track("radio:main", { provider: "radio", providerId: "main", title: "Main Mix", provenance: { sourceKind: "radio" } });
    const song = (title: string) => ({ nowPlaying: { stationId: "main", artist: "Artist", title, sourceUrl: "", metadataConfidence: "station" } });
    let finish!: (result: ReturnType<typeof song>) => void;
    const stationDetails = vi.fn<NonNullable<WebPlaybackDeps["stationDetails"]>>()
      .mockResolvedValueOnce({ ...song("First"), songId: "radio_song:first" }).mockResolvedValueOnce(song("Second"))
      .mockResolvedValueOnce({ nowPlaying: null }).mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
    const { backend } = setup({ stationDetails });
    try {
      await backend.command({ action: "play", tracks: [station], index: 0 });
      await vi.advanceTimersByTimeAsync(0);
      expect(stationDetails).toHaveBeenCalledWith("main");
      expect(backend.snapshot().radioNowPlaying?.title).toBe("First");
      expect(backend.snapshot().radioNowPlaying?.id).toBe("radio_song:first");
      await vi.advanceTimersByTimeAsync(15000);
      expect(backend.snapshot().radioNowPlaying?.title).toBe("Second");
      expect(backend.snapshot().queue[0].title).toBe("Main Mix");
      await vi.advanceTimersByTimeAsync(15000);
      expect(backend.snapshot().radioNowPlaying).toBeNull();
      await vi.advanceTimersByTimeAsync(15000);
      await backend.command({ action: "play", tracks: [track("local")], index: 0 });
      finish(song("Late"));
      await vi.advanceTimersByTimeAsync(30000);
      expect(backend.snapshot().radioNowPlaying).toBeNull();
      expect(stationDetails).toHaveBeenCalledTimes(4);
    } finally {
      backend.dispose();
      vi.useRealTimers();
    }
  });

  it("signs and reuses the correct whole video for chapters sharing a catalog parent", async () => {
    const { backend, audios, signStream } = setup();
    for (const id of ["abcdefghijk", "lmnopqrstuv", "abcdefghijk"]) {
      const song = track("chapter:" + id, {
        sourceUrl: "https://youtu.be/" + id + "?t=30",
        provenance: { chapter: { parentTrackId: "spotify:shared", parentTitle: "Session" } },
      });
      const video = chapterOrigin(song)!.video!;
      expect(video).toMatchObject({ id: "youtube:" + id, providerId: id, title: "Session",
        sourceUrl: "https://www.youtube.com/watch?v=" + id });
      await backend.command({ action: "play", tracks: [video], index: 0 });
      expect(audios.filter(audio => !audio.paused).map(audio => audio.src))
        .toEqual([`/v1/stream/youtube:${id}?dev=d&exp=1&sig=s`]);
    }
    expect(signStream.mock.calls.map(([id]) => id)).toEqual(["youtube:abcdefghijk", "youtube:lmnopqrstuv"]);
  });

  it("plays a queue through a signed URL and reports the native snapshot shape", async () => {
    const { backend, audios, fetchCalls } = setup();
    await backend.command({ action: "play", tracks: [track("a"), track("b")], index: 0 });
    expect(audios[0].src).toBe("/v1/stream/a?dev=d&exp=1&sig=s");
    expect(fetchCalls[0]).toBe("HEAD /v1/stream/a?dev=d&exp=1&sig=s");
    const snapshot = backend.snapshot();
    expect(snapshot).toMatchObject({ engine: "native", status: "playing", paused: false, trackId: "a", currentIndex: 0, duration: 100, canSeek: true });
    expect(snapshot.queueEntryIds).toHaveLength(2);
    expect(snapshot.queueEntryIds![0]).toBe(snapshot.entryId);
  });

  it("skips the HEAD when the signature already carries the stream info", async () => {
    const fetchCalls: string[] = [];
    const signStream = vi.fn(async (id: string) => ({ url: `/v1/stream/${id}?sig=s`, downloadUrl: `/d/${id}`, expiresInSeconds: 3600, info: { transcoded: false, duration: 90, mimeType: "audio/flac" } }));
    const audios: FakeAudio[] = [];
    const backend = new WebPlaybackBackend({
      signStream,
      createAudio: () => { const audio = new FakeAudio(); audios.push(audio); return audio as unknown as HTMLAudioElement; },
      fetch: (async (url: string, init?: RequestInit) => { fetchCalls.push(`${init?.method} ${url}`); return new Response(null, { status: 200 }); }) as unknown as typeof fetch,
    });
    await backend.command({ action: "play", tracks: [track("a")], index: 0 });
    expect(fetchCalls).toEqual([]);
    expect(signStream).toHaveBeenCalledWith("a", { probe: true }, expect.any(AbortSignal));
    expect(audios[0].src).toBe("/v1/stream/a?sig=s");
    expect(backend.snapshot().duration).toBe(90);
  });

  it("keeps beat tickets on the current entry and cancels a hidden lease", async () => {
    const page = Object.assign(new EventTarget(), { hidden: false });
    vi.stubGlobal("document", page);
    try {
      const streamBeats = vi.fn<NonNullable<WebPlaybackDeps["streamBeats"]>>()
        .mockResolvedValue({ done: false });
      const backend = new WebPlaybackBackend({
        streamBeats,
        signStream: async id => ({ url: "/a", downloadUrl: "/d", expiresInSeconds: 900,
          info: { beatKey: "secret-" + id, transcoded: true, duration: 90, mimeType: "audio/webm" } }),
        createAudio: () => new FakeAudio() as unknown as HTMLAudioElement,
        mediaSession: null,
      });
      await backend.command({ action: "play", tracks: [track("a"), track("b")], index: 0 });
      const snapshot = backend.snapshot();
      expect(webBeatKey(snapshot.entryId)).toBe("secret-a");
      expect(webBeatKey(snapshot.queueEntryIds?.[1])).toBeNull();
      expect(JSON.stringify([snapshot, backend.exportSession()])).not.toContain("secret-");
      expect(streamBeats).not.toHaveBeenCalled();
      const receive = vi.fn();
      const dispose = watchWebBeats("secret-a", "accurate", receive);
      const clientId = streamBeats.mock.calls[0]![0].clientId;
      page.hidden = true;
      page.dispatchEvent(new Event("visibilitychange"));
      expect(streamBeats).toHaveBeenLastCalledWith({ key: "secret-a", mode: "off", clientId });
      page.hidden = false;
      page.dispatchEvent(new Event("visibilitychange"));
      expect(streamBeats.mock.calls[2]![0].clientId).not.toBe(clientId);
      dispose?.();
      expect(streamBeats).toHaveBeenCalledTimes(4);
      expect(receive).not.toHaveBeenCalled();
    } finally { vi.unstubAllGlobals(); }
  });

  it("binds server analysis to probe metadata without copying the signed URL", async () => {
    const id = "b".repeat(64);
    const backend = new WebPlaybackBackend({
      signStream: async () => ({ url: "/stream?sig=fake-secret", downloadUrl: "/download", expiresInSeconds: 900,
        info: { transcoded: false, duration: 90, mimeType: "audio/flac", analysisSourceId: id } }),
      createAudio: () => new FakeAudio() as unknown as HTMLAudioElement,
    });
    await backend.command({ action: "play", tracks: [track("a", { provider: "jellyfin" })], index: 0 });
    expect(backend.snapshot().quality).toMatchObject({ provider: "jellyfin", analysisSourceId: id });
    expect(JSON.stringify(backend.snapshot().quality)).not.toContain("fake-secret");
  });

  it.each([{ aiMatched: true }, { albumSongSource: { kind: "playlist", id: "PLabcdefghijkl", title: "Whole album" } }])("marks an unverified upload, and asks for the source again after it was refused", async origin => {
    const unverified = { id: "youtube:bbbbbbbbbbb", provider: "youtube", title: "Another upload", uploader: null, url: "https://www.youtube.com/watch?v=bbbbbbbbbbb", sourceMetadata: { ...origin, playbackOnly: true } };
    let chosen: typeof unverified | undefined = unverified;
    const signStream = vi.fn(async () => ({ url: "/stream", downloadUrl: "/download", expiresInSeconds: 3600,
      info: { transcoded: false, duration: 90, mimeType: "audio/mpeg", ...(chosen ? { unverified: chosen } : {}) } }));
    const backend = new WebPlaybackBackend({ signStream, createAudio: () => new FakeAudio() as unknown as HTMLAudioElement });
    const play = () => backend.command({ action: "play", tracks: [track("a")], index: 0 });
    await play();
    expect(backend.snapshot().candidate).toMatchObject({ id: unverified.id, sourceMetadata: unverified.sourceMetadata });
    chosen = undefined;
    backend.forgetSource("a");
    await play();
    expect(signStream).toHaveBeenCalledTimes(2);
    expect(backend.snapshot().candidate).toBeNull();
  });

  it("asks for AAC when the browser cannot play Opus in WebM", async () => {
    const { backend, audios } = setup({ preferAac: true });
    await backend.command({ action: "play", tracks: [track("a")], index: 0 });
    expect(audios[0].src).toContain("format=safari");
    expect(wantsAac("Mozilla/5.0 (Macintosh) AppleWebKit/605 Version/17 Safari/605")).toBe(true);
    expect(wantsAac("Mozilla/5.0 Chrome/120 Safari/537")).toBe(false);
    expect(wantsAac("Mozilla/5.0 (iPhone) AppleWebKit Version/17 Mobile Safari/604")).toBe(true);
  });

  it("seeks pass-through sources with currentTime and transcodes by restarting with ?start=", async () => {
    const pass = setup();
    await pass.backend.command({ action: "play", tracks: [track("a")], index: 0 });
    await pass.backend.command({ action: "seek", position: 42 });
    expect(pass.audios[0].currentTime).toBe(42);
    expect(pass.audios[0].src).not.toContain("start=");

    const transcoded = setup({ transcoded: true });
    await transcoded.backend.command({ action: "play", tracks: [track("a")], index: 0 });
    await transcoded.backend.command({ action: "seek", position: 30.5 });
    expect(transcoded.audios[0].src).toContain("start=30.500");
    transcoded.audios[0].currentTime = 2;
    expect(transcoded.backend.snapshot().position).toBeCloseTo(32.5);
  });

  it("moves between tracks, preloads the next into the second element and swaps without a gap", async () => {
    const { backend, audios, signStream } = setup();
    await backend.command({ action: "play", tracks: [track("a"), track("b"), track("c")], index: 0 });
    await settle();
    expect(audios[1].src).toContain("/v1/stream/b");
    const before = signStream.mock.calls.length;
    await backend.command({ action: "next" });
    expect(backend.snapshot().trackId).toBe("b");
    expect(audios[1].paused).toBe(false);
    expect(audios[0].src).toBe("");
    // b was already signed and probed: nothing new was fetched for it.
    expect(signStream.mock.calls.filter(([id]) => id === "b")).toHaveLength(1);
    expect(signStream.mock.calls.length).toBeGreaterThanOrEqual(before);
    await settle();
    expect(audios[0].src).toContain("/v1/stream/c");
  });

  it("advances when a track ends, honours repeat modes and stops at the end", async () => {
    const { backend, audios } = setup();
    await backend.command({ action: "play", tracks: [track("a"), track("b")], index: 0 });
    const active = () => audios.find((audio) => audio.src && !audio.paused)!;
    active().fire("ended");
    await settle();
    expect(backend.snapshot().trackId).toBe("b");
    active().fire("ended");
    await settle();
    expect(backend.snapshot()).toMatchObject({ status: "ended", paused: true, naturalQueueEnd: true });

    await backend.command({ action: "repeat", mode: "all" });
    await backend.command({ action: "select", index: 1 });
    active().fire("ended");
    await settle();
    expect(backend.snapshot().trackId).toBe("a");

    await backend.command({ action: "repeat", mode: "one" });
    const again = active();
    again.currentTime = 50;
    again.fire("ended");
    await settle();
    expect(backend.snapshot().trackId).toBe("a");
    expect(again.currentTime).toBe(0);
  });

  it("plays a full shuffle cycle without repeats and goes back through history", async () => {
    const { backend } = setup();
    const ids = ["a", "b", "c", "d"];
    await backend.command({ action: "play", tracks: ids.map((id) => track(id)), index: 0 });
    await backend.command({ action: "shuffle", enabled: true });
    const seen = [backend.snapshot().trackId];
    for (let i = 0; i < 3; i++) {
      await backend.command({ action: "next" });
      seen.push(backend.snapshot().trackId);
    }
    expect(new Set(seen).size).toBe(4);
    await backend.command({ action: "previous" });
    expect(backend.snapshot().trackId).toBe(seen[2]);
  });

  it("edits the queue: next, append, reorder, remove and tracks the current entry", async () => {
    const { backend } = setup();
    await backend.command({ action: "play", tracks: [track("a"), track("b")], index: 0 });
    await backend.command({ action: "queue", tracks: [track("x")], mode: "next", origin: "userQueued" });
    await backend.command({ action: "queue", tracks: [track("y")], mode: "append" });
    let snapshot = backend.snapshot();
    expect(snapshot.queue.map((t) => t.id)).toEqual(["a", "x", "b", "y"]);
    expect(snapshot.queueUserQueuedEntryIds).toEqual([snapshot.queueEntryIds![1]]);
    await backend.command({ action: "reorder", from: 3, to: 0 });
    snapshot = backend.snapshot();
    expect(snapshot.queue.map((t) => t.id)).toEqual(["y", "a", "x", "b"]);
    expect(snapshot.currentIndex).toBe(1);
    await backend.command({ action: "remove", index: 0 });
    expect(backend.snapshot()).toMatchObject({ currentIndex: 0, trackId: "a" });
    await backend.command({ action: "remove", index: 0 });
    expect(backend.snapshot().trackId).toBe("x");
  });

  it("sorts only the upcoming entries, keeping the current one and every entry id", async () => {
    const { backend } = setup();
    await backend.command({ action: "play", tracks: [track("c"), track("z"), track("b"), track("a")], index: 0 });
    const before = backend.snapshot();
    const idOf = new Map(before.queue.map((t, i) => [t.id, before.queueEntryIds![i]]));
    await backend.command({ action: "sort_upcoming", field: "title", direction: "asc" });
    const after = backend.snapshot();
    expect(after.currentIndex).toBe(0);
    expect(after.queue[0]!.id).toBe("c");
    expect(after.queue.slice(1).map(t => t.title)).toEqual([...after.queue.slice(1).map(t => t.title)].sort());
    after.queue.forEach((t, i) => expect(after.queueEntryIds![i]).toBe(idOf.get(t.id)));
    expect(after.queueRevision).toBeGreaterThan(before.queueRevision!);
  });

  it("acknowledges a reorder with the new queueRevision so multi-step moves chain, and refuses a stale one", async () => {
    const { backend } = setup();
    await backend.command({ action: "play", tracks: [track("a"), track("b"), track("c"), track("d")], index: 0 });
    let revision = backend.snapshot().queueRevision!;
    for (const [from, to] of [[3, 2], [2, 1], [1, 0]] as const) {
      const ack = await backend.command({ action: "reorder", from, to, expectedQueueRevision: revision });
      expect(ack && ack.queueRevision).toBe(revision + 1);
      revision = ack!.queueRevision!;
    }
    expect(backend.snapshot().queue.map((t) => t.id)).toEqual(["d", "a", "b", "c"]);
    await expect(backend.command({ action: "reorder", from: 1, to: 0, expectedQueueRevision: revision - 1 })).rejects.toThrow();
    expect(backend.snapshot().queue.map((t) => t.id)).toEqual(["d", "a", "b", "c"]);
  });

  it("refreshes a failed browser stream only for a current queue occurrence", async () => {
    const id = "fakeVideo01";
    const item = track("youtube:" + id, {
      provider: "youtube", providerId: id, sourceUrl: "https://www.youtube.com/watch?v=" + id,
      provenance: { catalogProvider: "youtube-music", userSelectedSource: true },
    });
    const signStream = vi.fn(async () => ({ url: "/s", downloadUrl: "/d", expiresInSeconds: 3600 }));
    let ready = false;
    const backend = new WebPlaybackBackend({
      signStream, createAudio: () => new FakeAudio() as unknown as HTMLAudioElement,
      fetch: async () => new Response(null, { status: ready ? 200 : 404 }), mediaSession: null,
    });
    await backend.command({ action: "play", tracks: [item, item], index: 0 });
    const failed = backend.snapshot();
    expect(failed.status).toBe("failed");
    const retry = { action: "select" as const, index: failed.currentIndex, expectedEntryId: failed.entryId!,
      expectedQueueRevision: failed.queueRevision, retryOtherYoutubeSource: true };
    await expect(backend.command({ ...retry, expectedEntryId: "stale" })).rejects.toThrow();
    ready = true;
    signStream.mockClear();
    await backend.command(retry);
    expect(signStream).toHaveBeenCalledTimes(1);
    expect(backend.snapshot()).toMatchObject({ status: "playing", entryId: failed.entryId,
      queueEntryIds: failed.queueEntryIds, queue: [item, item] });
    backend.dispose();
  });

  it("skips a track the server cannot stream, then reports failure when all fail", async () => {
    const backend = new WebPlaybackBackend({
      signStream: async (id) => ({ url: `/s/${id}`, downloadUrl: `/d/${id}`, expiresInSeconds: 3600 }),
      createAudio: () => new FakeAudio() as unknown as HTMLAudioElement,
      fetch: (async (url: string) => new Response(null, { status: url.endsWith("/bad") ? 404 : 200 })) as unknown as typeof fetch,
      mediaSession: null,
    });
    await backend.command({ action: "play", tracks: [track("bad"), track("good")], index: 0 });
    expect(backend.snapshot()).toMatchObject({ trackId: "good", status: "playing" });
    const allBad = new WebPlaybackBackend({
      signStream: async (id) => ({ url: `/s/${id}`, downloadUrl: `/d/${id}`, expiresInSeconds: 3600 }),
      createAudio: () => new FakeAudio() as unknown as HTMLAudioElement,
      fetch: (async () => new Response(null, { status: 404 })) as unknown as typeof fetch,
      mediaSession: null,
    });
    await allBad.command({ action: "play", tracks: [track("bad"), track("worse")], index: 0 });
    expect(allBad.snapshot()).toMatchObject({ status: "failed", paused: true });
    expect(allBad.snapshot().playerMessage).toMatch(/no playable source/);
  });

  it("asks a Safari that plays Opus for it, and for AAC once when a song does not start", async () => {
    const { backend, audios, signStream } = setup({ preferAac: true, nativeOpus: true, mimeType: "audio/webm", getStatus: 502 });
    await backend.command({ action: "play", tracks: [track("a"), track("b")], index: 0 });
    expect(audios[0].src).toContain("format=safari-opus");
    expect(signStream).toHaveBeenCalledWith("a", { probe: true, format: "safari-opus" }, expect.any(AbortSignal));
    audios[0].fire("error");
    await settle();
    expect(backend.snapshot()).toMatchObject({ trackId: "a", status: "playing" });
    expect(audios[0].src).toMatch(/\/v1\/stream\/a.*format=safari$/);
    // AAC failing too is an ordinary failure: on to the next song, which gets its own try with Opus.
    audios[0].fire("error");
    await settle();
    expect(backend.snapshot().trackId).toBe("b");
    expect(backend.diagnostics().src).toContain("format=safari-opus");
  });

  it.each(["error", "ended"])("goes on with AAC where an Opus song breaks off in Safari (%s), and does not skip it", async (event) => {
    const { backend, audios } = setup({ preferAac: true, nativeOpus: true, mimeType: "audio/webm" });
    await backend.command({ action: "play", tracks: [track("a"), track("b")], index: 0 });
    audios[0].currentTime = 31;
    audios[0].fire(event);
    await settle();
    expect(backend.snapshot()).toMatchObject({ trackId: "a", status: "playing" });
    expect(audios[0].src).toMatch(/\/v1\/stream\/a.*format=safari(&|$)/);
    expect(backend.snapshot().position).toBeCloseTo(31, 0);
    // The end of the AAC file is the end of the song.
    audios[0].currentTime = 60;
    audios[0].fire("ended");
    await settle();
    expect(backend.snapshot().trackId).toBe("b");
  });

  it("counts one play once when Safari goes on with AAC after it was counted", async () => {
    const onPlayed = vi.fn();
    const { backend, audios } = setup({ preferAac: true, nativeOpus: true, mimeType: "audio/webm", onPlayed });
    await backend.command({ action: "play", tracks: [track("a"), track("b")], index: 0 });
    audios[0].currentTime = 31;
    audios[0].fire("timeupdate");
    expect(onPlayed).toHaveBeenCalledTimes(1);
    audios[0].fire("error");
    await settle();
    audios[0].currentTime = 12;
    audios[0].fire("timeupdate");
    expect(backend.snapshot()).toMatchObject({ trackId: "a", status: "playing" });
    expect(onPlayed).toHaveBeenCalledTimes(1);
  });

  it("an Opus song that played to its end moves on as before", async () => {
    const { backend, audios } = setup({ preferAac: true, nativeOpus: true, mimeType: "audio/webm" });
    await backend.command({ action: "play", tracks: [track("a"), track("b")], index: 0 });
    audios[0].currentTime = 9999;
    audios[0].fire("ended");
    await settle();
    expect(backend.snapshot().trackId).toBe("b");
  });

  it("takes a browser at its word only when it is sure about both Opus containers", () => {
    expect(playsOpus({ canPlayType: () => "probably" })).toBe(true);
    expect(playsOpus({ canPlayType: (type) => type.startsWith("audio/webm") ? "probably" : "" })).toBe(false);
    expect(playsOpus({ canPlayType: () => "maybe" })).toBe(false);
    expect(playsOpus(null)).toBe(false);
  });

  it("stops after three failures in a row instead of racing through the queue", async () => {
    const { backend, signStream } = setup();
    signStream.mockResolvedValue({ url: "/s", downloadUrl: "/d", expiresInSeconds: 3600, probeError: { status: 404 } } as never);
    await backend.command({ action: "play", tracks: ["a", "b", "c", "d", "e", "f"].map((id) => track(id)), index: 0 });
    expect(signStream).toHaveBeenCalledTimes(3);
    expect(backend.snapshot()).toMatchObject({ status: "failed", paused: true, trackId: "c", playerMessage: "This track has no playable source." });
    // The next press gets its own three tries.
    await backend.command({ action: "next" });
    expect(signStream).toHaveBeenCalledTimes(6);
    expect(backend.snapshot()).toMatchObject({ status: "failed", paused: true, trackId: "f" });
  });

  it.each(["pause", "stop"] as const)("a %s while failing tracks are being skipped ends the skipping", async (action) => {
    const { backend, signStream, audios } = setup();
    let answer!: () => void;
    signStream.mockImplementation((id: string) => id === "a"
      ? Promise.reject(new Error("broken"))
      : new Promise((resolve) => { answer = () => resolve({ url: `/s/${id}`, downloadUrl: "/d", expiresInSeconds: 3600 }); }));
    const playing = backend.command({ action: "play", tracks: [track("a"), track("b"), track("c")], index: 0 });
    await settle();
    expect(backend.snapshot()).toMatchObject({ trackId: "b", status: "resolving" });
    await backend.command({ action });
    answer();
    await playing;
    await settle();
    expect(backend.snapshot()).toMatchObject({ trackId: "b", paused: true, status: action === "stop" ? "idle" : "paused" });
    expect(audios.every((audio) => audio.paused)).toBe(true);
    // A pause only preloads the following track; a stop asks for nothing more.
    expect(signStream).toHaveBeenCalledTimes(action === "stop" ? 2 : 3);
  });

  it("does not skip on when a paused track fails", async () => {
    const { backend, audios, signStream } = setup();
    await backend.command({ action: "play", tracks: [track("a"), track("b")], index: 0 });
    signStream.mockClear();
    await backend.command({ action: "pause" });
    audios[0].fire("error");
    await settle();
    expect(backend.snapshot()).toMatchObject({ trackId: "a", paused: true, status: "failed" });
    expect(signStream).not.toHaveBeenCalled();
  });

  it("sets MediaSession metadata and routes lock-screen actions to the player", async () => {
    const handlers = new Map<string, (details?: unknown) => void>();
    const session = { metadata: null as unknown, playbackState: "none", setActionHandler: (name: string, handler: () => void) => handlers.set(name, handler), setPositionState: vi.fn() };
    const Metadata = vi.fn(function (this: Record<string, unknown>, init: Record<string, unknown>) { Object.assign(this, init); });
    vi.stubGlobal("MediaMetadata", Metadata);
    const { backend } = setup({ mediaSession: session });
    await backend.command({ action: "play", tracks: [track("a", { album: "Album" }), track("b")], index: 0 });
    expect(session.metadata).toMatchObject({ title: "Title a", artist: "Artist", album: "Album" });
    expect(session.playbackState).toBe("playing");
    backend.setMediaArtwork("a", "https://img.test/alternate.jpg");
    await settle();
    expect(session.metadata).toMatchObject({ artwork: [{ src: "https://img.test/alternate.jpg" }] });
    expect(backend.snapshot().track?.artworkUrl).toBeFalsy();
    handlers.get("nexttrack")!();
    await settle();
    expect(backend.snapshot().trackId).toBe("b");
    expect(session.metadata).toMatchObject({ artwork: [] });
    handlers.get("pause")!();
    expect(backend.snapshot().paused).toBe(true);
    expect(session.playbackState).toBe("paused");
    handlers.get("play")!();
    await settle();
    expect(backend.snapshot().paused).toBe(false);
    handlers.get("seekto")!({ seekTime: 12 });
    await settle();
    expect(backend.snapshot().position).toBe(12);
    vi.unstubAllGlobals();
  });

  it("drops a waiting Play for the browser's own buttons, not for what the player does itself", async () => {
    const handlers = new Map<string, (details?: unknown) => void>();
    const session = { metadata: null as unknown, playbackState: "none", setActionHandler: (name: string, handler: () => void) => handlers.set(name, handler), setPositionState: vi.fn() };
    vi.stubGlobal("MediaMetadata", vi.fn());
    const { backend, audios } = setup({ mediaSession: session });
    let dropped = 0;
    const stop = onPlaybackTakeover(() => { dropped++; });
    try {
      await backend.command({ action: "play", tracks: [track("a"), track("b"), track("c")], index: 0 });
      for (const audio of audios) audio.fire("ended");
      await settle();
      expect(backend.snapshot().trackId).toBe("b");
      await backend.command({ action: "pause" });
      expect(dropped).toBe(0);
      for (const [at, name] of ["play", "pause", "nexttrack", "previoustrack", "stop"].entries()) {
        handlers.get(name)!();
        expect(dropped).toBe(at + 1);
        await settle();
      }
    } finally { stop(); vi.unstubAllGlobals(); }
  });

  it("records a play after five seconds and exports/adopts sessions", async () => {
    const played: string[] = [];
    const { backend, audios } = setup({ onPlayed: (t) => played.push(t.id) });
    await backend.command({ action: "play", tracks: [track("a"), track("b")], index: 1 });
    audios[0].currentTime = 2;
    audios[0].fire("timeupdate");
    expect(played).toEqual([]);
    audios[0].currentTime = 6;
    audios[0].fire("timeupdate");
    audios[0].fire("timeupdate");
    expect(played).toEqual(["b"]);
    const session = backend.exportSession();
    expect(session).toMatchObject({ index: 1, repeat: "off", shuffle: false });
    expect(session.position).toBeCloseTo(6);

    const other = setup();
    await other.backend.adopt({ ...session, position: 33 }, false);
    expect(other.backend.snapshot()).toMatchObject({ trackId: "b", paused: true, status: "paused" });
    // Restoring resolves nothing: no signing, no HEAD, no source set until resume.
    expect(other.signStream).not.toHaveBeenCalled();
    expect(other.fetchCalls).toEqual([]);
    expect(other.backend.snapshot().position).toBe(33);
    await other.backend.command({ action: "resume" });
    expect(other.signStream).toHaveBeenCalledTimes(1);
    other.audios[0].fire("loadedmetadata");
    expect(other.audios[0].currentTime).toBe(33);
    expect(other.backend.snapshot().paused).toBe(false);
  });

  it("restores a session paused even when the provider cannot resolve it", async () => {
    const { backend, signStream } = setup();
    signStream.mockRejectedValue(new Error("provider down"));
    await backend.adopt({ queue: [track("a"), track("b")] as never, index: 0, position: 4, repeat: "off", shuffle: false, volume: 1 }, false);
    expect(signStream).not.toHaveBeenCalled();
    expect(backend.snapshot()).toMatchObject({ trackId: "a", paused: true, status: "paused" });
  });

  it("does not repeat a refused probe with a HEAD", async () => {
    const { backend, signStream, fetchCalls } = setup();
    signStream.mockResolvedValue({ url: "/v1/stream/a?sig=s", downloadUrl: "/d/a", expiresInSeconds: 3600, probeError: { status: 404 } } as never);
    await backend.command({ action: "play", tracks: [track("a")], index: 0 });
    expect(fetchCalls).toEqual([]);
    expect(backend.snapshot()).toMatchObject({ status: "failed", playerMessage: "This track has no playable source." });
  });

  it("asks again when the host is busy looking up other songs", async () => {
    vi.useFakeTimers();
    try {
      const { backend, signStream } = setup();
      const ready = await signStream("a");
      signStream.mockClear();
      signStream.mockResolvedValueOnce({ url: "/v1/stream/a?sig=s", downloadUrl: "/d/a", expiresInSeconds: 3600, probeError: { status: 503 } } as never);
      signStream.mockResolvedValue(ready as never);
      const playing = backend.command({ action: "play", tracks: [track("a")], index: 0 });
      await vi.advanceTimersByTimeAsync(BUSY_RETRY_MS);
      await playing;
      expect(signStream.mock.calls.length).toBeGreaterThan(1);
      expect(backend.snapshot().status).not.toBe("failed");
    } finally { vi.useRealTimers(); }
  });

  it("keeps a Spotify cooldown on the current song without retrying or skipping", async () => {
    const { backend, signStream } = setup();
    signStream.mockResolvedValue({ url: "/s", expiresInSeconds: 3600,
      probeError: { status: 503, code: "SPOTIFY_RATE_LIMITED" } } as never);
    await backend.command({ action: "play", tracks: [track("a"), track("b")], index: 0 });
    const playerMessage = "Spotify is limiting song lookups. Try again later.";
    expect(backend.snapshot()).toMatchObject({ status: "failed", paused: true, trackId: "a", playerMessage });
    expect(worthTryingAgain(playerMessage)).toBe(true);
    expect(signStream.mock.calls.map(([id]) => id)).toEqual(["a"]);
  });

  it("shows a generic AI refusal on a guest stream", async () => {
    const { backend, signStream } = setup();
    signStream.mockResolvedValue({url:"/s", downloadUrl:"/d", expiresInSeconds:3600, probeError:{status:404,code:"AI_MATCHING_UNAVAILABLE"}} as never);
    await backend.command({action:"play", tracks:[track("a")], index:0});
    expect(backend.snapshot().playerMessage).toBe("This track has no playable source. AI matching isn't available right now.");
  });

  it("stays on a song the server is still looking for, and plays it when it is found", async () => {
    vi.useFakeTimers();
    try {
      const { backend, signStream } = setup();
      const ready = await signStream("a");
      signStream.mockClear();
      const slow = { url: "/s", downloadUrl: "/d", expiresInSeconds: 3600, probeError: { status: 503, code: "LOOKUP_TIMEOUT" } };
      signStream.mockResolvedValue(slow as never);
      const playing = backend.command({ action: "play", tracks: ["a", "b", "c", "d"].map((id) => track(id)), index: 0 });
      await vi.advanceTimersByTimeAsync(BUSY_RETRY_MS / 2);
      expect(backend.snapshot()).toMatchObject({ status: "resolving", trackId: "a" });
      await vi.advanceTimersByTimeAsync(BUSY_RETRY_MS * 10);
      await playing;
      expect(signStream.mock.calls.map(([id]) => id)).toEqual(["a", "a", "a"]);
      expect(backend.snapshot()).toMatchObject({ status: "failed", paused: true, trackId: "a", playerMessage: LOOKUP_SLOW_TEXT });
      signStream.mockResolvedValue(ready as never);
      await backend.command({ action: "resume" });
      expect(backend.snapshot()).toMatchObject({ status: "playing", trackId: "a" });
    } finally { vi.useRealTimers(); }
  });

  it("plays the shuffle track it preloaded", async () => {
    const { backend, signStream } = setup();
    const tracks = Array.from({ length: 30 }, (_, i) => track(`t${i}`));
    await backend.command({ action: "shuffle", enabled: true });
    await backend.command({ action: "play", tracks, index: 0 });
    await settle();
    const preloaded = signStream.mock.calls[signStream.mock.calls.length - 1][0];
    await backend.command({ action: "next" });
    expect(backend.snapshot().trackId).toBe(preloaded);
  });

  it("sets volume locally and emits state and position events", async () => {
    const { backend, audios, states } = setup();
    await backend.command({ action: "play", tracks: [track("a")], index: 0 });
    await backend.command({ action: "volume", volume: 0.25 });
    expect(audios[0].volume).toBe(0.25);
    expect(backend.snapshot().volume).toBe(0.25);
    const positions: unknown[] = [];
    backend.on("native-playback-position", (event) => positions.push(event));
    audios[0].currentTime = 3;
    audios[0].fire("timeupdate");
    expect(positions[0]).toMatchObject({ position: 3, generation: backend.snapshot().generation });
    expect(states[states.length - 1].revision).toBeGreaterThan(states[0].revision);
  });
});

describe("a server with no free conversion", () => {
  function busySetup(answer: () => number) {
    const audios: FakeAudio[] = [];
    const backend = new WebPlaybackBackend({
      signStream: async (id: string) => ({ url: `/v1/stream/${id}?sig=s`, downloadUrl: `/d/${id}`, expiresInSeconds: 3600, info: { transcoded: true, duration: 100, mimeType: "audio/webm" } }),
      createAudio: () => { const audio = new FakeAudio(); audios.push(audio); return audio as unknown as HTMLAudioElement; },
      fetch: (async () => new Response(null, { status: answer() })) as unknown as typeof fetch,
      mediaSession: null,
    });
    return { backend, audios };
  }
  const tracks = [track("a"), track("b")];

  it("waits for it and plays the same track", async () => {
    vi.useFakeTimers();
    const { backend, audios } = busySetup(() => 503);
    await backend.command({ action: "play", tracks, index: 0 });
    const current = audios[0];
    current.fire("error");
    await vi.advanceTimersByTimeAsync(0);
    expect(backend.snapshot()).toMatchObject({ status: "buffering", trackId: "a" });
    await vi.advanceTimersByTimeAsync(BUSY_RETRY_MS);
    expect(current.src).toBe("/v1/stream/a?sig=s");
    expect(backend.snapshot()).toMatchObject({ status: "playing", trackId: "a" });
    backend.dispose();
    vi.useRealTimers();
  });

  it("says the host is busy after a few tries, skips nothing, and plays on the next press", async () => {
    vi.useFakeTimers();
    let asked = 0;
    const { backend, audios } = busySetup(() => { asked++; return 503; });
    await backend.command({ action: "play", tracks, index: 0 });
    let failing = true;
    const current = audios[0];
    current.play = async function (this: FakeAudio) { if (failing) { this.fire("error"); throw new DOMException("no", "NotSupportedError"); } this.paused = false; this.fire("playing"); };
    current.fire("error");
    await vi.advanceTimersByTimeAsync(BUSY_RETRY_MS * 10);
    expect(asked).toBe(5);
    expect(backend.snapshot()).toMatchObject({ status: "failed", paused: true, trackId: "a", playerMessage: HOST_BUSY_TEXT });
    failing = false;
    await backend.command({ action: "resume" });
    expect(backend.snapshot()).toMatchObject({ status: "playing", trackId: "a" });
    backend.dispose();
    vi.useRealTimers();
  });

  it("still skips a track that fails for another reason", async () => {
    const { backend, audios } = busySetup(() => 502);
    await backend.command({ action: "play", tracks, index: 0 });
    audios[0].fire("error");
    await settle();
    expect(backend.snapshot().trackId).toBe("b");
    backend.dispose();
  });
});

describe("beat polling while the server has no answer yet", () => {
  it("slows down after half a minute, keeps the view lease, and still takes a late result", async () => {
    vi.useFakeTimers();
    vi.stubGlobal("document", Object.assign(new EventTarget(), { hidden: false }));
    try {
      let ready = false;
      const at: number[] = [];
      const streamBeats = vi.fn(async () => { at.push(Date.now()); return { done: ready }; });
      new WebPlaybackBackend({ signStream: vi.fn(), streamBeats, createAudio: () => new FakeAudio() as unknown as HTMLAudioElement } as never);
      const receive = vi.fn();
      const dispose = watchWebBeats("ticket", "light", receive);
      await vi.advanceTimersByTimeAsync(300_000);
      // Two seconds apart for every one of these would be 151 requests.
      expect(at.length).toBeLessThanOrEqual(62);
      expect(Math.max(...at.slice(1).map((time, i) => time - at[i]))).toBeLessThan(8_000);
      ready = true;
      await vi.advanceTimersByTimeAsync(6_000);
      expect(receive).toHaveBeenCalledWith({ done: true });
      const total = at.length;
      await vi.advanceTimersByTimeAsync(60_000);
      expect(at).toHaveLength(total);
      dispose?.();
    } finally {
      vi.useRealTimers();
      vi.unstubAllGlobals();
    }
  });

  it("stops asking after a bounded number of polls, until a seek or the whole song is loaded", async () => {
    vi.useFakeTimers();
    vi.stubGlobal("document", Object.assign(new EventTarget(), { hidden: false }));
    try {
      const asked: string[] = [];
      const streamBeats = vi.fn(async (request: { mode: string }) => { asked.push(request.mode); return { done: false }; });
      const audios: FakeAudio[] = [];
      const backend = new WebPlaybackBackend({
        signStream: vi.fn(async () => ({ url: "/v1/stream/a?sig=s", expiresInSeconds: 3600 })), streamBeats,
        createAudio: () => { const audio = new FakeAudio(); audios.push(audio); return audio as unknown as HTMLAudioElement; },
        fetch: (async () => new Response(null, { headers: { "accept-ranges": "bytes", "x-burrata-duration": "100" } })) as unknown as typeof fetch,
        mediaSession: null,
      } as never);
      await backend.command({ action: "play", tracks: [track("a")], index: 0 });
      const playing = backend.currentAudioElement() as unknown as FakeAudio & { buffered: unknown };
      const unavailable = vi.fn();
      const dispose = watchWebBeats("ticket", "light", vi.fn(), undefined, unavailable);
      const polls = () => asked.filter((mode) => mode !== "off").length;
      await vi.advanceTimersByTimeAsync(3_600_000);
      expect(unavailable).toHaveBeenCalledOnce();
      expect(polls()).toBe(BEAT_MAX_POLLS);
      (document as unknown as EventTarget).dispatchEvent(new Event("visibilitychange"));
      await vi.advanceTimersByTimeAsync(60_000);
      expect(polls()).toBe(BEAT_MAX_POLLS);

      await backend.command({ action: "seek", position: 10 });
      await vi.advanceTimersByTimeAsync(3_600_000);
      expect(polls()).toBe(2 * BEAT_MAX_POLLS);

      playing.duration = 100;
      playing.buffered = { length: 1, start: () => 0, end: () => 100 };
      playing.fire("progress");
      await vi.advanceTimersByTimeAsync(3_600_000);
      playing.fire("progress");
      await vi.advanceTimersByTimeAsync(3_600_000);
      expect(polls()).toBe(3 * BEAT_MAX_POLLS);
      dispose?.();
    } finally {
      vi.useRealTimers();
      vi.unstubAllGlobals();
    }
  });
});
