import { mockAndroidPort } from "./mock-android-port";
import { describe, expect, it, vi } from "vitest";
import { HttpTransport, PLAY_LOOKUP_TIMEOUT_MS, WebCallError, fetchSession, pairBrowser, reachableFetch } from "./http-transport";
import { setTransport, TauriTransport } from "./transport";
import { webRadioTrack } from "./radio-song-identity";
import { visibleLyricsTrack } from "./lyrics-request";
import { supports } from "./api";

const envelope = (result: unknown) => ({
  content: [],
  structuredContent: { result },
  isError: false,
});
const reply = (body: unknown, status = 200) =>
  new Response(JSON.stringify(body), { status, headers: { "Content-Type": "application/json" } });

class FakeSource {
  static all: FakeSource[] = [];
  onmessage: ((event: { data: string }) => void) | null = null;
  onerror: (() => void) | null = null;
  readyState = 1;
  closed = false;
  constructor(readonly url: string, readonly init?: { withCredentials?: boolean }) {
    FakeSource.all.push(this);
  }
  close() {
    this.closed = true;
  }
  emit(message: unknown) {
    this.onmessage?.({ data: JSON.stringify(message) });
  }
}

describe("HttpTransport.call", () => {
  it("leases beats through the shared command without sending a playback URL", async () => {
    const fetchMock = vi.fn().mockResolvedValue(reply(envelope({ done: false })));
    const http = new HttpTransport({ fetch: fetchMock });
    const args = { mode: "light", key: crypto.randomUUID(), clientId: crypto.randomUUID() };
    expect(await http.call("get_stream_beats", args)).toEqual({ done: false });
    expect(JSON.parse(fetchMock.mock.calls[0][1].body)).toEqual({ name: "get_stream_beats", arguments: args });
  });

  it("posts the mapped tool with the CSRF header and unwraps the result", async () => {
    const fetchMock = vi.fn().mockResolvedValue(reply(envelope({ rows: [1] })));
    const http = new HttpTransport({ fetch: fetchMock });
    expect(await http.call("list_tracks_page", { limit: 5 })).toEqual({ rows: [1] });
    const [url, init] = fetchMock.mock.calls[0];
    expect(url).toBe("/v1/call");
    expect(init.method).toBe("POST");
    expect(init.credentials).toBe("same-origin");
    expect(init.headers["X-Burrata-Request"]).toBe("1");
    expect(JSON.parse(init.body)).toEqual({ name: "ui_list_tracks_page", arguments: { limit: 5 } });
  });

  it("drops null arguments, adapts arguments and results, and opens links in the browser", async () => {
    const fetchMock = vi.fn().mockResolvedValue(reply(envelope({ stations: [{ id: "s" }] })));
    const http = new HttpTransport({ fetch: fetchMock });
    expect(await http.call("search_radio_stations", { query: "jazz", country: null, tag: null, limit: 20 })).toEqual([{ id: "s" }]);
    expect(JSON.parse(fetchMock.mock.calls[0][1].body).arguments).toEqual({ query: "jazz", limit: 20 });
    const open = vi.fn();
    const browser = new HttpTransport({ fetch: fetchMock, openWindow: open });
    await browser.call("open_external_url", { url: "https://example.test/" });
    expect(open).toHaveBeenCalledWith("https://example.test/");
    await expect(browser.call("open_external_url", { url: "file:///etc/passwd" })).rejects.toMatchObject({ code: "INVALID_ARGUMENT" });
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });

  it("preserves the worldwide radio browse opt-in and unwraps located stations", async () => {
    const station = { id: "rb:550e8400-e29b-41d4-a716-446655440000", location: { latitude: 45, longitude: -72 } };
    const fetchMock = vi.fn().mockResolvedValue(reply(envelope({ stations: [station], count: 1 })));
    const http = new HttpTransport({ fetch: fetchMock });
    expect(await http.call("search_radio_stations", { query: "", browse: true })).toEqual([station]);
    expect(JSON.parse(fetchMock.mock.calls[0][1].body)).toEqual({
      name: "search_radio_stations",
      arguments: { query: "", browse: true },
    });
  });

  it("calls every shared-only tool by its own name, arguments unchanged, and reports it supported", async () => {
    const { SHARED_ONLY_TOOLS } = await import("./shared-tools");
    const { supportsOnWeb, toolFor } = await import("./http-commands");
    expect(SHARED_ONLY_TOOLS.size).toBeGreaterThan(50);
    for (const name of SHARED_ONLY_TOOLS) {
      expect(supportsOnWeb(name), name).toBe(true);
      // A command that also has a web mapping keeps that mapping; the rest reach the tool of the same name.
      if (toolFor(name)) continue;
      const fetchMock = vi.fn().mockResolvedValue(reply(envelope({ ok: true })));
      const http = new HttpTransport({ fetch: fetchMock });
      expect(await http.call(name, { a: 1, dropped: null })).toEqual({ ok: true });
      expect(JSON.parse(fetchMock.mock.calls[0][1].body)).toEqual({ name, arguments: { a: 1 } });
    }
  });

  it("maps aliased commands to their registry tool", async () => {
    const fetchMock = vi.fn().mockResolvedValue(reply(envelope([])));
    await new HttpTransport({ fetch: fetchMock }).call("get_radio_stations");
    expect(JSON.parse(fetchMock.mock.calls[0][1].body).name).toBe("list_radio_stations");
  });

  it("rejects commands without a registry tool without calling the server", async () => {
    const fetchMock = vi.fn();
    const http = new HttpTransport({ fetch: fetchMock });
    await expect(http.call("factory_reset")).rejects.toMatchObject({ code: "UNSUPPORTED_ON_WEB" });
    expect(fetchMock).not.toHaveBeenCalled();
    expect(http.supports("factory_reset")).toBe(false);
    expect(http.supports("list_tracks_page")).toBe(true);
  });

  it("answers the desktop-only startup panels with empty results instead of an error", async () => {
    const fetchMock = vi.fn();
    const http = new HttpTransport({ fetch: fetchMock });
    expect(await http.call("check_dependencies")).toEqual([]);
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it("lists the server's registered folder roots for the sidebar instead of an empty list", async () => {
    const fetchMock = vi.fn().mockResolvedValue(reply({ structuredContent: { result: { items: [{ id: "r1", name: "media" }], total: 1 } } }));
    const http = new HttpTransport({ fetch: fetchMock });
    expect(await http.call("list_directory_browser_roots")).toEqual([{ id: "r1", name: "media", path: "" }]);
    expect(JSON.parse(fetchMock.mock.calls[0][1].body).name).toBe("list_directory_roots");
  });

  it("turns error envelopes into WebCallError and reports 401", async () => {
    const onUnauthorized = vi.fn();
    const fail = vi.fn().mockResolvedValue(
      reply({ isError: true, structuredContent: { error: { code: "TOKEN_SCOPE_DENIED", message: "nope" } } }),
    );
    const http = new HttpTransport({ fetch: fail, onUnauthorized });
    await expect(http.call("list_tracks_page")).rejects.toMatchObject({
      message: "nope",
      code: "TOKEN_SCOPE_DENIED",
    });
    const denied = new HttpTransport({
      fetch: vi.fn().mockResolvedValue(reply({ isError: true, structuredContent: { error: { code: "UNAUTHORIZED", message: "Unauthorized" } } }, 401)),
      onUnauthorized,
    });
    await expect(denied.call("list_tracks_page")).rejects.toBeInstanceOf(WebCallError);
    expect(onUnauthorized).toHaveBeenCalledTimes(1);
  });

  it("reports capabilities with no desktop features", () => {
    const caps = new HttpTransport({ fetch: vi.fn() }).capabilities();
    expect(caps).toMatchObject({ tauri: false, fileDialogs: false, fileDrop: false, uiBridge: false, web: true, guest: false });
    expect(new HttpTransport({ fetch: vi.fn(), guest: true }).capabilities().guest).toBe(true);
  });
});

describe("HttpTransport browser playback", () => {
  it("lets the host build the artist library queue for browser audio", async () => {
    const tracks = [{ id: "t1" }, { id: "t2" }];
    const fetchMock = vi.fn().mockResolvedValue(reply(envelope({ tracks, index: 1 })));
    const http = new HttpTransport({ fetch: fetchMock });
    const command = vi.fn(async () => undefined);
    http.setPlayback({ command } as never);
    const fromView = { view: "artistLibrary", names: ["A"], startTrackId: "t2" };
    await http.call("playback_command", { command: { action: "play", tracks: [tracks[1]], index: 0, fromView } });
    expect(JSON.parse(fetchMock.mock.calls[0][1].body)).toEqual({
      name: "playback_command", arguments: { command: { action: "resolve_artist_library", fromView } },
    });
    expect(command).toHaveBeenCalledWith({ action: "play", tracks, index: 1 });
  });

  it("does not start an artist library queue that was dropped or never answered", async () => {
    const lookups: ((response: Response) => void)[] = [];
    const http = new HttpTransport({ fetch: vi.fn(() => new Promise<Response>(resolve => { lookups.push(resolve); })) });
    const command = vi.fn(async () => undefined);
    http.setPlayback({ command } as never);
    const play = (signal: AbortSignal) => http.call("playback_command", {
      command: { action: "play", tracks: [{ id: "t1" }], index: 0, fromView: { view: "artistLibrary", names: ["A"], startTrackId: "t1" } }, signal,
    });
    const turn = new AbortController();
    const dropped = play(turn.signal);
    await vi.waitFor(() => expect(lookups).toHaveLength(1));
    turn.abort();
    // Settles at once, before the server answers.
    await expect(dropped).rejects.toBe(turn.signal.reason);
    lookups[0]!(reply(envelope({ tracks: [{ id: "t1" }], index: 0 })));
    await new Promise(done => setTimeout(done, 0));
    expect(command).not.toHaveBeenCalled();

    vi.useFakeTimers();
    try {
      const silent = expect(play(new AbortController().signal)).rejects.toThrow("Playback startup timed out");
      await vi.advanceTimersByTimeAsync(PLAY_LOOKUP_TIMEOUT_MS);
      await silent;
      expect(command).not.toHaveBeenCalled();
    } finally { vi.useRealTimers(); }
  });

  it("answers player commands and native events from the browser player, not the server", async () => {
    const fetchMock = vi.fn();
    const http = new HttpTransport({ fetch: fetchMock });
    const handlers = new Set<(payload: unknown) => void>();
    const backend = {
      snapshot: vi.fn(() => ({ status: "idle" })),
      command: vi.fn(async () => undefined),
      on: vi.fn((_event: string, handler: (payload: unknown) => void) => { handlers.add(handler); return () => handlers.delete(handler); }),
      dispose: vi.fn(),
    };
    expect(http.capabilities().webPlayback).toBe(false);
    http.setPlayback(backend as never);
    expect(http.capabilities().webPlayback).toBe(true);
    expect(await http.call("get_playback_snapshot")).toEqual({ status: "idle" });
    await http.call("playback_command", { command: { action: "pause" } });
    expect(backend.command).toHaveBeenCalledWith({ action: "pause" });
    // A long list is sent as its view and expanded by the host: web and phone carry the same small body as desktop.
    const fromView = { view: "library", sortField: "title", direction: "asc", startTrackId: "t9" };
    await http.call("playback_command", { command: { action: "play", tracks: [{ id: "t9" }], index: 0, fromView } });
    expect(backend.command).toHaveBeenLastCalledWith({ action: "play", tracks: [{ id: "t9" }], index: 0, fromView });
    expect(await http.call("get_live_playback_estimates")).toBeNull();
    const seen: unknown[] = [];
    const stop = await http.listen("native-playback-state", (event) => seen.push(event));
    for (const handler of handlers) handler({ revision: 3 });
    expect(seen).toEqual([{ event: "native-playback-state", id: 0, payload: { revision: 3 } }]);
    stop();
    expect(handlers.size).toBe(0);
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it("says when a song is only made ready", async () => {
    const fetchMock = vi.fn(async () => reply({ url: "/a", expiresInSeconds: 3600 }));
    const http = new HttpTransport({ fetch: fetchMock as never, base: "" });
    expect((await http.signStream("t", { probe: true, preload: true })).downloadUrl).toBeUndefined();
    await http.signStream("t", { probe: true });
    const sent = (fetchMock.mock.calls as unknown as [string, { body: string }][]).map(([, init]) => JSON.parse(init.body));
    expect(sent).toEqual([{ trackId: "t", probe: true, preload: true }, { trackId: "t", probe: true }]);
  });

  it("mints signed stream URLs with the CSRF header, and signed artwork URLs", async () => {
    const fetchMock = vi.fn()
      .mockResolvedValueOnce(reply({ url: "/v1/stream/t?dev=d&exp=1&sig=s", downloadUrl: "/v1/stream/t/download?dev=d&exp=1&sig=s", expiresInSeconds: 3600 }))
      .mockResolvedValueOnce(reply({ urls: { "asset:1:h": "/v1/assets/artwork?key=asset%3A1%3Ah&exp=1&sig=s" } }));
    const http = new HttpTransport({ fetch: fetchMock, base: "https://box:7443" });
    const signed = await http.signStream("t");
    expect(fetchMock.mock.calls[0][0]).toBe("https://box:7443/v1/stream/sign");
    expect(fetchMock.mock.calls[0][1].headers["X-Burrata-Request"]).toBe("1");
    expect(JSON.parse(fetchMock.mock.calls[0][1].body)).toEqual({ trackId: "t" });
    expect(signed.url).toBe("https://box:7443/v1/stream/t?dev=d&exp=1&sig=s");
    expect(signed.downloadUrl).toContain("/download?");
    expect(await http.signArtwork("asset:1:h")).toBe("https://box:7443/v1/assets/artwork?key=asset%3A1%3Ah&exp=1&sig=s");
    expect(await http.signArtwork("https://img.example/x.jpg")).toBe("https://img.example/x.jpg");
  });

  it("tells a guest why a refused song does not play", async () => {
    const refused = vi.fn(async () => new Response("{}", { status: 403 }));
    await expect(new HttpTransport({ guest: true, fetch: refused }).signStream("spotify:x")).rejects.toThrow("The host has not allowed you to play this song.");
    await expect(new HttpTransport({ fetch: refused }).signStream("x")).rejects.toThrow("Could not authorize audio for this track.");
    // A lookup that could not be made just now is not a refusal; the player keeps the 503.
    const busy = vi.fn(async () => new Response("{}", { status: 503 }));
    await expect(new HttpTransport({ guest: true, fetch: busy }).signStream("spotify:x")).rejects.toMatchObject({ message: "The host is busy. Try again in a moment.", status: 503 });
  });

  it.each([
    [503, "SPOTIFY_RATE_LIMITED", "Spotify is limiting song lookups. Try again later."],
    [404, "SPOTIFY_TRACK_UNAVAILABLE", "Spotify could not find details for this song. Choose another song."],
  ])("keeps Spotify metadata reasons distinct from host authorization (%s)", async (status, code, message) => {
    const fetch = vi.fn(async () => new Response('{"error":{"message":"Fixture private provider details"}}',
      { status, headers: { "x-burrata-error": code } }));
    await expect(new HttpTransport({ guest: true, fetch }).signStream("spotify:x"))
      .rejects.toMatchObject({ message, status, code });
  });

  it("calls registry tools directly for session sync", async () => {
    const fetchMock = vi.fn().mockImplementation(async () => reply(envelope({ deviceId: "d" })));
    const http = new HttpTransport({ fetch: fetchMock });
    expect(await http.callTool("session_save", { deviceId: "d", session: {} })).toEqual({ deviceId: "d" });
    expect(JSON.parse(fetchMock.mock.calls[0][1].body)).toEqual({ name: "session_save", arguments: { deviceId: "d", session: {} } });
    await http.callTool("session_save", { deviceId: "d", session: { withdrawOfferId: "offer" } }, true);
    expect(fetchMock.mock.calls[1][1].keepalive).toBe(true);
  });
});

describe("HttpTransport.listen", () => {
  it("filters by name, wraps events and resumes with since after a hard close", async () => {
    FakeSource.all = [];
    vi.useFakeTimers();
    try {
      const http = new HttpTransport({ EventSource: FakeSource as never, reconnectDelayMs: 10 });
      const handler = vi.fn();
      const stop = await http.listen("download-progress", handler);
      await vi.advanceTimersByTimeAsync(1);
      const first = FakeSource.all[0];
      expect(first.url).toBe("/v1/events?names=download-progress");
      expect(first.init?.withCredentials).toBe(true);
      first.emit({ seq: 7, name: "download-progress", payload: { pct: 1 } });
      first.emit({ seq: 8, name: "other", payload: {} });
      expect(handler).toHaveBeenCalledTimes(1);
      expect(handler).toHaveBeenCalledWith({ event: "download-progress", id: 7, payload: { pct: 1 } });
      first.readyState = 2;
      first.onerror?.();
      await vi.advanceTimersByTimeAsync(20);
      const second = FakeSource.all[1];
      expect(second.url).toBe("/v1/events?names=download-progress&since=8");
      stop();
      await vi.advanceTimersByTimeAsync(1);
      expect(second.closed).toBe(true);
    } finally {
      vi.useRealTimers();
    }
  });

  it("signals a refetch when the server reports lagged", async () => {
    FakeSource.all = [];
    const onLagged = vi.fn();
    const http = new HttpTransport({ EventSource: FakeSource as never, onLagged });
    const handler = vi.fn();
    await http.listen("x", handler);
    await new Promise(resolve => setTimeout(resolve, 5));
    FakeSource.all[0].emit({ name: "lagged", payload: { missed: 3 } });
    expect(onLagged).toHaveBeenCalledWith("x");
    expect(handler).not.toHaveBeenCalled();
  });
});

describe("HttpTransport.listen sharing", () => {
  it("serves every subscription from one stream and never opens one per name", async () => {
    FakeSource.all = [];
    const http = new HttpTransport({ EventSource: FakeSource as never });
    const a = vi.fn();
    const b = vi.fn();
    await http.listen("a", a);
    const stopB = await http.listen("b", b);
    await new Promise(resolve => setTimeout(resolve, 5));
    expect(FakeSource.all).toHaveLength(1);
    expect(FakeSource.all[0].url).toBe("/v1/events?names=a%2Cb");
    FakeSource.all[0].emit({ seq: 3, name: "b", payload: 1 });
    expect(a).not.toHaveBeenCalled();
    expect(b).toHaveBeenCalledWith({ event: "b", id: 3, payload: 1 });
    stopB();
    await new Promise(resolve => setTimeout(resolve, 5));
    expect(FakeSource.all[0].closed).toBe(true);
    expect(FakeSource.all[1].url).toBe("/v1/events?names=a&since=3");
  });
});

describe("HttpTransport.assetUrl", () => {
  it("routes cache keys through the artwork route and never exposes paths", () => {
    const http = new HttpTransport({ fetch: vi.fn() });
    expect(http.assetUrl("https://img.example/a.jpg")).toBe("https://img.example/a.jpg");
    expect(http.assetUrl("data:image/png;base64,AA")).toBe("data:image/png;base64,AA");
    expect(http.assetUrl("a b&c")).toBe("/v1/assets/artwork?key=a%20b%26c");
    expect(http.assetUrl("/home/me/x.jpg")).toBe("/v1/assets/artwork?key=%2Fhome%2Fme%2Fx.jpg");
  });
});

describe("pairing helpers", () => {
  it("pairs with the CSRF header and surfaces server errors", async () => {
    const ok = vi.fn().mockResolvedValue(reply({ role: "owner", name: "Browser", tier: "control" }));
    expect((await pairBrowser({ code: "ABCD-EFGH" }, "", ok)).role).toBe("owner");
    expect(ok.mock.calls[0][1].headers["X-Burrata-Request"]).toBe("1");
    const bad = vi.fn().mockResolvedValue(reply({ error: { code: "INVALID_CODE", message: "wrong" } }, 401));
    await expect(pairBrowser({ code: "x" }, "", bad)).rejects.toMatchObject({ code: "INVALID_CODE" });
    expect(await fetchSession("", vi.fn().mockResolvedValue(reply({}, 401)))).toBeNull();
  });

  it("tells closed guest sharing apart from ended access", async () => {
    const closed = { error: { code: "GUEST_SHARING_CLOSED", message: "Guest sharing is closed" } };
    const onUnauthorized = vi.fn(), onSharingClosed = vi.fn();
    await expect(fetchSession("", vi.fn().mockImplementation(async () => reply(closed, 403)))).rejects.toMatchObject({ code: "GUEST_SHARING_CLOSED" });
    const http = new HttpTransport({ fetch: vi.fn().mockImplementation(async () => reply({ isError: true, structuredContent: closed }, 403)), onUnauthorized, onSharingClosed });
    http.setGuest(true);
    await expect(http.callTool("get_my_permissions")).rejects.toMatchObject({ message: "Sharing is closed right now" });
    expect(onSharingClosed).toHaveBeenCalledTimes(1);
    expect(onUnauthorized).not.toHaveBeenCalled();
  });
});

describe("api.supports", () => {
  it("defaults to true on Tauri and follows the web table on HTTP", () => {
    setTransport(new TauriTransport());
    expect(supports("anything")).toBe(true);
    setTransport(new HttpTransport({ fetch: vi.fn() }));
    expect(supports("factory_reset")).toBe(false);
    setTransport(new TauriTransport());
  });
});


describe("HttpTransport web parity commands", () => {
  const bodies = (fetchMock: ReturnType<typeof vi.fn>) => fetchMock.mock.calls.map((call) => JSON.parse(call[1].body));

  it("uses the song shown in Info for local radio and the daemon snapshot on server speakers", async () => {
    const fetchMock = vi.fn().mockImplementation(async () => reply(envelope({})));
    const http = new HttpTransport({ fetch: fetchMock });
    const station = { id:"radio:main", providerId:"main", provider:"radio", title:"Main Mix", artist:"Radio Paradise",
      sourceUrl:"", durationSeconds:9000, favorite:false, provenance:{sourceKind:"radio"} };
    const shown = webRadioTrack(station, { stationName:"Main Mix", artist:"Singer", title:"Song",
      metadata:{stationId:"main", artist:"Singer", title:"Song", album:"Record", durationSeconds:205} });
    expect(shown).toMatchObject({id:station.id, artist:"Singer", title:"Song", album:"Record", durationSeconds:205});
    const visibleTrack = visibleLyricsTrack(shown);
    const playback = { usesDaemonPlayback:false };
    http.setPlayback(playback as never);
    for (const usesDaemonPlayback of [false, true]) {
      playback.usesDaemonPlayback = usesDaemonPlayback;
      fetchMock.mockClear();
      await http.call("get_current_track_lyrics", {visibleTrack});
      await http.call("search_current_track_lyric_candidates", {visibleTrack});
      await http.call("select_current_track_lyric_candidate", {visibleTrack, scopeId:"s", candidateId:"c"});
      await http.call("select_current_track_lyric_candidate", {visibleTrack, scopeId:"s", candidateId:"paste", text:"[00:01]Example"});
      await http.call("translate_current_track_lyrics", {visibleTrack, sourceHash:"h", lineStart:0, lineEnd:3});
      const scope = usesDaemonPlayback ? {} : {visibleTrack:{provider:"radio", trackId:"radio:main", radio:true,
        artistName:"Singer", trackName:"Song", albumName:"Record", durationSeconds:205, playbackRange:null}};
      expect(bodies(fetchMock)).toEqual([
        { name:"get_lyrics", arguments:scope },
        { name:"search_lyric_candidates", arguments:scope },
        { name:"select_lyric_candidate", arguments:{...scope, scopeId:"s", candidateId:"c"} },
        { name:"select_lyric_candidate", arguments:{...scope, scopeId:"s", candidateId:"paste", text:"[00:01]Example"} },
        { name:"translate_lyrics", arguments:{...scope, sourceHash:"h", lineStart:0, lineEnd:3} },
      ]);
    }
  });

  it("sends the shown track to the lyrics tool and a bookmark list by the track itself", async () => {
    const fetchMock = vi.fn().mockImplementation(async () => reply(envelope({ items: [{ id: "b" }] })));
    const http = new HttpTransport({ fetch: fetchMock });
    expect(await http.call("list_track_bookmarks", { track: { id: "t1" } })).toEqual([{ id: "b" }]);
    await http.call("get_current_track_lyrics", { visibleTrack: { trackName: "S", artistName: "A", durationSeconds: 90, localPath: "/secret.flac" } });
    expect(bodies(fetchMock)).toEqual([
      { name: "list_track_bookmarks", arguments: { track: { id: "t1" } } },
      { name: "get_lyrics", arguments: { visibleTrack: { trackName: "S", artistName: "A", durationSeconds: 90 } } },
    ]);
  });

  it("answers cache_asset_artwork with the daemon artwork key only when the route has art", async () => {
    const fetchMock = vi.fn(async (url: string) => {
      if (String(url).endsWith("/v1/call")) return reply(envelope({ id: "a1", hash: "h9" }));
      return new Response("img", { status: String(url).includes("asset%3Aa1") ? 200 : 404 });
    });
    const http = new HttpTransport({ fetch: fetchMock as never });
    expect(await http.call("cache_asset_artwork", { assetId: "a1" })).toBe("asset:a1:h9");
    expect(await http.call("cache_asset_artwork", { assetId: "a2" })).toBeNull();
  });

  it("answers cache_artwork with the URL itself and no request", async () => {
    const fetchMock = vi.fn();
    const http = new HttpTransport({ fetch: fetchMock });
    expect(await http.call("cache_artwork", { url: "https://example.test/a.jpg" })).toBe("https://example.test/a.jpg");
    expect(await http.call("cancel_playback_resolution", { requestGeneration: 1 })).toBeNull();
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it("downloads lyrics text and a rendered playlist in the browser instead of a save dialog", async () => {
    const fetchMock = vi.fn().mockImplementation(async () => reply(envelope({ fileName: "playlist.m3u8", text: "#EXTM3U" })));
    const download = vi.fn();
    const http = new HttpTransport({ fetch: fetchMock, download });
    expect(await http.call("export_current_track_lyrics_text", { text: "la la", sourceHash: "h" })).toEqual({ cancelled: false });
    expect(await http.call("export_portable_playlist", { collectionId: "c1", options: { purpose: "share" } })).toBe("playlist.m3u8");
    expect(download.mock.calls).toEqual([["lyrics.txt", "la la"], ["playlist.m3u8", "#EXTM3U"]]);
    expect(bodies(fetchMock)).toEqual([{ name: "render_portable_playlist_export", arguments: { collectionId: "c1", options: { purpose: "share" } } }]);
    await expect(http.call("export_current_track_lyrics_text", { text: "  " })).rejects.toBeInstanceOf(WebCallError);
  });

  it("saves only the settings that changed", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(reply(envelope({ theme: "light", musicDirectory: "/m" })))
      .mockResolvedValueOnce(reply(envelope({ changed: true })));
    const http = new HttpTransport({ fetch: fetchMock });
    await http.call("save_settings", { settings: { theme: "dark", musicDirectory: "/m" } });
    expect(bodies(fetchMock)).toEqual([
      { name: "get_settings", arguments: {} },
      { name: "update_settings", arguments: { settings: { theme: "dark" } } },
    ]);
    const unchanged = vi.fn().mockImplementation(async () => reply(envelope({ theme: "dark" })));
    await new HttpTransport({ fetch: unchanged }).call("save_settings", { settings: { theme: "dark" } });
    expect(unchanged).toHaveBeenCalledTimes(1);
  });

  it("never sends a call the token cannot use: a plain message instead of the server's scope error", async () => {
    const fetchMock = vi.fn().mockImplementation(async () => reply(envelope({ theme: "light" })));
    const http = new HttpTransport({ fetch: fetchMock });
    http.setVisibleTools(["get_settings", "get_capabilities"]);
    await expect(http.call("save_settings", { settings: { theme: "dark" } })).rejects.toMatchObject({ code: "NOT_ALLOWED_FOR_THIS_DEVICE" });
    expect(http.allows("update_settings")).toBe(false);
    expect(http.allows("get_settings")).toBe(true);
    expect(http.advertises("update_settings")).toBe(false);
    expect(http.advertises("get_settings")).toBe(true);
    // Only get_settings (readable) went out; update_settings was refused before any request.
    expect(bodies(fetchMock).map((body: { name: string }) => body.name)).toEqual(["get_settings"]);
    http.setVisibleTools(null);
    expect(http.allows("update_settings")).toBe(true);
    expect(http.advertises("get_settings")).toBe(false);
  });

  it("runs the playlist file sync on the server", async () => {
    const fetchMock = vi.fn().mockResolvedValue(reply(envelope({ synchronized: 3, warnings: [] })));
    const http = new HttpTransport({ fetch: fetchMock });
    await expect(http.call("sync_playlists")).resolves.toEqual({ synchronized: 3, warnings: [] });
    expect(bodies(fetchMock)).toEqual([{ name: "sync_playlists", arguments: {} }]);
  });

  it("saves the server's playback report as a download, and says when that fails", async () => {
    const report = { status: { eventCount: 2, nativeEventCount: 1 }, events: [] };
    const fetchMock = vi.fn().mockImplementation(async () => reply(envelope(report)));
    const download = vi.fn();
    const http = new HttpTransport({ fetch: fetchMock, download });
    expect(http.supports("export_playback_diagnostics")).toBe(true);
    await expect(http.call("export_playback_diagnostics", { testerObservations: { vpn: "enabled" } })).resolves.toEqual({ cancelled: false, eventCount: 3 });
    expect(bodies(fetchMock)).toEqual([{ name: "get_playback_diagnostics_report", arguments: {} }]);
    expect(download.mock.calls[0][0]).toBe("burrata-playback-diagnostics.json");
    expect(JSON.parse(download.mock.calls[0][1])).toEqual({ ...report, testerObservations: { vpn: "enabled" } });
    await http.call("export_playback_diagnostics", { testerObservations: null });
    expect(JSON.parse(download.mock.calls[1][1])).toEqual(report);
    download.mockImplementation(() => { throw new Error("no space"); });
    await expect(http.call("export_playback_diagnostics", {})).rejects.toThrow("no space");
  });

  it("refuses desktop-only commands with UNSUPPORTED_ON_WEB and reports them unsupported", async () => {
    const http = new HttpTransport({ fetch: vi.fn() });
    expect(http.supports("pick_directory")).toBe(false);
    await expect(http.call("open_in_file_manager", {})).rejects.toMatchObject({ code: "UNSUPPORTED_ON_WEB" });
    expect(http.supports("get_current_track_lyrics")).toBe(true);
  });
});

describe("two-step deletion for a remote owner session", () => {
  const refusalOf = () => reply({ content: [], isError: true, structuredContent: { error: { code: "CONFIRMATION_REQUIRED", message: "dryRun first" } } }, 200);
  const preview = () => reply(envelope({ dryRun: true, requiresConfirmation: true, confirmationToken: "tok-1", preview: { summary: "1 bookmark" } }));
  const bodyOf = (fetchMock: ReturnType<typeof vi.fn>, index: number) => JSON.parse(fetchMock.mock.calls[index][1].body as string);

  it("previews, asks, then repeats the call with the server's token", async () => {
    const fetchMock = vi.fn().mockImplementationOnce(async () => refusalOf()).mockResolvedValueOnce(preview()).mockResolvedValueOnce(reply(envelope({ deleted: true })));
    const confirmDeletion = vi.fn().mockResolvedValue(true);
    const http = new HttpTransport({ fetch: fetchMock, confirmDeletion });
    await expect(http.callTool("delete_track_bookmark", { id: "b1" })).resolves.toEqual({ deleted: true });
    expect(confirmDeletion).toHaveBeenCalledWith({ tool: "delete_track_bookmark", args: { id: "b1" }, preview: { summary: "1 bookmark" } });
    expect(bodyOf(fetchMock, 1).dryRun).toBe(true);
    expect(bodyOf(fetchMock, 2)).toMatchObject({ name: "delete_track_bookmark", arguments: { id: "b1" }, confirmationToken: "tok-1" });
  });

  it("deletes nothing when the person declines", async () => {
    const fetchMock = vi.fn().mockImplementationOnce(async () => refusalOf()).mockResolvedValueOnce(preview());
    const http = new HttpTransport({ fetch: fetchMock, confirmDeletion: async () => false });
    await expect(http.callTool("delete_track_bookmark", { id: "b1" })).rejects.toMatchObject({ code: "CANCELLED" });
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  it("keeps the plain refusal when no confirmation handler is installed", async () => {
    const fetchMock = vi.fn().mockImplementation(async () => refusalOf());
    const http = new HttpTransport({ fetch: fetchMock });
    await expect(http.callTool("delete_track_bookmark", { id: "b1" })).rejects.toBeInstanceOf(WebCallError);
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });
});

describe("local-only commands: the embedded owner session versus a network browser", () => {
  const bodies = (fetchMock: ReturnType<typeof vi.fn>) => fetchMock.mock.calls.map((call) => JSON.parse(call[1].body));

  it("a network browser refuses restore, reset and the backup picker, and reports them unsupported", async () => {
    const fetchMock = vi.fn();
    const http = new HttpTransport({ fetch: fetchMock });
    for (const command of ["inspect_backup", "restore_backup", "reset_application_settings", "choose_backup_restore_root"]) {
      expect(http.supports(command), command).toBe(false);
      await expect(http.call(command, {})).rejects.toMatchObject({ code: "UNSUPPORTED_ON_WEB" });
    }
    expect(http.capabilities().embedded).toBe(false);
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it("the embedded session picks a file with the document picker and inspects the copy by path", async () => {
    const fetchMock = vi.fn().mockResolvedValue(reply(envelope({ previewId: "p1", components: [] })));
    const host = globalThis as unknown as { BurrataAndroid?: unknown };
    host.BurrataAndroid = mockAndroidPort({ pickBackupFile: () => ({ path: "/files/backup-import/a.burrata-backup" }) });
    try {
      const http = new HttpTransport({ fetch: fetchMock, embedded: true });
      expect(http.supports("inspect_backup")).toBe(true);
      expect(http.capabilities().embedded).toBe(true);
      expect(await http.call("inspect_backup")).toEqual({ previewId: "p1", components: [] });
      expect(bodies(fetchMock)).toEqual([{ name: "inspect_backup", arguments: { path: "/files/backup-import/a.burrata-backup" } }]);
    } finally {
      delete host.BurrataAndroid;
    }
  });

  it("offers no folder for restored audio files, in the app neither", () => {
    expect(new HttpTransport({ fetch: vi.fn(), embedded: true }).supports("choose_backup_restore_root")).toBe(false);
  });

  it("a cancelled picker inspects nothing", async () => {
    const fetchMock = vi.fn();
    const host = globalThis as unknown as { BurrataAndroid?: unknown };
    host.BurrataAndroid = mockAndroidPort({ pickBackupFile: () => ({}) });
    try {
      const http = new HttpTransport({ fetch: fetchMock, embedded: true });
      expect(await http.call("inspect_backup")).toBeNull();
      expect(fetchMock).not.toHaveBeenCalled();
    } finally {
      delete host.BurrataAndroid;
    }
  });

  it("restore runs the tool's own two steps with the selection flattened", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(reply(envelope({ dryRun: true, planned: { confirmationToken: "tok" } })))
      .mockResolvedValueOnce(reply(envelope({ jobId: "j1", restartRequired: true })));
    const http = new HttpTransport({ fetch: fetchMock, embedded: true });
    http.setVisibleTools(["restore_backup"]);
    const options = { mode: "merge", componentIds: ["library"], pathMappings: [] };
    expect(await http.call("restore_backup", { previewId: "p1", options })).toEqual({ jobId: "j1", restartRequired: true });
    expect(bodies(fetchMock)).toEqual([
      { name: "restore_backup", arguments: { previewId: "p1", ...options, dryRun: true } },
      { name: "restore_backup", arguments: { previewId: "p1", ...options, confirmationToken: "tok" } },
    ]);
  });

  it("stops when the server does not offer a confirmation, and refuses a tool the session may not call", async () => {
    const fetchMock = vi.fn().mockResolvedValue(reply(envelope({ dryRun: true, planned: {} })));
    const http = new HttpTransport({ fetch: fetchMock, embedded: true });
    await expect(http.call("reset_application_settings")).rejects.toMatchObject({ code: "FAILED" });
    expect(fetchMock).toHaveBeenCalledTimes(1);
    http.setVisibleTools(["get_settings"]);
    await expect(http.call("restore_backup", { previewId: "p", options: {} })).rejects.toMatchObject({ code: "NOT_ALLOWED_FOR_THIS_DEVICE" });
  });
});

describe("guest call limit", () => {
  const ok = () => Response.json({ structuredContent: { result: 1 } });
  const limited = () => Response.json({ isError: true, structuredContent: { error: { code: "RATE_LIMITED", message: "Guest request limit reached. Try again shortly." } } }, { status: 429 });

  it("starts a submitted search while all suggestion slots are busy", async () => {
    let release!: () => void;
    const slow = new Promise<void>(resolve => { release = resolve; });
    const sent: string[] = [];
    const transport = new HttpTransport({ guest: true, fetch: async (_, init) => {
      const { name } = JSON.parse(String(init?.body));
      sent.push(name);
      if (name === "catalog_artist_suggestions") await slow;
      return ok();
    } });
    const typing = Array.from({ length: 5 }, () => transport.callTool("catalog_artist_suggestions", { provider: "bandcamp", query: "ab" }));
    const submitted = transport.callTool("search_source", {});
    await Promise.resolve();
    const beforeRelease = sent.slice();
    release();
    await Promise.all([...typing, submitted]);
    expect(beforeRelease.filter(name => name === "catalog_artist_suggestions")).toHaveLength(4);
    expect(beforeRelease).toContain("search_source");
  });

  it("keeps at most four guest calls in flight", async () => {
    let active = 0, peak = 0;
    const transport = new HttpTransport({ guest: true, fetch: async () => {
      peak = Math.max(peak, ++active);
      await new Promise((resolve) => setTimeout(resolve, 5));
      active--;
      return ok();
    } });
    const results = await Promise.all(Array.from({ length: 9 }, () => transport.callTool("search_source", {})));
    expect(results).toHaveLength(9);
    expect(peak).toBe(4);
  });

  it("asks again after a wait when the server turns a guest call away, then gives up", async () => {
    vi.useFakeTimers();
    try {
      let calls = 0;
      const transport = new HttpTransport({ guest: true, fetch: async () => (++calls < 3 ? limited() : ok()) });
      const result = transport.callTool("search_source", {});
      await vi.advanceTimersByTimeAsync(4_000);
      await expect(result).resolves.toBe(1);
      expect(calls).toBe(3);

      const never = new HttpTransport({ guest: true, fetch: async () => limited() });
      const failed = expect(never.callTool("search_source", {})).rejects.toMatchObject({ code: "RATE_LIMITED" });
      await vi.advanceTimersByTimeAsync(11_000);
      await failed;
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("a server that does not answer", () => {
  it("is reported in plain words, with no class name, for every call", async () => {
    for (const browserText of ["Failed to fetch", "Load failed", "NetworkError when attempting to fetch resource."]) {
      const fetchMock = vi.fn().mockRejectedValue(new TypeError(browserText));
      const failure = await new HttpTransport({ fetch: fetchMock }).call("get_radio_stations").catch((error: unknown) => error);
      expect(String(failure)).toBe("Server not reachable. Check the connection and try again.");
      expect((failure as WebCallError).code).toBe("UNREACHABLE");
    }
  });

  it("says the same when pairing", async () => {
    const fetchImpl = reachableFetch(vi.fn().mockRejectedValue(new TypeError("Failed to fetch")));
    await expect(pairBrowser({ code: "1" }, "", fetchImpl)).rejects.toThrow("Server not reachable.");
  });

  it("leaves a cancelled request as it is", async () => {
    const aborted = new DOMException("stopped", "AbortError");
    await expect(reachableFetch(vi.fn().mockRejectedValue(aborted))("/v1/call")).rejects.toBe(aborted);
    const controller = new AbortController();
    controller.abort();
    const reason = new Error("Playback startup timed out");
    await expect(reachableFetch(vi.fn().mockRejectedValue(reason))("/v1/call", { signal: controller.signal })).rejects.toBe(reason);
  });
});
