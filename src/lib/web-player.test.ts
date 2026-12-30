// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { chapterOrigin } from "./chapter-origin";
import { GuestStore } from "./guest-store";
import { HttpTransport } from "./http-transport";
import { onPlaybackTakeover } from "./playback-claim";
import { QUEUE_SAVE_ERROR } from "./playback-queue";
import { browserDeviceId, browserDeviceName, installWebPlayer, nextSessionRevision, SAVE_TIMEOUT_MS } from "./web-player";

class MemoryStorage {
  map = new Map<string, string>();
  getItem(key: string) { return this.map.get(key) ?? null; }
  setItem(key: string, value: string) { this.map.set(key, value); }
  removeItem(key: string) { this.map.delete(key); }
  get length() { return this.map.size; }
  clear() { this.map.clear(); }
  key(index: number) { return [...this.map.keys()][index] ?? null; }
}

const track = { id: "t1", provider: "local", providerId: "t1", sourceUrl: "t1", title: "T", artist: "A", favorite: false, provenance: null, durationSeconds: 50 };

function fakeHttp(saved: unknown = null, other: unknown = null) {
  const calls: { tool: string; args: Record<string, unknown> }[] = [];
  return {
    calls,
    setPlayback: vi.fn(),
    setGuestPersonal: vi.fn(),
    visibleRecords: vi.fn(async (ids: string[]) => ({ visible: ids.filter(id => id !== "hidden"), tracks: [] })),
    signStream: vi.fn(async (id: string) => ({ url: `/v1/stream/${id}`, downloadUrl: `/d/${id}`, expiresInSeconds: 3600 })),
    signArtwork: vi.fn(async () => null),
    callTool: vi.fn(async (tool: string, args: Record<string, unknown>) => {
      calls.push({ tool, args });
      if (tool === "session_get") return args.excludeDeviceId ? other : saved;
      return {};
    }),
  };
}

class FakeAudio {
  src = ""; currentTime = 0; duration = NaN; paused = true; volume = 1; preload = ""; readyState = 4;
  addEventListener() {}
  async play() { this.paused = false; }
  pause() { this.paused = true; }
  load() {}
  removeAttribute() { this.src = ""; }
}

afterEach(() => { vi.unstubAllGlobals(); vi.useRealTimers(); });

describe("browser device identity", () => {
  it("keeps one stable id per browser profile and a readable name", () => {
    const storage = new MemoryStorage();
    expect(browserDeviceId(storage)).toBe(browserDeviceId(storage));
    expect(browserDeviceName("Mozilla/5.0 (X11; Linux x86_64) Chrome/120 Safari/537")).toBe("Chrome on Linux");
    expect(browserDeviceName("Mozilla/5.0 (iPhone) AppleWebKit Version/17 Mobile Safari/604")).toBe("Safari on iOS");
  });
});

