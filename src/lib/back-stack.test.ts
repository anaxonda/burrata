// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { armPageBack, claimPageStep, installBackStack, installPageHistory, pushLayer, resetBackStackForTests, syncPage } from "./back-stack";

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

describe("a page of sheets only (party guest), reloaded with sheets open", () => {
  const guest = { canGoBack: () => false, goBack: () => {}, sheetsOnly: true };
  const marker = () => (history.state as { marker?: string } | null)?.marker;
  /** The entry before the page, then the page itself; `sheets` left open, then a reload: a new instance, the same history. */
  async function reloadWith(sheets: number) {
    resetBackStackForTests();
    history.pushState({ marker: "before" }, ""); history.pushState(null, "");
    installBackStack(guest);
    for (let i = 0; i < sheets; i++) pushLayer(() => {});
    resetBackStackForTests();
  }
  afterEach(() => resetBackStackForTests());

  it.each([1, 2])("leaves the entries of %i sheet(s), so one Back reaches the page before", async (sheets) => {
    await reloadWith(sheets);
    await traverse(() => installBackStack(guest));
    expect(history.state).toBeNull();
    // A sheet opened now still closes with one Back.
    const close = vi.fn();
    pushLayer(close);
    await traverse();
    expect(close).toHaveBeenCalledTimes(1);
    await traverse();
    expect(marker()).toBe("before");
  });

  it("does nothing on a reload without a sheet", async () => {
    await reloadWith(0);
    const go = vi.spyOn(history, "go");
    installBackStack(guest);
    expect(go).not.toHaveBeenCalled();
    go.mockRestore();
    await traverse();
    expect(marker()).toBe("before");
  });

  it("gives a sheet opened while the old entries are being left its own entry", async () => {
    await reloadWith(1);
    const close = vi.fn();
    await traverse(() => { installBackStack(guest); pushLayer(close); });
    expect(close).not.toHaveBeenCalled();
    await traverse();
    expect(close).toHaveBeenCalledTimes(1);
    expect(history.state).toBeNull();
  });

  it("lets the app start there and move through its pages as usual", async () => {
    await reloadWith(1);
    let depth = 0;
    const travel = vi.fn((delta: number) => { depth += delta; });
    const openAddress = vi.fn();
    await traverse(() => {
      installBackStack({ canGoBack: () => depth > 0, goBack: () => { depth -= 1; } });
      installPageHistory({ depth: () => depth, travel, openAddress, snapshot: () => ({ depth, hash: "#/" }), ownsHash: () => true });
    });
    depth = 1; syncPage(1, "#/albums");
    depth = 2; syncPage(2, "#/artists");
    await traverse(); expect(depth).toBe(1);
    await new Promise(resolve => setTimeout(resolve, 0));
    await traverse(); expect(depth).toBe(0);
    await new Promise(resolve => setTimeout(resolve, 0));
    await traverse(() => history.forward()); expect(depth).toBe(1);
    await new Promise(resolve => setTimeout(resolve, 0));
    await traverse(); expect(depth).toBe(0);
    expect(openAddress).not.toHaveBeenCalled();
  });
});
