// @vitest-environment jsdom
// @ts-expect-error Use Svelte's browser runtime.
import { mount, unmount, tick } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
import { createClassComponent } from "svelte/legacy";
import SeekSlider from "./SeekSlider.svelte";
import { windowIdle } from "./lib/window-idle.svelte";
// @ts-expect-error Node types are outside the app tsconfig.
import { readFileSync } from "node:fs";
import * as phone from "./lib/phone.svelte";
// @ts-expect-error Use Svelte browser runtime for lifecycle hooks.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
let instance: ReturnType<typeof mount>;
afterEach(async () => { if (instance) await unmount(instance); document.body.innerHTML = ""; vi.useRealTimers(); });
function render() {
  const onSeek = vi.fn();
  instance = mount(SeekSlider, {target:document.body,props:{position:0,duration:100,disabled:false,onSeek}});
  const input = document.querySelector("input")!;
  input.setPointerCapture = vi.fn();
  return {input,onSeek};
}
it("commits only the final pointer target", async () => {
  const {input,onSeek} = render();
  input.dispatchEvent(new Event("pointerdown", {bubbles:true}));
  for (const value of [10,20,30]) { input.value=String(value); input.dispatchEvent(new Event("input", {bubbles:true})); await tick(); }
  expect(onSeek).not.toHaveBeenCalled();
  input.dispatchEvent(new Event("pointerup", {bubbles:true}));
  expect(onSeek).toHaveBeenCalledExactlyOnceWith(30);
});
it("while dragging shows a bubble with the target time and current to target, and seeks once on release", async () => {
  const {input,onSeek} = render();
  expect(document.querySelector("[data-testid=seek-drag-bubble]")).toBeNull();
  input.dispatchEvent(new Event("pointerdown", {bubbles:true}));
  input.value="75"; input.dispatchEvent(new Event("input", {bubbles:true})); await tick();
  const bubble = document.querySelector("[data-testid=seek-drag-bubble]")!;
  expect(bubble.querySelector("strong")?.textContent).toBe("1:15");
  expect(bubble.querySelector("small")?.textContent).toBe("0:00 → 1:15 · +1:15");
  input.value="30"; input.dispatchEvent(new Event("input", {bubbles:true})); await tick();
  expect(document.querySelector("[data-testid=seek-drag-bubble] strong")?.textContent).toBe("0:30");
  expect(onSeek).not.toHaveBeenCalled();
  input.dispatchEvent(new Event("pointerup", {bubbles:true})); await tick();
  expect(onSeek).toHaveBeenCalledExactlyOnceWith(30);
  expect(document.querySelector("[data-testid=seek-drag-bubble]")).toBeNull();
});
it("shows the hovered time without changing playback", async () => {
  const {input,onSeek} = render();
  vi.spyOn(input, "getBoundingClientRect").mockReturnValue({left:10,width:200} as DOMRect);
  input.dispatchEvent(new MouseEvent("pointermove", {bubbles:true,clientX:160}));
  await tick();
  expect(document.querySelector(".seek-hover-time")?.textContent).toBe("1:15");
  expect(onSeek).not.toHaveBeenCalled();
  input.dispatchEvent(new MouseEvent("pointerleave", {bubbles:true}));
  await tick();
  expect(document.querySelector(".seek-hover-time")).toBeNull();
});
it("commits the current drag target if pointer capture is unexpectedly lost", async () => {
  const {input,onSeek} = render();
  input.dispatchEvent(new Event("pointerdown", {bubbles:true}));
  input.value = "42";
  input.dispatchEvent(new Event("input", {bubbles:true}));
  await tick();
  input.dispatchEvent(new Event("lostpointercapture", {bubbles:true}));
  expect(onSeek).toHaveBeenCalledExactlyOnceWith(42);
});
it("never takes DOM pointer capture on the native range input (it freezes the WebKit thumb drag)", async () => {
  const {input,onSeek} = render();
  input.dispatchEvent(new Event("pointerdown", {bubbles:true}));
  expect(input.setPointerCapture).not.toHaveBeenCalled();
  for (const value of [10,40,75]) { input.value=String(value); input.dispatchEvent(new Event("input", {bubbles:true})); await tick(); }
  expect(onSeek).not.toHaveBeenCalled();
  input.dispatchEvent(new Event("pointerup", {bubbles:true}));
  expect(onSeek).toHaveBeenCalledExactlyOnceWith(75);
});
it("ends a drag released outside the bar at the last dragged value", async () => {
  const {input,onSeek} = render();
  input.dispatchEvent(new Event("pointerdown", {bubbles:true}));
  input.value = "60"; input.dispatchEvent(new Event("input", {bubbles:true}));
  await tick();
  window.dispatchEvent(new Event("pointerup"));
  window.dispatchEvent(new Event("pointerup"));
  expect(onSeek).toHaveBeenCalledExactlyOnceWith(60);
});
it("debounces keyboard scrubbing and cancels pending work on destruction", async () => {
  vi.useFakeTimers();
  const {input,onSeek} = render();
  for (const value of [10,20,30]) { input.value=String(value); input.dispatchEvent(new Event("input", {bubbles:true})); await tick(); vi.advanceTimersByTime(100); }
  expect(onSeek).not.toHaveBeenCalled();
  vi.advanceTimersByTime(50);
  expect(onSeek).toHaveBeenCalledExactlyOnceWith(30);
  input.value="40"; input.dispatchEvent(new Event("input", {bubbles:true}));
  await unmount(instance); instance=undefined as unknown as typeof instance;
  vi.advanceTimersByTime(200);
  expect(onSeek).toHaveBeenCalledTimes(1);
});

