// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { armPageBack, installBackStack, pushLayer, resetBackStackForTests } from "./back-stack";

const settle = () => new Promise(resolve => setTimeout(resolve, 20));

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
    history.back(); await settle();
    expect(closed).toEqual(["queue"]);
    history.back(); await settle();
    expect(closed).toEqual(["queue", "now-playing"]);
    expect(handlers.goBack).not.toHaveBeenCalled();
  });

  it("releasing the top sheet from the UI consumes its history entry without closing anything twice", async () => {
    installBackStack(handlers);
    const close = vi.fn();
    const release = pushLayer(close);
    release(); await settle();
    expect(close).not.toHaveBeenCalled();
    // The next back gesture is not swallowed by a stale entry: with no pages it leaves the sheet logic alone.
    pushLayer(close);
    history.back(); await settle();
    expect(close).toHaveBeenCalledTimes(1);
  });

  it("skips the entry of a sheet that was released out of order", async () => {
    installBackStack(handlers);
    const closed: string[] = [];
    const releaseLower = pushLayer(() => closed.push("lower"));
    pushLayer(() => closed.push("upper"));
    releaseLower();
    history.back(); await settle();
    expect(closed).toEqual(["upper"]);
  });

  it("steps back through pages when no sheet is open and re-arms for the next gesture", async () => {
    pages = 2;
    installBackStack(handlers);
    history.back(); await settle();
    expect(handlers.goBack).toHaveBeenCalledTimes(1);
    history.back(); await settle();
    expect(handlers.goBack).toHaveBeenCalledTimes(2);
  });

  it("arms page back once in-app history appears", async () => {
    installBackStack(handlers);
    pages = 1;
    armPageBack();
    history.back(); await settle();
    expect(handlers.goBack).toHaveBeenCalledTimes(1);
  });
});