describe("installWebPlayer", () => {
  it("registers missing whole videos before browser signing and reuses listings after restart", async () => {
    vi.stubGlobal("Audio", FakeAudio);
    const parentTrackId = "spotify:shared";
    const songs = ["abcdefghijk", "lmnopqrstuv"].map(id => ({
      ...track, id: "chapter:" + id, sourceUrl: "https://youtu.be/" + id,
      provenance: { chapter: { parentTrackId, parentTitle: "Session" } },
    }));
    const listings = new Set([parentTrackId, ...songs.map(song => song.id)]);
    const searched: unknown[] = [], signed: string[] = [];
    const http = new HttpTransport({ fetch: async (url, init) => {
      const { name, arguments: args, trackId } = JSON.parse(String(init?.body));
      if (String(url).endsWith("/stream/sign")) {
        signed.push(trackId);
        return Response.json({ url: "/stream/" + trackId, downloadUrl: "/d", expiresInSeconds: 3600,
          ...(listings.has(trackId) ? { info: { transcoded: false, duration: 50, mimeType: "audio/mpeg" } }
            : { probeError: { status: 404 } }) });
      }
      let result: unknown = null;
      if (name === "get_tracks") result = args.ids.filter((id: string) => listings.has(id)).map((id: string) => ({ id }));
      if (name === "search_source") {
        searched.push(args);
        const id = "youtube:" + new URL(args.query).searchParams.get("v");
        listings.add(id);
        result = { results: [{ track: { id } }] };
      }
      return Response.json({ structuredContent: { result } });
    } });
    for (const song of [...songs, songs[0]!]) {
      const player = await installWebPlayer(http, { guest: false, storage: new MemoryStorage() });
      try {
        const video = chapterOrigin(song)!.video!;
        await http.call("playback_command", { command: { action: "play", tracks: [video], index: 0 } });
        expect(player.backend.snapshot()).toMatchObject({ trackId: video.id, paused: false });
      } finally { player.disconnect(); }
    }
    expect(searched).toEqual(songs.map(song => ({
      query: chapterOrigin(song)!.video!.sourceUrl, sourceIds: ["youtube"], kinds: ["video"], exactVideoUrl: true, limit: 1,
    })));
    expect(signed).toEqual(["youtube:abcdefghijk", "youtube:lmnopqrstuv", "youtube:abcdefghijk"]);
  });

  it("retries a whole video lookup interrupted before the saved queue was reopened", async () => {
    vi.stubGlobal("Audio", FakeAudio);
    const video = chapterOrigin({ ...track, id: "chapter:one", sourceUrl: "https://youtu.be/abcdefghijk",
      provenance: { chapter: { parentTrackId: "spotify:shared" } } })!.video!;
    const http = fakeHttp();
    const first = await installWebPlayer(http as never, { guest: false, storage: new MemoryStorage() });
    http.callTool.mockRejectedValueOnce(new Error("Interrupted"));
    await first.backend.command({ action: "play", tracks: [video], index: 0 });
    const session = JSON.parse(JSON.stringify(first.backend.exportSession()));
    first.disconnect();

    const retry = fakeHttp({ session });
    const signed = { url: "/stream/" + video.id, downloadUrl: "/d", expiresInSeconds: 3600,
      info: { transcoded: false, duration: 50, mimeType: "audio/mpeg" } };
    retry.signStream.mockResolvedValue(signed);
    const original = retry.callTool.getMockImplementation()!;
    retry.callTool.mockImplementation(async (name, args) => {
      if (name === "get_tracks") return [];
      if (name === "search_source") return { results: [{ track: { id: video.id } }] };
      return original(name, args);
    });
    const restored = await installWebPlayer(retry as never, { guest: false, storage: new MemoryStorage() });
    try {
      await restored.backend.command({ action: "resume" });
      expect(retry.callTool).toHaveBeenCalledWith("search_source", expect.objectContaining({ query: video.sourceUrl }), false, expect.any(AbortSignal));
      expect(restored.backend.snapshot()).toMatchObject({ trackId: video.id, paused: false });
    } finally { restored.disconnect(); }
  });

  it.each([false, true])("rejects a different upload and leaves guest access to signing (guest %s)", async guest => {
    vi.stubGlobal("Audio", FakeAudio);
    const video = chapterOrigin({ ...track, id: "chapter:one", sourceUrl: "https://youtu.be/abcdefghijk",
      provenance: { chapter: { parentTrackId: "spotify:shared" } } })!.video!;
    const http = fakeHttp();
    http.callTool.mockImplementation(async (name) => {
      if (name === "get_tracks") return [];
      if (name === "search_source") return { results: [{ track: { id: "youtube:lmnopqrstuv" } }] };
      return null;
    });
    http.signStream.mockRejectedValue(new Error("Access denied"));
    const player = await installWebPlayer(http as never, { guest, storage: new MemoryStorage() });
    try {
      await player.backend.command({ action: "play", tracks: [video], index: 0 });
      expect(http.callTool.mock.calls.map(([name]) => name).filter(name => ["get_tracks", "search_source"].includes(name)))
        .toEqual(guest ? [] : ["get_tracks", "search_source"]);
      expect(http.signStream).toHaveBeenCalledTimes(guest ? 1 : 0);
    } finally { player.disconnect(); }
  });

  it.each(["rb:960e57c5-0601-11e8-ae97-52543be04c81", "shared:main", "main"])("publishes announced tags and requests the song ID only for the owner %s", async stationId => {
    const guest = stationId !== "main";
    const id = `radio_song:${"a".repeat(64)}`;
    vi.stubGlobal("Audio", class extends FakeAudio {
      playing?: () => void;
      addEventListener(name?: string, callback?: () => void) { if (name === "playing") this.playing = callback; }
      async play() { await super.play(); this.playing?.(); }
    });
    const call = vi.fn(async (tool: string) => tool === "get_radio_song_track" ? { id } : { nowPlaying: { stationId, artist: "Singer", title: "Live" } });
    const player = await installWebPlayer({ ...fakeHttp(), call } as never, { guest, hostId: "radio", fetch: async () => new Response(null, { headers: { "content-type": "audio/mpeg" } }), storage: new MemoryStorage() as never });
    const station = { ...track, id: "radio:" + stationId, provider: "radio", providerId: stationId, provenance: { sourceKind: "radio" } };
    try {
      await player.backend.command({ action: "play", tracks: [station], index: 0 });
      await vi.waitFor(() => expect(player.backend.snapshot().radioNowPlaying).toMatchObject({ artist: "Singer", title: "Live" }));
      expect(call).toHaveBeenCalledWith("get_station_details", { stationId });
      expect(call.mock.calls.some(([tool]) => tool === "get_radio_song_track")).toBe(!guest);
      expect(player.backend.snapshot().radioNowPlaying?.id).toBe(guest ? undefined : id);
    } finally { player.disconnect(); }
  });

  it("resumes an owner's own saved session paused and offers another device's session", async () => {
    vi.stubGlobal("Audio", FakeAudio);
    const session = { queue: [track], index: 0, position: 7, repeat: "off", shuffle: false, volume: 1 };
    const other = { deviceId: "phone", deviceName: "Chrome on Android", updatedAt: new Date().toISOString(), session: { ...session, position: 20 } };
    const http = fakeHttp({ session }, other);
    const player = await installWebPlayer(http as never, { guest: false, storage: new MemoryStorage() as never });
    expect(http.setPlayback).toHaveBeenCalledWith(player.output);
    expect(player.output).not.toBeNull();
    expect(player.backend.snapshot()).toMatchObject({ trackId: "t1", paused: true });
    expect(http.calls[0]).toMatchObject({ tool: "session_get", args: { deviceId: player.deviceId } });
    const offered = await player.otherSession();
    expect(offered?.deviceName).toBe("Chrome on Android");
    expect(http.calls[http.calls.length - 1]?.args).toEqual({ excludeDeviceId: player.deviceId });
  });

  it("drops a waiting Play before it takes over another device's session", async () => {
    vi.stubGlobal("Audio", FakeAudio);
    const session = { queue: [{ ...track, id: "t2" }], index: 0, position: 20, repeat: "off" as const, shuffle: false, volume: 1 };
    const player = await installWebPlayer(fakeHttp() as never, { guest: false, storage: new MemoryStorage() as never });
    const loaded: unknown[] = [];
    const stop = onPlaybackTakeover(() => { loaded.push(player.backend.snapshot().trackId); });
    try { await player.continueHere({ deviceId: "phone", deviceName: "Phone", updatedAt: new Date().toISOString(), session } as never); } finally { stop(); }
    expect(loaded).toEqual([null]);
    expect(player.backend.snapshot().trackId).toBe("t2");
  });

  it("saves owner sessions to the daemon after a short delay", async () => {
    vi.stubGlobal("Audio", FakeAudio);
    vi.useFakeTimers();
    const http = fakeHttp();
    const player = await installWebPlayer(http as never, { guest: false, storage: new MemoryStorage() as never });
    http.calls.length = 0;
    await player.backend.adopt({ queue: [track] as never, index: 0, position: 0, repeat: "off", shuffle: false, volume: 1 }, false);
    expect(http.calls).toEqual([]);
    await vi.advanceTimersByTimeAsync(2000);
    expect(http.calls).toHaveLength(1);
    expect(http.calls[0]).toMatchObject({ tool: "session_save", args: { deviceId: player.deviceId } });
    expect((http.calls[0].args.session as { queue: unknown[] }).queue).toHaveLength(1);
  });

  it("gives only a guest page its own history and likes", async () => {
    vi.stubGlobal("Audio", FakeAudio);
    for (const guest of [true, false]) {
      const http = { ...fakeHttp(), setGuestPersonal: vi.fn() };
      await installWebPlayer(http as never, { guest, storage: new MemoryStorage() as never });
      expect(http.setGuestPersonal).toHaveBeenCalledTimes(guest ? 1 : 0);
    }
  });

  it("restores guest records without AbortSignal.timeout and recovers after cancellation", async () => {
    vi.stubGlobal("Audio", FakeAudio);
    vi.stubGlobal("AbortSignal", {});
    vi.useFakeTimers();
    const storage = new MemoryStorage();
    const store = new GuestStore(storage, "one");
    const song = { ...track, provenance: {} };
    store.recordPlay(song);
    store.setLiked(song, true);
    storage.setItem("burrata.guest.session.v1.one", JSON.stringify({
      queue: [song], index: 0, position: 7, repeat: "off", shuffle: false, volume: 1,
    }));
    const signals: AbortSignal[] = [];
    let stall = false;
    const http = new HttpTransport({ guest: true, fetch: async (url, init) => {
      expect(String(url)).toContain("/records/visible");
      const signal = init!.signal!;
      signals.push(signal);
      if (stall) return new Promise<Response>((_, reject) => {
        signal.addEventListener("abort", () => reject(new Error("cancelled")));
      });
      return Response.json({ visible: [song.id], tracks: [] });
    } });
    const player = await installWebPlayer(http, { guest: true, hostId: "one", storage });
    expect(player.backend.snapshot()).toMatchObject({ trackId: song.id, position: 7 });
    expect(await http.call("search_playback_history")).toMatchObject({ items: [{ track: { id: song.id } }] });
    expect(await http.call("list_tracks_page", { view: "favorites" })).toMatchObject({ tracks: [{ id: song.id }] });
    stall = true;
    const timedOut = expect(http.call("list_favorite_track_ids")).rejects.toThrow("cancelled");
    await vi.advanceTimersByTimeAsync(15_000);
    await timedOut;
    expect(signals.map(signal => signal.aborted)).toEqual([false, false, false, true]);
    stall = false;
    expect(await http.call("list_favorite_track_ids")).toEqual([song.id]);
    player.disconnect();
  });

  it("drops a revoked preload and its signed link, and skips a refused current stream", async () => {
    vi.stubGlobal("Audio", FakeAudio);
    const signed: string[] = [];
    const http = new HttpTransport({ guest: true, fetch: async (url, init) => {
      const body = JSON.parse(String(init?.body));
      if (String(url).endsWith("/records/visible")) {
        return Response.json({ visible: body.trackIds.filter((id: string) => id !== "hidden"), tracks: [] });
      }
      expect(String(url)).toContain("/stream/sign");
      signed.push(body.trackId);
      return Response.json({ url: `/v1/stream/${body.trackId}`, downloadUrl: "/d", expiresInSeconds: 3600,
        info: { transcoded: false, duration: 50, mimeType: "audio/mpeg" } });
    } });
    const storage = new MemoryStorage();
    const player = await installWebPlayer(http, { guest: true, hostId: "one", storage });
    const queue = [track, { ...track, id: "hidden" }, { ...track, id: "last" }];
    const session = { queue: queue as never, index: 0, position: 0, repeat: "off" as const, shuffle: false, volume: 1 };
    await player.backend.adopt(session, true);
    await vi.waitFor(() => expect(player.backend.diagnostics().standbySrc).toContain("/hidden"));
    await player.refreshGuestQueue!();
    expect(player.backend.snapshot().queue.map(t => t.id)).toEqual(["t1", "last"]);
    expect(player.backend.diagnostics().standbySrc).not.toContain("/hidden");
    expect(storage.getItem("burrata.guest.session.v1.one")).not.toContain("hidden");
    await player.backend.command({ action: "next" });
    expect(player.backend.snapshot().trackId).toBe("last");
    await player.backend.adopt({ ...session, index: 1 }, true);
    expect(signed.filter(id => id === "hidden")).toHaveLength(2);
    await player.refreshGuestQueue!();
    expect(player.backend.snapshot()).toMatchObject({ trackId: "last", paused: false });
    player.disconnect();
  });

  it.each([false, true])("keeps guest playback local, without randomUUID: %s", async (plainHttp) => {
    if (plainHttp) {
      vi.stubGlobal("crypto", { getRandomValues: crypto.getRandomValues.bind(crypto) });
    }
    vi.stubGlobal("Audio", FakeAudio);
    vi.useFakeTimers();
    const storage = new MemoryStorage();
    const http = fakeHttp();
    const player = await installWebPlayer(http as never, { guest: true, hostId: "one", storage: storage as never });
    await player.backend.adopt({ queue: [{ ...track, id: "hidden" }, track] as never, index: 1, position: 3, repeat: "off", shuffle: false, volume: 1 }, false);
    await vi.advanceTimersByTimeAsync(2000);
    expect(http.callTool).not.toHaveBeenCalled();
    expect(JSON.parse(storage.getItem("burrata.guest.session.v1.one")!).queue).toHaveLength(2);
    expect(await player.otherSession()).toBeNull();
    // A reload checks before publishing, even if the visibility request is slow.
    const resume = fakeHttp();
    let finish!: (response: { visible: string[]; tracks: never[] }) => void;
    resume.visibleRecords.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
    const restoring = installWebPlayer(resume as never, { guest: true, hostId: "one", storage });
    expect(resume.setPlayback.mock.calls[0][0].snapshot().queue).toEqual([]);
    finish({ visible: ["t1"], tracks: [] });
    const again = await restoring;
    expect(again.backend.snapshot()).toMatchObject({ trackId: "t1", position: 3, queue: [track] });
    const other = fakeHttp();
    const second = await installWebPlayer(other as never, { guest: true, hostId: "two", storage: storage as never });
    expect(second.backend.snapshot().queue).toEqual([]);
    expect(other.visibleRecords).not.toHaveBeenCalled();
  });
});

