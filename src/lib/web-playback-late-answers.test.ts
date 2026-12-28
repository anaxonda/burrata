import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { playbackToggleAction } from "./playback-controls";
import type { NativePlaybackSnapshot, Track } from "./types";
import { BUSY_RETRY_MS, HOST_BUSY_TEXT, SIGN_TIMEOUT_MS, WebPlaybackBackend, watchWebBeats, webBeatKey, type SignedStream, type WebPlaybackDeps } from "./web-playback";

/** An element that, like a real one, knows its length only after `metadata()`. */
class FakeAudio extends EventTarget {
  private source = "";
  sources: string[] = [];
  currentTime = 0;
  duration = NaN;
  paused = true;
  volume = 1;
  preload = "";
  readyState = 0;
  playError: Error | null = null;
  get src() { return this.source; }
  set src(value: string) { this.source = value; this.sources.push(value); this.currentTime = 0; this.readyState = 0; }
  fire(name: string) { this.dispatchEvent(new Event(name)); }
  metadata() { this.readyState = 4; this.fire("loadedmetadata"); }
  async play() {
    this.paused = false;
    if (this.playError) throw this.playError;
    this.fire("playing");
  }
  pause() { this.paused = true; }
  load() {}
  removeAttribute(name: string) { if (name === "src") { this.source = ""; this.currentTime = 0; this.readyState = 0; } }
}

const track = (id: string, extra: Partial<Track> = {}): Track =>
  ({ id, provider: "local", providerId: id, sourceUrl: id, title: id, artist: "Artist", favorite: false, provenance: null, durationSeconds: 100, ...extra }) as Track;
const flush = () => vi.advanceTimersByTimeAsync(0);
const HOUR = 3_600_000;
/** Time passes while the fake's own clock stands still; without data that does not look like a song that hangs. */
const passes = async (audio: FakeAudio, ms: number) => { audio.readyState = 2; await vi.advanceTimersByTimeAsync(ms); audio.readyState = 4; };

type Pending = { id: string; resolve(extra?: Partial<SignedStream>): void; reject(error: Error): void };

/** `hold`: every signature waits for the test to answer it. */
function setup(options: { hold?: boolean; transcoded?: boolean; fetch?: typeof fetch; deps?: Partial<WebPlaybackDeps> } = {}) {
  const audios: FakeAudio[] = [];
  const pending: Pending[] = [];
  let serial = 0;
  const answer = (id: string): SignedStream => ({ url: `/s/${id}?n=${++serial}`, downloadUrl: "/d", expiresInSeconds: 3600,
    info: { transcoded: options.transcoded ?? false, duration: 100, mimeType: "audio/mpeg", beatKey: `beat-${id}-${serial}` } });
  const signStream = vi.fn((id: string): Promise<SignedStream> => options.hold
    ? new Promise((resolve, reject) => pending.push({ id, resolve: (extra) => resolve({ ...answer(id), ...extra }), reject }))
    : Promise.resolve(answer(id)));
  const backend = new WebPlaybackBackend({
    signStream, mediaSession: null,
    createAudio: () => { const audio = new FakeAudio(); audios.push(audio); return audio as unknown as HTMLAudioElement; },
    fetch: options.fetch ?? (async () => new Response(null, { status: 200 })),
    ...options.deps,
  });
  const events: string[] = [];
  backend.on("native-playback-state", (payload) => events.push(`state ${(payload as NativePlaybackSnapshot).status}`));
  backend.on("native-playback-position", () => events.push("position"));
  const current = () => audios.find((audio) => audio.src === backend.diagnostics().src)!;
  return { backend, audios, pending, signStream, events, current };
}
const loading = (snapshot: NativePlaybackSnapshot) => snapshot.status === "resolving" || snapshot.status === "buffering";
const toggle = (backend: WebPlaybackBackend) => {
  const snapshot = backend.snapshot();
  return playbackToggleAction(snapshot.paused, loading(snapshot));
};

beforeEach(() => { vi.useFakeTimers(); });
afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals(); });