it.each(["keyboard", "pointer"])("discards a pending %s seek when the queue occurrence changes", async mode => {
  vi.useFakeTimers();
  const onSeek = vi.fn();
  const slider = createClassComponent({ component: SeekSlider, target: document.body, props: {
    position: 4, duration: 100, disabled: false, seekIdentity: "first-entry", onSeek,
  } });
  try {
    await tick();
    const input = document.querySelector("input")!;
    input.setPointerCapture = vi.fn();
    if (mode === "pointer") input.dispatchEvent(new Event("pointerdown", { bubbles: true }));
    input.value = "90";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    vi.advanceTimersByTime(50);
    slider.$set({ seekIdentity: "second-entry", position: 2 });
    await tick();
    expect(input.value).toBe("2");
    if (mode === "pointer") {
      input.value = "91";
      input.dispatchEvent(new Event("input", { bubbles: true }));
      input.dispatchEvent(new Event("pointerup", { bubbles: true }));
    }
    vi.advanceTimersByTime(150);
    expect(onSeek).not.toHaveBeenCalled();

    input.value = "13";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    vi.advanceTimersByTime(150);
    expect(onSeek).toHaveBeenCalledExactlyOnceWith(13);
  } finally {
    slider.$destroy();
  }
});

it("runs on between playback reports without redrawing between two of them, without issuing seeks or a frame loop", async () => {
  vi.useFakeTimers();
  const frame = vi.spyOn(globalThis, "requestAnimationFrame");
  const onSeek = vi.fn();
  try {
    instance = mount(SeekSlider, { target: document.body, props: { position: 10, duration: 200, playing: true, disabled: false, onSeek } });
    await tick();
    const value = () => Number(document.querySelector("input")!.value);
    vi.advanceTimersByTime(260); await tick();
    expect(value()).toBe(10);
    vi.advanceTimersByTime(40); await tick();
    expect(value()).toBeCloseTo(10.3);
    // Reports stopped: it runs on for one second at most, then no timer is left.
    vi.advanceTimersByTime(5000); await tick();
    expect(value()).toBe(11);
    expect(vi.getTimerCount()).toBe(0);
    expect(frame).not.toHaveBeenCalled();
    expect(onSeek).not.toHaveBeenCalled();
  } finally { await unmount(instance); instance = undefined as never; frame.mockRestore(); vi.useRealTimers(); }
});
it.each([[320, 568], [390, 844]])("keeps pins below the panel on a %i×%i phone", async (width, height) => {
  // jsdom does not evaluate media queries. Apply the portrait rules to the real slider.
  const style = document.createElement("style");
  const phoneCss: string = readFileSync("src/phone-layout.css", "utf8");
  style.textContent = phoneCss.split("\n").filter(line => line.includes(".np-expanded > footer.player") && line.includes(".bookmark-")).join("\n");
  document.body.append(style);
  const shell = document.createElement("div");
  shell.className = "app-shell phone phone-np np-expanded" + (width <= 340 ? " phone-small" : "");
  shell.style.cssText = `width: ${width}px; height: ${height}px`;
  shell.innerHTML = '<footer class="player"><div class="player-scrubber"></div></footer>';
  document.body.append(shell);
  const mobile = vi.spyOn(phone, "isPhone").mockReturnValue(true);
  const lane = vi.spyOn(Element.prototype, "clientWidth", "get").mockReturnValue(width - 100);
  try {
    const bookmarks = [10, 11, 80].map(t => ({ id: String(t), positionSeconds: t, name: "Pin", note: "" }));
    instance = mount(SeekSlider, { target: shell.querySelector(".player-scrubber")!, props: { position: 0, duration: 100, disabled: false, onSeek: vi.fn(), bookmarks } });
    await tick();
    const pins = shell.querySelectorAll(".bookmark-marker");
    expect(pins).toHaveLength(2);
    for (const pin of pins) {
      const top = parseFloat(getComputedStyle(pin).top);
      expect(top).toBeGreaterThanOrEqual(0);
      expect(top + (pin.classList.contains("bookmark-cluster") ? 16 : 9)).toBeLessThanOrEqual(22);
    }
  } finally { mobile.mockRestore(); lane.mockRestore(); }
});

