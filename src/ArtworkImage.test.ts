// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Svelte internal browser runtime.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import ArtworkImage from "./ArtworkImage.svelte";
let cleanup: (() => Promise<void>) | undefined;
afterEach(async () => { await cleanup?.(); document.body.innerHTML = ""; });

it("tries the alternate cover then replaces failed images with a placeholder", async () => {
  const instance = mount(ArtworkImage, {target:document.body,props:{urls:["https://coverartarchive.org/release/edition/front-250","https://coverartarchive.org/release-group/group/front-250"]}});
  cleanup = () => unmount(instance);
  await tick();
  expect(document.querySelector("img")?.src).toContain("/release/edition/");
  document.querySelector("img")!.dispatchEvent(new Event("error")); await tick();
  expect(document.querySelector("img")?.src).toContain("/release-group/group/");
  document.querySelector("img")!.dispatchEvent(new Event("error")); await tick();
  expect(document.querySelector("img")).toBeNull();
  expect(document.querySelector(".placeholder")?.getAttribute("data-icon")).toBe("music");
});

it("shows a placeholder when no image exists", async () => {
  const instance = mount(ArtworkImage, {target:document.body,props:{urls:[]}});
  cleanup = () => unmount(instance); await tick();
  expect(document.querySelector("img")).toBeNull();
  expect(document.querySelector(".placeholder")).not.toBeNull();
});

it("upgrades a low-resolution hero only after it loads and keeps the original if the upgrade fails", async () => {
  const NativeImage = globalThis.Image;
  class ProbeImage {
    naturalWidth = 1200;
    naturalHeight = 1200;
    onload: ((event: Event) => void) | null = null;
    onerror: ((event: Event) => void) | null = null;
    set src(_value: string) { queueMicrotask(() => this.onerror?.(new Event("error"))); }
  }
  globalThis.Image = ProbeImage as unknown as typeof Image;
  const instance = mount(ArtworkImage, {target:document.body,props:{
    urls:["https://coverartarchive.org/release/edition/front-250"],
    upgradeCandidates:[{url:"https://coverartarchive.org/release/edition/front-1200",width:1200,height:1200}],
  }});
  cleanup = () => { globalThis.Image = NativeImage; return unmount(instance); };
  await tick();
  const original = document.querySelector<HTMLImageElement>("img")!;
  Object.defineProperty(original, "naturalWidth", { configurable: true, value: 250 });
  original.dispatchEvent(new Event("load"));
  await new Promise(resolve => setTimeout(resolve, 0)); await tick();
  expect(document.querySelector<HTMLImageElement>("img")?.src).toContain("front-250");
});

it("shows a successfully loaded high-resolution candidate", async () => {
  const NativeImage = globalThis.Image;
  class ProbeImage {
    naturalWidth = 1200;
    naturalHeight = 1200;
    onload: ((event: Event) => void) | null = null;
    onerror: ((event: Event) => void) | null = null;
    set src(_value: string) { queueMicrotask(() => this.onload?.(new Event("load"))); }
  }
  globalThis.Image = ProbeImage as unknown as typeof Image;
  const instance = mount(ArtworkImage, {target:document.body,props:{
    urls:["https://coverartarchive.org/release/edition/front-250"],
    upgradeCandidates:[{url:"https://coverartarchive.org/release/edition/front-1200",width:1200,height:1200}],
  }});
  cleanup = () => { globalThis.Image = NativeImage; return unmount(instance); };
  await tick();
  const original = document.querySelector<HTMLImageElement>("img")!;
  Object.defineProperty(original, "naturalWidth", { configurable: true, value: 250 });
  original.dispatchEvent(new Event("load"));
  await new Promise(resolve => setTimeout(resolve, 0)); await tick();
  expect(document.querySelector<HTMLImageElement>("img")?.src).toContain("front-1200");
});

