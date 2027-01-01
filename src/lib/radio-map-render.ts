import land from "./radio-map-land.json";
import { globeTextureProjector, mapPosition, worldView, type MapView } from "./radio-map";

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
const colors = new Uint32Array(Uint8Array.of(24, 52, 68, 255, 89, 121, 105, 255).buffer);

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

export function drawRadioGlobe(context: CanvasRenderingContext2D, view: MapView, moving = false) {
  if (!landTexture) {
    const map = surface(textureWidth, textureHeight).getContext("2d");
    if (!map) return;
    landPath(map, worldView, textureWidth, textureHeight);
    map.fill("evenodd");
    const data = map.getImageData(0, 0, textureWidth, textureHeight).data;
    landTexture = new Uint8Array(textureWidth * textureHeight);
    for (let i = 0; i < landTexture.length; i++) landTexture[i] = data[i * 4 + 3]! >= 128 ? 1 : 0;
  }
  const frame = frameFor(context, moving);
  if (!frame) return;
  const { width, height } = frame.canvas;
  const radius = height / 2 * view.zoom;
  const project = globeTextureProjector(view);
  const source = { x: 0, y: 0 };
  let pixel = 0;
  for (let y = 0; y < height; y++) {
    const v = (height / 2 - y) / radius;
    for (let x = 0; x < width; x++) {
      if (!project((x - width / 2) / radius, v, source)) {
        frame.pixels[pixel++] = 0;
        continue;
      }
      const row = Math.min(textureHeight - 1, Math.floor(source.y * textureHeight));
      const column = Math.min(textureWidth - 1, Math.floor(source.x * textureWidth));
      frame.pixels[pixel++] = colors[landTexture[row * textureWidth + column]!]!;
    }
  }
  frame.context.putImageData(frame.image, 0, 0);
  context.clearRect(0, 0, context.canvas.width, context.canvas.height);
  context.drawImage(frame.canvas, 0, 0, context.canvas.width, context.canvas.height);
}
