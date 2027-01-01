/**
 * The ambient backdrop's blur, baked into the bitmap once per cover. A CSS `filter: blur()` on the drifting layer (or on
 * the turning record) is applied again by the GPU on every composited frame; a picture that is already blurred is only moved.
 */
export interface SoftCover {
  /** Backdrop under the dark theme (blur, saturate 1.2). */
  dark: string;
  /** Backdrop under the light theme (blur, saturate 1.05, brightness 1.12). */
  light: string;
  /** Face of the record with the cover label: dim, muted and blurred. */
  record: string;
  /** Mean colour of the part of the backdrop that ends up at the bottom of the screen (the page behind it takes it, lib/page-tone.ts). */
  floor: { dark: [number, number, number]; light: [number, number, number] };
}

export const SOFT_SIZE = 96;
/** The former CSS blur(36px) on a ~945 px box, in SOFT_SIZE pixels. */
export const BACKDROP_SIGMA = 3.7;
/** The former CSS blur(16px) on a ~340 px record face, in SOFT_SIZE pixels. */
export const RECORD_SIGMA = 4.5;

/** Gaussian blur of RGBA pixels with clamped edges (the same on every engine; canvas `filter` is missing on some). */
export function blurPixels(data: Uint8ClampedArray, width: number, height: number, sigma: number): Uint8ClampedArray {
  const radius = Math.ceil(sigma * 2.5);
  const weights = Array.from({ length: radius * 2 + 1 }, (_, i) => Math.exp(-((i - radius) ** 2) / (2 * sigma * sigma)));
  const total = weights.reduce((a, b) => a + b, 0);
  const pass = (from: Float32Array, horizontal: boolean) => {
    const to = new Float32Array(from.length);
    for (let y = 0; y < height; y++) for (let x = 0; x < width; x++) for (let c = 0; c < 4; c++) {
      let sum = 0;
      for (let k = -radius; k <= radius; k++) {
        const sx = horizontal ? Math.min(width - 1, Math.max(0, x + k)) : x;
        const sy = horizontal ? y : Math.min(height - 1, Math.max(0, y + k));
        sum += from[(sy * width + sx) * 4 + c]! * weights[k + radius]!;
      }
      to[(y * width + x) * 4 + c] = sum / total;
    }
    return to;
  };
  return new Uint8ClampedArray(pass(pass(Float32Array.from(data), true), false));
}

/** CSS `saturate()` followed by `brightness()`, on pixels. */
export function toneAdjust(data: Uint8ClampedArray, saturate: number, brightness: number): Uint8ClampedArray {
  const out = new Uint8ClampedArray(data), s = saturate;
  for (let i = 0; i + 3 < data.length; i += 4) {
    const r = data[i]!, g = data[i + 1]!, b = data[i + 2]!;
    out[i] = ((0.213 + 0.787 * s) * r + (0.715 - 0.715 * s) * g + (0.072 - 0.072 * s) * b) * brightness;
    out[i + 1] = ((0.213 - 0.213 * s) * r + (0.715 + 0.285 * s) * g + (0.072 - 0.072 * s) * b) * brightness;
    out[i + 2] = ((0.213 - 0.213 * s) * r + (0.715 - 0.715 * s) * g + (0.072 + 0.928 * s) * b) * brightness;
  }
  return out;
}

const cache = new Map<string, Promise<SoftCover | null>>();

/** The strip of the (square, centred) backdrop that a portrait screen shows along its bottom edge. */
export function floorColour(data: ArrayLike<number>, width: number, height: number): [number, number, number] {
  const sum: [number, number, number] = [0, 0, 0];
  let n = 0;
  for (let y = Math.floor(height * 0.75); y < Math.ceil(height * 0.9); y++) for (let x = Math.floor(width * 0.3); x < Math.ceil(width * 0.7); x++, n++) {
    for (let c = 0; c < 3; c++) sum[c] += data[(y * width + x) * 4 + c]!;
  }
  return sum.map(v => Math.round(v / n)) as [number, number, number];
}

/** Create the two ambient layers without filtering the original cover or the record label. */
export function backdropPixels(source: Uint8ClampedArray, width: number, height: number, monochrome: boolean) {
  const blurred = blurPixels(source, width, height, BACKDROP_SIGMA);
  return {
    dark: toneAdjust(blurred, monochrome ? 0 : 1.2, 1),
    light: toneAdjust(blurred, monochrome ? 0 : 1.05, 1.12),
  };
}

/** Bake the decorative vinyl face behind the cover label. */
export function recordFacePixels(source: Uint8ClampedArray, width: number, height: number, monochrome = false) {
  return toneAdjust(blurPixels(source, width, height, RECORD_SIGMA), monochrome ? 0 : 0.6, 0.34);
}

/** `tiny` is the palette's small picture of the cover (a data URL). Null where no canvas is available. */
export function loadSoftCover(tiny: string, monochrome = false): Promise<SoftCover | null> {
  const key = monochrome ? "grey:" + tiny : tiny;
  const hit = cache.get(key);
  if (hit) return hit;
  const promise = new Promise<SoftCover | null>(resolve => {
    const img = new Image();
    img.onload = () => {
      try {
        const canvas = document.createElement("canvas");
        canvas.width = canvas.height = SOFT_SIZE;
        const ctx = canvas.getContext("2d", { willReadFrequently: true });
        if (!ctx) return resolve(null);
        ctx.drawImage(img, 0, 0, SOFT_SIZE, SOFT_SIZE);
        const source = ctx.getImageData(0, 0, SOFT_SIZE, SOFT_SIZE);
        const bake = (pixels: Uint8ClampedArray) => {
          const out = ctx.createImageData(SOFT_SIZE, SOFT_SIZE);
          out.data.set(pixels);
          ctx.putImageData(out, 0, 0);
          return { url: canvas.toDataURL("image/png"), floor: floorColour(out.data, SOFT_SIZE, SOFT_SIZE) };
        };
        const ambient = backdropPixels(source.data, SOFT_SIZE, SOFT_SIZE, monochrome);
        const dark = bake(ambient.dark), light = bake(ambient.light);
        const record = bake(recordFacePixels(source.data, SOFT_SIZE, SOFT_SIZE, monochrome));
        resolve({ dark: dark.url, light: light.url, record: record.url, floor: { dark: dark.floor, light: light.floor } });
      } catch { resolve(null); }
    };
    img.onerror = () => resolve(null);
    img.src = tiny;
  });
  if (cache.size >= 24) cache.delete(cache.keys().next().value!);
  cache.set(key, promise);
  return promise;
}
