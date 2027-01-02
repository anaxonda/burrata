export const PRINT_THEME_KEY = "burrata.print-theme.v1";

// Base colours also appear in style.css and the synchronous public/page-tone.js.
export const PRINT_PALETTES = [
  { value: "lemon", label: "Lemon", page: [255, 242, 173] },
  { value: "rose", label: "Rose", page: [255, 220, 230] },
  { value: "blue", label: "Ice blue", page: [217, 237, 255] },
] as const;

export const RAVE_PAPERS = {
  yellow: [251, 229, 58],
  sky: [134, 213, 247],
  orange: [255, 183, 102],
  green: [162, 232, 168],
  lime: [214, 244, 95],
  coral: [255, 159, 144],
} as const;

export type RavePaper = keyof typeof RAVE_PAPERS;

export const APPEARANCE_PRESETS = [
  { value: "rave", label: "Rave" },
  { value: "rave-dark", label: "Rave Dark" },
  { value: "okabe-ito", label: "Okabe–Ito", hint: "Follows your Dark, Light, or System setting" },
  { value: "monochrome", label: "Monochrome" },
  { value: "monochrome-dark", label: "Monochrome Dark" },
] as const;

/** What a page is about. It picks the Rave paper and the title mark; the playing song and open panels never change it. */
export type PageKind = "tracks" | "albums" | "artists" | "playlists" | "liked" | "radio" | "history" | "search";

const VIEW_KINDS: Record<string, PageKind> = {
  radio: "radio", concerts: "radio", places: "radio",
  search: "search", "source-browser": "search", charts: "search",
  collections: "playlists", favorites: "liked", artist: "artists", works: "artists",
};
const LIBRARY_KINDS: Record<string, PageKind> = { tracks: "tracks", albums: "albums", artists: "artists", works: "artists", playlists: "playlists" };

/** `tab` is the open Library tab; `open` is an album or artist page shown inside the view. Settings, History, Downloads,
 * the phone's Library start and the other Library tabs share the history kind (Rave: yellow). */
export function pageKind(view: string, tab?: string, open?: "album" | "artist" | null, section?: string | null): PageKind {
  // the phone's Playlists and Radio sections are lists of their own over the Library view
  if (section === "playlists" || section === "radio") return section;
  if (open) return open === "album" ? "albums" : "artists";
  return (view === "library" ? LIBRARY_KINDS[tab ?? ""] : VIEW_KINDS[view]) ?? "history";
}

/** The kind of a Library section, result-type tab or result heading: the one `data-kind` attribute that colours tiles, tab
 * marks and empty covers (style.css). Undefined for anything that is not a kind of thing. */
export function sectionKind(id: string): PageKind | undefined {
  return SECTION_KINDS[id];
}
const SECTION_KINDS: Record<string, PageKind> = {
  tracks: "tracks", albums: "albums", works: "albums", artists: "artists", playlists: "playlists", folders: "playlists",
  radio: "radio", concerts: "radio", places: "radio", history: "history", downloaded: "history", bookmarks: "history", notes: "history",
};

const KIND_PAPERS: Record<PageKind, RavePaper> = {
  tracks: "yellow", history: "yellow", albums: "sky", artists: "orange",
  playlists: "green", liked: "green", search: "lime", radio: "coral",
};
export const ravePaperFor = (kind: PageKind): RavePaper => KIND_PAPERS[kind];

export const ravePaperColor = (paper: RavePaper): string =>
  "#" + RAVE_PAPERS[paper].map(channel => channel.toString(16).padStart(2, "0")).join("");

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

/** How strong the colour washed out of cover art is (Now Playing and headers). The same numbers as --wash in style.css. */
export function coverWash(palette: AppearancePalette | null): number {
  if (palette === null) return 1;
  return PRINT_PALETTES.some(option => option.value === palette) ? 0.45 : 0;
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