it("offers a bookmark at the right-clicked time and seeks from bookmark markers", async () => {
  const onSeek = vi.fn(), onBookmarkRequest = vi.fn();
  const bookmark = { id: "b1", positionSeconds: 40, name: "Drop", note: "big one" };
  instance = mount(SeekSlider, {target:document.body,props:{position:0,duration:100,disabled:false,onSeek,bookmarks:[bookmark],onBookmarkRequest}});
  await tick();
  const input = document.querySelector<HTMLInputElement>("input.seek")!;
  vi.spyOn(input, "getBoundingClientRect").mockReturnValue({left:0,width:200} as DOMRect);
  const menu = new MouseEvent("contextmenu", {bubbles:true,cancelable:true,clientX:50,clientY:5});
  input.dispatchEvent(menu);
  expect(menu.defaultPrevented).toBe(true);
  expect(onBookmarkRequest).toHaveBeenCalledWith({kind:"add",positionSeconds:25,anchor:{x:50,y:5}});
  const marker = document.querySelector<HTMLButtonElement>(".bookmark-marker")!;
  expect(marker.getAttribute("aria-label")).toBe("Bookmark Drop at 0:40");
  expect(marker.title).toContain("big one");
  marker.click();
  expect(onSeek).toHaveBeenCalledExactlyOnceWith(40);
  marker.dispatchEvent(new MouseEvent("contextmenu", {bubbles:true,cancelable:true,clientX:80,clientY:6}));
  expect(onBookmarkRequest).toHaveBeenLastCalledWith({kind:"bookmark",bookmark,anchor:{x:80,y:6}});
});
it("keeps the browser context menu when bookmarks are unavailable", async () => {
  const {input} = render();
  const menu = new MouseEvent("contextmenu", {bubbles:true,cancelable:true,clientX:50});
  input.dispatchEvent(menu);
  expect(menu.defaultPrevented).toBe(false);
  expect(document.querySelector(".bookmark-marker")).toBeNull();
});
it("ends the drag when the pointer is released outside the element", async () => {
  const {input,onSeek} = render();
  input.dispatchEvent(new Event("pointerdown", {bubbles:true}));
  input.value = "55"; input.dispatchEvent(new Event("input", {bubbles:true})); await tick();
  window.dispatchEvent(new Event("pointerup"));
  expect(onSeek).toHaveBeenCalledExactlyOnceWith(55);
  window.dispatchEvent(new Event("pointerup"));
  expect(onSeek).toHaveBeenCalledTimes(1);
  // later pointer movement no longer drags
  input.value = "70"; input.dispatchEvent(new Event("input", {bubbles:true})); await tick();
  expect(onSeek).toHaveBeenCalledTimes(1);
});
it("ends the drag on window blur but not on a buttonless pointermove", async () => {
  let {input,onSeek} = render();
  input.dispatchEvent(new Event("pointerdown", {bubbles:true}));
  input.value = "12"; input.dispatchEvent(new Event("input", {bubbles:true})); await tick();
  window.dispatchEvent(new Event("blur"));
  expect(onSeek).toHaveBeenCalledExactlyOnceWith(12);
  await unmount(instance); document.body.innerHTML = "";
  ({input,onSeek} = render());
  input.dispatchEvent(new Event("pointerdown", {bubbles:true}));
  input.value = "33"; input.dispatchEvent(new Event("input", {bubbles:true})); await tick();
  // WebKitGTK reports buttons:0 on pointermove while a native range slider is
  // being dragged, so a buttonless move must NOT end the drag.
  document.body.dispatchEvent(new MouseEvent("pointermove", {bubbles:true,buttons:0}));
  expect(onSeek).not.toHaveBeenCalled();
  window.dispatchEvent(new Event("pointerup"));
  expect(onSeek).toHaveBeenCalledExactlyOnceWith(33);
});
it("cancels the drag on window pointercancel", async () => {
  const {input,onSeek} = render();
  input.dispatchEvent(new Event("pointerdown", {bubbles:true}));
  input.value = "44"; input.dispatchEvent(new Event("input", {bubbles:true})); await tick();
  window.dispatchEvent(new Event("pointercancel"));
  window.dispatchEvent(new Event("pointerup"));
  expect(onSeek).not.toHaveBeenCalled();
});

