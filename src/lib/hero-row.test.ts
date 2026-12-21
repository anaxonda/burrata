// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { heroRow } from "./hero-row";

afterEach(() => { document.body.replaceChildren(); vi.unstubAllGlobals(); });

/** A scroller with a hero Back and a filter row; `at` places their edges relative to the scroller's top. */
function page() {
  vi.stubGlobal("requestAnimationFrame", (run: FrameRequestCallback) => { run(0); return 0; });
  const scroller = document.createElement("div");
  scroller.style.overflowY = "auto";
  const hero = document.createElement("div");
  hero.className = "hero-back";
  const row = document.createElement("div");
  scroller.append(hero, row);
  document.body.append(scroller);
  const at = (scrollTop: number, rowTop: number, heroBottom: number) => {
    scroller.scrollTop = scrollTop;
    row.getBoundingClientRect = () => ({ top: rowTop }) as DOMRect;
    hero.getBoundingClientRect = () => ({ bottom: heroBottom }) as DOMRect;
    scroller.dispatchEvent(new Event("scroll"));
    return row.hasAttribute("data-pinned");
  };
  return { row, at };
}

describe("heroRow", () => {
  it("takes Back over only once the row is pinned and the hero's Back has scrolled away", () => {
    const { row, at } = page();
    const action = heroRow(row);
    expect(at(0, 160, 44)).toBe(false);
    expect(at(80, 80, -36)).toBe(false);
    expect(at(200, 0, -156)).toBe(true);
    // Landscape: the hero is sticky beside the list, so its Back stays and the row does not repeat it.
    expect(at(200, 0, 44)).toBe(false);
    action.destroy();
    expect(row.hasAttribute("data-hero-row")).toBe(false);
  });

  it("does nothing on pages without a phone hero", () => {
    const { row, at } = page();
    heroRow(row, false);
    expect(row.hasAttribute("data-hero-row")).toBe(false);
    expect(at(200, 0, -156)).toBe(false);
  });
});
