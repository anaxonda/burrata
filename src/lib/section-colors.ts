/** How themes with section colours mark tabs, the phone's type list and its tiles (style.css reads data-section-colors). */
export const SECTION_COLORS_KEY = "burrata.section-colors.v1";

export const SECTION_COLORS = [
  { value: "line", label: "Line" },
  { value: "filled", label: "Filled" },
  { value: "off", label: "Off" },
] as const;

export type SectionColors = typeof SECTION_COLORS[number]["value"];

/** Rave and Monochrome have no section colours, so they offer no choice. */
export const hasSectionColors = (preset: string | undefined): boolean => !/^(rave|monochrome)/.test(preset ?? "");

export function loadSectionColors(): SectionColors {
  try {
    const saved = localStorage.getItem(SECTION_COLORS_KEY);
    return SECTION_COLORS.find(option => option.value === saved)?.value ?? "line";
  } catch { return "line"; }
}

export function saveSectionColors(choice: SectionColors): void {
  try {
    if (choice === "line") localStorage.removeItem(SECTION_COLORS_KEY);
    else localStorage.setItem(SECTION_COLORS_KEY, choice);
  } catch { /* The choice still applies for the current session. */ }
}