describe("finding 2: ending playback ends the load behind it", () => {
  const endings = {
    "removing the last entry": (backend: WebPlaybackBackend) => backend.command({ action: "remove", index: 1 }),
    "removing every entry": (backend: WebPlaybackBackend) => backend.command({ action: "remove_many", indices: [0, 1] }),
    "adopting an empty session": (backend: WebPlaybackBackend) => backend.adopt({ queue: [], index: 0, position: 0, repeat: "off", shuffle: false, volume: 1 }, true),
    "restoring an empty queue": (backend: WebPlaybackBackend) => backend.command({ action: "restore", tracks: [], index: 0, position: 0, volume: 1, shuffle: false, repeat: "off" } as never),
    "stop": (backend: WebPlaybackBackend) => backend.command({ action: "stop" }),
  };
  for (const [name, end] of Object.entries(endings)) {
    it.each(["resolves", "rejects"] as const)(`${name}, then the signature %s`, async (how) => {
      const { backend, audios, pending, events, signStream } = setup({ hold: true });
      void backend.command({ action: "play", tracks: [track("a"), track("b")], index: 1 });
      await end(backend);
      const after = backend.snapshot();
      expect(after.paused).toBe(true);
      expect(["idle", "ended"]).toContain(after.status);
      events.length = 0;
      if (how === "resolves") pending[0].resolve(); else pending[0].reject(new Error("late"));
      await vi.advanceTimersByTimeAsync(60_000);
      for (const audio of audios) { audio.fire("timeupdate"); audio.fire("error"); }
      expect(audios.flatMap((audio) => audio.sources)).toEqual([]);
      expect(events).toEqual([]);
      expect(backend.snapshot()).toEqual(after);
      expect(signStream).toHaveBeenCalledTimes(1);
    });
  }

  it("removing the loading song with a successor plays only the successor", async () => {
    const { backend, audios, pending } = setup({ hold: true });
    void backend.command({ action: "play", tracks: [track("a"), track("b")], index: 0 });
    void backend.command({ action: "remove", index: 0 });
    pending[1].resolve();
    await flush();
    pending[0].resolve();
    await flush();
    expect(backend.snapshot()).toMatchObject({ trackId: "b", status: "playing" });
    expect(audios.flatMap((audio) => audio.sources)).toEqual([expect.stringContaining("/s/b")]);
  });

  it("quick skipping through ten songs plays the last, whatever order the answers come in", async () => {
    const { backend, audios, pending } = setup({ hold: true });
    void backend.command({ action: "play", tracks: Array.from({ length: 10 }, (_, i) => track(`t${i}`)), index: 0 });
    for (let i = 0; i < 9; i++) void backend.command({ action: "next" });
    for (const request of [...pending].reverse()) { request.resolve(); await flush(); }
    expect(backend.snapshot()).toMatchObject({ trackId: "t9", status: "playing" });
    expect(audios.flatMap((audio) => audio.sources)).toEqual([expect.stringContaining("/s/t9")]);
  });

  it("does not hand over to a preload that has no source yet", async () => {
    const { backend, pending, current } = setup({ hold: true });
    void backend.command({ action: "play", tracks: [track("a"), track("b")], index: 0 });
    pending[0].resolve();
    await flush();
    expect(pending[1].id).toBe("b");
    void backend.command({ action: "next" });
    pending[1].resolve();
    pending[2].resolve();
    await flush();
    expect(backend.snapshot()).toMatchObject({ trackId: "b", status: "playing" });
    expect(current().src).toContain("/s/b");
  });
});

describe("finding 3: a start position belongs to its own song", () => {
  it("does not seek the next song on the same element", async () => {
    const { backend, audios } = setup();
    await backend.adopt({ queue: [track("a"), track("b")], index: 0, position: 90, repeat: "off", shuffle: false, volume: 1 }, true);
    expect(backend.snapshot().position).toBe(90);
    await backend.command({ action: "play", tracks: [track("c")], index: 0 });
    audios[0].metadata();
    expect(audios[0].src).toContain("/s/c");
    expect(audios[0].currentTime).toBe(0);
  });

  it("a later seek replaces the waiting position", async () => {
    const { backend, audios } = setup();
    await backend.adopt({ queue: [track("a")], index: 0, position: 90, repeat: "off", shuffle: false, volume: 1 }, true);
    await backend.command({ action: "seek", position: 20 });
    audios[0].metadata();
    expect(audios[0].currentTime).toBe(20);
    audios[0].currentTime = 25;
    audios[0].fire("loadedmetadata");
    expect(audios[0].currentTime).toBe(25);
  });
});

