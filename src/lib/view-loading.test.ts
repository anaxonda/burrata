// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
import { onDemand, warmPhoneSearch, warmSearch } from "./view-loading";

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it("shares a panel load with automation and retries only on the next open", async () => {
  const loader = vi.fn().mockRejectedValueOnce(new Error("offline")).mockResolvedValue("ready");
  const load = onDemand(loader);
  const first = load();
  expect(load()).toBe(first);
  await expect(first).rejects.toThrow("offline");
  expect(loader).toHaveBeenCalledTimes(1);
  const ready = load();
  await expect(ready).resolves.toBe("ready");
  expect(load()).toBe(ready);
  expect(loader).toHaveBeenCalledTimes(2);
});

it("shares a single search import across hover, keyboard focus and activation", async () => {
  const loader = vi.fn(async () => "view");
  const load = onDemand(loader);
  const connection = { saveData: true };
  vi.stubGlobal("navigator", { connection });
  vi.spyOn(document, "hidden", "get").mockReturnValue(false);
  warmSearch(load);
  expect(loader).not.toHaveBeenCalled();
  connection.saveData = false;
  warmSearch(load);
  warmSearch(load);
  expect(loader).toHaveBeenCalledOnce();
  await expect(load()).resolves.toBe("view");
  expect(loader).toHaveBeenCalledOnce();
});

it("cancels an idle search warmup on unmount even when the idle callback has already been queued", () => {
  let run!: () => void;
  const cancel = vi.fn();
  vi.stubGlobal("requestIdleCallback", (callback: () => void) => { run = callback; return 41; });
  vi.stubGlobal("cancelIdleCallback", cancel);
  const load = vi.fn(async () => {});
  warmPhoneSearch(load)();
  run();
  expect(cancel).toHaveBeenCalledWith(41);
  expect(load).not.toHaveBeenCalled();
});

it("checks visibility and connection restrictions at idle time and cancels the fallback timer", async () => {
  vi.useFakeTimers();
  vi.stubGlobal("requestIdleCallback", undefined);
  const connection = { saveData: false, effectiveType: "4g" };
  vi.stubGlobal("navigator", { connection });
  const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(false);
  const load = vi.fn(async () => {});
  warmPhoneSearch(load);
  connection.saveData = true;
  await vi.advanceTimersByTimeAsync(2600);
  connection.saveData = false;
  connection.effectiveType = "2g";
  warmPhoneSearch(load);
  await vi.advanceTimersByTimeAsync(2600);
  connection.effectiveType = "4g";
  hidden.mockReturnValue(true);
  warmPhoneSearch(load);
  await vi.advanceTimersByTimeAsync(2600);
  hidden.mockReturnValue(false);
  warmPhoneSearch(load)();
  await vi.advanceTimersByTimeAsync(2600);
  expect(load).not.toHaveBeenCalled();
  warmPhoneSearch(load);
  await vi.advanceTimersByTimeAsync(2600);
  expect(load).toHaveBeenCalledTimes(1);
});
