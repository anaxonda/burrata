// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import { scrollAway, scrollAwayStart, watchScrollAway, type ScrollAway } from "./scroll-away";

const run = (tops: number[], max = 2000, start: ScrollAway = { ...scrollAwayStart(), max }) =>
  tops.reduce((state, top) => scrollAway(state, top, max, 400), start);

describe("scrollAway", () => {
  it("leaves after a clear movement down, not after a few pixels", () => {
    expect(run([10, 20]).away).toBe(false);
    expect(run([10, 20, 40]).away).toBe(true);
  });
  it("returns on the first small movement up and at the top of the page", () => {
    const away = run([20, 60, 300]);
    expect(run([298], 2000, away).away).toBe(true);
    expect(run([294], 2000, away).away).toBe(false);
    expect(run([5], 2000, away).away).toBe(false);
  });
  it("ignores rubber-banding at both ends", () => {
    expect(run([-40, -80, -20, 0]).away).toBe(false);
    const end = run([1700, 1800, 1990, 2000], 2000, { away: true, anchor: 1600, top: 1600, max: 2000 });
    expect(run([2060, 2090, 2030, 2000], 2000, end).away).toBe(true);
  });
  it("stays on a page that is too short to scroll and near the end of a page", () => {
    expect(run([20, 50, 90], 100).away).toBe(false);
    expect(run([1950, 1960, 1990], 2000, { away: false, anchor: 1945, top: 1945, max: 2000 }).away).toBe(false);
  });
  it("does not react to a changed page length or to a jump by a script", () => {
    const away = run([20, 60, 300]);
    expect(scrollAway(away, 244, 1944, 400).away).toBe(true);
    expect(run([1500]).away).toBe(false);
  });
});

describe("watchScrollAway", () => {
  function box(clientHeight: number, scrollHeight: number) {
    const node = document.createElement("div");
    Object.defineProperties(node, { clientHeight: { value: clientHeight }, scrollHeight: { value: scrollHeight } });
    return node;
  }
  const scroll = (node: HTMLElement, top: number) => { node.scrollTop = top; node.dispatchEvent(new Event("scroll")); };

  it("still goes away later when its owner kept it once, for keyboard focus", () => {
    const main = box(400, 400), list = box(380, 3000);
    main.append(list); document.body.append(main);
    let focused = true;
    const seen: boolean[] = [];
    const bar = watchScrollAway(main, { on: () => false, top: () => 0 }, away => { if (away && focused) bar.show(); else seen.push(away); });
    for (const top of [0, 20, 60]) scroll(list, top);
    focused = false; seen.length = 0;
    for (const top of [80, 120, 160]) scroll(list, top);
    expect(seen).toEqual([true]);
    bar.stop(); main.remove();
  });
  it("follows the page's list, not a small box or a chip row in it, and comes back on request", () => {
    const main = box(400, 400), list = box(380, 3000), chips = box(40, 400);
    main.append(list, chips); document.body.append(main);
    const seen: boolean[] = [];
    const bar = watchScrollAway(main, { on: () => false, top: () => 0 }, away => seen.push(away));
    for (const top of [20, 60, 120]) scroll(chips, top);
    expect(seen).toEqual([]);
    for (const top of [0, 20, 60, 120]) scroll(list, top);
    expect(seen).toEqual([true]);
    bar.show();
    expect(seen).toEqual([true, false]);
    scroll(list, 130);
    expect(seen).toEqual([true, false]);
    bar.stop();
    for (const top of [200, 300]) scroll(list, top);
    expect(seen).toEqual([true, false]);
    main.remove();
  });
});
