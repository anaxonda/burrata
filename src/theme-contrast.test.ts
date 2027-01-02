import { describe, expect, it } from "vitest";
import { PAGE_BASE, pageColour } from "./lib/page-tone";
import { RAVE_PAPERS, ravePaperColor, sectionKind, type AppearancePalette, type RavePaper } from "./lib/print-theme";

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
  const variable = value.match(/^var\((--[\w-]+)(?:,\s*(.+))?\)$/);
  if (variable) {
    const next = tokens[variable[1]!] ?? variable[2];
    if (next === undefined) throw new Error(`undefined token ${variable[1]}`);
    return parse(next, tokens);
  }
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

// Every appearance as the app applies it: the blocks of style.css in cascade order (a light theme also has .light).
const pick = (...selectors: string[]) => selectors.reduce((tokens, selector) => {
  const next = tokensFor(selector, tokens);
  expect(Object.keys(next).length, selector).toBeGreaterThanOrEqual(Object.keys(tokens).length);
  return next;
}, root);
const RAVE_BOTH = '.app-shell:is([data-theme="rave"], [data-theme="rave-dark"])';
const MONO_BOTH = '.app-shell:is([data-theme="monochrome"], [data-theme="monochrome-dark"])';
const OKABE = '.app-shell[data-theme="okabe-ito"]';
const printed = (palette: string) => pick(".app-shell", ".app-shell.light", ".app-shell[data-print-palette]", `.app-shell[data-print-palette="${palette}"]`);
const themes: Record<string, Record<string, string>> = {
  dark, light,
  lemon: printed("lemon"), rose: printed("rose"), blue: printed("blue"),
  "okabe-ito": pick(".app-shell", OKABE),
  "okabe-light": pick(".app-shell", ".app-shell.light", OKABE, '.app-shell.light[data-theme="okabe-ito"]'),
  monochrome: pick(".app-shell", ".app-shell.light", MONO_BOTH, '.app-shell.light[data-theme="monochrome"]'),
  "monochrome-dark": pick(".app-shell", MONO_BOTH),
};
for (const preset of ["rave", "rave-dark"] as const) {
  for (const paper of Object.keys(RAVE_PAPERS) as RavePaper[]) {
    themes[`${preset} ${paper}`] = { ...pick(".app-shell", RAVE_BOTH, `.app-shell[data-theme="${preset}"]`), "--rave-paper": ravePaperColor(paper) };
  }
}
const KINDS = ["tracks", "albums", "artists", "playlists", "liked", "radio", "history"];
const surfaces = ["--base", "--surface", "--raised"];
const mixed = (colour: string, share: number, other: string) => `color-mix(in srgb, ${colour} ${share}%, ${other})`;

