export const PRINT_THEME_KEY = "burrata.print-theme.v1";

// Base colours also appear in style.css and the synchronous public/page-tone.js.
export const PRINT_PALETTES = [
  { value: "lemon", label: "Lemon", page: [255, 242, 173] },
  { value: "rose", label: "Rose", page: [255, 220, 230] },
  { value: "blue", label: "Ice blue", page: [217, 237, 255] },
] as const;

export const PRINT_CORNERS = [
  { value: "sharp", label: "Sharp" },
  { value: "soft", label: "Soft" },
  { value: "round", label: "Rounded" },
] as const;

export type PrintPalette = typeof PRINT_PALETTES[number]["value"];
export type PrintTheme = {
  enabled: boolean;
  palette: PrintPalette;
  corners: typeof PRINT_CORNERS[number]["value"];
};

export const DEFAULT_PRINT_THEME: Readonly<PrintTheme> = { enabled: false, palette: "lemon", corners: "soft" };

export function loadPrintTheme(): PrintTheme {
  try {
    const saved: Partial<PrintTheme> | null = JSON.parse(localStorage.getItem(PRINT_THEME_KEY) ?? "null");
    return {
      enabled: saved?.enabled === true,
      palette: PRINT_PALETTES.find(option => option.value === saved?.palette)?.value ?? DEFAULT_PRINT_THEME.palette,
      corners: PRINT_CORNERS.find(option => option.value === saved?.corners)?.value ?? DEFAULT_PRINT_THEME.corners,
    };
  } catch { return { ...DEFAULT_PRINT_THEME }; }
}

export function savePrintTheme(theme: PrintTheme): void {
  try {
    if (!theme.enabled && theme.palette === DEFAULT_PRINT_THEME.palette && theme.corners === DEFAULT_PRINT_THEME.corners) {
      localStorage.removeItem(PRINT_THEME_KEY);
    } else {
      localStorage.setItem(PRINT_THEME_KEY, JSON.stringify(theme));
    }
  } catch { /* The setting still applies for the current session. */ }
}