it("rejects stale, malformed, withdrawn and own offers even from an older server", async () => {
  vi.stubGlobal("Audio", FakeAudio);
  const storage = new MemoryStorage();
  const deviceId = browserDeviceId(storage as never);
  const other = { deviceId: "remote", updatedAt: new Date().toISOString(), session: { queue: [track], index: 0, offerClosed: false } };
  const player = await installWebPlayer(fakeHttp(null, other) as never, { guest: false, storage: storage as never });
  expect(await player.otherSession()).toEqual(other);
  other.deviceId = deviceId;
  expect(await player.otherSession()).toBeNull();
  other.deviceId = "remote";
  other.session.offerClosed = true;
  expect(await player.otherSession()).toBeNull();
  other.session.offerClosed = false;
  other.updatedAt = new Date(Date.now() - 300_000).toISOString();
  expect(await player.otherSession()).toBeNull();
  other.updatedAt = "invalid";
  expect(await player.otherSession()).toBeNull();
  player.disconnect();
});

it("does not republish paused restore and withdraws the active offer on pagehide", async () => {
  vi.stubGlobal("Audio", FakeAudio);
  vi.useFakeTimers();
  const session = { queue: [track] as never, index: 0, position: 7, repeat: "off" as const, shuffle: false, volume: 1 };
  const echo = { session: { ...session, offerId: "" }, deviceId: "alias", updatedAt: new Date().toISOString() };
  const http = fakeHttp({ session }, echo);
  const player = await installWebPlayer(http as never, { guest: false, storage: new MemoryStorage() as never });
  await vi.advanceTimersByTimeAsync(2000);
  expect(http.calls.filter(c => c.tool === "session_save")).toHaveLength(0);
  await player.backend.adopt(session, true);
  await vi.advanceTimersByTimeAsync(2000);
  const offerId = (http.calls.find(c => c.tool === "session_save")!.args.session as { offerId: string }).offerId;
  expect(offerId).toBeTruthy();
  echo.session.offerId = offerId;
  expect(await player.otherSession()).toBeNull();
  await player.backend.command({ action: "pause" });
  await vi.advanceTimersByTimeAsync(2000);
  expect(http.calls[http.calls.length - 1].args.session).toMatchObject({ offerId });
  window.dispatchEvent(new Event("pagehide"));
  expect(http.callTool).toHaveBeenCalledWith("session_save", { deviceId: player.deviceId, session: { withdrawOfferId: offerId } }, true);
  player.disconnect();
});

