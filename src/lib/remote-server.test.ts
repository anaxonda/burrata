import { describe, expect, it, vi } from "vitest";
import { RemoteDesktopTransport, tauriEventSource, tauriFetch } from "./remote-server";
import type { NativeAudioBridge } from "./native-audio";

const BASE = "http://127.0.0.1:5000/remote-audio/secret";

function bridge(handlers: Record<string, (args: Record<string, unknown>) => unknown>) {
  const listeners = new Map<string, (event: { payload: unknown }) => void>();
  const invoke = vi.fn(async (command: string, args: Record<string, unknown> = {}) => {
    const handler = handlers[command];
    if (!handler) throw new Error(`unexpected ${command}`);
    return handler(args);
  });
  const api: NativeAudioBridge = {
    invoke: invoke as NativeAudioBridge["invoke"],
    async listen(event, handler) {
      listeners.set(event, handler as (event: { payload: unknown }) => void);
      return () => listeners.delete(event);
    },
  };
  return { api, invoke, emit: (event: string, payload: unknown) => listeners.get(event)?.({ payload }), listeners };
}

describe("tauriFetch", () => {
  it("sends daemon paths over IPC and builds a Response", async () => {
    const b = bridge({ remote_http: () => ({ status: 200, headers: [["content-type", "application/json"]], body: '{"ok":true}' }) });
    const response = await tauriFetch(b.api, BASE)(`${BASE}/v1/call`, { method: "POST", body: "{}" });
    expect(b.invoke).toHaveBeenCalledWith("remote_http", { method: "POST", path: "/v1/call", body: "{}" });
    expect(await response.json()).toEqual({ ok: true });
  });

  it("answers HEAD without a body and refuses other origins", async () => {
    const b = bridge({ remote_http: () => ({ status: 200, headers: [["accept-ranges", "none"], ["x-burrata-duration", "3.5"]], body: "" }) });
    const fetchImpl = tauriFetch(b.api, BASE);
    const head = await fetchImpl(`${BASE}/v1/stream/t1`, { method: "HEAD" });
    expect(head.headers.get("accept-ranges")).toBe("none");
    expect(head.headers.get("x-burrata-duration")).toBe("3.5");
    await expect(fetchImpl("https://evil.example/v1/call")).rejects.toThrow(/connected Burrata server/);
  });

  it("surfaces a Rust-side failure as a readable error", async () => {
    const b = bridge({ remote_http: () => { throw "The server's certificate is not the one this device was paired with."; } });
    await expect(tauriFetch(b.api, BASE)(`${BASE}/v1/call`, { method: "POST" })).rejects.toThrow(/certificate/);
  });
});

describe("tauriEventSource", () => {
  it("opens a Rust stream with names and since, relays messages for its stream, and reports closure", async () => {
    const b = bridge({ remote_events_open: () => undefined, remote_events_close: () => undefined });
    const Source = tauriEventSource(b.api, BASE) as unknown as new (url: string) => {
      readyState: number;
      onmessage: ((event: { data: string }) => void) | null;
      onerror: (() => void) | null;
      close(): void;
    };
    const source = new Source(`${BASE}/v1/events?names=a%2Cb&since=7`);
    const messages: string[] = [];
    source.onmessage = (event) => messages.push(event.data);
    const errors: number[] = [];
    source.onerror = () => errors.push(1);
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(b.invoke).toHaveBeenCalledWith("remote_events_open", { streamId: expect.any(Number), names: "a,b", since: 7 });
    const streamId = (b.invoke.mock.calls.find((c) => c[0] === "remote_events_open")![1] as { streamId: number }).streamId;
    b.emit("remote-sse", { streamId: streamId + 100, data: "other" });
    b.emit("remote-sse", { streamId, data: '{"seq":1}' });
    expect(messages).toEqual(['{"seq":1}']);
    expect(source.readyState).toBe(1);
    b.emit("remote-sse", { streamId, closed: true });
    expect(source.readyState).toBe(2);
    expect(errors).toEqual([1]);
    expect(b.invoke).toHaveBeenCalledWith("remote_events_close", { streamId });
  });
});

describe("RemoteDesktopTransport", () => {
  it("answers remote_* commands over IPC, maps other commands through the web table and uses the proxy for artwork", async () => {
    const calls: string[] = [];
    const b = bridge({ remote_status: () => ({ paired: true, enabled: true }) });
    const fetchMock = vi.fn(async (_url: string, init?: RequestInit) => {
      calls.push(String(init?.body));
      return new Response(JSON.stringify({ structuredContent: { result: { rows: [] } }, isError: false }), { status: 200 });
    });
    const http = new RemoteDesktopTransport(b.api, BASE, { fetch: fetchMock as unknown as typeof fetch });
    expect(await http.call("remote_status")).toEqual({ paired: true, enabled: true });
    await http.call("list_tracks_page", { limit: 1 });
    expect(fetchMock).toHaveBeenCalledWith(`${BASE}/v1/call`, expect.anything());
    expect(JSON.parse(calls[0]).name).toBe("ui_list_tracks_page");
    await http.call("get_guest_access");
    expect(JSON.parse(calls[1]).name).toBe("get_guest_access");
    expect(b.invoke).not.toHaveBeenCalledWith("call_shared_tool", expect.anything());
    expect(http.capabilities()).toMatchObject({ remoteServer: true, tauri: false, web: true });
    expect(http.assetUrl("asset:abc")).toBe(`${BASE}/v1/assets/artwork?key=asset%3Aabc`);
    expect(await http.signArtwork("asset:abc")).toBe(`${BASE}/v1/assets/artwork?key=asset%3Aabc`);
    await expect(new RemoteDesktopTransport(bridge({ remote_pair: () => { throw "That code is wrong or has expired."; } }).api, BASE, {}).call("remote_pair")).rejects.toThrow("wrong or has expired");
  });
});

it("measures the active native desktop generation and keeps its settings local", async () => {
  const b = bridge({ remote_audio_control: args => args, call_shared_tool: args => args });
  const fetchMock = vi.fn(async () => new Response(JSON.stringify({ structuredContent: { result: { delayMs: 99 } }, isError: false })));
  const http = new RemoteDesktopTransport(b.api, BASE, { fetch: fetchMock }, () => ({ generationId: 5, paused: false }));
  const playback = { usesDaemonPlayback: false };
  http.setPlayback(playback as never);
  expect(await http.call("measure_output_delay")).toMatchObject({ action: "measure_signal", generation: 5 });
  expect(await http.call("measure_output_delay", { method: "music" })).toMatchObject({ action: "measure_music", generation: 5 });
  expect(await http.call("set_output_delay", { measuredDelayMs: 3800 })).toMatchObject({ name: "set_output_delay", arguments: { measuredDelayMs: 3800 } });
  expect(fetchMock).not.toHaveBeenCalled();
  playback.usesDaemonPlayback = true;
  await http.call("measure_output_delay", { method: "signal" });
  expect(fetchMock).toHaveBeenCalledOnce();
});
