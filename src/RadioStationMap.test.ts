// @vitest-environment jsdom
// @ts-expect-error Use Svelte's browser runtime because Vitest otherwise picks its server export.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import RadioStationMap from "./RadioStationMap.svelte";
import type { RadioStation } from "./RadioView.svelte";
import { mapPosition, worldView, type MapProjection, type MapView } from "./lib/radio-map";

let cleanup: (() => Promise<void>) | undefined;
afterEach(async () => {
  await cleanup?.();
  cleanup = undefined;
  vi.restoreAllMocks();
  vi.useRealTimers();
});

const station: RadioStation = {
  id: "sample-1", name: "Sample Station", sourceUrl: "", streamUrl: "", location: { longitude: 0, latitude: 0 },
};

async function show(projection: MapProjection = "globe", expanded = false, stations: RadioStation[] = [], zoom?: number) {
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  const view = { ...worldView, zoom: zoom ?? (projection === "map" ? 2 : 1) };
  const onView = vi.fn<(next: MapView) => void>();
  const onSelect = vi.fn<(id: string) => void>();
  const onPlay = vi.fn<(value: RadioStation) => void>();
  const onOpen = vi.fn<(value: RadioStation) => void>();
  const instance = mount(RadioStationMap, {
    target: document.body,
    props: { stations, sortedResults: stations, view, projection, expanded, selectedId: "", onSelect, onView, onOpen, onPlay },
  });
  cleanup = () => unmount(instance);
  const canvas = document.body.querySelector("canvas")!;
  const height = projection === "map" ? 100 : 200;
  vi.spyOn(canvas, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 0, 200, height));
  await tick();
  return { canvas, onView, onSelect, onPlay, onOpen, view };
}

function pointer(target: EventTarget, type: string, init: PointerEventInit = {}) {
  return target.dispatchEvent(new PointerEvent(type, {
    bubbles: true, cancelable: true, pointerType: "touch", pointerId: 1, isPrimary: true, ...init,
  }));
}

it.each(["globe", "map"] as const)("leaves a vertical touch swipe on the %s to native scrolling", async projection => {
  const { canvas, onView } = await show(projection);
  pointer(canvas, "pointerdown", { clientX: 80, clientY: 80 });
  expect(pointer(canvas, "pointermove", { clientX: 81, clientY: 74 })).toBe(true);
  expect(pointer(canvas, "pointermove", { clientX: 81.5, clientY: 50 })).toBe(true);
  expect(onView).not.toHaveBeenCalled();

  // Even if the finger turns before the browser cancels, this is still a scroll.
  pointer(canvas, "pointermove", { clientX: 120, clientY: 60 });
  pointer(canvas, "pointercancel");
  expect(onView).not.toHaveBeenCalled();
});

it.each(["globe", "map"] as const)("pans the %s in both axes after horizontal touch intent", async projection => {
  const { canvas, onView, view } = await show(projection);
  pointer(canvas, "pointerdown", { clientX: 60, clientY: 60 });
  pointer(canvas, "pointermove", { clientX: 66, clientY: 62 });
  expect(onView).not.toHaveBeenCalled();

  pointer(canvas, "pointermove", { clientX: 80, clientY: 68 });
  expect(onView).toHaveBeenCalledOnce();
  pointer(canvas, "pointermove", { clientX: 80, clientY: 96 });
  expect(onView).toHaveBeenLastCalledWith({
    x: expect.closeTo(0.5 - 0.1 / view.zoom),
    y: expect.closeTo(0.32),
    zoom: view.zoom,
  });
  pointer(canvas, "pointerup");
  pointer(canvas, "pointermove", { clientX: 120, clientY: 96 });
  expect(onView).toHaveBeenCalledTimes(2);
});

it.each(["mouse", "pen"] as const)("pans immediately during a vertical %s drag", async pointerType => {
  const { canvas, onView } = await show();
  pointer(canvas, "pointerdown", { pointerType, clientY: 10 });
  pointer(canvas, "pointermove", { pointerType, clientY: 14 });
  expect(onView).toHaveBeenCalledExactlyOnceWith({ x: 0.5, y: 0.48, zoom: 1 });
});

it.each(["pointercancel", "lostpointercapture"] as const)("ends a touch drag on %s", async end => {
  const { canvas, onView } = await show();
  pointer(canvas, "pointerdown");
  pointer(canvas, "pointermove", { clientX: 30 });
  pointer(canvas, end);
  pointer(canvas, "pointermove", { clientX: 40 });
  expect(onView).toHaveBeenCalledOnce();

  pointer(canvas, "pointerdown", { pointerId: 2 });
  pointer(canvas, "pointermove", { pointerId: 2, clientX: 30 });
  expect(onView).toHaveBeenCalledTimes(2);
});