describe("saving the queue for resume", () => {
  const queueOf = (length: number) => Array.from({ length }, (_, i) => ({ ...track, id: `t${i}`, title: "x".repeat(200) }));
  /** A server with the real limits that remembers one queue per device. */
  function server(options: { positionUpdates?: boolean } = {}) {
    const http = fakeHttp();
    const state = { held: null as { ref: unknown; session: Record<string, unknown> } | null };
    http.callTool.mockImplementation(async (tool: string, args: Record<string, unknown>) => {
      http.calls.push({ tool, args });
      if (tool !== "session_save") return null as never;
      const session = args.session as Record<string, unknown>;
      if (!session.queue) {
        if (!state.held || state.held.ref !== session.queueRef) return { needQueue: true } as never;
        state.held.session = { ...state.held.session, ...session };
        return {} as never;
      }
      if ((session.queue as unknown[]).length > 1000) throw new Error("session queue is too long");
      state.held = { ref: session.queueRef, session };
      return (options.positionUpdates === false ? {} : { positionUpdates: true }) as never;
    });
    return { http, state };
  }
  async function playFor(length: number, saves: number, options: { positionUpdates?: boolean } = {}) {
    vi.stubGlobal("Audio", FakeAudio);
    vi.useFakeTimers();
    const { http, state } = server(options);
    const player = await installWebPlayer(http as never, { guest: false, storage: new MemoryStorage() as never });
    http.calls.length = 0;
    const tick = async (position: number) => { await player.backend.command({ action: "seek", position }); await vi.advanceTimersByTimeAsync(2000); };
    await player.backend.adopt({ queue: queueOf(length) as never, index: 3, position: 0, repeat: "off", shuffle: false, volume: 1 }, false);
    await vi.advanceTimersByTimeAsync(2000);
    for (let i = 1; i < saves; i++) await tick(i);
    const sent = http.calls.filter(call => call.tool === "session_save");
    return { player, state, sent, tick, saves: () => http.calls.filter(call => call.tool === "session_save").length, bytes: sent.reduce((sum, call) => sum + JSON.stringify(call.args).length, 0), queues: sent.filter(call => (call.args.session as { queue?: unknown }).queue).length };
  }

  it.each([100, 500])("sends a %i-track queue once, then only the position", async (length) => {
    const run = await playFor(length, 20);
    expect(run.sent).toHaveLength(20);
    expect(run.queues).toBe(1);
    expect(run.bytes).toBeLessThan(JSON.stringify(queueOf(length)).length + 20 * 500);
    expect(run.state.held!.session).toMatchObject({ index: 3, position: 19 });
    expect(run.state.held!.session.queue).toHaveLength(length);
    run.player.disconnect();
  });

  it("stops resending a queue the server refuses until the queue changes", async () => {
    const run = await playFor(1500, 20);
    expect(run.sent).toHaveLength(1);
    await run.player.backend.command({ action: "remove", index: 10 });
    await vi.advanceTimersByTimeAsync(2000);
    await run.tick(5);
    await run.tick(6);
    // The changed queue is offered once more.
    expect(run.saves()).toBe(2);
    run.player.disconnect();
  });

  it("sends the queue again when it changed or the server no longer has it", async () => {
    const run = await playFor(20, 3);
    const saves = () => run.state.held!.session.queue as unknown[];
    await run.player.backend.command({ action: "remove", index: 10 });
    await vi.advanceTimersByTimeAsync(2000);
    expect(saves()).toHaveLength(19);
    run.state.held = null;
    await run.tick(25);
    expect(saves()).toHaveLength(19);
    expect(run.state.held!.session.position).toBe(25);
    run.player.disconnect();
  });

  it("keeps sending whole sessions to a server without position updates", async () => {
    const run = await playFor(10, 4, { positionUpdates: false });
    expect(run.queues).toBe(4);
    run.player.disconnect();
  });

  /** The server above, but each request arrives when the test delivers it. */
  async function held() {
    vi.stubGlobal("Audio", FakeAudio);
    vi.useFakeTimers();
    const http = fakeHttp();
    const server = { ref: undefined as unknown, queue: [] as { id: string }[] };
    const inFlight: (() => void)[] = [];
    http.callTool.mockImplementation((tool: string, args: Record<string, unknown>) => {
      if (tool !== "session_save") return Promise.resolve(null as never);
      const session = args.session as { queue?: { id: string }[]; queueRef?: unknown };
      return new Promise<never>((answer) => inFlight.push(() => {
        if (session.queue) { server.ref = session.queueRef; server.queue = session.queue; answer({ positionUpdates: true } as never); }
        else answer((session.queueRef === server.ref ? {} : { needQueue: true }) as never);
      }));
    });
    const player = await installWebPlayer(http as never, { guest: false, storage: new MemoryStorage() as never });
    const adopt = async (id: string) => {
      await player.backend.adopt({ queue: [{ ...track, id }] as never, index: 0, position: 0, repeat: "off", shuffle: false, volume: 1 }, false);
      await vi.advanceTimersByTimeAsync(2000);
    };
    const deliver = async (at: number) => { inFlight.splice(at, 1)[0](); await vi.advanceTimersByTimeAsync(0); };
    return { player, server, inFlight, adopt, deliver };
  }

  it("never lets a late needQueue answer put an older queue over a newer one", async () => {
    const run = await held();
    await run.adopt("a");
    await run.deliver(0);
    await run.player.backend.command({ action: "seek", position: 5 });
    await vi.advanceTimersByTimeAsync(2000);
    // The position save for A is delayed; B replaces the queue meanwhile.
    await run.adopt("b");
    expect(run.inFlight).toHaveLength(1);
    // Something else replaced the stored session, so the delayed save is answered needQueue.
    run.server.ref = "other";
    while (run.inFlight.length) await run.deliver(run.inFlight.length - 1);
    expect(run.server.queue.map((t) => t.id)).toEqual(["b"]);
    run.player.disconnect();
  });

  it("is not held back for good by a save that gets no answer", async () => {
    const run = await held();
    await run.adopt("a");
    await run.adopt("b");
    expect(run.inFlight).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(SAVE_TIMEOUT_MS);
    expect(run.inFlight).toHaveLength(2);
    await run.deliver(1);
    expect(run.server.queue.map((t) => t.id)).toEqual(["b"]);
    run.player.disconnect();
  });

  it("sends the waiting session at once when the page closes", async () => {
    const run = await held();
    await run.adopt("a");
    await run.adopt("b");
    window.dispatchEvent(new Event("pagehide"));
    // The save in flight, the offer withdrawal and B itself.
    expect(run.inFlight).toHaveLength(3);
    while (run.inFlight.length) await run.deliver(0);
    expect(run.server.queue.map((t) => t.id)).toEqual(["b"]);
    run.player.disconnect();
  });
});

