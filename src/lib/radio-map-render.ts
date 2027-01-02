import land from "./radio-map-land.json";
import { globeTextureProjector, mapPosition, maxMapZoom, worldView, type MapView } from "./radio-map";

function landPath(context: CanvasRenderingContext2D, view: MapView, width: number, height: number) {
  context.beginPath();
  for (const polygon of land) {
    for (const ring of polygon) {
      for (let i = 0; i < ring.length; i += 2) {
        const { x, y } = mapPosition({ x: ring[i]! / 3600, y: ring[i + 1]! / 1800 }, view);
        if (i) context.lineTo(x * width, y * height);
        else context.moveTo(x * width, y * height);
      }
      context.closePath();
    }
  }
}

type Rgb = readonly [number, number, number];
/** A computed CSS colour ("rgb(…)" or "color(srgb …)") as 0–255 channels. */
function channels(value: string | undefined, fallback: Rgb): Rgb {
  const numbers = value?.match(/-?\d*\.?\d+(?:e-?\d+)?/g)?.map(Number);
  if (!value || !numbers || numbers.length < 3) return fallback;
  const scale = value.startsWith("color(") ? 255 : 1;
  return [numbers[0]! * scale, numbers[1]! * scale, numbers[2]! * scale];
}

/** The theme's map colours, as the canvas element resolves them (RadioStationMap.svelte); defaults outside a page. */
function mapColours(canvas: HTMLCanvasElement): { land: Rgb; coast: Rgb; water: Rgb } {
  const style = typeof Element === "function" && canvas instanceof Element ? getComputedStyle(canvas) : undefined;
  return { land: channels(style?.color, [89, 121, 105]), coast: channels(style?.borderTopColor, [117, 145, 131]), water: channels(style?.caretColor, [33, 67, 84]) };
}
const css = (colour: Rgb) => `rgb(${colour.map(Math.round).join(", ")})`;

/** The land around a view, kept while a finger or wheel moves the flat map: moving then only
 * copies this picture. Removing the map releases it. */
const pictures = new WeakMap<CanvasRenderingContext2D, { canvas: HTMLCanvasElement; view: MapView; key: string }>();
const margin = 0.25;

function paintLand(context: CanvasRenderingContext2D, view: MapView, width: number, height: number, colours: ReturnType<typeof mapColours>) {
  context.fillStyle = css(colours.land);
  context.strokeStyle = css(colours.coast);
  context.lineWidth = 0.75;
  landPath(context, view, width, height);
  context.fill("evenodd");
  context.stroke();
}

export function drawRadioMap(context: CanvasRenderingContext2D, view: MapView, moving = false) {
  const { width, height } = context.canvas;
  const colours = mapColours(context.canvas);
  context.clearRect(0, 0, width, height);
  if (!moving || typeof document === "undefined") {
    pictures.delete(context);
    paintLand(context, view, width, height, colours);
    return;
  }
  const key = `${width}x${height}/${css(colours.land)}/${css(colours.coast)}`;
  let picture = pictures.get(context);
  // Where the kept picture's corner belongs in the new view, and how large it is there.
  const place = (kept: MapView) => {
    const scale = view.zoom / kept.zoom;
    const corner = (from: number, to: number) => ((-margin - 0.5) / kept.zoom + from - to) * view.zoom + 0.5;
    return { x: corner(kept.x, view.x), y: corner(kept.y, view.y), size: scale * (1 + 2 * margin), scale };
  };
  let at = picture?.key === key ? place(picture.view) : undefined;
  if (!at || at.scale > 1.6 || at.scale < 0.7 || at.x > 0 || at.y > 0 || at.x + at.size < 1 || at.y + at.size < 1) {
    const canvas = picture?.canvas ?? surface(1, 1);
    canvas.width = Math.round(width * (1 + 2 * margin));
    canvas.height = Math.round(height * (1 + 2 * margin));
    const output = canvas.getContext("2d");
    if (!output) { paintLand(context, view, width, height, colours); return; }
    // The same view drawn one margin further out on every side.
    output.setTransform(1, 0, 0, 1, width * margin, height * margin);
    paintLand(output, view, width, height, colours);
    picture = { canvas, view, key };
    pictures.set(context, picture);
    at = place(view);
  }
  context.drawImage(picture!.canvas, at.x * width, at.y * height, at.size * width, at.size * height);
}

const textureWidth = 640, textureHeight = 320;
let landTexture: Uint8Array | undefined;
/** The globe's water-to-land ramp, per pair of theme colours (still and dragged frames, and one per zoom step). */
interface Ramp { still: Uint32Array; moving: Uint32Array; zoom: Uint32Array[] }
const ramps = new Map<string, Ramp>();
function rampFor(water: Rgb, land: Rgb): Ramp {
  const key = `${water}/${land}`;
  const known = ramps.get(key);
  if (known) return known;
  const still = new Uint32Array(256), moving = new Uint32Array(256);
  const colorBytes = new Uint8Array(still.buffer);
  for (let coverage = 0; coverage < still.length; coverage++) {
    const t = coverage / 255;
    const offset = coverage * 4;
    for (let channel = 0; channel < 3; channel++) colorBytes[offset + channel] = Math.round(water[channel]! + (land[channel]! - water[channel]!) * t);
    colorBytes[offset + 3] = 255;
  }
  moving.fill(still[0]!, 0, 128);
  moving.fill(still[255]!, 128);
  // A texture pixel spans more of the screen as the user zooms in. Narrow
  // the transition around half coverage so coastlines stay crisp at 2–8×.
  const zoom = Array.from({ length: maxMapZoom }, (_, index) => index === 0
    ? still
    : still.map((_, coverage) => {
      const level = Math.round((coverage - 127.5) * (index + 1) + 127.5);
      return still[Math.max(0, Math.min(255, level))]!;
    }));
  const ramp = { still, moving, zoom };
  ramps.set(key, ramp);
  return ramp;
}