describe("finding 4: seeking while a song resolves", () => {
  it.each([false, true])("starts at the last position asked for (transcoded: %s)", async (transcoded) => {
    const { backend, audios, pending } = setup({ hold: true, transcoded });
    void backend.command({ action: "play", tracks: [track("a")], index: 0 });
    await backend.command({ action: "seek", position: 30 });
    await backend.command({ action: "seek", position: 45 });
    expect(backend.snapshot()).toMatchObject({ position: 45, status: "resolving" });
    pending[0].resolve();
    await flush();
    audios[0].metadata();
    expect(backend.snapshot()).toMatchObject({ position: 45, status: "playing" });
    if (transcoded) expect(audios[0].src).toContain("start=45.000");
    else expect(audios[0].currentTime).toBe(45);
  });

  it("keeps the position through a pause", async () => {
    const { backend, audios, pending } = setup({ hold: true });
    void backend.command({ action: "play", tracks: [track("a")], index: 0 });
    await backend.command({ action: "seek", position: 45 });
    await backend.command({ action: "pause" });
    expect(backend.exportSession().position).toBe(45);
    pending[0].resolve();
    await flush();
    audios[0].metadata();
    expect(audios[0].currentTime).toBe(45);
  });
});

describe("finding 5: pausing while a song resolves", () => {
  it("shows paused at once, and the same button plays again", async () => {
    const { backend, audios, pending, signStream } = setup({ hold: true });
    void backend.command({ action: "play", tracks: [track("a")], index: 0 });
    expect(toggle(backend)).toBe("pause");
    await backend.command({ action: "pause" });
    expect(backend.snapshot()).toMatchObject({ status: "paused", paused: true });
    expect(toggle(backend)).toBe("resume");
    await backend.command({ action: "resume" });
    expect(backend.snapshot()).toMatchObject({ status: "resolving", paused: false });
    expect(toggle(backend)).toBe("pause");
    pending[0].resolve();
    await flush();
    expect(backend.snapshot()).toMatchObject({ status: "playing", paused: false });
    expect(audios[0].paused).toBe(false);
    expect(signStream).toHaveBeenCalledTimes(1);
  });

  it("stays paused when the answer comes after the pause", async () => {
    const { backend, audios, pending } = setup({ hold: true });
    void backend.command({ action: "play", tracks: [track("a")], index: 0 });
    await backend.command({ action: "pause" });
    pending[0].resolve();
    await flush();
    expect(backend.snapshot()).toMatchObject({ status: "paused", paused: true });
    expect(audios[0].paused).toBe(true);
    await backend.command({ action: "resume" });
    expect(backend.snapshot().status).toBe("playing");
  });

  it("a song loaded paused offers Play, not Pause", async () => {
    const { backend } = setup({ hold: true });
    void backend.command({ action: "restore", tracks: [track("a")], index: 0, position: 5, volume: 1, shuffle: false, repeat: "off" } as never);
    expect(toggle(backend)).toBe("resume");
  });
});

describe("finding 6: a busy host while signing", () => {
  it.each(["the probe answer", "the sign request itself"])("keeps the song when it is %s that stays busy", async (where) => {
    const { backend, signStream } = setup();
    if (where === "the probe answer") signStream.mockResolvedValue({ url: "/s", downloadUrl: "/d", expiresInSeconds: 3600, probeError: { status: 503 } });
    else signStream.mockRejectedValue(Object.assign(new Error("no"), { status: 503 }));
    void backend.command({ action: "play", tracks: [track("a"), track("b"), track("c")], index: 0, position: 12 });
    await vi.advanceTimersByTimeAsync(BUSY_RETRY_MS * 20);
    expect(backend.snapshot()).toMatchObject({ trackId: "a", status: "failed", paused: true, position: 12, playerMessage: HOST_BUSY_TEXT });
    expect(new Set(signStream.mock.calls.map(([id]) => id))).toEqual(new Set(["a"]));
    if (where === "the probe answer") expect(signStream).toHaveBeenCalledTimes(5);
    signStream.mockResolvedValue({ url: "/ok", downloadUrl: "/d", expiresInSeconds: 3600, info: { transcoded: false, duration: 100, mimeType: null } });
    await backend.command({ action: "resume" });
    expect(backend.snapshot()).toMatchObject({ trackId: "a", status: "playing" });
  });
});

