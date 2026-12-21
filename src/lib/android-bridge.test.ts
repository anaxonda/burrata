import { expect, it, vi } from "vitest";
import { androidCall } from "./android-bridge";
import { ensureAndroidMic } from "./android-output";
import { scanAvailable } from "./android-app";
import { androidFolderPickerAvailable, pickAndroidFolder } from "./android-folder";
import { androidBackupPickerAvailable, pickAndroidBackupFile } from "./android-backup";
import { mockAndroidPort } from "./mock-android-port";

it("matches out-of-order replies and ignores unknown or malformed messages", async () => {
  const postMessage = vi.fn();
  const port = { postMessage, onmessage: (_: { data: string }) => {} };
  const a = androidCall("setBarsLight", [false], port);
  const b = androidCall("outputRoute", [], port);
  const [first, second] = postMessage.mock.calls.map(([raw]) => JSON.parse(raw));
  expect(first).toEqual({ id: expect.any(Number), method: "setBarsLight", args: [false] });
  expect(second.id).not.toBe(first.id);
  port.onmessage({ data: "broken" });
  port.onmessage({ data: '{"id":-1}' });
  const reply = (id: number, result: unknown) => port.onmessage({ data: JSON.stringify({ id, result }) });
  reply(second.id, "route");
  reply(second.id, "duplicate");
  reply(first.id, true);
  expect(await Promise.all([a, b])).toEqual([true, "route"]);
});

it("resolves undefined for absent and unresponsive bridges", async () => {
  expect(await androidCall("outputRoute")).toBeUndefined();
  vi.useFakeTimers();
  try {
    const pending = androidCall("outputRoute", [], { postMessage: vi.fn() });
    await vi.runAllTimersAsync();
    expect(await pending).toBeUndefined();
  } finally { vi.useRealTimers(); }
});

it("settles refused pickers without waiting for a second callback", async () => {
  const refused = () => ({ error: "refused" });
  const host = { BurrataAndroid: mockAndroidPort({ pickFolder: refused, pickBackupFile: refused }) };
  await expect(pickAndroidFolder(host, 20)).rejects.toThrow("refused");
  await expect(pickAndroidBackupFile(host, 20)).rejects.toThrow("refused");
  const requestMic = vi.fn();
  expect(await ensureAndroidMic({ BurrataAndroid: mockAndroidPort({ micAllowed: refused, requestMic }) }, 20)).toBe(false);
  expect(requestMic).not.toHaveBeenCalled();
});

it("keeps the original picker pending when an overlap gets busy", async () => {
  const postMessage = vi.fn();
  const port = { postMessage, onmessage: (_: { data: string }) => {} };
  const host = { BurrataAndroid: port };
  const first = pickAndroidFolder(host, 100);
  const second = pickAndroidFolder(host, 100);
  const reply = (index: number, result: unknown) => {
    const { id } = JSON.parse(postMessage.mock.calls[index][0]);
    port.onmessage({ data: JSON.stringify({ id, result }) });
  };
  reply(1, { error: "busy" });
  reply(0, "Music");
  await expect(second).rejects.toThrow("busy");
  expect(await first).toBe("Music");
});

it("hides native pickers and the scanner on remote HTTPS pages", () => {
  vi.stubGlobal("location", { protocol: "https:" });
  try {
    const host = { BurrataAndroid: mockAndroidPort({}) };
    expect(androidBackupPickerAvailable(host)).toBe(false);
    expect(androidFolderPickerAvailable(host)).toBe(false);
    expect(scanAvailable(host.BurrataAndroid)).toBe(false);
  } finally { vi.unstubAllGlobals(); }
});

it("ignores stale replies from the old document's port", async () => {
  const makePort = () => ({ postMessage: vi.fn(), onmessage: (_: { data: string }) => {} });
  const old = makePort();
  const current = makePort();
  await androidCall("pickFolder", [], old, 1);
  const pending = androidCall("pickFolder", [], current);
  const { id } = JSON.parse(current.postMessage.mock.calls[0][0]);
  old.onmessage({ data: JSON.stringify({ id, result: "old" }) });
  current.onmessage({ data: JSON.stringify({ id, result: "new" }) });
  expect(await pending).toBe("new");
});

it("replays only current display settings after verification, including a released wake lock", async () => {
  const events = new EventTarget();
  const bars = vi.fn(() => ({ error: "not-ready" }));
  const wake = vi.fn(() => ({ error: "not-ready" }));
  const info = vi.fn(() => ({ error: "not-ready" }));
  vi.stubGlobal("window", events);
  vi.stubGlobal("BurrataAndroid", mockAndroidPort({ setBarsLight: bars, keepScreenOn: wake, remoteInfo: info }));
  try {
    const { setAndroidDisplay } = await import("./android-bridge");
    const { keepScreenAwake } = await import("./party-screen");
    setAndroidDisplay("setBarsLight", false);
    setAndroidDisplay("setBarsLight", true);
    const release = keepScreenAwake({});
    expect(await androidCall("remoteInfo")).toEqual({ error: "not-ready" });
    events.dispatchEvent(new Event("bridge-ready"));
    expect(wake.mock.calls).toEqual([[true], [true]]);
    release();
    events.dispatchEvent(new Event("bridge-ready"));
    expect(wake.mock.calls).toEqual([[true], [true], [false], [false]]);
    expect(bars.mock.calls).toEqual([[false], [true], [true], [true]]);
    expect(info).toHaveBeenCalledTimes(1);
  } finally { vi.unstubAllGlobals(); }
});