it.each([false, true])("yields to a second touch outside the map (drag already moving: %s)", async moving => {
  const { canvas, onView } = await show();
  pointer(canvas, "pointerdown");
  if (moving) pointer(canvas, "pointermove", { clientX: 30 });
  pointer(document.body, "pointerdown", { pointerId: 2, isPrimary: false });
  pointer(canvas, "pointermove", { clientX: 40 });
  pointer(canvas, "pointerup");
  pointer(document.body, "pointerup", { pointerId: 2, isPrimary: false });
  expect(onView).toHaveBeenCalledTimes(moving ? 1 : 0);
});

it("ignores a nonprimary touch on the map", async () => {
  const { canvas, onView } = await show();
  pointer(canvas, "pointerdown", { isPrimary: false });
  pointer(canvas, "pointermove", { isPrimary: false, clientX: 30 });
  expect(onView).not.toHaveBeenCalled();
});


it.each(["globe", "map"] as const)("drags vertically in the expanded %s", async projection => {
  const { canvas, onView, view } = await show(projection, true);
  pointer(canvas, "pointerdown", { clientX: 80, clientY: 50 });
  pointer(canvas, "pointermove", { clientX: 80, clientY: 70 });
  expect(onView).toHaveBeenCalledExactlyOnceWith({ x: 0.5, y: 0.4, zoom: view.zoom });
});

it.each([
  { projection: "map", expanded: false, y: 50 },
  { projection: "map", expanded: true, y: 50 },
  { projection: "globe", expanded: false, y: 100 },
  { projection: "globe", expanded: true, y: 100 },
] as const)("pinches from unit zoom on $projection (expanded: $expanded)", async ({ projection, expanded, y }) => {
  const { canvas, onView } = await show(projection, expanded, [], 1);
  pointer(canvas, "pointerdown", { clientX: 80, clientY: y });
  pointer(canvas, "pointerdown", { clientX: 120, clientY: y, pointerId: 2, isPrimary: false });
  pointer(canvas, "pointermove", { clientX: 60, clientY: y });
  pointer(canvas, "pointermove", { clientX: 140, clientY: y, pointerId: 2, isPrimary: false });
  expect(onView).toHaveBeenLastCalledWith({ x: 0.5, y: 0.5, zoom: 2 });

  pointer(canvas, "pointerup", { clientX: 140, clientY: y, pointerId: 2, isPrimary: false });
  pointer(canvas, "pointermove", { clientX: 20, clientY: y });
  expect(onView).toHaveBeenCalledTimes(2);
  pointer(canvas, "pointerup", { clientX: 20, clientY: y });
  pointer(canvas, "pointerdown", { clientX: 80, clientY: y, pointerId: 3 });
  pointer(canvas, "pointerdown", { clientX: 120, clientY: y, pointerId: 4, isPrimary: false });
  pointer(canvas, "pointermove", { clientX: 140, clientY: y, pointerId: 4, isPrimary: false });
  expect(onView).toHaveBeenCalledTimes(3);
});

it("cancels a pinch when a third finger reaches the viewport", async () => {
  const { canvas, onView } = await show();
  pointer(canvas, "pointerdown", { clientX: 80 });
  pointer(canvas, "pointerdown", { clientX: 120, pointerId: 2, isPrimary: false });
  pointer(canvas, "pointerdown", { clientX: 140, pointerId: 3, isPrimary: false });
  pointer(canvas, "pointermove", { clientX: 60 });
  expect(onView).not.toHaveBeenCalled();
});

it("selects a single touching pin once and honors a keyboard click immediately", async () => {
  vi.useFakeTimers();
  const { onSelect, onPlay, onOpen } = await show("map", false, [station]);
  const pin = document.body.querySelector<HTMLButtonElement>(".map-pin")!;
  const at = { clientX: 100, clientY: 50 };
  pointer(pin, "pointerdown", at);
  pointer(pin, "pointerup", at);
  expect(pointer(pin, "click", { ...at, detail: 1 })).toBe(false);
  vi.runOnlyPendingTimers();
  expect(onSelect).toHaveBeenCalledExactlyOnceWith(station.id);
  pin.click();
  expect(onSelect).toHaveBeenCalledTimes(2);
  expect(onPlay).not.toHaveBeenCalled();
  expect(onOpen).not.toHaveBeenCalled();
});

it("uses the double tap location as the zoom anchor even when the first tap hits a pin", async () => {
  vi.useFakeTimers();
  const { canvas, onView, onSelect } = await show("map", false, [station], 1);
  const pin = document.body.querySelector<HTMLButtonElement>(".map-pin")!;
  const at = { clientX: 120, clientY: 60 };
  pointer(pin, "pointerdown", at);
  pointer(pin, "pointerup", at);
  pointer(canvas, "pointerdown", { ...at, pointerId: 2 });
  pointer(canvas, "pointerup", { ...at, pointerId: 2 });
  vi.runOnlyPendingTimers();
  expect(onView).toHaveBeenCalledOnce();
  const next = onView.mock.calls[0]![0];
  expect(next.zoom).toBe(2);
  expect(mapPosition({ x: 0.6, y: 0.6 }, next)).toEqual({ x: expect.closeTo(0.6), y: expect.closeTo(0.6) });
  expect(onSelect).not.toHaveBeenCalled();
});

