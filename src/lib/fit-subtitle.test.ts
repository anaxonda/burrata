// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { fitSubtitle } from "./fit-subtitle";

// jsdom has no layout: each part reports the widths it would have, given what is still shown.
function line(widths: Record<string, (drop: string) => [shown: number, needed: number]>) {
  const node = document.createElement("div");
  for (const [name, size] of Object.entries(widths)) {
    const part = node.appendChild(document.createElement("span"));
    part.className = name;
    Object.defineProperty(part, "clientWidth", { get: () => size(node.dataset.drop ?? "")[0] });
    Object.defineProperty(part, "scrollWidth", { get: () => size(node.dataset.drop ?? "")[1] });
  }
  return node;
}
let resize = () => {};
vi.stubGlobal("ResizeObserver", class { constructor(run: () => void) { resize = run; } observe() {} disconnect() {} });
afterEach(() => { resize = () => {}; });
const fitted = (node: HTMLElement) => { fitSubtitle(node); resize(); return node.dataset.drop; };

describe("fitSubtitle", () => {
  it("keeps every part while the artist is whole and the rest are readable", () => {
    expect(fitted(line({ "row-artist": () => [90, 90], album: () => [80, 200], "row-meta": () => [70, 70] }))).toBeUndefined();
  });
  it("drops the album before the source", () => {
    expect(fitted(line({ "row-artist": drop => [drop ? 90 : 60, 90], album: () => [20, 200], "row-meta": () => [70, 70] }))).toBe("album");
  });
  it("drops the source too when the artist is still cut", () => {
    expect(fitted(line({ "row-artist": drop => [drop.includes("source") ? 90 : 60, 90], album: () => [20, 200], "row-meta": () => [70, 70] }))).toBe("album source");
  });
  it("drops the source on a row with no album", () => {
    expect(fitted(line({ "row-artist": () => [60, 90], "row-meta": () => [30, 70] }))).toBe("source");
  });
});
