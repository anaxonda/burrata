import { describe, expect, it, vi } from "vitest";
import { createReachabilityMonitor } from "./server-reachability";

function harness(probe: () => Promise<unknown>) {
  const timers: { fn: () => void; ms: number }[] = [];
  const changes: boolean[] = [];
  const monitor = createReachabilityMonitor({
    probe, onChange: ok => changes.push(ok), delaysMs: [10, 20, 40],
    setTimer: (fn, ms) => { timers.push({ fn, ms }); return timers.length; }, clearTimer: () => {},
  });
  const flush = async () => { await Promise.resolve(); await Promise.resolve(); await Promise.resolve(); };
  return { monitor, timers, changes, flush };
}

describe("server reachability", () => {
  it("reports once, retries with growing delays, and clears when the probe succeeds", async () => {
    const probe = vi.fn().mockRejectedValueOnce(new Error("down")).mockRejectedValueOnce(new Error("down")).mockResolvedValue({});
    const { monitor, timers, changes, flush } = harness(probe);
    monitor.report(false); monitor.report(false);
    expect(changes).toEqual([false]);
    expect(timers.map(t => t.ms)).toEqual([10]);
    timers[0]!.fn(); await flush();
    expect(timers.map(t => t.ms)).toEqual([10, 20]);
    timers[1]!.fn(); await flush();
    expect(timers.map(t => t.ms)).toEqual([10, 20, 40]);
    timers[2]!.fn(); await flush();
    expect(changes).toEqual([false, true]);
    expect(monitor.reachable).toBe(true);
  });

  it("clears when the event stream reports success before a probe does", () => {
    const { monitor, changes } = harness(() => Promise.reject(new Error("x")));
    monitor.report(false); monitor.report(true);
    expect(changes).toEqual([false, true]);
  });

  it("stays quiet while reachable", () => {
    const { monitor, changes, timers } = harness(() => Promise.resolve());
    monitor.report(true);
    expect(changes).toEqual([]); expect(timers).toEqual([]);
  });
});
