/**
 * Narrow-layout navigation options (device-local, off by default). Desktop and wide windows always show Back, Forward
 * and the workspace tab strip; at phone width Back is always shown and these two are opt-in:
 *  - forward: Forward in the page options sheet
 *  - tabs: New tab in the page options sheet, and the workspace tab strip once a second tab exists
 */
export const chromePrefKeys = { forward: "burrata.phone.forward", tabs: "burrata.phone.workspace-tabs" } as const;
export type ChromePref = keyof typeof chromePrefKeys;

function read(key: string): boolean {
  try { return globalThis.localStorage?.getItem(key) === "1"; } catch { return false; }
}

export const chromePrefs = $state<Record<ChromePref, boolean>>({ forward: read(chromePrefKeys.forward), tabs: read(chromePrefKeys.tabs) });

export function setChromePref(pref: ChromePref, on: boolean) {
  chromePrefs[pref] = on;
  try { globalThis.localStorage?.setItem(chromePrefKeys[pref], on ? "1" : "0"); } catch { /* Session only. */ }
}
