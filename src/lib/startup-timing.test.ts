import { describe, expect, it } from "vitest";
import { startupMark, takeStartupTimingReport, timeStartupStep, trackStartupIpc } from "./startup-timing";

describe("startup timing", () => {
  it("reports a compact flat summary once and stops collecting", async () => {
    startupMark("main.start");
    startupMark("main.start");
    await timeStartupStep("hydration", async () => "done");
    await trackStartupIpc("list_collections", Promise.resolve([]));
    await trackStartupIpc("get_settings", Promise.reject(new Error("x"))).catch(() => {});
    await Promise.resolve();
    const report = takeStartupTimingReport();
    expect(report).not.toBeNull();
    const timings = report!.startupTimings;
    expect(Object.keys(timings)).toEqual(expect.arrayContaining(["main.start", "hydration.ms", "shell.interactive", "ipc.count", "ipc.slow.list_collections", "ipc.slow.get_settings"]));
    expect(timings["ipc.count"]).toBe(2);
    expect(Object.values(timings).every(value => typeof value === "number" && Number.isFinite(value))).toBe(true);
    expect(Number.isFinite(report!.timeOriginMs)).toBe(true);
    startupMark("late");
    expect(takeStartupTimingReport()).toBeNull();
  });
});