describe("finding 7: asking why a stream failed", () => {
  function silentServer() {
    const signals: AbortSignal[] = [];
    const fetch = ((_url: string, init?: RequestInit) => new Promise((_resolve, reject) => {
      signals.push(init!.signal!);
      init!.signal!.addEventListener("abort", () => reject(new DOMException("aborted", "AbortError")));
    })) as unknown as typeof globalThis.fetch;
    return { signals, fetch };
  }

  it("gives up on a silent server, tries once more, then moves on", async () => {
    const { signals, fetch } = silentServer();
    const { backend, audios } = setup({ transcoded: true, fetch });
    await backend.command({ action: "play", tracks: [track("a"), track("b")], index: 0 });
    const first = audios[0];
    first.playError = new DOMException("no", "NotSupportedError");
    first.fire("error");
    await vi.advanceTimersByTimeAsync(12_000);
    expect(backend.snapshot().trackId).toBe("a");
    expect(first.sources).toHaveLength(2);
    expect(signals).toHaveLength(2);
    await vi.advanceTimersByTimeAsync(10_000);
    expect(backend.snapshot()).toMatchObject({ trackId: "b", status: "playing" });
    expect(signals.every((signal) => signal.aborted)).toBe(true);
  });

  it.each(["select", "stop", "dispose"] as const)("cancels the question at once on %s", async (action) => {
    const { signals, fetch } = silentServer();
    const { backend, audios } = setup({ transcoded: true, fetch });
    await backend.command({ action: "play", tracks: [track("a"), track("b")], index: 0 });
    audios[0].fire("error");
    await flush();
    expect(signals[0].aborted).toBe(false);
    if (action === "dispose") backend.dispose();
    else void backend.command(action === "select" ? { action, index: 1 } : { action });
    expect(signals[0].aborted).toBe(true);
    await vi.advanceTimersByTimeAsync(60_000);
    if (action !== "dispose") expect(backend.snapshot()).toMatchObject(action === "select" ? { trackId: "b", status: "playing" } : { trackId: "a", status: "idle" });
  });
});

