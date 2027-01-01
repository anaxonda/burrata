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

export function drawRadioMap(context: CanvasRenderingContext2D, view: MapView) {
  const { width, height } = context.canvas;
  context.clearRect(0, 0, width, height);
  context.fillStyle = "#547263";
  context.strokeStyle = "#759183";
  context.lineWidth = 0.75;
  landPath(context, view, width, height);
  context.fill("evenodd");
  context.stroke();
}

const textureWidth = 640, textureHeight = 320;
let landTexture: Uint8Array | undefined;
const stillColors = new Uint32Array(256);
const movingColors = new Uint32Array(256);
const colorBytes = new Uint8Array(stillColors.buffer);
for (let coverage = 0; coverage < stillColors.length; coverage++) {
  const t = coverage / 255;
  const offset = coverage * 4;
  colorBytes[offset] = Math.round(33 + (89 - 33) * t);
  colorBytes[offset + 1] = Math.round(67 + (121 - 67) * t);
  colorBytes[offset + 2] = Math.round(84 + (105 - 84) * t);
  colorBytes[offset + 3] = 255;
}
movingColors.fill(stillColors[0]!, 0, 128);
movingColors.fill(stillColors[255]!, 128);
// A texture pixel spans more of the screen as the user zooms in. Narrow
// the transition around half coverage so coastlines stay crisp at 2–8×.
const zoomColors = Array.from({ length: maxMapZoom }, (_, index) => index === 0
  ? stillColors
  : stillColors.map((_, coverage) => {
    const level = Math.round((coverage - 127.5) * (index + 1) + 127.5);
    return stillColors[Math.max(0, Math.min(255, level))]!;
  }));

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
        frame.pixels[pixel++] = movingColors[landTexture[row * textureWidth + column]!]!;
      }
    }
  } else {
    const colors = zoomColors[Math.round(view.zoom) - 1] ?? stillColors;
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
