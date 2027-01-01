export const INTERFACE_FONT_KEY = "burrata.interface-font.v1";

export const INTERFACE_FONTS = [
  { value: "theme", label: "Theme default" },
  { value: "system", label: "System" },
  { value: "serif", label: "Serif" },
  { value: "condensed", label: "Condensed" },
  { value: "mono", label: "Monospace" },
] as const;

export type InterfaceFont = typeof INTERFACE_FONTS[number]["value"];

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
