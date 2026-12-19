/**
 * How a radio station logo is shown in a large cover frame. A logo is not a cover: it is small, often wide, sometimes white on
 * transparent or on a white background. The analysis reads a tiny canvas sample and decides the backdrop and size so the logo
 * stays legible and never looks stretched.
 */
export type LogoLayout = "plain" | "small" | "banner";
export interface LogoDisplay {
  layout: LogoLayout;
  /** CSS colour of the frame behind the logo. */
  backdrop: string;
  /** Show the logo on a rounded white tile (opaque white background that cannot be removed). */
  tile: boolean;
  /** Logo width as a fraction of the frame (height follows the aspect ratio). */
  scale: number;
  aspect: "square" | "wide";
  /** Mostly white/very light logo on transparency: needs a dark backdrop. */
  lightOnTransparent: boolean;
  dominant: string;
}
export interface LogoSample { width: number; height: number; naturalWidth: number; naturalHeight: number; data: ArrayLike<number> }

type RGB = [number, number, number];
const lum = ([r, g, b]: RGB) => (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255;
const hex = (rgb: RGB) => "#" + rgb.map(v => Math.round(Math.max(0, Math.min(255, v))).toString(16).padStart(2, "0")).join("");
const mix = (a: RGB, b: RGB, t: number): RGB => [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t];
const chroma = ([r, g, b]: RGB) => Math.max(r, g, b) - Math.min(r, g, b);
export const LOGO_DARK_BACKDROP = "#15161c";
const NEUTRAL: RGB = [28, 30, 38];
const lin = (v: number) => { v /= 255; return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4; };
const relLum = ([r, g, b]: RGB) => 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
/** WCAG contrast ratio of two colours. */
export const logoContrast = (a: RGB, b: RGB) => { const [hi, lo] = [relLum(a), relLum(b)].sort((x, y) => y - x) as [number, number]; return (hi + 0.05) / (lo + 0.05); };
/** Logo ink must stand out from its backdrop by at least this much (WCAG non-text contrast). */
export const LOGO_MIN_CONTRAST = 3;
const LIGHT_PLATE: RGB = [244, 244, 247];
const DARK_PLATE: RGB = [20, 21, 27];
/**
 * A backdrop derived from the logo's own colour can swallow the logo (a blue logo on dark blue). When the ink does not reach
 * LOGO_MIN_CONTRAST against it, fall back to a neutral light or dark plate, whichever contrasts better, with a trace of the logo hue.
 */
export function backdropWithContrast(backdrop: RGB, ink: RGB): RGB {
  if (logoContrast(backdrop, ink) >= LOGO_MIN_CONTRAST) return backdrop;
  const plate = logoContrast(LIGHT_PLATE, ink) >= logoContrast(DARK_PLATE, ink) ? LIGHT_PLATE : DARK_PLATE;
  const tinted = mix(plate, ink, 0.06);
  return logoContrast(tinted, ink) >= LOGO_MIN_CONTRAST ? tinted : plate;
}

export function analyzeLogo(sample: LogoSample, light = false): LogoDisplay {
  const { width, height, naturalWidth, naturalHeight, data } = sample;
  const pixel = (x: number, y: number): [RGB, number] => { const i = (y * width + x) * 4; return [[data[i]!, data[i + 1]!, data[i + 2]!], data[i + 3]!]; };
  let opaque = 0, total = 0, lumSum = 0, borderOpaque = 0, borderWhite = 0, borderTotal = 0;
  const border: RGB[] = [];
  let sum: [number, number, number, number] = [0, 0, 0, 0];
  for (let y = 0; y < height; y++) for (let x = 0; x < width; x++) {
    const [rgb, a] = pixel(x, y); total++;
    const edge = x === 0 || y === 0 || x === width - 1 || y === height - 1;
    if (edge) { borderTotal++; if (a > 200) { borderOpaque++; border.push(rgb); if (lum(rgb) > 0.93 && chroma(rgb) < 14) borderWhite++; } }
    if (a < 128) continue;
    opaque++; lumSum += lum(rgb);
    // Dominant colour: chroma-weighted, ignoring near-white and near-black ink.
    const l = lum(rgb);
    if (l > 0.93 || l < 0.06) continue;
    const w = 1 + chroma(rgb) / 32;
    sum = [sum[0] + rgb[0] * w, sum[1] + rgb[1] * w, sum[2] + rgb[2] * w, sum[3] + w];
  }
  const transparentShare = total ? 1 - opaque / total : 0;
  const meanLum = opaque ? lumSum / opaque : 0;
  const lightOnTransparent = transparentShare > 0.25 && meanLum > 0.8;
  const whiteBackground = borderTotal > 0 && borderOpaque / borderTotal > 0.9 && borderWhite / Math.max(1, borderOpaque) > 0.9;
  const coloredBackground = !whiteBackground && borderTotal > 0 && borderOpaque / borderTotal > 0.9 && border.length > 0;
  const dominantRgb: RGB = sum[3] > 0 ? [sum[0] / sum[3], sum[1] / sum[3], sum[2] / sum[3]] : NEUTRAL;
  const aspectRatio = naturalWidth && naturalHeight ? naturalWidth / naturalHeight : 1;
  const wide = aspectRatio >= 1.8, tall = aspectRatio <= 1 / 1.8;
  const shortSide = Math.min(naturalWidth || 0, naturalHeight || 0);
  const lowRes = shortSide > 0 && shortSide < 400;
  let backdrop: RGB;
  let tile = false;
  if (lightOnTransparent) backdrop = mix(dominantRgb, [12, 13, 18], 0.8);
  else if (coloredBackground) backdrop = border.reduce<RGB>((acc, rgb) => [acc[0] + rgb[0] / border.length, acc[1] + rgb[1] / border.length, acc[2] + rgb[2] / border.length], [0, 0, 0]);
  else if (whiteBackground) { backdrop = light ? mix(dominantRgb, [255, 255, 255], 0.82) : mix(dominantRgb, [14, 15, 20], 0.62); tile = true; }
  // Coloured logo on transparency: the logo's own colour would vanish on itself, so tint the backdrop toward the theme.
  else backdrop = light ? mix(dominantRgb, [255, 255, 255], 0.86) : mix(dominantRgb, [14, 15, 20], 0.84);
  if (!coloredBackground && !whiteBackground && !lightOnTransparent) backdrop = backdropWithContrast(backdrop, dominantRgb);
  const layout: LogoLayout = wide || tall ? "banner" : lowRes || whiteBackground ? "small" : "plain";
  const scale = layout === "banner" ? (tall ? 0.42 : 0.84) : layout === "small" ? (lowRes ? Math.max(0.3, Math.min(0.5, shortSide / 400 * 0.5)) : 0.58) : 0.86;
  return { layout, backdrop: hex(backdrop), tile, scale, aspect: wide || tall ? "wide" : "square", lightOnTransparent, dominant: hex(dominantRgb) };
}

const analysisCache = new Map<string, LogoDisplay | null>();
/** Browser-only: samples the image on a 40 px canvas. Resolves null when the image cannot be read (tainted, undecodable). */
export function analyzeLogoImage(image: HTMLImageElement, light = false): LogoDisplay | null {
  const naturalWidth = image.naturalWidth, naturalHeight = image.naturalHeight;
  if (!naturalWidth || !naturalHeight) return null;
  const key = `${image.currentSrc || image.src}|${light}`;
  if (analysisCache.has(key)) return analysisCache.get(key) ?? null;
  let result: LogoDisplay | null = null;
  try {
    const width = naturalWidth >= naturalHeight ? 48 : Math.max(8, Math.round(48 * naturalWidth / naturalHeight));
    const height = naturalHeight > naturalWidth ? 48 : Math.max(8, Math.round(48 * naturalHeight / naturalWidth));
    const canvas = document.createElement("canvas"); canvas.width = width; canvas.height = height;
    const context = canvas.getContext("2d", { willReadFrequently: true });
    if (context) { context.drawImage(image, 0, 0, width, height); result = analyzeLogo({ width, height, naturalWidth, naturalHeight, data: context.getImageData(0, 0, width, height).data }, light); }
  } catch { result = null; }
  if (analysisCache.size > 50) analysisCache.clear();
  analysisCache.set(key, result);
  return result;
}
