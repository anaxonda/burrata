// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
import { IDLE_AFTER_MS, keepAwake, watchWindowIdle, windowIdle } from "./window-idle.svelte";

const idle = () => [windowIdle.idle, document.documentElement.classList.contains("window-idle")];
afterEach(() => { vi.useRealTimers(); });

async function watched() {
  vi.useFakeTimers();
  let focus!: (focused: boolean) => void;
  const off = vi.fn();
  const stop = watchWindowIdle(async changed => { focus = changed; return off; });
  await Promise.resolve();
  return { focus, stop, off };
}

it("becomes idle a minute after losing focus and wakes on focus, pointer or key", async () => {
  const { focus, stop, off } = await watched();
  focus(false);
  vi.advanceTimersByTime(IDLE_AFTER_MS - 1);
  expect(idle()).toEqual([false, false]);
  vi.advanceTimersByTime(1);
  expect(idle()).toEqual([true, true]);
  focus(true);
  expect(idle()).toEqual([false, false]);
  expect(vi.getTimerCount()).toBe(0);
  for (const event of ["pointermove", "keydown"]) {
    focus(false);
    vi.advanceTimersByTime(IDLE_AFTER_MS);
    window.dispatchEvent(new Event(event));
    expect(idle()).toEqual([false, false]);
    // Still without focus: idle again after another minute.
    vi.advanceTimersByTime(IDLE_AFTER_MS);
    expect(idle()).toEqual([true, true]);
  }
  stop();
  expect(idle()).toEqual([false, false]);
  expect(off).toHaveBeenCalled();
});

it("never becomes idle while focused, or without a native window", async () => {
  const { focus, stop } = await watched();
  focus(true);
  window.dispatchEvent(new Event("pointermove"));
  expect(vi.getTimerCount()).toBe(0);
  stop();
  watchWindowIdle(null)();
  vi.advanceTimersByTime(IDLE_AFTER_MS);
  expect(idle()).toEqual([false, false]);
});

it("stays awake while something watched is on screen, and rests again when it goes", async () => {
  const { focus, stop } = await watched();
  const release = keepAwake();
  focus(false);
  vi.advanceTimersByTime(IDLE_AFTER_MS);
  expect(idle()).toEqual([false, false]);
  release();
  release();
  expect(idle()).toEqual([true, true]);
  const again = keepAwake();
  expect(idle()).toEqual([false, false]);
  again();
  stop();
  expect(idle()).toEqual([false, false]);
});