it.each([[null, false], ["pause", true], ["stop", true]] as const)("after a failed hand-over with the headset's %s, paused is %s", async (button, paused) => {
  vi.stubGlobal("Audio", FakeAudio);
  vi.stubGlobal("MediaMetadata", class {});
  const buttons = new Map<string, () => void>();
  vi.stubGlobal("navigator", { userAgent: "Chrome/120", mediaSession: { metadata: null, playbackState: "none", setPositionState() {}, setActionHandler: (name: string, handler: () => void) => { buttons.set(name, handler); } } });
  const http = fakeHttp();
  let refuse!: () => void;
  http.callTool.mockImplementation(((tool: string) => tool === "speakers_take" ? new Promise((_, reject) => { refuse = () => reject(new Error("busy")); })
    : Promise.resolve(tool === "speakers_status" ? { available: true, owner: null } : null)) as never);
  const probe = async () => new Response(null, { headers: { "content-type": "audio/flac" } });
  const player = await installWebPlayer(http as never, { guest: false, storage: new MemoryStorage() as never, fetch: probe as never });
  await player.backend.command({ action: "play", tracks: [track] as never, index: 0 });
  expect(player.backend.snapshot().paused).toBe(false);
  const switching = player.output!.useDaemon();
  await vi.waitFor(() => expect(refuse).toBeTypeOf("function"));
  if (button) buttons.get(button)!();
  refuse();
  await expect(switching).rejects.toThrow("busy");
  expect(player.backend.snapshot().paused).toBe(paused);
  player.disconnect();
});

