import assert from "node:assert/strict";
import childProcess from "node:child_process";
import { syncBuiltinESMExports } from "node:module";
import { test } from "node:test";

// Simulate Chromium's browser socket without launching a browser or using the network.
test("scene targets and contexts are released before disconnect, including setup failures", async t => {
  t.mock.method(childProcess, "spawn", () => ({ kill() {} }));
  syncBuiltinESMExports();
  t.mock.method(globalThis, "fetch", async () => ({ json: async () => ({ webSocketDebuggerUrl: "mock" }) }));
  const calls = [];
  let fail = false;
  const original = globalThis.WebSocket;
  t.after(() => { globalThis.WebSocket = original; });
  globalThis.WebSocket = class {
    constructor() { queueMicrotask(() => this.onopen()); }
    send(message) {
      const { method, id, params } = JSON.parse(message);
      calls.push([method, params]);
      const result = { browserContextId: "context", targetId: "tab", sessionId: "session" };
      const error = fail && method === "Page.enable" ? { message: "setup failed" } : undefined;
      queueMicrotask(() => this.onmessage({ data: JSON.stringify({ id, result, error }) }));
    }
    close() { calls.push(["disconnect"]); }
  };
  const { session } = await import("./ui-shots.mjs");
  const cleanup = [
    ["Target.closeTarget", { targetId: "tab" }],
    ["Target.disposeBrowserContext", { browserContextId: "context" }],
    ["disconnect"],
  ];
  const page = await session({}, "dark");
  await page.close();
  assert.deepEqual(calls.slice(-3), cleanup);
  fail = true;
  await assert.rejects(session({}, "dark"), /setup failed/);
  assert.deepEqual(calls.slice(-3), cleanup);
});
