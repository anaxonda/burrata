// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from "vitest";
import { foldHold, foldOpen, foldState, setAllFolds } from "./playlist-fold";

function group(key: string, open = true) {
  const d = document.createElement("details"); d.open = open; d.dataset.fold = key;
  d.innerHTML = "<summary>x</summary>";
  document.body.append(d);
  foldState(d, key);
  return d;
}
beforeEach(() => {
  const store = new Map<string, string>();
  vi.stubGlobal("localStorage", { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => void store.set(k, v), removeItem: (k: string) => void store.delete(k), clear: () => store.clear() });
  document.body.innerHTML = "";
});

describe("playlist fold state", () => {
  it("Collapse all and Expand all fold every group and persist each", () => {
    const a = group("folder:a"), b = group("source:b", false);
    setAllFolds(document.body, false);
    expect([a.open, b.open]).toEqual([false, false]);
    expect([foldOpen("folder:a"), foldOpen("source:b")]).toEqual([false, false]);
    setAllFolds(document.body, true);
    expect([a.open, b.open]).toEqual([true, true]);
    expect(foldOpen("folder:a")).toBe(true);
  });
  it("restores the saved state when a group mounts again", () => {
    setAllFolds(document.body, false);
    localStorage.setItem("burrata.playlist-fold.v1", JSON.stringify({ "folder:z": false }));
    expect(group("folder:z", true).open).toBe(false);
  });
  it("records a single toggle", () => {
    const a = group("folder:a"); a.open = false; a.dispatchEvent(new Event("toggle"));
    expect(foldOpen("folder:a")).toBe(false);
  });
  it("a long press on a header opens the menu once and swallows the click", () => {
    vi.useFakeTimers();
    const summary = document.createElement("summary"); document.body.append(summary);
    const open = vi.fn(); foldHold(summary, open);
    summary.dispatchEvent(new Event("pointerdown")); vi.advanceTimersByTime(600);
    expect(open).toHaveBeenCalledTimes(1);
    const click = new MouseEvent("click", { bubbles: true, cancelable: true }); summary.dispatchEvent(click);
    expect(click.defaultPrevented).toBe(true);
    vi.useRealTimers();
  });
});

describe("fold header press handling", () => {
  it("a right-click menu that is never followed by a click does not swallow the next tap", () => {
    const summary = document.createElement("summary"); document.body.append(summary);
    const opened = vi.fn();
    foldHold(summary, opened);
    summary.dispatchEvent(new MouseEvent("contextmenu", { cancelable: true }));
    expect(opened).toHaveBeenCalledTimes(1);
    const click = new MouseEvent("click", { cancelable: true, bubbles: true });
    summary.dispatchEvent(click);
    expect(click.defaultPrevented).toBe(false);
  });
  it("a group toggles open and closed and records it", () => {
    const d = group("source:x", true);
    d.open = false; d.dispatchEvent(new Event("toggle"));
    expect(foldOpen("source:x")).toBe(false);
    d.open = true; d.dispatchEvent(new Event("toggle"));
    expect(foldOpen("source:x")).toBe(true);
  });
});