describe("theme token contrast (WCAG AA), all appearances and Rave papers", () => {
  it("covers the eleven approved themes and the six papers", () => {
    expect(Object.keys(themes)).toHaveLength(9 + 2 * 6);
  });

  for (const [name, tokens] of Object.entries(themes)) {
    it(`${name}: text, controls, status, marks, map and kind colours`, () => {
      const low: string[] = [];
      const ratio = (fg: string, bg: string) => contrast(parse(fg, tokens), parse(bg, tokens));
      const check = (fg: string, bg: string, minimum: number) => {
        const got = ratio(fg, bg);
        if (got < minimum) low.push(`${fg} on ${bg}: ${got.toFixed(2)} < ${minimum}`);
      };
      for (const [fg, bg, minimum] of pairs) check(fg, bg, minimum);
      for (const bg of surfaces) {
        check("var(--text)", `var(${bg})`, 4.5);
        check("var(--muted)", `var(${bg})`, 4.5);
        check("var(--edge)", `var(${bg})`, 3);
        check("var(--button-edge)", `var(${bg})`, 3);
      }
      for (const bg of ["var(--base)", "var(--surface)"]) {
        for (const ink of ["accent", "success", "warning", "danger", "info"]) check(`var(--${ink})`, bg, 4.5);
      }
      // Marks (icons, stripes). Okabe–Ito light keeps the published purple: names there are written in --party-ink.
      for (const mark of ["heart", "note", ...(name === "okabe-light" ? [] : ["party"])]) check(`var(--${mark})`, "var(--base)", 3);
      check("var(--party-ink, var(--party))", "var(--base)", 4.5);
      const selected = mixed("var(--accent)", 12, "var(--base)");
      check("var(--text)", selected, 4.5);
      check("var(--muted)", selected, 4.5);
      if (!name.startsWith("rave") && !name.startsWith("monochrome")) {
        for (const status of ["success", "warning"]) check(`var(--${status})`, mixed(`var(--${status})`, 13, "var(--base)"), 4.5);
      }
      // A map pin stands out by its fill or by its outline (Okabe–Ito's published green needs the outline).
      for (const ground of ["var(--map-water)", "var(--map-land)"]) {
        const got = Math.max(ratio("var(--map-pin)", ground), ratio("var(--map-pin-edge)", ground));
        if (got < 3) low.push(`map pin on ${ground}: ${got.toFixed(2)} < 3`);
      }
      // Kind colours. Monochrome has none; in Rave they are the papers themselves.
      if (!name.startsWith("monochrome")) for (const kind of KINDS) {
        const colour = `var(--k-${kind})`;
        if (name.startsWith("rave-dark")) check(colour, "#000000", 4.5);
        else if (name.startsWith("rave")) check("#000000", colour, 4.5);
        else if (name.startsWith("okabe")) check(name === "okabe-ito" && kind === "tracks" ? "#ffffff" : "#000000", colour, 3);
        else {
          check(colour, mixed(colour, 20, "var(--surface)"), 3);
          check(colour, "var(--base)", 4.5);
        }
      }
      expect(low).toEqual([]);
    });
  }

  it("reads on a filled section tab, in every theme that offers one", () => {
    const ink = (selector: string) => tokensFor(selector)["--kind-ink"];
    const low: string[] = [];
    for (const [name, tokens] of Object.entries(themes)) {
      if (name.startsWith("rave") || name.startsWith("monochrome")) continue;
      for (const kind of KINDS) {
        const colour = name === "okabe-ito" && kind === "tracks" ? ink('.app-shell[data-theme="okabe-ito"]:not(.light) [data-kind="tracks"]')!
          : name.startsWith("okabe") ? ink('.app-shell[data-theme="okabe-ito"] [data-kind]')!
          : ["light", "lemon", "rose", "blue"].includes(name) ? ink(".app-shell.light [data-kind]")! : ink(".app-shell [data-kind]")!;
        const got = contrast(parse(colour, tokens), parse(`var(--k-${kind})`, tokens));
        if (got < 4.5) low.push(`${name} ${kind}: ${got.toFixed(2)}`);
      }
    }
    expect(low).toEqual([]);
  });

  it("keeps Okabe–Ito to the published colours", () => {
    for (const name of ["okabe-ito", "okabe-light"]) {
      expect(["black", "orange", "sky-blue", "green", "yellow", "blue", "vermilion", "purple"].map(colour => themes[name]![`--okabe-${colour}`]))
        .toEqual(["#000000", "#e69f00", "#56b4e9", "#009e73", "#f0e442", "#0072b2", "#d55e00", "#cc79a7"]);
    }
  });

  it("paints the page around the app in each theme's base colour", () => {
    const light = new Set(["light", "okabe-light"]);
    for (const [name, tokens] of Object.entries(themes)) {
      const [theme, paper] = name.split(" ") as [string, RavePaper?];
      const palette = (theme === "dark" || theme === "light" ? null : theme === "okabe-light" ? "okabe-ito" : theme) as AppearancePalette | null;
      const shown = pageColour(light.has(theme) ? "light" : "dark", null, true, palette, paper ?? "yellow");
      expect(parse(shown, {}), name).toEqual(parse(tokens["--base"]!, tokens));
    }
    expect(Object.keys(PAGE_BASE)).toEqual(["dark", "light"]);
  });
});

describe("Monochrome", () => {
  it("desaturates blurred banners and record faces", () => {
    for (const name of ["monochrome", "monochrome-dark"]) expect(themes[name]!["--ambient-saturation"]).toBe("0");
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

  it("uses only neutral tones", () => {
    for (const name of ["monochrome", "monochrome-dark"]) {
      for (const [token, value] of Object.entries(themes[name]!)) {
        if (!/^#[0-9a-f]{6}$/i.test(value) || token.startsWith("--okabe")) continue;
        const [r, g, b] = parse(value, themes[name]!);
        expect([g, b], `${name} ${token}`).toEqual([r, r]);
      }
    }
  });
});

describe("no component reads a colour variable that nothing defines", () => {
  it("has no --bg, --surface-hover, --accent-soft or --hover", () => {
    const used = Object.entries(svelte).filter(([, text]) => /var\(--(bg|surface-hover|accent-soft|hover)(?![\w-])/.test(text)).map(([name]) => name);
    expect(used).toEqual([]);
  });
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

describe("kinds and states are not told by colour alone", () => {
  it("gives the Library sections, tabs and result headings one kind each", () => {
    expect(["tracks", "works", "artists", "folders", "concerts", "notes", "videos"].map(sectionKind))
      .toEqual(["tracks", "albums", "artists", "playlists", "radio", "history", undefined]);
  });
  it("marks a missing file as an amber warning with its own symbol", () => {
    const styles = strip(svelte["./TrackList.svelte"]!);
    expect(styles).toContain(".local-asset-status.local-asset-missing{color:var(--warning);");
    // The check mark belongs to saved files: the missing chip draws its own warning icon instead.
    expect(styles).toContain(".local-asset-status:not(.streamable):not(.local-asset-missing)::before{");
    expect(styles.match(/\.local-asset-status[^{}]*::before/g)).toHaveLength(1);
    expect(svelte["./TrackList.svelte"]).toContain('<MenuIcon name="warning" />');
    expect(styles).not.toMatch(/\.local-asset-missing\{[^}]*--danger/);
  });
});
