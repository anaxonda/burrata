// @vitest-environment jsdom
// @ts-expect-error Exercise the same browser runtime as the app.
import { flushSync, mount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import ArtworkImage from "./ArtworkImage.svelte";

let target: HTMLElement | null = null;
afterEach(() => { target?.remove(); target = null; });
function render(props: Record<string, unknown>) {
  target = document.createElement("div");
  document.body.append(target);
  const component = mount(ArtworkImage, { target, props });
  flushSync();
  return { target, component };
}

describe("ArtworkImage generated cover", () => {
  it("draws a generated cover (not the note glyph) when there is no artwork", () => {
    const { target } = render({ urls: [], generated: { artist: "Aurora Vale", title: "Glass Harbour" } });
    const image = target.querySelector<HTMLImageElement>("img.generated-cover");
    expect(image?.src).toContain("data:image/svg+xml");
    expect(decodeURIComponent(image!.src)).toContain("Glass Harbour");
    expect(target.querySelector(".placeholder")).toBeNull();
  });
  it("keeps the note glyph when no identity is given", () => {
    const { target } = render({ urls: [] });
    expect(target.querySelector(".placeholder")?.getAttribute("data-icon")).toBe("music");
    expect(target.querySelector("img")).toBeNull();
  });
  it("prefers real artwork over the generated cover", () => {
    const { target } = render({ urls: ["https://example.test/a.jpg"], generated: { artist: "X", title: "Y" } });
    expect(target.querySelector("img.generated-cover")).toBeNull();
    expect(target.querySelector("img")?.getAttribute("src")).toBe("https://example.test/a.jpg");
  });
  it("uses the same colours for the same artist across titles", () => {
    const first = render({ urls: [], generated: { artist: "Same Artist", title: "One" } }).target.querySelector("img")!.src;
    const second = render({ urls: [], generated: { artist: "Same Artist", title: "Two" } }).target.querySelector("img")!.src;
    const stops = (url: string) => decodeURIComponent(url).match(/stop-color="(#[0-9a-f]{6})"/g);
    expect(stops(first)).toEqual(stops(second));
  });
  it("centres text for the record label", () => {
    const { target } = render({ urls: [], generated: { artist: "A", title: "B" }, label: true });
    expect(decodeURIComponent(target.querySelector("img")!.src)).toContain('text-anchor="middle"');
  });
});
