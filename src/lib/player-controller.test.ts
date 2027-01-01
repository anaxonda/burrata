import { expect, it, vi } from "vitest";
import { HttpTransport } from "./http-transport";
import type { MyPermissions } from "./my-permissions";
import { NativePlaybackBridge, type NativeCommand } from "./native-playback";
import { pageCapabilities } from "./page-capabilities";
import { LocalPlayerController } from "./player-controller";
import type { Track } from "./types";
import { webDevice } from "./web-device.svelte";
import { WebPlaybackBackend } from "./web-playback";

const track: Track = { id: "a", provider: "local", providerId: "a", sourceUrl: "a", artist: "Artist", title: "Song", favorite: false, provenance: {} };

it("passes native commands, identity guards, acknowledgements and cancellation through unchanged", async () => {
  const ack = { revision: 8, queue: [track], queueTotal: 23, queueOffset: 5, queueEntryIds: ["e"],
    currentIndex: 5, entryId: "e", pauseAfterEntryId: null, generation: 2, track, canSeek: true, canVolume: true };
  const invoke = vi.fn().mockResolvedValue(ack);
  const handlers = new Map<string, (event: { payload: unknown }) => void>();
  const listen = async <T>(name: string, handler: (event: { payload: T }) => void) => {
    handlers.set(name, handler as (event: { payload: unknown }) => void);
    return () => { handlers.delete(name); };
  };
  const player = new LocalPlayerController(new NativePlaybackBridge(invoke, listen), () => pageCapabilities(false, null));
  const changed = vi.fn();
  player.subscribe(changed);
  await player.initialize(vi.fn(), vi.fn());
  handlers.get("native-playback-position")!({ payload: { generation: 2, position: 7, revision: 9 } });
  expect(changed).toHaveBeenLastCalledWith(expect.objectContaining({ connected: true, position: 7, entryId: "e", queueTotal: 23, revision: 9 }));
  const signal = new AbortController().signal;
  const play: NativeCommand = { action: "play", tracks: [track], index: 0, fromView: { view: "artistLibrary" } };
  await player.command(play, signal);
  expect(invoke).toHaveBeenLastCalledWith("playback_command", { command: play, signal });
  const commands: NativeCommand[] = [
    { action: "pause_after", entryId: "e" }, { action: "pause_after", entryId: null },
    { action: "seek", position: 4, expectedEntryId: "e" },
    { action: "select", index: 5, expectedEntryId: "e", expectedQueueRevision: 3 },
    { action: "reorder", from: 6, to: 7, expectedQueueRevision: 3 },
    { action: "remove_many", indices: [6], expectedQueueRevision: 3 },
    { action: "shuffle", enabled: true }, { action: "repeat", mode: "one" },
    { action: "volume", volume: 0.4 }, { action: "previous" }, { action: "next" },
  ];
  for (const command of commands) {
    expect(await player.command(command)).toBe(ack);
    expect(invoke).toHaveBeenLastCalledWith("playback_command", { command });
  }
  player.dispose();
  expect(player.state?.connected).toBe(false);
  expect(handlers.size).toBe(0);
});

function guestPlayer() {
  const pause = vi.fn();
  const play = vi.fn(async () => {});
  const fetch = vi.fn();
  const http = new HttpTransport({ guest: true, fetch });
  const backend = new WebPlaybackBackend({
    createAudio: () => ({ addEventListener() {}, pause, removeAttribute() {}, load() {}, play }) as unknown as HTMLAudioElement,
    signStream: async () => ({ url: "/song", downloadUrl: "", expiresInSeconds: 3600,
      info: { mimeType: "audio/mpeg", duration: 90, transcoded: false } }),
  });
  http.setPlayback(backend);
  return { backend, http, fetch, pause, play };
}

it("keeps Pause and Stop after two failed permission refreshes without granting playback", async () => {
  const { backend, http, pause, play } = guestPlayer();
  const refresh = vi.spyOn(http, "callTool").mockRejectedValue(new Error("offline"));
  webDevice.active = { guest: true, http, player: {} as never };
  webDevice.me = { kind: "guest", permissions: { playback: "none", searchOnline: true } } as MyPermissions;
  const player = new LocalPlayerController(new NativePlaybackBridge(http.call.bind(http), http.listen.bind(http)),
    () => pageCapabilities(true, webDevice.me));
  try {
    await player.initialize(vi.fn(), vi.fn());
    const start: NativeCommand = { action: "play", tracks: [track], index: 0 };
    await player.command(start);
    expect(play).toHaveBeenCalledOnce();
    await webDevice.refreshGuestPermissions();
    expect(player.supports({ action: "resume" })).toBe(true);
    await webDevice.refreshGuestPermissions();
    expect(webDevice.me).toBeNull();
    pause.mockClear();
    await player.command({ action: "pause" });
    expect(pause).toHaveBeenCalled();
    expect(player.state?.paused).toBe(true);
    await expect(player.command({ action: "resume" })).rejects.toThrow("Playback unavailable");
    await expect(player.command(start)).rejects.toThrow("Playback unavailable");
    await player.command({ action: "stop" });
    expect(player.state?.status).toBe("idle");
    expect(player.actions).toEqual({});
    expect(play).toHaveBeenCalledOnce();
  } finally {
    refresh.mockRestore();
    webDevice.active = null;
    webDevice.me = null;
    player.dispose();
    backend.dispose();
  }
});

it("uses the listening guest's web player and never falls back to local commands for a party", async () => {
  const { backend, http, fetch } = guestPlayer();
  let page = pageCapabilities(true, { kind: "guest", permissions: { playback: "none", searchOnline: true } } as MyPermissions);
  const player = new LocalPlayerController(new NativePlaybackBridge(http.call.bind(http), http.listen.bind(http)), () => page);
  try {
    await player.initialize(vi.fn(), vi.fn());
    await player.command({ action: "play", tracks: [track], index: 0 });
    await player.command({ action: "queue", tracks: [track], mode: "append" });
    await player.command({ action: "queue", tracks: [track], mode: "next" });
    await player.command({ action: "pause" });
    expect(player.state).toMatchObject({ queueTotal: 3, paused: true, track });
    expect(new Set(player.state?.queueEntryIds).size).toBe(3);
    const entryId = player.state!.queueEntryIds![1];
    await player.command({ action: "pause_after", entryId });
    expect(player.state?.pauseAfterEntryId).toBe(entryId);
    const command = vi.spyOn(backend, "command");
    for (page of [pageCapabilities(true, null), pageCapabilities("party", null),
      { ...pageCapabilities(false, null), profile: "delegated" as const }]) {
      expect(player.actions).toEqual(page.profile === "listening"
        ? { pause: { label: "Pause" }, stop: { label: "Stop" } } : {});
      await expect(player.command({ action: "resume" })).rejects.toThrow("Playback unavailable");
      await expect(player.command({ action: "pause_after", entryId: null })).rejects.toThrow();
      await expect(player.command({ action: "queue", tracks: [track], mode: "next" })).rejects.toThrow();
    }
    expect(command).not.toHaveBeenCalled();
    expect(fetch).not.toHaveBeenCalled();
  } finally {
    player.dispose();
    backend.dispose();
  }
});
