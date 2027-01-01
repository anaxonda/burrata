import { describe, expect, it } from "vitest";
import { RAVE_PAPERS, ravePaperColor, type RavePaper } from "./lib/print-theme";

// Vitest serves CSS imports as empty strings, so read the stylesheets from disk.
// @ts-ignore node builtin without @types/node
const fs = await import("node:fs");
const srcDir = `${(globalThis as { process?: { cwd(): string } }).process!.cwd()}/src`;
const css: Record<string, string> = Object.fromEntries(
  (fs.readdirSync(srcDir) as string[]).filter(name => name.endsWith(".css")).map(name => [`./${name}`, fs.readFileSync(`${srcDir}/${name}`, "utf8") as string]));
const svelte = import.meta.glob("./*.svelte", { query: "?raw", import: "default", eager: true }) as Record<string, string>;
const strip = (text: string) => text.replace(/\/\*[\s\S]*?\*\//g, "");
const style = strip(css["./style.css"]!);

type Rgb = [number, number, number];
function tokensFor(selector: string, inherited: Record<string, string> = {}) {
  // The first block whose selector is exactly `selector` and that declares custom properties.
  const tokens = { ...inherited };
  for (const match of style.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    if (match[1]!.trim() !== selector) continue;
    for (const decl of match[2]!.matchAll(/(--[\w-]+)\s*:\s*([^;]+);/g)) tokens[decl[1]!] = decl[2]!.trim();
  }
  return tokens;
}
const root = tokensFor(":root");
const dark = tokensFor(".app-shell", root);
const light = tokensFor(".app-shell.light", dark);

function parse(value: string, tokens: Record<string, string>): Rgb {
  value = value.trim();
  const variable = value.match(/^var\((--[\w-]+)\)$/);
  if (variable) return parse(tokens[variable[1]!]!, tokens);
  const hex = value.match(/^#([0-9a-f]{3}|[0-9a-f]{6})$/i);
  if (hex) {
    const h = hex[1]!.length === 3 ? [...hex[1]!].map(c => c + c).join("") : hex[1]!;
    return [0, 2, 4].map(i => parseInt(h.slice(i, i + 2), 16)) as Rgb;
  }
  const mix = value.match(/^color-mix\(in srgb,\s*(.+)\)$/);
  if (mix) {
    const parts: string[] = []; let depth = 0, start = 0;
    for (let i = 0; i < mix[1]!.length; i++) {
      const ch = mix[1]![i]; if (ch === "(") depth++; if (ch === ")") depth--;
      if (ch === "," && depth === 0) { parts.push(mix[1]!.slice(start, i)); start = i + 1; }
    }
    parts.push(mix[1]!.slice(start));
    const stops = parts.map(part => { const pct = part.match(/\s(\d+(?:\.\d+)?)%\s*$/); return { color: parse(pct ? part.slice(0, pct.index) : part, tokens), pct: pct ? Number(pct[1]) : null }; });
    const known = stops.reduce((sum, stop) => sum + (stop.pct ?? 0), 0);
    const unset = stops.filter(stop => stop.pct === null);
    for (const stop of unset) stop.pct = (100 - known) / unset.length;
    const total = stops.reduce((sum, stop) => sum + stop.pct!, 0);
    return [0, 1, 2].map(c => Math.round(stops.reduce((sum, stop) => sum + stop.color[c]! * stop.pct!, 0) / total)) as Rgb;
  }
  throw new Error(`cannot parse ${value}`);
}
const luminance = ([r, g, b]: Rgb) => { const [x, y, z] = [r, g, b].map(v => { v /= 255; return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4; }); return 0.2126 * x! + 0.7152 * y! + 0.0722 * z!; };
const contrast = (a: Rgb, b: Rgb) => { const [hi, lo] = [luminance(a), luminance(b)].sort((p, q) => q - p); return (hi! + 0.05) / (lo! + 0.05); };

// [foreground, background, minimum]. Text needs 4.5:1.
const pairs: Array<[string, string, number]> = [
  ["var(--accent-ink)", "var(--accent)", 4.5],
  ["var(--accent-ink)", "color-mix(in srgb, var(--accent) 91%, var(--text))", 4.5], // .primary:hover
  ["var(--accent-ink)", "color-mix(in srgb, var(--accent) 92%, var(--base))", 4.5], // .primary:active
  ["var(--text)", "var(--base)", 4.5],
  ["var(--text)", "var(--surface)", 4.5],
  ["var(--text)", "var(--raised)", 4.5],
  ["var(--text)", "var(--button-fill)", 4.5],
  ["var(--text)", "var(--button-hover)", 4.5],
  ["var(--text)", "var(--button-down)", 4.5],
  ["var(--text)", "color-mix(in srgb, var(--accent) 12%, var(--surface))", 4.5], // selected section tab
  ["var(--muted)", "var(--surface)", 4.5],
  ["var(--accent)", "var(--surface)", 4.5], // accent used as text
  ["var(--danger)", "color-mix(in srgb, var(--danger) 10%, var(--surface))", 4.5],
];

describe("theme token contrast (WCAG AA text)", () => {
  for (const [name, tokens] of [["dark", dark], ["light", light]] as const) {
    for (const [fg, bg, min] of pairs) {
      it(`${name}: ${fg} on ${bg}`, () => {
        const resolved = { ...tokens };
        // button tokens are computed from the others in each theme
        for (const key of ["--button-fill", "--button-hover", "--button-down"]) if (!resolved[key]) throw new Error(`missing ${key}`);
        expect(contrast(parse(fg, resolved), parse(bg, resolved))).toBeGreaterThanOrEqual(min);
      });
    }
  }
});

describe("Rave inks, edges and keyboard focus", () => {
  const rave = tokensFor('.app-shell:is([data-theme="rave"], [data-theme="rave-dark"])');
  const surfaces = ["var(--base)", "var(--surface)", "var(--raised)"];
  const checks: Array<[string, string, number]> = [
    ...pairs,
    ...surfaces.flatMap((background) => [
      ...["muted", "accent", "danger", "warning", "success"].map(ink => [`var(--${ink})`, background, 4.5] as [string, string, number]),
      ["var(--button-edge)", background, 3] as [string, string, number],
    ]),
  ];
  for (const preset of ["rave", "rave-dark"] as const) {
    for (const paper of Object.keys(RAVE_PAPERS) as RavePaper[]) {
      it(`${preset} uses readable ${paper} ink and paper combinations`, () => {
        const tokens = tokensFor(`.app-shell[data-theme="${preset}"]`, { ...rave, "--rave-paper": ravePaperColor(paper) });
        for (const [foreground, background, minimum] of checks) {
          expect(contrast(parse(foreground, tokens), parse(background, tokens)), `${foreground} on ${background}`).toBeGreaterThanOrEqual(minimum);
        }
        expect(contrast(parse(ravePaperColor(paper), tokens), [0, 0, 0])).toBeGreaterThanOrEqual(4.5);
      });
    }
  }
});

describe("Okabe–Ito contrast", () => {
  const dark = tokensFor('.app-shell[data-theme="okabe-ito"]');
  const light = tokensFor('.app-shell.light[data-theme="okabe-ito"]', dark);

  it("keeps the eight source colors in the palette", () => {
    expect(["black", "orange", "sky-blue", "green", "yellow", "blue", "vermilion", "purple"].map(name => dark[`--okabe-${name}`]))
      .toEqual(["#000000", "#e69f00", "#56b4e9", "#009e73", "#f0e442", "#0072b2", "#d55e00", "#cc79a7"]);
  });

  for (const [scheme, tokens] of [["dark", dark], ["light", light]] as const) {
    it(`${scheme} keeps text, selection, focus and control edges legible`, () => {
      const checks: Array<[string, string, number]> = [
        ...pairs,
        ["var(--okabe-black)", "var(--okabe-purple)", 4.5],
        ["var(--text)", "color-mix(in srgb, var(--danger) 9%, var(--surface))", 4.5],
      ];
      for (const bg of ["var(--base)", "var(--surface)", "var(--raised)"]) {
        for (const fg of ["muted", "accent", "warning", "success", "danger"]) checks.push([`var(--${fg})`, bg, 4.5]);
        checks.push(["var(--okabe-focus)", bg, 3], ["var(--button-edge)", bg, 3]);
      }
      for (const [foreground, background, minimum] of checks) {
        expect(contrast(parse(foreground, tokens), parse(background, tokens)), `${foreground} on ${background}`).toBeGreaterThanOrEqual(minimum);
      }
    });
  }
});

describe("Monochrome contrast", () => {
  const dark = tokensFor('.app-shell:is([data-theme="monochrome"], [data-theme="monochrome-dark"])');
  const light = tokensFor('.app-shell.light[data-theme="monochrome"]', dark);

  it("desaturates blurred banners and record faces in both monochrome themes", () => {
    expect(dark["--ambient-saturation"]).toBe("0");
    expect(light["--ambient-saturation"]).toBe("0");
    const face = ".hero-art.record.label-cover:not(.soft-face)";
    for (const [component, selector, fallback] of [
      ["ArtistBanner", ".artist-banner::before", "1"],
      ["NowPlayingView", face + " > :global(.image-frame)", ".6"],
      ["NowPlayingView", face + " > img.detected-artwork", ".6"],
    ] as const) {
      const styles = strip(svelte["./" + component + ".svelte"]!.split("<style>")[1]!);
      const rule = [...styles.matchAll(/([^{}]+)\{([^{}]*)\}/g)]
        .find(match => match[1]!.split(",").some(item => item.trim() === selector));
      const filter = rule?.[2]?.match(/\bfilter:\s*([^;]+)/)?.[1]?.replace(/\s/g, "");
      expect(filter, selector).toContain("blur(");
      expect(filter, selector).toContain("saturate(var(--ambient-saturation," + fallback + "))");
    }
  });

  for (const [scheme, tokens] of [["dark", dark], ["light", light]] as const) {
    it(`${scheme} uses neutral tones and keeps labels and edges readable`, () => {
      for (const property of ["base", "surface", "raised", "text", "muted", "line", "accent", "accent-ink", "danger", "warning", "success"]) {
        const [r, g, b] = parse(tokens[`--${property}`]!, tokens);
        expect(r, property).toBe(g);
        expect(g, property).toBe(b);
      }
      for (const [foreground, background, minimum] of [...pairs, ["var(--line)", "var(--raised)", 3] as const]) {
        expect(contrast(parse(foreground, tokens), parse(background, tokens)), `${foreground} on ${background}`).toBeGreaterThanOrEqual(minimum);
      }
    });
  }
});

describe("Library and Track Info status colours", () => {
  const checks: [string, string, number][] = [
    ["TrackList", ".library-saved-status", 4.5],
    ["LibrarySidebar", ".playlist-note-badge", 3],
    ["LibraryComposers", ".note-marker", 3],
    ["HeartIcon", ".filled", 3],
    ["TrackFiles", '.file-actions button[aria-current="true"]', 4.5],
    ...["track", "playlist_entry", "album", "artist", "work", "work_recording"].map(kind =>
      ["LibraryNotes", ".kind-" + kind, 4.5] as [string, string, number]),
  ];
  for (const [component, selector, minimum] of checks) {
    it(`${component} ${selector} stays visible on both themes`, () => {
      const styles = strip(svelte[`./${component}.svelte`]!.split("<style>")[1]!);
      const rule = [...styles.matchAll(/([^{}]+)\{([^{}]*)\}/g)]
        .find(match => match[1]!.split(",").some(item => item.trim() === selector));
      const color = rule?.[2]?.match(/(?:^|;)\s*color:\s*([^;]+)/)?.[1];
      expect(color).toBeDefined();
      for (const tokens of [light, dark]) {
        for (const bg of ["--surface", "--raised", "--base"]) {
          expect(contrast(parse(color!, tokens), parse(tokens[bg]!, tokens))).toBeGreaterThanOrEqual(minimum);
        }
      }
    });
  }
});

describe("accent backgrounds always use the accent ink", () => {
  const sources: Array<[string, string]> = [
    ...Object.entries(css).map(([name, text]) => [name, strip(text)] as [string, string]),
    ...Object.entries(svelte).map(([name, text]) => [name, [...text.matchAll(/<style[^>]*>([\s\S]*?)<\/style>/g)].map(m => strip(m[1]!)).join("\n")] as [string, string]),
  ];
  // Accent fills that carry no text (dots, bars, badges without glyphs, switch tracks). Anything else with an accent fill
  // must set color: var(--accent-ink), because inheriting --text on the accent is 1.13:1 in the dark theme.
  const textless = [
    ".live-dot", "radio-live::before", ".dot", ".status-dot", "setting-switch:checked", ".phone-tab-badge", ".nav-badge", ".tab-badge",
    ".settings-badge", ".mini-progress", "progress::-webkit-progress-value", "progress::-moz-progress-bar", ".np-indicator",
    ".bookmark-marker", ".waveform-elapsed-rail", ".queue-panel-resize", ".player-live-pill", "::-webkit-slider-thumb", "::-moz-range-thumb",
  ];
  it("every rule with an accent fill (>=40% accent) sets --accent-ink, unless it is a listed text-less mark", () => {
    const offenders: string[] = [];
    for (const [name, text] of sources) {
      for (const match of text.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
        const body = match[2]!;
        const fill = body.match(/(?:^|;)\s*background(?:-color)?\s*:\s*([^;]+)/);
        if (!fill) continue;
        const solid = /^var\(--accent(?:,[^)]*)?\)/.test(fill[1]!.trim()) || (() => {
          const mix = fill[1]!.trim().match(/^color-mix\(in srgb,\s*var\(--accent\)\s*(\d+)%/);
          return Boolean(mix && Number(mix[1]) >= 40);
        })();
        if (!solid) continue;
        const color = body.match(/(?:^|;)\s*color\s*:\s*([^;]+)/);
        const selector = match[1]!.trim().replace(/\s+/g, " ");
        if (color ? !/accent-ink/.test(color[1]!) : !textless.some(part => selector.includes(part))) offenders.push(`${name}: ${selector.slice(0, 80)} -> color ${color ? color[1]!.trim() : "(inherited)"}`);
      }
    }
    expect(offenders).toEqual([]);
  });
  it("no component forces a non-ink text colour onto a .primary button", () => {
    const offenders: string[] = [];
    for (const [name, text] of sources) {
      for (const match of text.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
        if (!/\.primary(?![-\w])/.test(match[1]!)) continue;
        const color = match[2]!.match(/(?:^|;)\s*color\s*:\s*([^;]+)/);
        if (color && !/accent-ink/.test(color[1]!)) offenders.push(`${name}: ${match[1]!.trim().slice(0, 70)} -> ${color[1]!.trim()}`);
      }
    }
    expect(offenders).toEqual([]);
  });
});
