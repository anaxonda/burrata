// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { rowWindow } from "./table";
import { keepDocumentAtTop } from "./viewport-reset";

vi.mock("./phone.svelte", () => ({ PHONE_QUERY: "(max-width: 699px)" }));
import {
  coveredBottom, flowsInPage, getScrollTop, installPageScroll, lockPage, offsetWithin, onPageScroll, pageScrollTo, pageTop,
  setOffsetWithin, setScrollTop, unlockPage, viewportHeightOf, viewportTopOf,
} from "./page-scroll";

const html = document.documentElement;
let scrollY = 0;
const scrollTo = vi.fn((options: ScrollToOptions | number, y?: number) => { scrollY = typeof options === "number" ? y! : options.top!; });
Object.defineProperty(window, "scrollY", { get: () => scrollY, configurable: true });
const settled = () => new Promise(resolve => setTimeout(resolve, 0));

beforeEach(() => { scrollY = 0; scrollTo.mockClear(); vi.spyOn(window, "scrollTo").mockImplementation(scrollTo as typeof window.scrollTo); });
afterEach(() => { unlockPage(); html.className = ""; document.body.removeAttribute("style"); document.body.replaceChildren(); vi.restoreAllMocks(); });

/** A list whose content starts `offset` px down the document. */
function list(overflow: string, offset = 100) {
  const element = document.createElement("div");
  element.style.overflowY = overflow;
  element.getBoundingClientRect = () => ({ top: offset - scrollY }) as DOMRect;
  Object.defineProperty(element, "clientHeight", { value: 300, configurable: true });
  document.body.append(element);
  return element;
}

describe("the scroll helper", () => {
  it("uses the container itself while page scrolling is off", () => {
    const element = list("visible");
    setScrollTop(element, 40);
    expect(element.scrollTop).toBe(40);
    expect(getScrollTop(element)).toBe(40);
    expect(offsetWithin(element)).toBe(40);
    expect(viewportHeightOf(element)).toBe(300);
    expect(flowsInPage(element)).toBe(false);
    expect(scrollTo).not.toHaveBeenCalled();
  });

  it("leaves a container that still scrolls by itself (an overlay) alone", () => {
    html.classList.add("page-scroll");
    const element = list("auto");
    setScrollTop(element, 40);
    expect(element.scrollTop).toBe(40);
    expect(scrollTo).not.toHaveBeenCalled();
  });

  it("reads and writes the document for a container that flows in the page", () => {
    html.classList.add("page-scroll");
    const element = list("visible");
    setScrollTop(element, 640);
    expect(scrollY).toBe(640);
    expect(getScrollTop(element)).toBe(640);
    expect(offsetWithin(element)).toBe(540);
    expect(viewportHeightOf(element)).toBe(window.innerHeight);
    expect(viewportTopOf(element)).toBe(0);
    setOffsetWithin(element, 200);
    expect(scrollY).toBe(300);
    expect(coveredBottom(element)).toBe(0);
  });

  it("windows a virtual list from the document position", () => {
    html.classList.add("page-scroll");
    const element = list("visible", 100);
    scrollY = 100 + 56 * 1000;
    const rows = rowWindow(2200, offsetWithin(element), viewportHeightOf(element), 56, 6, 100);
    expect(rows.start).toBe(994);
    expect(rows.end).toBeLessThan(1030);
  });

  it("reports document scrolling to a flowing container", () => {
    html.classList.add("page-scroll");
    const seen: number[] = [];
    const action = onPageScroll(list("visible"), top => seen.push(top));
    scrollY = 75; window.dispatchEvent(new Event("scroll"));
    lockPage(); window.dispatchEvent(new Event("scroll"));
    expect(seen).toEqual([75]);
    action.destroy();
  });
});

describe("a hidden view", () => {
  it("does not take another page's position", () => {
    html.classList.add("page-scroll");
    const element = list("visible");
    element.checkVisibility = () => false;
    const handler = vi.fn();
    const action = onPageScroll(element, handler);
    window.dispatchEvent(new Event("scroll"));
    expect(handler).not.toHaveBeenCalled();
    action.destroy();
  });
});

describe("locking the page behind an overlay", () => {
  it("holds the position and gives it back exactly", () => {
    html.classList.add("page-scroll");
    scrollY = 1234;
    lockPage();
    expect(html.classList.contains("page-locked")).toBe(true);
    expect(document.body.style.top).toBe("-1234px");
    scrollY = 0; // a fixed body has nothing to scroll
    expect(pageTop()).toBe(1234);
    unlockPage();
    expect(scrollY).toBe(1234);
    expect(document.body.style.top).toBe("");
  });

  it("moves the saved position when the page changes underneath", () => {
    scrollY = 500;
    lockPage();
    pageScrollTo(0);
    unlockPage();
    expect(scrollY).toBe(0);
  });
});

describe("installing page scrolling", () => {
  let phone: { matches: boolean; change: () => void; media: MediaQueryList };
  function media(matches: boolean) {
    const listeners = new Set<() => void>();
    const query = {
      get matches() { return phone.matches; },
      addEventListener: (_: string, listener: () => void) => listeners.add(listener),
      removeEventListener: (_: string, listener: () => void) => listeners.delete(listener),
    } as unknown as MediaQueryList;
    phone = { matches, media: query, change: () => listeners.forEach(listener => listener()) };
    window.matchMedia = vi.fn(() => query);
  }

  it("follows the phone layout, locks for overlays and removes itself", async () => {
    media(true);
    HTMLElement.prototype.getClientRects = () => [{}] as unknown as DOMRectList;
    const stop = installPageScroll();
    expect(html.classList.contains("page-scroll")).toBe(true);
    scrollY = 300;
    const dialog = document.createElement("dialog");
    dialog.setAttribute("open", "");
    document.body.append(dialog);
    await settled();
    expect(html.classList.contains("page-locked")).toBe(true);
    scrollY = 0;
    dialog.remove();
    await settled();
    expect(html.classList.contains("page-locked")).toBe(false);
    expect(scrollY).toBe(300);
    phone.matches = false; phone.change();
    expect(html.classList.contains("page-scroll")).toBe(false);
    stop();
  });

  it("stays off in a wide window", () => {
    media(false);
    const stop = installPageScroll();
    expect(html.classList.contains("page-scroll")).toBe(false);
    stop();
  });

  it("replaces keeping the document at the top", () => {
    vi.useFakeTimers();
    html.classList.add("page-scroll");
    const stop = keepDocumentAtTop();
    scrollY = 60;
    window.dispatchEvent(new Event("scroll"));
    vi.advanceTimersByTime(200);
    expect(scrollTo).not.toHaveBeenCalled();
    stop();
    vi.useRealTimers();
  });
});
