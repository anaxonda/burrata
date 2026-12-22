import { afterEach, describe, expect, it, vi } from "vitest";
import { coalesce } from "./coalesce";

describe("coalesce", () => {
  afterEach(() => { vi.useRealTimers(); });

  it("turns a flood of calls into one run per gap, with one trailing run", async () => {
    vi.useFakeTimers();
    const task = vi.fn(async () => {});
    const trigger = coalesce(task, 500);
    for (let index = 0; index < 100; index++) trigger();
    expect(task).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(500);
    expect(task).toHaveBeenCalledTimes(2);
    await vi.advanceTimersByTimeAsync(5000);
    expect(task).toHaveBeenCalledTimes(2);
  });

  it("never overlaps runs and keeps working after a failure", async () => {
    vi.useFakeTimers();
    let finish: () => void = () => {};
    const task = vi.fn(() => new Promise<void>((_, reject) => { finish = () => reject(new Error("offline")); }));
    const trigger = coalesce(task, 100);
    trigger();
    trigger();
    await vi.advanceTimersByTimeAsync(1000);
    expect(task).toHaveBeenCalledTimes(1);
    finish();
    await vi.advanceTimersByTimeAsync(100);
    expect(task).toHaveBeenCalledTimes(2);
  });
});
