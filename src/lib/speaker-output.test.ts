import { describe, expect, it, vi } from "vitest";
import { DaemonSpeakerBackend, OutputController, type LocalPlayer, type SpeakerHttp } from "./speaker-output";
import { onPlaybackTakeover } from "./playback-claim";
import { QUEUE_SAVE_ERROR } from "./playback-queue";
import type { NativePlaybackSnapshot } from "./types";

const track = (id: string) => ({ id, provider: "local", providerId: id, sourceUrl: id, title: id, artist: "A", favorite: false, provenance: null });

function snapshot(over: Partial<NativePlaybackSnapshot> = {}): NativePlaybackSnapshot {
  return { revision: 1, generation: 1, status: "paused", paused: true, queue: [track("a"), track("b")], queueRevision: 1, queueEntryIds: ["e1", "e2"], entryId: "e1", trackId: "a", track: track("a"), currentIndex: 0, position: 0, duration: 100, volume: 1, repeat: "off", shuffle: false, ...over } as NativePlaybackSnapshot;
}

class FakeLocal implements LocalPlayer {
  state = snapshot({ revision: 40 });
  commands: unknown[] = [];
  adopted: { session: unknown; play: boolean }[] = [];
  handlers = new Map<string, Set<(p: unknown) => void>>();
  snapshot() { return this.state; }
  async command(command: unknown) { this.commands.push(command); if ((command as { action: string }).action === "pause") this.state = { ...this.state, paused: true, status: "paused" }; }
  on(event: string, handler: (p: unknown) => void) {
    let set = this.handlers.get(event); if (!set) this.handlers.set(event, (set = new Set())); set.add(handler);
    return () => set!.delete(handler);
  }
  dispose() {}
  emit(event: string, payload: unknown) { for (const h of this.handlers.get(event) ?? []) h(payload); }
  exportSession() { return { queue: this.state.queue, index: this.state.currentIndex, position: 12.5, repeat: "off" as const, shuffle: false, volume: 0.8 }; }
  async adopt(session: unknown, play: boolean) { this.adopted.push({ session, play }); }
}

/** A daemon: speakers_* tools, playback_command / get_playback_snapshot, and server events. */
function fakeServer(options: { available?: boolean; owner?: { deviceId: string; deviceName: string } | null } = {}) {
  const calls: { tool: string; args: Record<string, unknown> }[] = [];
  const events = new Map<string, Set<(e: { event: string; id: number; payload: unknown }) => void>>();
  let engine = snapshot({ revision: 5, generation: 9, status: "playing", paused: false, position: 12.5 });
  let owner = options.owner ?? null;
  const http: SpeakerHttp = {
    async callTool<T>(tool: string, args: Record<string, unknown> = {}) {
      calls.push({ tool, args });
      switch (tool) {
        case "speakers_status": return { available: options.available ?? true, reason: options.available === false ? "no audio device" : null, serverName: "studio", owner } as T;
        case "speakers_take": owner = { deviceId: String(args.deviceId), deviceName: "Chrome" }; return { skipped: 0 } as T;
        case "speakers_release": { const was = engine.status === "playing"; owner = null; return { session: { queue: engine.queue, index: 1, position: 33, repeat: "off", shuffle: false, volume: 0.8 }, wasPlaying: was } as T; }
        case "get_playback_snapshot": return engine as T;
        case "playback_command": { const c = args.command as { action: string; position?: number }; if (c.action === "seek") engine = { ...engine, position: c.position!, revision: engine.revision + 1 }; return undefined as T; }
        default: return {} as T;
      }
    },
    async listenServer(event, handler) {
      let set = events.get(event); if (!set) events.set(event, (set = new Set())); set.add(handler as never);
      return () => set!.delete(handler as never);
    },
  };
  return {
    http, calls,
    push(event: string, payload: unknown) { for (const h of events.get(event) ?? []) h({ event, id: 1, payload }); },
    setEngine(next: NativePlaybackSnapshot) { engine = next; },
  };
}

