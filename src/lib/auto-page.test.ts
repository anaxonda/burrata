// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { autoPage } from "./auto-page";

let callback: IntersectionObserverCallback;
let instances: { disconnect: ReturnType<typeof vi.fn>; options: IntersectionObserverInit }[];

beforeEach(() => {
  instances = [];
  vi.stubGlobal("IntersectionObserver", class {
    disconnect = vi.fn();
    observe = vi.fn();
    options: IntersectionObserverInit;
    constructor(cb: IntersectionObserverCallback, options: IntersectionObserverInit) { callback = cb; this.options = options; instances.push(this); }
  });
});
afterEach(() => vi.unstubAllGlobals());

const hit = (isIntersecting: boolean) => callback([{ isIntersecting } as IntersectionObserverEntry], {} as IntersectionObserver);

describe("autoPage", () => {
  it("pages when the sentinel nears the end, once per key", () => {
    const onMore = vi.fn();
    const node = document.createElement("div");
    const action = autoPage(node, { key: 1, onMore });
    hit(false);
    expect(onMore).not.toHaveBeenCalled();
    hit(true);
    hit(true);
    expect(onMore).toHaveBeenCalledTimes(1);
    action.update({ key: 1, onMore }); // failed load: same key, no retry loop
    hit(true);
    expect(onMore).toHaveBeenCalledTimes(1);
    action.update({ key: 2, onMore }); // rows appended: re-armed
    hit(true);
    expect(onMore).toHaveBeenCalledTimes(2);
    action.destroy();
    expect(instances[instances.length - 1]!.disconnect).toHaveBeenCalled();
  });
  it("does nothing while disabled and prefetches about one screen", () => {
    const onMore = vi.fn();
    const node = document.createElement("div");
    autoPage(node, { key: 1, onMore, enabled: false });
    expect(instances).toHaveLength(0);
    const action = autoPage(node, { key: 1, onMore });
    expect(instances[0]!.options.rootMargin).toMatch(/^0px 0px \d+px 0px$/);
    action.destroy();
  });
});