describe("save order", () => {
  /** A daemon that keeps the newest numbered save, processing requests when the test delivers them. */
  async function ordered(storage = new MemoryStorage()) {
    vi.stubGlobal("Audio", FakeAudio);
    vi.useFakeTimers();
    const http = fakeHttp();
    const server = { revision: 0, ref: undefined as unknown, queue: [] as { id: string }[], position: 0, offerClosed: false };
    const inFlight: (() => void)[] = [];
    const signals: AbortSignal[] = [];
    http.callTool.mockImplementation(((tool: string, args: Record<string, unknown>, _keepalive?: boolean, signal?: AbortSignal) => {
      const session = args.session as { withdrawOfferId?: string; queue?: { id: string }[]; queueRef?: unknown; revision: number; position: number; offerClosed: boolean };
      if (tool !== "session_save" || session.withdrawOfferId) return Promise.resolve(null);
      if (signal) signals.push(signal);
      return new Promise((answer) => inFlight.push(() => {
        if (session.revision < server.revision) return answer({ stale: true, revision: server.revision });
        if (!session.queue && session.queueRef !== server.ref) return answer({ needQueue: true });
        Object.assign(server, { revision: session.revision, ref: session.queueRef, position: session.position, offerClosed: session.offerClosed }, session.queue ? { queue: session.queue } : {});
        answer(session.queue ? { positionUpdates: true } : {});
      }));
    }) as never);
    const player = await installWebPlayer(http as never, { guest: false, storage: storage as never });
    const adopt = async (id: string, position = 0) => {
      await player.backend.adopt({ queue: [{ ...track, id }] as never, index: 0, position, repeat: "off", shuffle: false, volume: 1 }, false);
      await vi.advanceTimersByTimeAsync(2000);
    };
    const deliver = async (at: number) => { inFlight.splice(at, 1)[0](); await vi.advanceTimersByTimeAsync(0); };
    const ids = () => server.queue.map((t) => t.id);
    return { player, server, inFlight, signals, adopt, deliver, ids };
  }

  it("keeps the newer queue when a timed-out save reaches the server last, and aborts that request", async () => {
    const run = await ordered();
    await run.adopt("a");
    await vi.advanceTimersByTimeAsync(SAVE_TIMEOUT_MS);
    expect(run.signals[0].aborted).toBe(true);
    await run.adopt("b", 7);
    await run.deliver(1);
    await run.deliver(0);
    expect(run.ids()).toEqual(["b"]);
    expect(run.server.position).toBe(7);
    // The refused save does not loop.
    await vi.advanceTimersByTimeAsync(60_000);
    expect(run.inFlight).toHaveLength(0);
    run.player.disconnect();
  });

  it("keeps the closing page's save over the one still on the network", async () => {
    const run = await ordered();
    await run.adopt("a");
    await run.adopt("b");
    window.dispatchEvent(new Event("pagehide"));
    await run.deliver(1);
    await run.deliver(0);
    expect(run.ids()).toEqual(["b"]);
    expect(run.server.offerClosed).toBe(true);
    run.player.disconnect();
  });

  it.each([["lost", false], ["unwritable", true]] as const)("still saves with the clock set back and the counter %s", async (_name, broken) => {
    vi.stubGlobal("Audio", FakeAudio);
    vi.useFakeTimers({ now: Date.now() + 400 * 86_400_000 });
    const storage = new MemoryStorage();
    const http = fakeHttp();
    let held: Record<string, unknown> | null = null;
    let raise = 0;
    http.callTool.mockImplementation((async (tool: string, args: Record<string, unknown>) => {
      if (tool === "session_get") return args.deviceId && held ? { session: held } : null;
      const session = args.session as Record<string, unknown>;
      if (tool !== "session_save" || session.withdrawOfferId) return null;
      http.calls.push({ tool, args });
      // Another writer took a higher number in the meantime.
      if (raise) { raise--; held = { ...held, revision: (session.revision as number) + 1000 }; }
      if (held && (session.revision as number) < (held.revision as number)) return { stale: true, revision: held.revision };
      if (!session.queue && session.queueRef !== held?.queueRef) return { needQueue: true };
      held = { ...held, ...session };
      return session.queue ? { positionUpdates: true } : {};
    }) as never);
    const errors: string[] = [];
    /** A new page: nothing of the old one is in memory. */
    const open = async () => {
      vi.resetModules();
      const page = await import("./web-player");
      return page.installWebPlayer(http as never, { guest: false, storage: storage as never, onSaveError: (message) => { errors.push(message); } });
    };
    const play = async (player: Awaited<ReturnType<typeof open>>, id: string, position: number) => {
      await player.backend.adopt({ queue: [{ ...track, id }] as never, index: 0, position, repeat: "off", shuffle: false, volume: 1 }, false);
      await vi.advanceTimersByTimeAsync(2000);
    };
    const first = await open();
    await play(first, "a", 1);
    first.disconnect();
    vi.setSystemTime(Date.now() - 800 * 86_400_000);
    storage.removeItem("burrata.web.sessionRevision.v1");
    if (broken) {
      const get = storage.getItem.bind(storage);
      storage.getItem = (key) => { if (key.includes("Revision")) throw new Error("denied"); return get(key); };
      storage.setItem = () => { throw new Error("full"); };
    }
    const second = await open();
    http.calls.length = 0;
    await play(second, "b", 9);
    // The number known from the start is enough.
    expect(http.calls).toHaveLength(1);
    raise = 1;
    await second.backend.command({ action: "seek", position: 12 });
    await vi.advanceTimersByTimeAsync(2000);
    expect(http.calls).toHaveLength(3);
    expect(errors).toEqual([]);
    second.disconnect();
    const third = await open();
    expect(third.backend.snapshot()).toMatchObject({ trackId: "b", position: 12 });
    // Never accepted: it gives up after two more tries and says so once.
    http.calls.length = 0;
    raise = Infinity;
    await play(third, "c", 1);
    expect(http.calls).toHaveLength(3);
    await play(third, "d", 1);
    expect(http.calls).toHaveLength(6);
    expect(errors).toEqual([QUEUE_SAVE_ERROR]);
    third.disconnect();
  });

  /** One daemon and one browser storage for several tabs, each with its own memory. */
  function tabs(storage = new MemoryStorage()) {
    vi.stubGlobal("Audio", FakeAudio);
    vi.useFakeTimers();
    const server = { held: null as Record<string, unknown> | null };
    const inFlight: (() => void)[] = [];
    const http = fakeHttp();
    http.callTool.mockImplementation(((tool: string, args: Record<string, unknown>) => {
      if (tool === "session_get") return Promise.resolve(args.deviceId && server.held ? { session: server.held } : null);
      const session = args.session as Record<string, unknown>;
      if (tool !== "session_save" || session.withdrawOfferId) return Promise.resolve(null);
      return new Promise((answer) => inFlight.push(() => {
        const held = server.held;
        if (held && (session.revision as number) < (held.revision as number)) return answer({ stale: true, revision: held.revision });
        if (!session.queue && session.queueRef !== held?.queueRef) return answer({ needQueue: true });
        server.held = { ...held, ...session };
        answer(session.queue ? { positionUpdates: true } : {});
      }));
    }) as never);
    const errors: string[] = [];
    const open = async () => {
      vi.resetModules();
      const page = await import("./web-player");
      return page.installWebPlayer(http as never, { guest: false, storage: storage as never, onSaveError: (message) => { errors.push(message); } });
    };
    const deliver = async (at: number) => { inFlight.splice(at, 1)[0]!(); await vi.advanceTimersByTimeAsync(0); };
    const drain = async () => { for (let i = 0; inFlight.length && i < 20; i++) await deliver(0); };
    const play = async (player: Awaited<ReturnType<typeof open>>, id: string) => {
      await player.backend.adopt({ queue: [{ ...track, id }] as never, index: 0, position: 0, repeat: "off", shuffle: false, volume: 1 }, false);
      await vi.advanceTimersByTimeAsync(2000);
    };
    return { server, inFlight, errors, storage, open, deliver, drain, play };
  }

  it.each(["queue", "position", "closing"] as const)("never puts a late %s save over the newer one of another tab", async (kind) => {
    const run = tabs();
    const a = await run.open(), b = await run.open();
    if (kind !== "queue") { await run.play(a, "a"); await run.drain(); }
    if (kind === "queue") await run.play(a, "a");
    else {
      await a.backend.command({ action: "seek", position: 5 });
      if (kind === "position") await vi.advanceTimersByTimeAsync(2000);
      else a.disconnect();
    }
    expect(run.inFlight).toHaveLength(1);
    await run.play(b, "b");
    await run.deliver(1);
    await run.drain();
    await vi.advanceTimersByTimeAsync(60_000);
    await run.drain();
    expect((run.server.held!.queue as { id: string }[]).map((t) => t.id)).toEqual(["b"]);
    expect(run.errors).toEqual([]);
    const reloaded = await run.open();
    expect(reloaded.backend.snapshot().trackId).toBe("b");
    if (kind !== "closing") {
      // What the first tab does from now on is newer again: its position, then the queue the server asks for.
      await a.backend.command({ action: "seek", position: 9 });
      await vi.advanceTimersByTimeAsync(2000);
      await run.drain();
      expect(run.server.held).toMatchObject({ position: 9, queue: [{ id: "a" }] });
    }
    for (const player of [a, b, reloaded]) player.disconnect();
  });

  it("still saves the waiting queue when the answer before it raised the number", async () => {
    const run = tabs();
    const player = await run.open();
    // The session could not be read at the start, and the counter is far behind the server.
    run.server.held = { queue: [{ ...track, id: "old" }], index: 0, position: 0, revision: Date.now() + 1e9 };
    await run.play(player, "a");
    await run.play(player, "b");
    expect(run.inFlight).toHaveLength(1);
    await run.drain();
    player.disconnect();
    const reloaded = await run.open();
    expect(reloaded.backend.snapshot().trackId).toBe("b");
    expect(run.errors).toEqual([]);
    reloaded.disconnect();
  });

  it("saves nothing else while the session is handed to the speakers", async () => {
    const run = await ordered();
    await run.adopt("a");
    await run.deliver(0);
    await run.player.backend.command({ action: "seek", position: 5 });
    const switching = run.player.output!.useDaemon().catch(() => {});
    await vi.advanceTimersByTimeAsync(10_000);
    // Only the hand-over's own save, however slow it is.
    expect(run.inFlight).toHaveLength(1);
    await run.deliver(0);
    await switching;
    await vi.advanceTimersByTimeAsync(2000);
    expect(run.inFlight).toHaveLength(1);
    run.player.disconnect();
  });

  it("does not send an overtaken save again", async () => {
    const run = await ordered();
    await run.adopt("a");
    // A hand-over or a closing page saves in between.
    nextSessionRevision(new MemoryStorage());
    run.server.revision = Date.now() + 1e9;
    await run.deliver(0);
    expect(run.inFlight).toHaveLength(0);
    run.player.disconnect();
  });

  it("numbers saves upward across a reload, even with the clock set back", () => {
    const storage = new MemoryStorage();
    vi.useFakeTimers({ now: 5_000_000 });
    const first = nextSessionRevision(storage);
    vi.setSystemTime(1_000);
    expect(nextSessionRevision(storage)).toBeGreaterThan(first);
    expect(Number(storage.getItem("burrata.web.sessionRevision.v1"))).toBeGreaterThan(first);
  });
});