function surface(width: number, height: number): HTMLCanvasElement {
  const canvas = document.createElement("canvas");
  canvas.width = width;
  canvas.height = height;
  return canvas;
}

interface GlobeFrame {
  canvas: HTMLCanvasElement;
  context: CanvasRenderingContext2D;
  image: ImageData;
  pixels: Uint32Array;
}

// Keep at most two reusable buffers for a mounted map. Removing the map
// releases both. Dragging uses fewer samples and ends with a detailed frame.
const frames = new WeakMap<CanvasRenderingContext2D, { moving?: GlobeFrame; still?: GlobeFrame }>();
function frameFor(context: CanvasRenderingContext2D, moving: boolean) {
  const cache = frames.get(context) ?? {};
  const key = moving ? "moving" : "still";
  const height = moving ? 120 : textureHeight;
  const width = Math.round(height * context.canvas.width / context.canvas.height);
  if (cache[key]?.canvas.width === width) return cache[key];
  const canvas = surface(width, height);
  const output = canvas.getContext("2d");
  if (!output) return;
  const image = output.createImageData(canvas.width, canvas.height);
  const frame = { canvas, context: output, image, pixels: new Uint32Array(image.data.buffer, image.data.byteOffset, image.data.length / 4) };
  cache[key] = frame;
  frames.set(context, cache);
  return frame;
}

// The texture stores Canvas coverage at texel centers. Longitude repeats
// across the date line, while the first and last latitude rows clamp.
function landCoverage(texture: Uint8Array, u: number, v: number) {
  const tx = u * textureWidth - 0.5, ty = v * textureHeight - 0.5;
  const x = Math.floor(tx), y = Math.floor(ty);
  const left = x < 0 ? textureWidth - 1 : x;
  const right = x + 1 === textureWidth ? 0 : x + 1;
  const top = Math.max(0, y) * textureWidth;
  const bottom = Math.min(textureHeight - 1, y + 1) * textureWidth;
  const tl = texture[top + left]!, tr = texture[top + right]!;
  const bl = texture[bottom + left]!, br = texture[bottom + right]!;
  if (tl === tr && tl === bl && tl === br) return tl;
  const dx = tx - x, dy = ty - y;
  const north = tl * (1 - dx) + tr * dx;
  const south = bl * (1 - dx) + br * dx;
  return Math.round(north * (1 - dy) + south * dy);
}

export function drawRadioGlobe(context: CanvasRenderingContext2D, view: MapView, moving = false) {
  if (!landTexture) {
    const map = surface(textureWidth, textureHeight).getContext("2d");
    if (!map) return;
    landPath(map, worldView, textureWidth, textureHeight);
    map.fill("evenodd");
    const data = map.getImageData(0, 0, textureWidth, textureHeight).data;
    landTexture = new Uint8Array(textureWidth * textureHeight);
    for (let i = 0; i < landTexture.length; i++) landTexture[i] = data[i * 4 + 3]!;
  }
  const frame = frameFor(context, moving);
  if (!frame) return;
  const { width, height } = frame.canvas;
  const { water, land: ground } = mapColours(context.canvas);
  const ramp = rampFor(water, ground);
  const radius = height / 2 * view.zoom;
  const project = globeTextureProjector(view);
  const source = { x: 0, y: 0 };
  // Destination coordinates also refer to pixel centers. Keep the nearest
  // neighbor drag loop separate so it does no interpolation or mode checks.
  const left = (1 - width) / 2, top = (height - 1) / 2;
  let pixel = 0;
  if (moving) {
    for (let y = 0; y < height; y++) {
      const v = (top - y) / radius;
      for (let x = 0; x < width; x++) {
        if (!project((left + x) / radius, v, source)) {
          frame.pixels[pixel++] = 0;
          continue;
        }
        const row = Math.min(textureHeight - 1, Math.floor(source.y * textureHeight));
        const column = Math.min(textureWidth - 1, Math.floor(source.x * textureWidth));
        frame.pixels[pixel++] = ramp.moving[landTexture[row * textureWidth + column]!]!;
      }
    }
  } else {
    const colors = ramp.zoom[Math.round(view.zoom) - 1] ?? ramp.still;
    for (let y = 0; y < height; y++) {
      const v = (top - y) / radius;
      for (let x = 0; x < width; x++) {
        frame.pixels[pixel++] = project((left + x) / radius, v, source)
          ? colors[landCoverage(landTexture, source.x, source.y)]!
          : 0;
      }
    }
  }
  frame.context.putImageData(frame.image, 0, 0);
  context.clearRect(0, 0, context.canvas.width, context.canvas.height);
  context.drawImage(frame.canvas, 0, 0, context.canvas.width, context.canvas.height);
}
