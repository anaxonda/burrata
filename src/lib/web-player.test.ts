// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { browserDeviceId, browserDeviceName, installWebPlayer } from "./web-player";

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

  it.each([false, true])("keeps guest playback local, without randomUUID: %s", async (plainHttp) => {
    if (plainHttp) {
      vi.stubGlobal("crypto", { getRandomValues: crypto.getRandomValues.bind(crypto) });
    }
    vi.stubGlobal("Audio", FakeAudio);
    vi.useFakeTimers();
    const storage = new MemoryStorage();
    const http = fakeHttp();
    const player = await installWebPlayer(http as never, { guest: true, storage: storage as never });
    await player.backend.adopt({ queue: [track] as never, index: 0, position: 3, repeat: "off", shuffle: false, volume: 1 }, false);
    await vi.advanceTimersByTimeAsync(2000);
    expect(http.callTool).not.toHaveBeenCalled();
    expect(JSON.parse(storage.getItem("burrata.guest.session.v1")!).queue).toHaveLength(1);
    expect(await player.otherSession()).toBeNull();
    // A reload restores the guest's own queue.
    const again = await installWebPlayer(fakeHttp() as never, { guest: true, storage: storage as never });
    expect(again.backend.snapshot().trackId).toBe("t1");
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
