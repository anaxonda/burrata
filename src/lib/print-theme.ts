export const PRINT_THEME_KEY = "burrata.print-theme.v1";

// Base colours also appear in style.css and the synchronous public/page-tone.js.
export const PRINT_PALETTES = [
  { value: "lemon", label: "Lemon", page: [255, 242, 173] },
  { value: "rose", label: "Rose", page: [255, 220, 230] },
  { value: "blue", label: "Ice blue", page: [217, 237, 255] },
] as const;

export const RAVE_PAPERS = {
  yellow: [255, 233, 77],
  orange: [255, 187, 116],
  coral: [255, 160, 130],
  pink: [253, 148, 211],
  lilac: [213, 161, 251],
  blue: [145, 193, 255],
  green: [128, 243, 134],
  turquoise: [109, 232, 231],
} as const;

export type RavePaper = keyof typeof RAVE_PAPERS;

export const APPEARANCE_PRESETS = [
  { value: "rave", label: "Rave" },
  { value: "rave-dark", label: "Rave Dark" },
  { value: "okabe-ito", label: "Okabe–Ito", hint: "Follows your Dark, Light, or System setting" },
  { value: "monochrome", label: "Monochrome" },
  { value: "monochrome-dark", label: "Monochrome Dark" },
] as const;

export function ravePaperForView(view: string): RavePaper {
  switch (view) {
    case "radio": return "turquoise";
    case "search":
    case "source-browser": return "blue";
    case "collections": return "green";
    case "artist":
    case "works": return "lilac";
    case "downloads":
    case "charts": return "orange";
    case "favorites": return "pink";
    case "concerts":
    case "venues":
    case "history": return "coral";
    default: return "yellow";
  }
}

export const ravePaperColor = (paper: RavePaper): string =>
  "#" + RAVE_PAPERS[paper].map(channel => channel.toString(16).padStart(2, "0")).join("");

const ravePapers = Object.keys(RAVE_PAPERS) as RavePaper[];

export function raveLabelColor(name: string): string {
  let hash = 0;
  for (const letter of name) hash = (Math.imul(31, hash) + letter.codePointAt(0)!) >>> 0;
  return ravePaperColor(ravePapers[hash % ravePapers.length]!);
}

export const PRINT_CORNERS = [
  { value: "sharp", label: "Sharp" },
  { value: "soft", label: "Soft" },
  { value: "round", label: "Rounded" },
] as const;

export type PrintPalette = typeof PRINT_PALETTES[number]["value"];
export type AppearancePreset = typeof APPEARANCE_PRESETS[number]["value"];
export type AppearancePalette = PrintPalette | AppearancePreset;

export function isRavePreset(palette: AppearancePalette | null | undefined): boolean {
  return palette === "rave" || palette === "rave-dark";
}

export function isMonochromePreset(palette: AppearancePalette | null): boolean {
  return palette === "monochrome" || palette === "monochrome-dark";
}

export function palettePrefersLight(palette: AppearancePalette | null, baseLight: boolean): boolean {
  if (palette === null || palette === "okabe-ito") return baseLight;
  return palette !== "rave-dark" && palette !== "monochrome-dark";
}

export type PrintTheme = {
  enabled: boolean;
  palette: PrintPalette;
  corners: typeof PRINT_CORNERS[number]["value"];
  preset?: AppearancePreset;
};

export const DEFAULT_PRINT_THEME: Readonly<PrintTheme> = { enabled: false, palette: "lemon", corners: "soft" };

export function loadPrintTheme(): PrintTheme {
  try {
    const saved: (Partial<PrintTheme> & { rave?: unknown }) | null = JSON.parse(localStorage.getItem(PRINT_THEME_KEY) ?? "null");
    const enabled = saved?.enabled === true;
    const preset = !enabled && (
      APPEARANCE_PRESETS.find(option => option.value === saved?.preset)
      ?? APPEARANCE_PRESETS.find(option => isRavePreset(option.value) && option.value === saved?.rave)
    );
    return {
      enabled,
      palette: PRINT_PALETTES.find(option => option.value === saved?.palette)?.value ?? DEFAULT_PRINT_THEME.palette,
      corners: PRINT_CORNERS.find(option => option.value === saved?.corners)?.value ?? DEFAULT_PRINT_THEME.corners,
      ...(preset ? { preset: preset.value } : {}),
    };
  } catch { return { ...DEFAULT_PRINT_THEME }; }
}

export function savePrintTheme(theme: PrintTheme): void {
  try {
    if (!theme.enabled && !theme.preset && theme.palette === DEFAULT_PRINT_THEME.palette && theme.corners === DEFAULT_PRINT_THEME.corners) {
      localStorage.removeItem(PRINT_THEME_KEY);
    } else {
      localStorage.setItem(PRINT_THEME_KEY, JSON.stringify(theme));
    }
  } catch { /* The setting still applies for the current session. */ }
}
