// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
import { isWebKitGtk, stepMotion } from "./step-motion";

const GTK = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";
const ANDROID = "Mozilla/5.0 (Linux; Android 16) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140 Mobile Safari/537.36";
const agent = (value: string) => vi.spyOn(navigator, "userAgent", "get").mockReturnValue(value);
const hide = (hidden: boolean) => { Object.defineProperty(document, "hidden", { configurable: true, get: () => hidden }); document.dispatchEvent(new Event("visibilitychange")); };
const node = () => document.body.appendChild(document.createElement("span"));
const at = (element: HTMLElement) => element.style.getPropertyValue("--motion-at");
afterEach(() => { vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals(); hide(false); document.documentElement.className = ""; document.body.innerHTML = ""; });

it("only steps in WebKitGTK; other engines keep their plain animation and get no timer", () => {
  expect([isWebKitGtk(GTK), isWebKitGtk(ANDROID), isWebKitGtk(GTK.replace("X11; Linux x86_64", "iPhone"))]).toEqual([true, false, false]);
  vi.useFakeTimers(); agent(ANDROID);
  stepMotion(node(), { moving: true });
  expect(vi.getTimerCount()).toBe(0);
  expect(document.documentElement.classList.contains("stepped-motion")).toBe(false);
});

it("moves everything with one timer, which stops while nothing visible should move", async () => {
  vi.useFakeTimers(); agent(GTK);
  let seen!: (entries: { target: Element; isIntersecting: boolean }[]) => void;
  vi.stubGlobal("IntersectionObserver", class { constructor(callback: typeof seen) { seen = callback; } observe() {} unobserve() {} disconnect() {} });
  const first = node(), second = node();
  const one = stepMotion(first, { moving: true }), two = stepMotion(second, { moving: true });
  expect(vi.getTimerCount()).toBe(1);
  vi.advanceTimersByTime(1000);
  // Six steps a second.
  expect([at(first), at(second)]).toEqual(["0.85s", "0.85s"]);
  seen([{ target: first, isIntersecting: false }]); two.update!({ moving: false });
  expect(vi.getTimerCount()).toBe(0);
  seen([{ target: first, isIntersecting: true }]);
  expect(vi.getTimerCount()).toBe(1);
  hide(true);
  expect(vi.getTimerCount()).toBe(0);
  hide(false);
  document.documentElement.classList.add("animations-off");
  await Promise.resolve();
  expect(vi.getTimerCount()).toBe(0);
  document.documentElement.classList.remove("animations-off");
  await Promise.resolve();
  document.documentElement.classList.add("window-idle");
  await Promise.resolve();
  expect(vi.getTimerCount()).toBe(0);
  document.documentElement.classList.remove("window-idle");
  await Promise.resolve();
  expect(vi.getTimerCount()).toBe(1);
  vi.stubGlobal("matchMedia", () => ({ matches: true })); hide(false);
  expect(vi.getTimerCount()).toBe(0);
  one.destroy!(); two.destroy!();
});
