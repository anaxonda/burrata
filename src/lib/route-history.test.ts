import { describe, expect, it } from "vitest";
import { describeRoute, historyEntries, jumpStacks, usableTabStack } from "./route-history";

describe("route history list", () => {
  it("names pages by type", () => {
    expect(describeRoute({ view: "search", query: " blue " })).toEqual({ kind: "search", title: 'Search "blue"' });
    expect(describeRoute({ view: "artist", artistName: "Aurora Vale" })).toEqual({ kind: "artist", title: "Aurora Vale" });
    expect(describeRoute({ view: "library", libraryBrowser: { tab: "albums", entity: { kind: "album", name: "Glass Harbour" } } })).toEqual({ kind: "album", title: "Glass Harbour" });
    expect(describeRoute({ view: "library", libraryBrowser: { tab: "works" } })).toEqual({ kind: "library", title: "Composers" });
    expect(describeRoute({ view: "collections", collectionId: "c1" }, id => (id === "c1" ? "Late night" : undefined))).toEqual({ kind: "playlist", title: "Late night" });
  });
  it("lists the current page first then nearest first, capped", () => {
    const stack: { view: string; query?: string }[] = Array.from({ length: 30 }, (_, i) => ({ view: "search", query: `q${i}` }));
    const list = historyEntries(stack, { view: "history" }, route => describeRoute(route));
    expect(list).toHaveLength(15);
    expect(list[0]).toMatchObject({ n: 0, current: true, kind: "history" });
    expect(list[1]).toMatchObject({ n: 1, title: 'Search "q29"' });
  });
  it("jumping n steps leaves the same stacks as n single steps", () => {
    const back = ["a", "b", "c", "d"], forward = ["x"];
    let b = [...back], f = [...forward], cur = "e";
    for (let i = 0; i < 3; i++) { const t = b[b.length - 1]!; b = b.slice(0, -1); f = [...f, cur]; cur = t; }
    const jump = jumpStacks("back", back, forward, "e", 3)!;
    expect(jump).toEqual({ target: cur, back: b, forward: f });
    const fwd = jumpStacks("forward", jump.back, jump.forward, jump.target, 3)!;
    expect(fwd.target).toBe("e");
    expect(fwd.back).toEqual(back);
    expect(jumpStacks("back", back, forward, "e", 9)).toBeNull();
  });
});

describe("usableTabStack", () => {
  const sub = (route: { sub: boolean }) => route.sub;
  it("drops a sub-page that has nothing behind it", () => {
    expect(usableTabStack({ route: { sub: true }, back: [] }, sub)).toBeNull();
  });
  it("keeps a first page, or a sub-page with its first page behind it, and tolerates no stack", () => {
    const first = { route: { sub: false }, back: [] }, deep = { route: { sub: true }, back: [{ sub: false }] };
    expect(usableTabStack(first, sub)).toBe(first);
    expect(usableTabStack(deep, sub)).toBe(deep);
    expect(usableTabStack(undefined, sub)).toBeNull();
  });
});