it("keeps a sharper mid-size cover when the full-size candidate fails", async () => {
  const thumbnail = "https://f4.bcbits.com/img/a2324687513_3.jpg";
  const medium = "https://f4.bcbits.com/img/a2324687513_5.jpg";
  const large = "https://f4.bcbits.com/img/a2324687513_10.jpg";
  const probes: string[] = [];
  class ProbeImage {
    naturalWidth = 700;
    naturalHeight = 700;
    onload: (() => void) | null = null;
    onerror: (() => void) | null = null;
    set src(url: string) {
      probes.push(url);
      queueMicrotask(() => url === large ? this.onerror?.() : this.onload?.());
    }
  }
  vi.stubGlobal("Image", ProbeImage);
  vi.stubGlobal("devicePixelRatio", 2);
  const instance = mount(ArtworkImage, { target: document.body, props: {
    urls: [thumbnail],
    upgradeCandidates: [{ url: medium, width: 700, height: 700 }, { url: large, width: 1200, height: 1200 }],
  } });
  cleanup = () => { vi.unstubAllGlobals(); return unmount(instance); };
  await tick();
  const original = document.querySelector<HTMLImageElement>("img")!;
  Object.defineProperty(original, "naturalWidth", { value: 100 });
  Object.defineProperty(original, "naturalHeight", { value: 100 });
  original.dispatchEvent(new Event("load"));
  await vi.waitFor(() => expect(document.querySelector("img")?.src).toBe(medium));
  expect(probes).toEqual([large, medium]);
});

it("skips a 120px placeholder to the next candidate only when rejectPlaceholder is set", async () => {
  const urls = ["https://i.ytimg.com/vi/x/maxresdefault.jpg", "https://i.ytimg.com/vi/x/hqdefault.jpg"];
  const load = async (width: number) => {
    const img = document.querySelector("img")!;
    Object.defineProperty(img, "naturalWidth", { value: width, configurable: true });
    Object.defineProperty(img, "naturalHeight", { value: width * 0.75, configurable: true });
    img.dispatchEvent(new Event("load")); await tick();
  };
  const instance = mount(ArtworkImage, {target:document.body,props:{urls,rejectPlaceholder:true}});
  cleanup = () => unmount(instance); await tick();
  await load(120);
  expect(document.querySelector("img")?.src).toContain("hqdefault");
  await load(120); // last candidate is kept even if small
  expect(document.querySelector("img")?.src).toContain("hqdefault");
  await cleanup(); document.body.innerHTML = "";
  const plain = mount(ArtworkImage, {target:document.body,props:{urls}});
  cleanup = () => unmount(plain); await tick();
  await load(120);
  expect(document.querySelector("img")?.src).toContain("maxresdefault");
});

it("fills the frame instead of shrinking a small source when fillFrame is set", async () => {
  const instance = mount(ArtworkImage, {target:document.body,props:{urls:["https://cdn-images.dzcdn.net/images/cover/x/250x250-000000-80-0-0.jpg"],fillFrame:true}});
  cleanup = () => unmount(instance); await tick();
  const img = document.querySelector<HTMLImageElement>("img:not(.artwork-ambient)")!;
  Object.defineProperty(img, "naturalWidth", { configurable: true, value: 250 });
  Object.defineProperty(img, "naturalHeight", { configurable: true, value: 250 });
  Object.defineProperty(img.parentElement!, "clientWidth", { configurable: true, value: 870 });
  img.dispatchEvent(new Event("load")); await tick();
  expect(img.classList.contains("fill-frame")).toBe(true);
  expect(img.classList.contains("small-source")).toBe(false);
  expect(img.getAttribute("style")).toBeNull();
});

it("still shrinks small sources without fillFrame", async () => {
  const instance = mount(ArtworkImage, {target:document.body,props:{urls:["https://x.test/fav.png"]}});
  cleanup = () => unmount(instance); await tick();
  const img = document.querySelector<HTMLImageElement>("img")!;
  Object.defineProperty(img, "naturalWidth", { configurable: true, value: 64 });
  Object.defineProperty(img, "naturalHeight", { configurable: true, value: 64 });
  Object.defineProperty(img.parentElement!, "clientWidth", { configurable: true, value: 870 });
  img.dispatchEvent(new Event("load")); await tick();
  expect(img.classList.contains("small-source")).toBe(true);
});
