/**
 * A deterministic cover for tracks without artwork: a gradient from a curated hue pair (picked by a hash of the artist,
 * falling back to album, then title) with the title and artist set in clean type. The same artist always gets the same
 * colours; dark and light themes get deep and pastel variants with text that keeps WCAG AA contrast.
 *
 * The cover is an SVG data URL, so it flows through every place that takes artwork (ambient backdrop, cover-palette
 * sampling, record label, `<img>`) without special cases. `palette` has the shape of cover-palette's `CoverPalette`
 * so the beat views can use it directly instead of sampling the image.
 */
export interface GeneratedCoverInput { artist?: string | null; album?: string | null; title?: string | null }
export interface GeneratedCoverOptions { light?: boolean; /** Centre the text for the circular record label. */ label?: boolean; /** false: gradient only, no title/artist text (Now Playing prints them beside the cover). Default true. */ text?: boolean }
export interface GeneratedCoverPalette { accent: string; accentLight: string; tint: string; tintLight: string; deep: string; blurUrl: string | null }
export interface GeneratedCover {
  key: string;
  dataUrl: string;
  svg: string;
  palette: GeneratedCoverPalette;
  /** Text colour used on the cover. */
  ink: string;
  /** Gradient stops (CSS colours) for the active theme. */
  stops: [string, string];
  /** Wrapped, clamped lines as drawn. */
  titleLines: string[];
  artistLines: string[];
}

type RGB = [number, number, number];
export function hash32(value: string): number {
  let h = 0x811c9dc5;
  for (let i = 0; i < value.length; i++) { h ^= value.charCodeAt(i); h = Math.imul(h, 0x01000193); }
  h ^= h >>> 15; h = Math.imul(h, 0x2c1b3c6d); h ^= h >>> 12;
  return h >>> 0;
}

/** Hand-picked hue pairs (degrees) that sit well together: teal/indigo, coral/plum, amber/rose, ... */
export const HUE_PAIRS: ReadonlyArray<readonly [number, number]> = [
  [188, 238], [8, 318], [38, 345], [152, 205], [262, 322], [24, 292], [100, 172], [208, 268],
  [340, 18], [168, 120], [286, 218], [48, 10], [226, 176], [310, 252], [12, 44], [196, 146],
];

function hslToRgb(h: number, s: number, l: number): RGB {
  h = ((h % 360) + 360) % 360;
  const c = (1 - Math.abs(2 * l - 1)) * s, x = c * (1 - Math.abs((h / 60) % 2 - 1)), m = l - c / 2;
  const [r, g, b] = h < 60 ? [c, x, 0] : h < 120 ? [x, c, 0] : h < 180 ? [0, c, x] : h < 240 ? [0, x, c] : h < 300 ? [x, 0, c] : [c, 0, x];
  return [Math.round((r + m) * 255), Math.round((g + m) * 255), Math.round((b + m) * 255)];
}
const hex = (rgb: RGB) => "#" + rgb.map(v => v.toString(16).padStart(2, "0")).join("");
function luminance([r, g, b]: RGB): number {
  const lin = (v: number) => { v /= 255; return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4; };
  return 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
}
export function contrast(a: RGB, b: RGB): number {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x) as [number, number];
  return (hi + 0.05) / (lo + 0.05);
}
const parseHex = (value: string): RGB => [1, 3, 5].map(i => parseInt(value.slice(i, i + 2), 16)) as RGB;

/** Identity key: artist, else album, else title. */
export function coverKey(input: GeneratedCoverInput): string {
  const norm = (v?: string | null) => (v ?? "").normalize("NFKC").toLowerCase().replace(/\s+/g, " ").trim();
  return norm(input.artist) || norm(input.album) || norm(input.title) || "unknown";
}

