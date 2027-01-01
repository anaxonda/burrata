import { afterEach, expect, it, vi } from "vitest";
import { drawRadioGlobe } from "./radio-map-render";
import { worldView } from "./radio-map";

afterEach(() => vi.unstubAllGlobals());

it("reuses globe buffers and restores centered, antialiased land after a drag", () => {
  const allocations: number[] = [];
  const frames: ImageData[] = [];
  const raster = {
    beginPath() {}, lineTo() {}, moveTo() {}, closePath() {}, fill() {},
    getImageData(_x: number, _y: number, w: number, h: number) {
      const data = new Uint8ClampedArray(w * h * 4);
      for (let y = 0; y < h; y++) {
        data[(y * w + w / 2) * 4 + 3] = 128;
        data[(y * w + w - 1) * 4 + 3] = 255;
      }
      return { data };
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
  const rgba = (frame: ImageData, x: number, y: number) => {
    const offset = (y * frame.width + x) * 4;
    return [...frame.data.slice(offset, offset + 4)];
  };
  expect(rgba(frames[3]!, 319, 160)).toEqual([38, 72, 86, 255]);
  expect(rgba(frames[3]!, 320, 160)).toEqual([56, 89, 93, 255]);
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
  expect(rgba(square, 159, 160)).toEqual([38, 72, 86, 255]);
  expect(rgba(square, 160, 160)).toEqual([56, 89, 93, 255]);
  expect(rgba(frames[5]!, 59, 60)).toEqual([33, 67, 84, 255]);
  expect(rgba(frames[5]!, 60, 60)).toEqual([89, 121, 105, 255]);

  drawRadioGlobe(display, { ...worldView, x: 0 });
  expect(rgba(square, 159, 160)).toEqual([79, 111, 101, 255]);
  expect(rgba(square, 160, 160)).toEqual([43, 77, 88, 255]);
  drawRadioGlobe(display, { ...worldView, x: 0, zoom: 4 });
  expect(rgba(square, 158, 160)).toEqual([89, 121, 105, 255]);
  expect(rgba(square, 161, 160)).toEqual([33, 67, 84, 255]);
  expect(rgba(square, 159, 160)[0]).toBeGreaterThan(rgba(square, 160, 160)[0]!);
  expect(allocations).toEqual([640, 240, 320, 120]);
});
