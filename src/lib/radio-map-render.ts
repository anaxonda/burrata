import land from "./radio-map-land.json";
import { globeTexturePoint, mapPosition, worldView, type MapView } from "./radio-map";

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

const width = 640, height = 320;
let landTexture: ImageData | undefined;
let globeSurface: HTMLCanvasElement | undefined;

function surface(): HTMLCanvasElement {
  const canvas = document.createElement("canvas");
  canvas.width = width;
  canvas.height = height;
  return canvas;
}

export function drawRadioGlobe(context: CanvasRenderingContext2D, view: MapView) {
  if (!landTexture) {
    const map = surface().getContext("2d");
    if (!map) return;
    landPath(map, worldView, width, height);
    map.fill("evenodd");
    landTexture = map.getImageData(0, 0, width, height);
  }
  globeSurface ??= surface();
  const globe = globeSurface.getContext("2d");
  if (!globe) return;
  const image = globe.createImageData(width, height);
  const radius = (height / 2 - 2) * view.zoom;
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const source = globeTexturePoint((x - width / 2) / radius, (height / 2 - y) / radius, view);
      if (!source) continue;
      const pixel = (y * width + x) * 4;
      const sourceIndex = (Math.min(height - 1, Math.floor(source.y * height)) * width + Math.min(width - 1, Math.floor(source.x * width))) * 4;
      const isLand = landTexture.data[sourceIndex + 3]! >= 128;
      image.data[pixel] = isLand ? 89 : 24;
      image.data[pixel + 1] = isLand ? 121 : 52;
      image.data[pixel + 2] = isLand ? 105 : 68;
      image.data[pixel + 3] = 255;
    }
  }
  globe.putImageData(image, 0, 0);
  context.clearRect(0, 0, context.canvas.width, context.canvas.height);
  context.drawImage(globeSurface, 0, 0, context.canvas.width, context.canvas.height);
}