function pointerEvent(type: string, pointerId: number, isPrimary = true) {
  return Object.assign(new Event(type, { bubbles: true, cancelable: true }), { pointerId, isPrimary });
}

it("ignores other pointers including their cancel, lost capture and release", () => {
  const { input, onSeek } = render();
  const secondary = pointerEvent("pointerdown", 2, false);
  input.dispatchEvent(secondary);
  expect(secondary.defaultPrevented).toBe(true);
  input.dispatchEvent(pointerEvent("pointerdown", 1));
  input.value = "37";
  input.dispatchEvent(new Event("input", { bubbles: true }));
  for (const type of ["pointerdown", "pointercancel", "lostpointercapture", "pointerup"]) {
    input.dispatchEvent(pointerEvent(type, 2));
  }
  expect(onSeek).not.toHaveBeenCalled();
  window.dispatchEvent(pointerEvent("pointerup", 1));
  expect(onSeek).toHaveBeenCalledExactlyOnceWith(37);
});

it.each(["disable", "replace"])("recovers keyboard seeking after %s with a lost release", async mode => {
  vi.useFakeTimers();
  const onSeek = vi.fn();
  const slider = createClassComponent({ component: SeekSlider, target: document.body, props: {
    position: 4, duration: 100, disabled: false, seekIdentity: "first", onSeek,
  } });
  try {
    await tick();
    const input = document.querySelector("input")!;
    input.dispatchEvent(pointerEvent("pointerdown", 4));
    input.value = "70";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    slider.$set(mode === "disable" ? { disabled: true } : { seekIdentity: "second" });
    await tick();
    slider.$set({ disabled: false });
    await tick();
    input.dispatchEvent(pointerEvent("pointerup", 5));
    input.value = "80";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    vi.advanceTimersByTime(200);
    expect(onSeek).not.toHaveBeenCalled();
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
    input.value = "5";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    vi.advanceTimersByTime(150);
    expect(onSeek).toHaveBeenCalledExactlyOnceWith(5);
  } finally { slider.$destroy(); }
});

it("shows whole seconds while the window is idle", async () => {
  instance = mount(SeekSlider, { target: document.body, props: { position: 12.25, duration: 100, disabled: false, onSeek: vi.fn() } });
  const input = document.querySelector("input")!;
  await tick();
  expect(input.value).toBe("12.25");
  try {
    windowIdle.idle = true; await tick();
    expect(input.value).toBe("12");
  } finally { windowIdle.idle = false; }
  await tick();
  expect(input.value).toBe("12.25");
});
