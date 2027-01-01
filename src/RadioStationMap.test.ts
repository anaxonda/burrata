// @vitest-environment jsdom
// @ts-expect-error Use Svelte's browser runtime because Vitest otherwise picks its server export.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import RadioStationMap from "./RadioStationMap.svelte";
import { worldView, type MapProjection, type MapView } from "./lib/radio-map";

let cleanup: (() => Promise<void>) | undefined;
afterEach(async () => {
  await cleanup?.();
  cleanup = undefined;
  vi.restoreAllMocks();
});

async function show(projection: MapProjection = "globe") {
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  const view = { ...worldView, zoom: projection === "map" ? 2 : 1 };
  const onView = vi.fn<(next: MapView) => void>();
  const instance = mount(RadioStationMap, {
    target: document.body,
    props: { stations: [], sortedResults: [], view, projection, selectedId: "", onSelect: vi.fn(), onView, onOpen: vi.fn() },
  });
  cleanup = () => unmount(instance);
  const canvas = document.body.querySelector("canvas")!;
  Object.defineProperties(canvas, {
    clientWidth: { value: 200 },
    clientHeight: { value: projection === "map" ? 100 : 200 },
  });
  // Svelte attaches the canvas pointercancel listener after mounting.
  await tick();
  return { canvas, onView, view };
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