it("ignores a two-finger tap on the pin and a Play button outside the map viewport", async () => {
  vi.useFakeTimers();
  const { onView, onSelect, onPlay } = await show("map", true, [station]);
  const pin = document.body.querySelector<HTMLButtonElement>(".map-pin")!;
  const play = document.body.querySelector<HTMLButtonElement>('[aria-label="Play Sample Station from map"]')!;
  const second = { clientX: 140, clientY: 320, pointerId: 2, isPrimary: false };
  pointer(pin, "pointerdown", { clientX: 100, clientY: 50 });
  pointer(play, "pointerdown", second);
  pointer(play, "pointerup", second);
  expect(pointer(play, "click", { ...second, detail: 1 })).toBe(false);
  pointer(pin, "pointerup", { clientX: 100, clientY: 50 });
  expect(pointer(pin, "click", { clientX: 100, clientY: 50, detail: 1 })).toBe(false);
  vi.runOnlyPendingTimers();
  expect(onView).not.toHaveBeenCalled();
  expect(onSelect).not.toHaveBeenCalled();
  expect(onPlay).not.toHaveBeenCalled();
  play.click();
  expect(onPlay).toHaveBeenCalledExactlyOnceWith(station);
});

it.each(["pointercancel", "lostpointercapture"] as const)("ends a pinch on %s without turning the remaining touch into a tap", async event => {
  vi.useFakeTimers();
  const { canvas, onView, onSelect } = await show("globe", false, [station]);
  const pin = document.body.querySelector<HTMLButtonElement>(".map-pin")!;
  const second = { clientX: 150, clientY: 100, pointerId: 2, isPrimary: false };
  pointer(pin, "pointerdown", { clientX: 100, clientY: 100 });
  pointer(canvas, "pointerdown", second);
  pointer(canvas, "pointermove", { ...second, clientX: 175 });
  expect(onView).toHaveBeenCalledOnce();
  pointer(canvas, event, second);
  pointer(pin, "pointermove", { clientX: 125, clientY: 100 });
  pointer(pin, "pointerup", { clientX: 100, clientY: 100 });
  vi.runOnlyPendingTimers();
  expect(onView).toHaveBeenCalledOnce();
  expect(onSelect).not.toHaveBeenCalled();
});

it("does not zoom or select from two stationary touches on a map pin", async () => {
  vi.useFakeTimers();
  const { onView, onSelect } = await show("map", false, [station], 1);
  const pin = document.body.querySelector<HTMLButtonElement>(".map-pin")!;
  const first = { clientX: 90, clientY: 50 };
  const second = { clientX: 110, clientY: 50, pointerId: 2, isPrimary: false };
  pointer(pin, "pointerdown", first);
  pointer(pin, "pointerdown", second);
  pointer(pin, "pointerup", second);
  pointer(pin, "pointerup", first);
  expect(pointer(pin, "click", { ...first, detail: 1 })).toBe(false);
  vi.runOnlyPendingTimers();
  expect(onView).not.toHaveBeenCalled();
  expect(onSelect).not.toHaveBeenCalled();
});

it("drops a pending pin tap when the map unmounts", async () => {
  vi.useFakeTimers();
  const { onSelect } = await show("globe", false, [station]);
  const pin = document.body.querySelector<HTMLButtonElement>(".map-pin")!;
  const at = { clientX: 100, clientY: 100 };
  pointer(pin, "pointerdown", at);
  pointer(pin, "pointerup", at);
  await cleanup?.();
  cleanup = undefined;
  vi.runOnlyPendingTimers();
  expect(onSelect).not.toHaveBeenCalled();
});

it.each(["globe", "map"] as const)("zooms the %s with the mouse wheel and lets the page scroll when it cannot", async projection => {
  const { canvas, onView, view } = await show(projection, false, [station], 1);
  const roll = (deltaY: number) => {
    const event = new WheelEvent("wheel", { bubbles: true, cancelable: true, deltaY, clientX: 100, clientY: 50 });
    canvas.dispatchEvent(event);
    return event.defaultPrevented;
  };
  expect(roll(120)).toBe(false);
  expect(onView).not.toHaveBeenCalled();
  expect(roll(-120)).toBe(true);
  expect(onView).toHaveBeenCalledOnce();
  expect(onView.mock.lastCall![0].zoom).toBeGreaterThan(view.zoom);
});
