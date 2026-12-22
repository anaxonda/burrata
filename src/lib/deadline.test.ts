import { afterEach, describe, expect, it, vi } from "vitest";
import { withDeadline } from "./deadline";

afterEach(() => { vi.useRealTimers(); });

describe("withDeadline", () => {
  it("ends a request that never answers and asks for it to be cancelled", async () => {
    vi.useFakeTimers();
    const cancel = vi.fn();
    const result = expect(withDeadline(new Promise(() => {}), 1000, "No answer", cancel)).rejects.toThrow("No answer");
    await vi.advanceTimersByTimeAsync(1000);
    await result;
    expect(cancel).toHaveBeenCalledTimes(1);
  });
  it("passes an answer in time through and leaves no timer behind", async () => {
    vi.useFakeTimers();
    const cancel = vi.fn();
    await expect(withDeadline(Promise.resolve(3), 1000, "No answer", cancel)).resolves.toBe(3);
    expect(vi.getTimerCount()).toBe(0);
    expect(cancel).not.toHaveBeenCalled();
  });
});
