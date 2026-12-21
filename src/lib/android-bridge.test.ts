import { expect, it, vi } from "vitest";
import { androidCall } from "./android-bridge";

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