function make(options: Parameters<typeof fakeServer>[0] = {}) {
  const local = new FakeLocal();
  const server = fakeServer(options);
  const output = new OutputController({ local, http: server.http, deviceId: "dev-1", deviceName: "Chrome on Linux" });
  return { local, server, output };
}

describe("OutputController preferDaemon (Android app)", () => {
  it("claims free speakers at start-up and controls them", async () => {
    const local = new FakeLocal();
    const server = fakeServer();
    const output = new OutputController({ local, http: server.http, deviceId: "dev-1", deviceName: "Phone", preferDaemon: true });
    await output.refresh();
    expect(output.current).toBe("daemon");
    expect(server.calls.map(c => c.tool)).not.toContain("speakers_take");
    await output.command({ action: "pause" });
    expect(server.calls[server.calls.length - 1]).toMatchObject({ tool: "playback_command" });
  });

  it("stays on the device when the speakers are unavailable or owned by someone else", async () => {
    for (const options of [{ available: false }, { owner: { deviceId: "other", deviceName: "Laptop" } }]) {
      const server = fakeServer(options);
      const output = new OutputController({ local: new FakeLocal(), http: server.http, deviceId: "dev-1", deviceName: "Phone", preferDaemon: true });
      await output.refresh();
      expect(output.current).toBe("device");
    }
  });
});