describe("finding 8: links that ran out", () => {
  it.each([false, true])("a seek after an hour asks for a new link (transcoded: %s)", async (transcoded) => {
    const onPlayed = vi.fn();
    const { backend, signStream, current } = setup({ transcoded, deps: { onPlayed } });
    await backend.command({ action: "play", tracks: [track("a"), track("b")], index: 0 });
    await flush();
    const old = current();
    old.metadata();
    old.currentTime = 6;
    old.fire("timeupdate");
    const before = signStream.mock.calls.filter(([id]) => id === "a").length;
    const oldSrc = old.src;
    await passes(old, HOUR + 60_000);
    await backend.command({ action: "seek", position: 40 });
    await flush();
    current().metadata();
    expect(signStream.mock.calls.filter(([id]) => id === "a")).toHaveLength(before + 1);
    expect(current().src).not.toBe(oldSrc);
    expect(backend.snapshot()).toMatchObject({ trackId: "a", status: "playing", position: 40 });
    if (transcoded) expect(current().src).toContain("start=40.000");
    // Still the same play, and the preloaded song got a new link too.
    current().fire("timeupdate");
    expect(onPlayed).toHaveBeenCalledTimes(1);
    expect(signStream.mock.calls.filter(([id]) => id === "b")).toHaveLength(2);
  });

  it("renews an expired link with preload permission when seeking while paused", async () => {
    const { backend, signStream } = setup();
    await backend.command({ action: "play", tracks: [track("a")], index: 0 });
    await backend.command({ action: "pause" });
    await vi.advanceTimersByTimeAsync(HOUR);
    await backend.command({ action: "seek", position: 40 });
    expect(signStream).toHaveBeenLastCalledWith("a", { probe: true, preload: true }, expect.any(AbortSignal));
    expect(backend.snapshot()).toMatchObject({ status: "paused", position: 40 });
  });

  it("resuming after a long pause keeps the position; a short pause keeps the element", async () => {
    const { backend, audios, signStream, current } = setup();
    await backend.command({ action: "play", tracks: [track("a")], index: 0 });
    audios[0].metadata();
    audios[0].currentTime = 33;
    await backend.command({ action: "pause" });
    await vi.advanceTimersByTimeAsync(HOUR / 2);
    await backend.command({ action: "resume" });
    expect(signStream).toHaveBeenCalledTimes(1);
    await backend.command({ action: "pause" });
    await vi.advanceTimersByTimeAsync(HOUR);
    await backend.command({ action: "resume" });
    current().metadata();
    expect(signStream).toHaveBeenCalledTimes(2);
    expect(backend.snapshot()).toMatchObject({ trackId: "a", status: "playing", position: 33 });
  });

  it("does not hand over to a preload whose link ran out", async () => {
    const { backend, signStream, current } = setup();
    await backend.command({ action: "play", tracks: [track("a"), track("b")], index: 0 });
    await flush();
    const stale = backend.diagnostics().standbySrc;
    await vi.advanceTimersByTimeAsync(HOUR);
    await backend.command({ action: "next" });
    expect(signStream.mock.calls.filter(([id]) => id === "b")).toHaveLength(2);
    expect(current().src).not.toBe(stale);
  });

  it("an expired link that fails mid-song is renewed once, then counts as a failure", async () => {
    const { backend, audios, signStream, current } = setup();
    await backend.command({ action: "play", tracks: [track("a"), track("b")], index: 0 });
    audios[0].metadata();
    audios[0].currentTime = 50;
    await passes(audios[0], HOUR);
    current().playError = new DOMException("no", "NotSupportedError");
    current().fire("error");
    await flush();
    expect(signStream.mock.calls.filter(([id]) => id === "a")).toHaveLength(2);
    expect(backend.snapshot().trackId).toBe("b");
  });

  it("a refused link (403) is renewed once at the same position", async () => {
    const { backend, audios, signStream } = setup({ transcoded: true, fetch: async () => new Response(null, { status: 403 }) });
    await backend.command({ action: "play", tracks: [track("a"), track("b")], index: 0, position: 20 });
    audios[0].fire("error");
    await flush();
    expect(signStream.mock.calls.filter(([id]) => id === "a")).toHaveLength(2);
    expect(backend.snapshot()).toMatchObject({ trackId: "a", status: "playing", position: 20 });
    expect(audios[0].src).toContain("start=20.000");
  });

  it("live radio starts again at the live edge", async () => {
    const { backend, audios } = setup({ transcoded: true });
    await backend.command({ action: "play", tracks: [track("radio:x", { provider: "radio", provenance: { sourceKind: "radio" } })], index: 0 });
    audios[0].currentTime = 500;
    await backend.command({ action: "pause" });
    await vi.advanceTimersByTimeAsync(HOUR);
    await backend.command({ action: "resume" });
    expect(audios[0].sources).toHaveLength(2);
    expect(audios[0].src).not.toContain("start=");
    expect(backend.snapshot().status).toBe("playing");
    backend.dispose();
  });
});