const esc = (text: string) => text.replace(/[&<>"']/g, ch => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[ch]!);
const charWidth = (ch: string) => { const c = ch.codePointAt(0)!; return c >= 0x2e80 ? 1 : /[A-Z0-9MW@%]/.test(ch) ? 0.66 : ch === " " ? 0.3 : /[iljtfI.,'!|:;]/.test(ch) ? 0.3 : 0.54; };
const textWidth = (text: string, size: number) => [...text].reduce((sum, ch) => sum + charWidth(ch), 0) * size;

/** Greedy word wrap to `maxLines` lines no wider than `width` px; the last line ends in an ellipsis when text is cut. Never clips. */
export function wrapClamp(text: string, size: number, width: number, maxLines: number): string[] {
  const words = text.replace(/\s+/g, " ").trim().split(" ").filter(Boolean);
  const lines: string[] = [];
  let line = "";
  const fit = (value: string) => textWidth(value, size) <= width;
  const ellipsize = (value: string) => { let out = value; while (out.length > 1 && !fit(out + "…")) out = out.slice(0, -1); return out.trimEnd() + "…"; };
  for (let i = 0; i < words.length; i++) {
    let word = words[i]!;
    const next = line ? `${line} ${word}` : word;
    if (fit(next)) { line = next; continue; }
    if (line) { lines.push(line); line = ""; if (lines.length === maxLines) return [...lines.slice(0, -1), ellipsize(`${lines[maxLines - 1]} ${words.slice(i).join(" ")}`)]; }
    // A word wider than the line is cut by characters, the remainder continuing on following lines.
    while (!fit(word)) {
      let cut = word.length - 1; while (cut > 1 && !fit(word.slice(0, cut))) cut--;
      lines.push(word.slice(0, cut)); word = word.slice(cut);
      if (lines.length === maxLines) return [...lines.slice(0, -1), ellipsize(`${lines[maxLines - 1]}${word}${words.slice(i + 1).length ? " " + words.slice(i + 1).join(" ") : ""}`)];
    }
    line = word;
  }
  if (line) lines.push(line);
  if (lines.length > maxLines) return [...lines.slice(0, maxLines - 1), ellipsize(lines.slice(maxLines - 1).join(" "))];
  return lines;
}

const cache = new Map<string, GeneratedCover>();

export function generatedCover(input: GeneratedCoverInput, options: GeneratedCoverOptions = {}): GeneratedCover {
  const light = options.light === true, label = options.label === true, withText = options.text !== false;
  const title = withText ? (input.title ?? "").trim() : "", artist = withText ? (input.artist ?? "").trim() || (input.album ?? "").trim() : "";
  const cacheKey = JSON.stringify([coverKey(input), title, artist, light, label]);
  const hit = cache.get(cacheKey);
  if (hit) return hit;
  const seed = hash32(coverKey(input));
  const [h1, h2] = HUE_PAIRS[seed % HUE_PAIRS.length]!;
  const angle = 115 + (seed >>> 8) % 50;
  // Deep, saturated gradients for dark themes (white text >= 7:1); light pastels for light themes (dark text >= 9:1).
  const a = light ? hslToRgb(h1, 0.62, 0.84) : hslToRgb(h1, 0.58, 0.24);
  const b = light ? hslToRgb(h2, 0.58, 0.76) : hslToRgb(h2, 0.5, 0.17);
  const ink: RGB = light ? [24, 22, 32] : [255, 255, 255];
  const subInk: RGB = light ? [52, 48, 66] : [232, 230, 240];
  const SIZE = 600, pad = label ? 150 : 52;
  const width = SIZE - pad * 2;
  const longTitle = title.length > 28 || title.split(/\s+/).some(w => w.length > 14);
  const titleSize = label ? 40 : longTitle ? 46 : 58, artistSize = label ? 26 : 32;
  const titleLines = title ? wrapClamp(title, titleSize, width, 2) : [];
  const artistLines = artist ? wrapClamp(artist, artistSize, width, 2) : [];
  const titleLead = titleSize * 1.14, artistLead = artistSize * 1.2, gap = titleLines.length && artistLines.length ? 22 : 0;
  const blockHeight = titleLines.length * titleLead + gap + artistLines.length * artistLead;
  // Record label: the title sits above the spindle hole and the artist below it.
  const titleTop = label ? SIZE / 2 - 38 - titleLines.length * titleLead : SIZE - pad - blockHeight + 6;
  const artistTop = label ? SIZE / 2 + 40 : titleTop + titleLines.length * titleLead + gap;
  const anchor = label ? "middle" : "start", x = label ? SIZE / 2 : pad;
  const rad = (angle * Math.PI) / 180, gx = Math.cos(rad), gy = Math.sin(rad);
  const text: string[] = [];
  titleLines.forEach((line, i) => text.push(`<text x="${x}" y="${(titleTop + titleSize * 0.86 + i * titleLead).toFixed(1)}" font-size="${titleSize}" font-weight="700" fill="${hex(ink)}">${esc(line)}</text>`));
  artistLines.forEach((line, i) => text.push(`<text x="${x}" y="${(artistTop + artistSize * 0.86 + i * artistLead).toFixed(1)}" font-size="${artistSize}" font-weight="500" fill="${hex(subInk)}" fill-opacity="0.92">${esc(line)}</text>`));
  const ring = hslToRgb(h2, 0.6, light ? 0.9 : 0.4);
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${SIZE} ${SIZE}" width="${SIZE}" height="${SIZE}">`
    + `<defs><linearGradient id="g" x1="${(0.5 - gx / 2).toFixed(3)}" y1="${(0.5 - gy / 2).toFixed(3)}" x2="${(0.5 + gx / 2).toFixed(3)}" y2="${(0.5 + gy / 2).toFixed(3)}"><stop offset="0" stop-color="${hex(a)}"/><stop offset="1" stop-color="${hex(b)}"/></linearGradient></defs>`
    + `<rect width="${SIZE}" height="${SIZE}" fill="url(#g)"/>`
    + `<circle cx="${(seed % 5) * 90 + 150}" cy="${((seed >>> 4) % 3) * 70 - 20}" r="${240 + (seed >>> 12) % 80}" fill="${hex(ring)}" fill-opacity="${light ? 0.35 : 0.16}"/>`
    + `<g font-family="'Inter','Segoe UI','Helvetica Neue',Arial,sans-serif" text-anchor="${anchor}">${text.join("")}</g></svg>`;
  const accentDark = hslToRgb(h1, 0.75, 0.68), accentLight = hslToRgb(h1, 0.7, 0.34);
  const cover: GeneratedCover = {
    key: coverKey(input), svg, dataUrl: `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`,
    palette: { accent: hex(accentDark), accentLight: hex(accentLight), tint: hex(hslToRgb(h2, 0.7, 0.66)), tintLight: hex(hslToRgb(h2, 0.65, 0.34)), deep: hex(hslToRgb(h1, 0.35, 0.16)), blurUrl: null },
    ink: hex(ink), stops: [hex(a), hex(b)], titleLines, artistLines,
  };
  if (cache.size > 200) cache.clear();
  cache.set(cacheKey, cover);
  return cover;
}

/** Smallest contrast of the cover's text against its gradient stops (used by tests and for diagnostics). */
export function coverTextContrast(cover: GeneratedCover): number {
  const ink = parseHex(cover.ink);
  return Math.min(...cover.stops.map(stop => contrast(ink, parseHex(stop))));
}
