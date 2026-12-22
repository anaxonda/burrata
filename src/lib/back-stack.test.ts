// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { armPageBack, claimPageStep, installBackStack, pushLayer, resetBackStackForTests } from "./back-stack";

// jsdom traverses history asynchronously. A buried, released sheet causes a
// second traversal, which must finish before the next test installs its handler.
function traverse(action = () => history.back(), events = 1) {
  return new Promise<void>(resolve => {
    function onPop() {
      if (--events > 0) return;
      window.removeEventListener("popstate", onPop);
      resolve();
    }
    window.addEventListener("popstate", onPop);
    action();
  });
}

describe("back stack", () => {
  let pages: number;
  const handlers = { canGoBack: () => pages > 0, goBack: vi.fn(() => { pages -= 1; }) };
  beforeEach(() => { pages = 0; handlers.goBack.mockClear(); resetBackStackForTests(); history.replaceState(null, ""); });
  afterEach(() => resetBackStackForTests());

  it("closes the top sheet on back, one sheet per gesture", async () => {
    installBackStack(handlers);
    const closed: string[] = [];
    pushLayer(() => closed.push("now-playing"));
    pushLayer(() => closed.push("queue"));
    await traverse();
    expect(closed).toEqual(["queue"]);
    await traverse();
    expect(closed).toEqual(["queue", "now-playing"]);
    expect(handlers.goBack).not.toHaveBeenCalled();
  });

  it("releasing the top sheet from the UI consumes its history entry without closing anything twice", async () => {
    installBackStack(handlers);
    const close = vi.fn();
    const release = pushLayer(close);
    await traverse(release);
    expect(close).not.toHaveBeenCalled();
    // The next back gesture is not swallowed by a stale entry: with no pages it leaves the sheet logic alone.
    pushLayer(close);
    await traverse();
    expect(close).toHaveBeenCalledTimes(1);
  });

  it("keeps a sheet that replaces another above the page it was opened from", async () => {
    pages = 1;
    installBackStack(handlers);
    const closed: string[] = [];
    const releaseMenu = pushLayer(() => closed.push("menu"));
    // The row menu closes and Track information opens in the same update.
    await traverse(() => { releaseMenu(); pushLayer(() => closed.push("info")); });
    await traverse();
    expect(closed).toEqual(["info"]);
    expect(handlers.goBack).not.toHaveBeenCalled();
    await traverse();
    expect(handlers.goBack).toHaveBeenCalledTimes(1);
  });

  it("skips the entry of a sheet that was released out of order", async () => {
    installBackStack(handlers);
    const closed: string[] = [];
    const releaseLower = pushLayer(() => closed.push("lower"));
    pushLayer(() => closed.push("upper"));
    releaseLower();
    await traverse(() => history.back(), 2);
    expect(closed).toEqual(["upper"]);
  });

  it("steps back through pages when no sheet is open and re-arms for the next gesture", async () => {
    pages = 2;
    installBackStack(handlers);
    await traverse();
    expect(handlers.goBack).toHaveBeenCalledTimes(1);
    await traverse();
    expect(handlers.goBack).toHaveBeenCalledTimes(2);
  });

  it("arms page back once in-app history appears", async () => {
    installBackStack(handlers);
    pages = 1;
    armPageBack();
    await traverse();
    expect(handlers.goBack).toHaveBeenCalledTimes(1);
  });

  it("Now Playing: Back closes the panel, then the cover, then goes to the previous page", async () => {
    pages = 1;
    installBackStack(handlers);
    const events: string[] = [];
    pushLayer(() => events.push("close-now-playing"));
    pushLayer(() => events.push("close-panel"));
    await traverse();
    expect(events).toEqual(["close-panel"]);
    await traverse();
    expect(events).toEqual(["close-panel", "close-now-playing"]);
    expect(handlers.goBack).not.toHaveBeenCalled();
    await traverse();
    expect(handlers.goBack).toHaveBeenCalledTimes(1);
  });

  it("closing Now Playing from the UI with a panel open leaves no dead entries behind", async () => {
    pages = 1;
    installBackStack(handlers);
    const events: string[] = [];
    const releaseNowPlaying = pushLayer(() => events.push("close-now-playing"));
    const releasePanel = pushLayer(() => events.push("close-panel"));
    releaseNowPlaying(); releasePanel();
    await new Promise(resolve => setTimeout(resolve, 50));
    await traverse();
    expect(events).toEqual([]);
    expect(handlers.goBack).toHaveBeenCalledTimes(1);
  });

  it("goes back exactly one page per gesture through Library -> Albums -> album and Search -> album -> artist", async () => {
    pages = 3; // Library home, Albums, album
    installBackStack(handlers);
    await traverse();
    expect(handlers.goBack).toHaveBeenCalledTimes(1);
    expect(pages).toBe(2);
    await new Promise(resolve => setTimeout(resolve, 750));
    await traverse();
    expect(handlers.goBack).toHaveBeenCalledTimes(2);
    expect(pages).toBe(1);
  });

  it("an album menu sheet closes on one Back without stepping a page", async () => {
    pages = 1;
    installBackStack(handlers);
    const closeSheet = vi.fn();
    pushLayer(closeSheet);
    await traverse();
    expect(closeSheet).toHaveBeenCalledTimes(1);
    expect(handlers.goBack).not.toHaveBeenCalled();
    await traverse();
    expect(handlers.goBack).toHaveBeenCalledTimes(1);
  });

  it("one gesture reaching both the OS back and the edge swipe steps back once", async () => {
    pages = 2;
    installBackStack(handlers);
    expect(claimPageStep()).toBe(true); // the edge swipe commits first
    await traverse(); // the OS back arrives for the same gesture
    expect(handlers.goBack).not.toHaveBeenCalled();
  });
});

describe("host back request", () => {
  it("closes the top sheet first, then steps a page, then reports nothing to go back to", async () => {
    const { handleHostBack, installBackStack, pushLayer, resetBackStackForTests } = await import("./back-stack");
    resetBackStackForTests();
    let page = true;
    const goBack = vi.fn(() => { page = false; });
    installBackStack({ canGoBack: () => page, goBack });
    let sheetOpen = true;
    const release = pushLayer(() => { sheetOpen = false; release(); });
    expect(handleHostBack()).toBe(true);
    expect(sheetOpen).toBe(false);
    expect(goBack).not.toHaveBeenCalled();
    expect(handleHostBack()).toBe(true);
    expect(goBack).toHaveBeenCalledTimes(1);
    expect(handleHostBack()).toBe(false);
    resetBackStackForTests();
  });
});