describe("finding 16: beat tickets that ran out", () => {
  const refusal = Object.assign(new Error("gone"), { code: "NOT_FOUND" });
  beforeEach(() => { vi.stubGlobal("document", Object.assign(new EventTarget(), { hidden: false })); });

  it("gets a new ticket for a song whose link is still good, without touching the audio", async () => {
    const grid = { done: true } as never;
    const live = new Set<string>();
    const streamBeats = vi.fn<NonNullable<WebPlaybackDeps["streamBeats"]>>(async ({ key }) => { if (!live.has(key)) throw refusal; return grid; });
    const { backend, signStream, current } = setup({ deps: { streamBeats } });
    await backend.command({ action: "play", tracks: ["a", "b", "c", "d", "e", "f"].map((id) => track(id)), index: 0 });
    for (let i = 1; i < 6; i++) await backend.command({ action: "select", index: i });
    await backend.command({ action: "select", index: 0 });
    const entryId = backend.snapshot().entryId, old = webBeatKey(entryId)!, src = current().src;
    const real = signStream.getMockImplementation()!;
    signStream.mockImplementation(async (id) => { const signed = await real(id); live.add(signed.info!.beatKey!); return signed; });
    const states = vi.fn();
    backend.on("native-playback-state", states);
    const receive = vi.fn();
    const stop = watchWebBeats(old, "light", receive);
    await vi.advanceTimersByTimeAsync(10);
    expect(receive).toHaveBeenCalledWith(grid);
    expect(webBeatKey(entryId)).not.toBe(old);
    expect(states).toHaveBeenCalled();
    expect(current().src).toBe(src);
    expect(backend.snapshot()).toMatchObject({ status: "playing", trackId: "a" });
    stop?.();
  });

  it("asks once, not in a loop, when the new ticket is refused too", async () => {
    const streamBeats = vi.fn<NonNullable<WebPlaybackDeps["streamBeats"]>>().mockRejectedValue(refusal);
    const { backend, signStream } = setup({ deps: { streamBeats } });
    await backend.command({ action: "play", tracks: [track("a")], index: 0 });
    watchWebBeats(webBeatKey(backend.snapshot().entryId)!, "light", vi.fn());
    await vi.advanceTimersByTimeAsync(10 * 60_000);
    expect(signStream).toHaveBeenCalledTimes(2);
    expect(streamBeats).toHaveBeenCalledTimes(6);
  });

  it("other errors do not cost a new ticket, and a late ticket is dropped after a skip", async () => {
    const streamBeats = vi.fn<NonNullable<WebPlaybackDeps["streamBeats"]>>().mockRejectedValueOnce(Object.assign(new Error("busy"), { code: "BUSY" })).mockRejectedValue(refusal);
    const { backend, signStream, pending } = setup({ hold: true, deps: { streamBeats } });
    void backend.command({ action: "play", tracks: [track("a"), track("b")], index: 0 });
    pending[0].resolve();
    await flush();
    pending[1].resolve();
    await flush();
    const stop = watchWebBeats(webBeatKey(backend.snapshot().entryId)!, "light", vi.fn());
    await flush();
    expect(signStream).toHaveBeenCalledTimes(2);
    await vi.advanceTimersByTimeAsync(5_000);
    expect(signStream).toHaveBeenCalledTimes(3);
    await backend.command({ action: "next" });
    const key = webBeatKey(backend.snapshot().entryId);
    expect(key).toContain("beat-b");
    pending[2].resolve();
    await flush();
    expect(webBeatKey(backend.snapshot().entryId)).toBe(key);
    stop?.();
  });
});

it("a pause pressed while a repeated song restarts stays a pause", async () => {
  const { backend, audios } = setup({ transcoded: true });
  await backend.command({ action: "repeat", mode: "one" });
  await backend.command({ action: "play", tracks: [track("a")], index: 0 });
  let settle!: (error: Error) => void;
  audios[0].play = () => new Promise<void>((_, reject) => { settle = reject; });
  audios[0].fire("ended");
  await backend.command({ action: "pause" });
  settle(new DOMException("paused", "AbortError"));
  await flush();
  expect(backend.snapshot()).toMatchObject({ status: "paused", paused: true });
});

it.each([false, true])("repeat one starts the song again after the browser paused the ended element (transcoded: %s)", async (transcoded) => {
  const { backend, audios } = setup({ transcoded });
  await backend.command({ action: "repeat", mode: "one" });
  await backend.command({ action: "play", tracks: [track("a"), track("b")], index: 0 });
  audios[0].metadata();
  audios[0].currentTime = 100;
  // A browser pauses the element itself when it reaches the end.
  audios[0].paused = true;
  audios[0].fire("ended");
  await flush();
  expect(audios[0].paused).toBe(false);
  expect(audios[0].currentTime).toBe(0);
  expect(backend.snapshot()).toMatchObject({ trackId: "a", status: "playing", paused: false });
});

