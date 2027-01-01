import { afterEach, expect, it, vi } from "vitest";
import { drawRadioGlobe } from "./radio-map-render";
import { worldView } from "./radio-map";

afterEach(() => vi.unstubAllGlobals());

it("reuses both frame sizes, clears the former zoom and restores detail after a drag", () => {
  const allocations: number[] = [];
  const frames: ImageData[] = [];
  const raster = {
    beginPath() {}, lineTo() {}, moveTo() {}, closePath() {}, fill() {},
    getImageData(_x: number, _y: number, w: number, h: number) {
      return { data: new Uint8ClampedArray(w * h * 4) };
    },
    createImageData(width: number, height: number) {
      allocations.push(width);
      return { data: new Uint8ClampedArray(width * height * 4), width, height };
    },
    putImageData(image: ImageData) { frames.push(image); },
  };
  vi.stubGlobal("document", { createElement: () => ({ getContext: () => raster }) });
  const display = { canvas: { width: 1200, height: 600 }, clearRect() {}, drawImage() {} } as unknown as CanvasRenderingContext2D;
  drawRadioGlobe(display, { ...worldView, zoom: 4 });
  expect(frames[0]?.data[3]).toBe(255);
  drawRadioGlobe(display, worldView, true);
  drawRadioGlobe(display, { ...worldView, x: .9 }, true);
  drawRadioGlobe(display, worldView);
  expect(frames[0]).toBe(frames[3]);
  expect(frames[1]).toBe(frames[2]);
  expect(allocations).toEqual([640, 240]);
  expect(frames[3]?.data[3]).toBe(0);
  const center = (160 * 640 + 320) * 4;
  expect([...frames[3]!.data.slice(center, center + 4)]).toEqual([24, 52, 68, 255]);
  display.canvas.width = 600;
  drawRadioGlobe(display, worldView);
  drawRadioGlobe(display, worldView, true);
  drawRadioGlobe(display, worldView);
  expect(allocations).toEqual([640, 240, 320, 120]);
  expect(frames[4]).toBe(frames[6]);
  const square = frames[4]!;
  expect(square.width).toBe(square.height);
  const at = (x: number, y: number) => square.data[(y * square.width + x) * 4 + 3];
  expect(at(160, 0)).toBe(255);
  expect(at(0, 160)).toBe(255);
  expect(at(0, 0)).toBe(0);
});
