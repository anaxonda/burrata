import { describe, expect, it } from "vitest";
import { NativeAudioHub, type NativeAudio, type NativeAudioBridge } from "./native-audio";

const BASE = "http://127.0.0.1:5000/remote-audio/secret";

/** A scripted engine: records commands, lets the test emit `remote-audio` events. */
function fakeBridge() {
  const calls: { command: string; args: Record<string, unknown> }[] = [];
  let handler: ((event: { payload: unknown }) => void) | null = null;
  let generation = 0;
  const bridge: NativeAudioBridge = {
    async invoke<T>(command: string, args: Record<string, unknown> = {}) {
      calls.push({ command, args });
      if (command === "remote_audio_load" || command === "remote_audio_preload") return ++generation as T;
      return undefined as T;
    },
    async listen<T>(_event: string, h: (event: { payload: T }) => void) {
      handler = h as (event: { payload: unknown }) => void;
      return () => (handler = null);
    },
  };
  return {
    bridge,
    calls,
    emit: (payload: unknown) => handler?.({ payload }),
    actions: () => calls.filter((c) => c.command === "remote_audio_control").map((c) => c.args.action),
    lastGeneration: () => generation,
  };
}

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));
const url = (id: string) => `${BASE}/v1/stream/${id}?exp=1&sig=x`;

async function setup() {
  const engine = fakeBridge();
  const hub = new NativeAudioHub(engine.bridge, BASE);
  await hub.start();
  const a = hub.createAudio() as unknown as NativeAudio;
  const b = hub.createAudio() as unknown as NativeAudio;
  return { engine, hub, a, b };
}

describe("NativeAudio", () => {
  it("loads through the proxy path, plays from loadedmetadata, and reports time", async () => {
    const { engine, a } = await setup();
    const seen: string[] = [];
    for (const type of ["loadedmetadata", "playing", "timeupdate"]) a.addEventListener(type, () => seen.push(type));
    a.src = url("t1");
    const playing = a.play();
    await flush();
    const load = engine.calls.find((c) => c.command === "remote_audio_load")!;
    expect(load.args).toEqual({ path: "/v1/stream/t1?exp=1&sig=x", position: 0, paused: false });
    engine.emit({ kind: "started", generation: 1, duration: 12.5 });
    await playing;
    await flush();
    expect(engine.actions()).toEqual([]);
    engine.emit({ kind: "position", generation: 1, seconds: 3.25 });
    expect(a.currentTime).toBe(3.25);
    expect(a.duration).toBe(12.5);
    expect(a.readyState).toBe(4);
    expect(seen).toEqual(["loadedmetadata", "playing", "timeupdate"]);
  });

  it("pauses the engine when pause() arrived while the source was still loading", async () => {
    const { engine, a } = await setup();
    a.src = url("t1");
    void a.play();
    await flush();
    a.pause();
    engine.emit({ kind: "started", generation: 1, duration: 10 });
    await flush();
    expect(engine.actions()).toEqual(["pause"]);
  });

  it("applies a start position set during loadedmetadata as a seek", async () => {
    const { engine, a } = await setup();
    a.src = url("t1");
    a.addEventListener("loadedmetadata", () => { a.currentTime = 42; }, { once: true });
    void a.play();
    await flush();
    engine.emit({ kind: "started", generation: 1, duration: 100 });
    await flush();
    const control = engine.calls.filter((c) => c.command === "remote_audio_control").map((c) => [c.args.action, c.args.value]);
    expect(control).toEqual([["seek", 42]]);
  });

  it("routes only the active element's events and survives an event that beats the load reply", async () => {
    const { engine, a } = await setup();
    a.src = url("t1");
    const times: number[] = [];
    a.addEventListener("timeupdate", () => times.push(a.currentTime));
    // Position arrives for generation 1 before invoke() resolved: it is replayed, not lost.
    engine.emit({ kind: "position", generation: 1, seconds: 1 });
    void a.play();
    await flush();
    expect(times).toEqual([1]);
    engine.emit({ kind: "position", generation: 99, seconds: 5 });
    expect(times).toEqual([1]);
  });

  it("preloads the standby element and takes over without a gap when the engine hands over", async () => {
    const { engine, a, b } = await setup();
    a.src = url("t1");
    void a.play();
    await flush();
    engine.emit({ kind: "started", generation: 1, duration: 5 });
    await flush();
    b.src = url("t2");
    b.load();
    await flush();
    const preload = engine.calls.find((c) => c.command === "remote_audio_preload")!;
    expect(preload.args).toEqual({ path: "/v1/stream/t2?exp=1&sig=x", current: 1 });
    const ended: string[] = [];
    a.addEventListener("ended", () => ended.push("a"));
    engine.emit({ kind: "gapless", from: 1, to: 2 });
    expect(ended).toEqual(["a"]);
    const before = engine.calls.filter((c) => c.command === "remote_audio_load").length;
    await b.play();
    // No new load: the preloaded decoder is already playing.
    expect(engine.calls.filter((c) => c.command === "remote_audio_load").length).toBe(before);
    engine.emit({ kind: "position", generation: 2, seconds: 0.5 });
    expect(b.currentTime).toBe(0.5);
  });

  it("loads a fresh decoder when a preloaded element is chosen manually", async () => {
    const { engine, a, b } = await setup();
    a.src = url("t1");
    void a.play();
    await flush();
    engine.emit({ kind: "started", generation: 1, duration: 5 });
    b.src = url("t2");
    b.load();
    await flush();
    // The player releases the playing element, then plays the standby one.
    a.pause();
    a.removeAttribute("src");
    void b.play();
    await flush();
    expect(engine.actions()).toContain("stop");
    const loads = engine.calls.filter((c) => c.command === "remote_audio_load");
    expect(loads.map((c) => c.args.path)).toEqual(["/v1/stream/t1?exp=1&sig=x", "/v1/stream/t2?exp=1&sig=x"]);
  });

  it("does not touch the engine when a standby element is paused or released", async () => {
    const { engine, a, b } = await setup();
    a.src = url("t1");
    void a.play();
    await flush();
    engine.emit({ kind: "started", generation: 1, duration: 5 });
    await flush();
    const before = engine.calls.length;
    b.pause();
    b.removeAttribute("src");
    expect(engine.calls.length).toBe(before);
  });

  it("seeks the engine, forwards volume, and refuses addresses that are not the proxy", async () => {
    const { engine, hub, a } = await setup();
    a.src = url("t1");
    void a.play();
    await flush();
    engine.emit({ kind: "started", generation: 1, duration: 60 });
    await flush();
    a.currentTime = 30;
    a.volume = 0.4;
    await flush();
    const control = engine.calls.filter((c) => c.command === "remote_audio_control").map((c) => [c.args.action, c.args.generation, c.args.value]);
    expect(control).toContainEqual(["seek", 1, 30]);
    expect(control).toContainEqual(["volume", null, 0.4]);
    expect(() => hub.pathOf("https://evil.example/v1/stream/x")).toThrow();
  });

  it("reports a failed load and engine failures as error events", async () => {
    const { engine, a } = await setup();
    let errors = 0;
    a.addEventListener("error", () => errors++);
    a.src = url("t1");
    void a.play();
    await flush();
    engine.emit({ kind: "failed", generation: 1, message: "decode" });
    expect(errors).toBe(1);
  });
});