describe("link expiry", () => {
  it("counts from the signing request and renews a ranged link in time, keeping the position", async () => {
    const t = setup({ hold: true });
    const playing = t.backend.command({ action: "play", tracks: [track("a"), track("b")], index: 0 });
    await flush();
    // The server signs at once; its probe then outlasts the renewal margin.
    await vi.advanceTimersByTimeAsync(40_000);
    t.pending[0].resolve();
    await playing;
    t.current().metadata();
    t.current().currentTime = 40;
    await t.backend.command({ action: "pause" });
    // Past the server's hour, not yet an hour after the answer.
    await vi.advanceTimersByTimeAsync(HOUR - 35_000);
    void t.backend.command({ action: "resume" });
    await flush();
    expect(t.signStream).toHaveBeenCalledTimes(3); // a, its preload of b, and a again
    t.pending[t.pending.length - 1].resolve();
    await flush();
    t.current().metadata();
    expect(t.backend.snapshot().currentIndex).toBe(0);
    expect(t.current().currentTime).toBe(40);
  });
});

describe("signing and HEAD that never answer", () => {
  /** Requests that settle only when aborted; `signals` shows which are still wanted. */
  function silent(signals: AbortSignal[]) {
    return (signal: AbortSignal) => {
      signals.push(signal);
      return new Promise<never>((_, reject) => signal.addEventListener("abort", () => reject(new DOMException("aborted", "AbortError"))));
    };
  }
  const phases = {
    "signing": (signals: AbortSignal[]) => ({ deps: { signStream: (_id: string, _options: unknown, signal?: AbortSignal) => silent(signals)(signal!) } as Partial<WebPlaybackDeps> }),
    "HEAD": (signals: AbortSignal[]) => ({
      deps: { signStream: async (id: string) => ({ url: `/s/${id}`, downloadUrl: "/d", expiresInSeconds: 3600 }) } as Partial<WebPlaybackDeps>,
      fetch: ((_url: string, init?: RequestInit) => silent(signals)(init!.signal!)) as unknown as typeof fetch,
    }),
  };

  describe.each(Object.entries(phases))("%s", (_, options) => {
    it("fails on the current song after a limit and can be tried again", async () => {
      const signals: AbortSignal[] = [];
      const t = setup(options(signals));
      void t.backend.command({ action: "play", tracks: [track("a"), track("b")], index: 0 });
      await vi.advanceTimersByTimeAsync(SIGN_TIMEOUT_MS);
      expect(signals[0].aborted).toBe(true);
      expect(t.backend.snapshot()).toMatchObject({ status: "failed", currentIndex: 0, playerMessage: HOST_BUSY_TEXT });
      void t.backend.command({ action: "resume" });
      await flush();
      expect(signals).toHaveLength(2);
      expect(signals[1].aborted).toBe(false);
    });

    it.each([
      ["skip", (backend: WebPlaybackBackend) => backend.command({ action: "next" })],
      ["removal", (backend: WebPlaybackBackend) => backend.command({ action: "remove", index: 0 })],
      ["disposal", async (backend: WebPlaybackBackend) => backend.dispose()],
    ])("is dropped at once on %s", async (_name, end) => {
      const signals: AbortSignal[] = [];
      const t = setup(options(signals));
      void t.backend.command({ action: "play", tracks: [track("a"), track("b")], index: 0 });
      await flush();
      void end(t.backend);
      await flush();
      expect(signals[0].aborted).toBe(true);
    });
  });
});