describe("OutputController", () => {
  it("reports the speakers, and hides them with a reason when unavailable", async () => {
    const a = make();
    expect(await a.output.refresh()).toMatchObject({ available: true, serverName: "studio" });
    const b = make({ available: false });
    expect(await b.output.refresh()).toMatchObject({ available: false, reason: "no audio device" });
    expect(b.output.current).toBe("device");
  });

  it("hands the session to the daemon: pause here, save, take, then control the daemon", async () => {
    const { local, server, output } = make();
    local.state = snapshot({ revision: 40, status: "playing", paused: false });
    await output.useDaemon();
    expect(local.commands).toEqual([{ action: "pause" }]);
    expect(server.calls.map((c) => c.tool)).toEqual(["get_party", "session_save", "speakers_take", "get_playback_snapshot", "speakers_status"]);
    expect(server.calls[1]!.args).toMatchObject({ deviceId: "dev-1", session: { position: 12.5, volume: 0.8 } });
    expect(server.calls[2]!.args).toEqual({ deviceId: "dev-1", play: true });
    expect(output.current).toBe("daemon");
    // Controls go to the daemon, not the local player.
    await output.command({ action: "seek", position: 50 });
    expect(server.calls.some((c) => c.tool === "playback_command" && JSON.stringify(c.args) === JSON.stringify({ command: { action: "seek", position: 50 } }))).toBe(true);
    expect(local.commands).toEqual([{ action: "pause" }]);
    expect(output.snapshot()).toMatchObject({ trackId: "a", generation: 9 });
  });

  it.each([["a full", true], ["an empty", false]])("takes control of a party's queue without handing %s browser queue over", async (_, full) => {
    const { local, server, output } = make();
    local.state = snapshot({ revision: 40, status: "playing", paused: false, ...(full ? {} : { queue: [] }) });
    const base = server.http.callTool.bind(server.http);
    server.http.callTool = (async (tool: string, args: Record<string, unknown> = {}) => tool === "get_party" ? { active: true } : base(tool, args)) as never;
    await output.useDaemon();
    expect(server.calls.some((c) => c.tool === "session_save")).toBe(false);
    expect(server.calls.find((c) => c.tool === "speakers_take")!.args).toEqual({ deviceId: "dev-1", play: false });
    expect(local.commands).toEqual([{ action: "pause" }]);
    expect(output.current).toBe("daemon");
    expect(output.snapshot()).toMatchObject({ generation: 9 });
  });

  it("hands over paused when the device was paused", async () => {
    const { server, output } = make();
    await output.useDaemon();
    expect(server.calls.find((c) => c.tool === "speakers_take")!.args).toEqual({ deviceId: "dev-1", play: false });
  });

  it("drops a waiting Play before either switch, and none when nothing is switched", async () => {
    const { local, server, output } = make();
    const seen: unknown[] = [];
    const stop = onPlaybackTakeover(() => { seen.push([output.current, local.commands.length, server.calls.filter(c => c.tool === "speakers_release").length]); });
    try {
      const queued = local.exportSession;
      local.exportSession = () => ({ ...queued.call(local), queue: [] });
      await expect(output.useDaemon()).rejects.toThrow();
      expect(seen).toEqual([]);
      local.exportSession = queued;
      await output.useDaemon(); await output.useDevice();
    } finally { stop(); }
    expect(seen).toEqual([["device", 0, 0], ["daemon", 1, 0]]);
  });

  /** A server whose stored session is replaced by another tab, before or after this save. */
  function handover(options: { stale?: boolean; competing?: boolean; oldServer?: boolean; takeFails?: "refused" | "unanswered" } = {}) {
    const local = new FakeLocal();
    local.state = snapshot({ revision: 40, status: "playing", paused: false });
    local.command = async (command: unknown) => {
      local.commands.push(command);
      const paused = (command as { action: string }).action === "pause";
      local.state = { ...local.state, paused, status: paused ? "paused" : "playing" };
    };
    const server = fakeServer();
    const saw: unknown[] = [], started: unknown[] = [];
    let held = 0;
    const base = server.http.callTool.bind(server.http);
    server.http.callTool = (async (tool: string, args: Record<string, unknown> = {}) => {
      if (tool === "session_save") {
        const revision = (args.session as { revision: number }).revision;
        if (options.stale) return { stale: true, revision: 99 };
        held = options.competing ? revision + 1 : revision;
        return options.oldServer ? {} : { revision };
      }
      if (tool === "speakers_take") {
        if (args.expectedRevision !== undefined && args.expectedRevision !== held) throw new Error("another session");
        if (options.takeFails === "refused") throw new Error("busy");
        started.push(args);
        if (options.takeFails === "unanswered") { await base(tool, args); throw new Error("offline"); }
      }
      return base(tool, args);
    }) as never;
    const output = new OutputController({ local, http: server.http, deviceId: "dev-1", deviceName: "Chrome", revision: () => 7, sawRevision: (stored) => { saw.push(stored); } });
    return { local, server, output, saw, started };
  }

  it.each(["stale", "competing"] as const)("never starts another queue on the speakers and plays on here (%s)", async (kind) => {
    const run = handover({ [kind]: true });
    await expect(run.output.useDaemon()).rejects.toThrow();
    expect(run.started).toEqual([]);
    expect(run.output.current).toBe("device");
    expect(run.output.lastError).toBeTruthy();
    expect(run.local.commands).toEqual([{ action: "pause" }, { action: "resume" }]);
    if (kind === "stale") expect([run.saw, run.output.lastError]).toEqual([[99], QUEUE_SAVE_ERROR]);
  });

  it("names the saved session when it hands over, but not to a server that would not know it", async () => {
    const run = handover();
    await run.output.useDaemon();
    expect(run.started).toEqual([{ deviceId: "dev-1", play: true, expectedRevision: 7 }]);
    const old = handover({ oldServer: true });
    await old.output.useDaemon();
    expect(old.started).toEqual([{ deviceId: "dev-1", play: true }]);
  });

  it("plays on here only when the speakers did not start and nothing else was asked for", async () => {
    const unanswered = handover({ takeFails: "unanswered" });
    await expect(unanswered.output.useDaemon()).rejects.toThrow("offline");
    expect(unanswered.local.commands).toEqual([{ action: "pause" }]);
    const paused = handover({ takeFails: "refused" });
    const switching = paused.output.useDaemon();
    void paused.output.command({ action: "pause" });
    await expect(switching).rejects.toThrow("busy");
    expect(paused.local.commands).toEqual([{ action: "pause" }, { action: "pause" }]);
  });

  it("refuses an empty queue", async () => {
    const { local, output } = make();
    local.state = snapshot({ queue: [] });
    local.exportSession = () => ({ queue: [], index: -1, position: 0, repeat: "off", shuffle: false, volume: 1 });
    await expect(output.useDaemon()).rejects.toThrow(/Queue something/);
    expect(output.current).toBe("device");
    expect(output.lastError).toMatch(/Queue something/);
  });

  it("shows daemon state from events and keeps revisions increasing across switches", async () => {
    const { server, output } = make();
    const seen: { revision: number }[] = [];
    output.on("native-playback-state", (p) => seen.push(p as { revision: number }));
    await output.useDaemon();
    // The engine's own counter (5) is far below the device's (40): the UI still sees increases.
    server.push("native-playback-state", snapshot({ revision: 6, generation: 9, status: "paused", paused: true, position: 14 }));
    expect(seen.length).toBeGreaterThanOrEqual(2);
    for (let i = 1; i < seen.length; i++) expect(seen[i]!.revision).toBeGreaterThan(seen[i - 1]!.revision);
    expect(output.snapshot()).toMatchObject({ paused: true, position: 14 });
    const positions: unknown[] = [];
    output.on("native-playback-position", (p) => positions.push(p));
    server.push("native-playback-position", { generation: 9, revision: 6, position: 15, duration: 100 });
    expect(positions).toHaveLength(1);
  });

  it("takes the session back: the daemon pauses and this device adopts its queue and position", async () => {
    const { local, server, output } = make();
    await output.useDaemon();
    await output.useDevice();
    expect(server.calls.some((c) => c.tool === "speakers_release" && c.args.deviceId === "dev-1")).toBe(true);
    expect(local.adopted).toEqual([{ session: expect.objectContaining({ index: 1, position: 33 }), play: true }]);
    expect(output.current).toBe("device");
    // Commands go to the local player again.
    await output.command({ action: "pause" });
    expect(local.commands[local.commands.length - 1]).toEqual({ action: "pause" });
  });

  it("does not forward local events while the daemon is selected", async () => {
    const { local, output } = make();
    await output.useDaemon();
    const seen: unknown[] = [];
    output.on("native-playback-state", (p) => seen.push(p));
    local.emit("native-playback-state", snapshot({ revision: 99 }));
    expect(seen).toEqual([]);
  });

  it("reattaches as the remote control when this device already owns the speakers (page reload)", async () => {
    const { server, output } = make({ owner: { deviceId: "dev-1", deviceName: "Chrome" } });
    await output.refresh();
    expect(output.current).toBe("daemon");
    expect(server.calls.map((c) => c.tool)).not.toContain("speakers_take");
  });

  it("falls back to this device, without touching the server, when another device takes the speakers", async () => {
    const { server, output } = make();
    await output.watchServer();
    await output.useDaemon();
    const before = server.calls.length;
    server.push("speakers-changed", { owner: { deviceId: "phone", deviceName: "Phone" } });
    expect(output.current).toBe("device");
    expect(server.calls.slice(before).some((c) => c.tool === "speakers_release")).toBe(false);
  });

  it("a switch back is refused when the server refuses (not the owner)", async () => {
    const { server, output } = make();
    await output.useDaemon();
    const original = server.http.callTool;
    server.http.callTool = (async (tool: string, args?: Record<string, unknown>) => {
      if (tool === "speakers_release") throw new Error("The server speakers are used by Phone");
      return original(tool, args);
    }) as never;
    await expect(output.useDevice()).rejects.toThrow(/used by Phone/);
    expect(output.current).toBe("daemon");
  });
});

describe("DaemonSpeakerBackend", () => {
  it("is not usable before attach", () => {
    const { server } = make();
    expect(() => new DaemonSpeakerBackend(server.http).snapshot()).toThrow(/not connected/);
  });
  it("reads the daemon state on attach", async () => {
    const { server } = make();
    const backend = new DaemonSpeakerBackend(server.http);
    const state = vi.fn();
    backend.on("native-playback-state", state);
    expect(await backend.attach()).toMatchObject({ generation: 9 });
    expect(state).toHaveBeenCalled();
  });
});
