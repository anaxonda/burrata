// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { trackTabScroll } from "./tab-scroll";

afterEach(() => { document.body.innerHTML = ""; });
function container(parent: HTMLElement, top = 0) {
  const element = document.createElement("div");
  element.scrollTop = top;
  Object.defineProperties(element, { scrollHeight: { value: 1000 }, clientHeight: { value: 100 } });
  const scrollTo = vi.fn(() => { element.scrollTop = 0; });
  Object.assign(element, { scrollTo });
  parent.append(element);
  return { element, scrollTo };
}
const scroll = (element: HTMLElement) => element.dispatchEvent(new Event("scroll", { bubbles: false }));

describe("active tab scroll to top", () => {
  it("jumps instead of gliding while Animations is off", () => {
    document.documentElement.classList.add("animations-off");
    const { element: root, scrollTo } = container(document.body, 20);
    const tracker = trackTabScroll(root);
    expect(tracker.scrollToTop()).toBe(true);
    expect(scrollTo).toHaveBeenCalledWith({ top: 0, behavior: "instant" });
    tracker.destroy(); document.documentElement.classList.remove("animations-off");
  });
  it("captures nested scroll owners, leaves focus alone and returns false once at the top", () => {
    const { element: root, scrollTo: rootScroll } = container(document.body, 20);
    const tracker = trackTabScroll(root);
    const { element: nested, scrollTo: nestedScroll } = container(root, 50);
    const button = document.createElement("button"); root.append(button); button.focus();
    scroll(nested);
    expect(tracker.scrollToTop()).toBe(true);
    expect(rootScroll).toHaveBeenCalledWith({ top: 0, behavior: "smooth" });
    expect(nestedScroll).toHaveBeenCalledWith({ top: 0, behavior: "smooth" });
    expect(document.activeElement).toBe(button);
    expect(tracker.scrollToTop()).toBe(false);
    tracker.destroy();
  });
  it("does not inspect rows or unrelated unscrolled descendants", () => {
    const { element: root } = container(document.body);
    const tracker = trackTabScroll(root);
    const { element: owner, scrollTo } = container(root, 100);
    for (let i = 0; i < 1000; i++) {
      const row = document.createElement("div");
      Object.defineProperty(row, "scrollTop", { get() { throw new Error("row layout was inspected"); } });
      owner.append(row);
    }
    scroll(owner);
    expect(tracker.scrollToTop()).toBe(true);
    expect(scrollTo).toHaveBeenCalledOnce();
    tracker.destroy();
  });
  it("ignores detached owners and owners that have returned to the top", () => {
    const { element: root } = container(document.body);
    const tracker = trackTabScroll(root);
    const removed = container(root, 50), reset = container(root, 50);
    scroll(removed.element); scroll(reset.element);
    removed.element.remove(); reset.element.scrollTop = 0; scroll(reset.element);
    expect(tracker.scrollToTop()).toBe(false);
    expect(removed.scrollTo).not.toHaveBeenCalled();
    expect(reset.scrollTo).not.toHaveBeenCalled();
    tracker.destroy();
  });
  it("tracks subsequent scrolling again and releases its event listener on teardown", () => {
    const { element: root } = container(document.body);
    const tracker = trackTabScroll(root);
    const nested = container(root, 50);
    scroll(nested.element); tracker.scrollToTop(); scroll(nested.element);
    nested.element.scrollTop = 70; scroll(nested.element);
    expect(tracker.scrollToTop()).toBe(true);
    expect(nested.scrollTo).toHaveBeenCalledTimes(2);
    tracker.destroy();
    nested.element.scrollTop = 80; scroll(nested.element);
    expect(tracker.scrollToTop()).toBe(false);
  });
});
