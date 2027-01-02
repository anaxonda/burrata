export const INTERFACE_FONT_KEY = "burrata.interface-font.v1";

export const INTERFACE_FONTS = [
  { value: "theme", label: "App default" },
  { value: "easy", label: "Easy to read" },
  { value: "system", label: "System" },
  { value: "serif", label: "Serif" },
  { value: "condensed", label: "Condensed" },
  { value: "mono", label: "Monospace" },
] as const;

export type InterfaceFont = typeof INTERFACE_FONTS[number]["value"];

/** The narrow faces the Condensed choice names (style.css). None is bundled. */
export const CONDENSED_FACES = ["Roboto Condensed", "Arial Narrow", "Liberation Sans Narrow", "Aptos Narrow"];

/** Whether the device draws text differently when a face is asked for by name; unknown (no canvas) counts as yes. */
export function faceInstalled(family: string): boolean {
  const context = typeof document === "undefined" ? null : document.createElement("canvas").getContext("2d");
  if (!context) return true;
  return ["monospace", "serif"].some(fallback => {
    const width = (font: string) => { context.font = `40px ${font}`; return context.measureText("mmmmmmmmmmlliWW0123").width; };
    return width(`"${family}", ${fallback}`) !== width(fallback);
  });
}

/** The choices that change something here: Condensed is left out where no narrow face exists, unless it is the saved one. */
export function interfaceFontChoices(current: InterfaceFont, installed = faceInstalled): { value: InterfaceFont; label: string }[] {
  if (CONDENSED_FACES.some(installed)) return [...INTERFACE_FONTS];
  return INTERFACE_FONTS.flatMap((option): { value: InterfaceFont; label: string }[] => option.value !== "condensed" ? [option]
    : current === "condensed" ? [{ value: option.value, label: "Condensed (not on this device)" }] : []);
}

export function loadInterfaceFont(): InterfaceFont {
  try {
    const saved = localStorage.getItem(INTERFACE_FONT_KEY);
    return INTERFACE_FONTS.find(option => option.value === saved)?.value ?? "theme";
  } catch { return "theme"; }
}

export function saveInterfaceFont(choice: InterfaceFont): void {
  try {
    if (choice === "theme") localStorage.removeItem(INTERFACE_FONT_KEY);
    else localStorage.setItem(INTERFACE_FONT_KEY, choice);
  } catch { /* The chosen font still applies for the current session. */ }
}