describe("a song only the AI finds", () => {
  const chosen = { id: "youtube:bbbbbbbbbbb", provider: "youtube", title: "Another upload", uploader: null, url: "https://www.youtube.com/watch?v=bbbbbbbbbbb" };
  /** A server that names the source in its links and refuses a link once the song has another source. */
  function server() {
    const source: Record<string, "ai" | "rules" | "none"> = { a: "rules", b: "none", c: "rules", d: "none" };
    const asked: string[] = [];
    let serial = 0;
    const status = (url: string) => {
      const [, id, told] = /\/s\/(\w+)\?.*src=(\w+)/.exec(url)!;
      return told === source[id] ? 200 : 409;
    };
    const signStream = async (id: string, options?: { preload?: boolean }): Promise<SignedStream> => {
      if (source[id] === "none" && !options?.preload) { asked.push(id); source[id] = "ai"; }
      const link = { url: `/s/${id}?n=${++serial}&src=${source[id]}`, downloadUrl: "/d", expiresInSeconds: 3600 };
      return source[id] === "none" ? { ...link, probeError: { status: 404 } }
        : { ...link, info: { transcoded: false, duration: 100, mimeType: "audio/mpeg", ...(source[id] === "ai" ? { unverified: { ...chosen, sourceMetadata: { aiMatched: true, playbackOnly: true } } } : {}) } };
    };
    const fetch = async (url: RequestInfo | URL) => new Response(null, { status: status(String(url)) });
    return { source, asked, status, ...setup({ deps: { signStream }, fetch: fetch as typeof globalThis.fetch }) };
  }
  const marked = (backend: WebPlaybackBackend) => backend.snapshot().candidate?.id ?? null;

  it.each(["append", "next"] as const)("waits for Play after %s into an empty queue", async (mode) => {
    const { asked, backend } = server();
    await backend.command({ action: "queue", mode, tracks: [track("b")] });
    await flush();
    expect(asked).toEqual([]);
    expect(backend.snapshot()).toMatchObject({ trackId: "b", status: "paused", paused: true });
    await backend.command({ action: "resume" });
    await flush();
    expect(asked).toEqual(["b"]);
    expect(marked(backend)).toBe(chosen.id);
    expect(backend.snapshot().status).toBe("playing");
  });

  it("waits for Play when restoring an unmatched song at a saved position", async () => {
    const { asked, backend } = server();
    await backend.command({ action: "restore", tracks: [track("b")], index: 0, position: 5, volume: 1, shuffle: false, repeat: "off" });
    expect(asked).toEqual([]);
    expect(backend.snapshot()).toMatchObject({ status: "paused", position: 5 });
    await backend.command({ action: "resume" });
    expect(asked).toEqual(["b"]);
    expect(backend.snapshot()).toMatchObject({ status: "playing", position: 5 });
  });

  it("asks the AI when the song plays, not while it is only next", async () => {
    const { asked, backend } = server();
    await backend.command({ action: "play", tracks: [track("a"), track("b"), track("c")], index: 0 });
    await flush();
    expect(asked).toEqual([]);
    await backend.command({ action: "remove", index: 1 });
    await flush();
    expect(asked).toEqual([]);
    await backend.command({ action: "play", tracks: [track("a"), track("d")], index: 0 });
    await flush();
    await backend.command({ action: "next" });
    await flush();
    expect(asked).toEqual(["d"]);
    expect(marked(backend)).toBe(chosen.id);
  });

  it("names the source that is really sent after it was replaced", async () => {
    const { source, status, backend, current } = server();
    source.a = "ai";
    const play = async () => {
      await backend.command({ action: "play", tracks: [track("a")], index: 0 });
      await flush();
      // What an element does with a refused link.
      if (status(current().src) !== 200) { current().fire("error"); await flush(); await flush(); }
    };
    await play();
    expect(marked(backend)).toBe(chosen.id);
    source.a = "rules"; // a verified copy was saved meanwhile
    await play();
    expect(status(current().src)).toBe(200);
    expect(marked(backend)).toBeNull();
    // In the middle of the song, and the other way round.
    current().metadata();
    current().currentTime = 40;
    source.a = "ai";
    current().fire("error");
    await flush(); await flush();
    expect(marked(backend)).toBe(chosen.id);
    expect(status(current().src)).toBe(200);
    expect(backend.snapshot().status).not.toBe("failed");
  });
});
