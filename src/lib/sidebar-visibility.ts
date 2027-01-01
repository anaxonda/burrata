export const SIDEBAR_HIDDEN_KEY = "burrata.layout.sidebar-hidden.v1";

export function loadSidebarHidden(): boolean {
  try { return localStorage.getItem(SIDEBAR_HIDDEN_KEY) === "true"; }
  catch { return false; }
}

export function saveSidebarHidden(hidden: boolean): void {
  try {
    if (hidden) localStorage.setItem(SIDEBAR_HIDDEN_KEY, "true");
    else localStorage.removeItem(SIDEBAR_HIDDEN_KEY);
  } catch { /* The choice still applies in this window. */ }
}

export function sidebarStorageChange(event: StorageEvent): boolean | undefined {
  try {
    if (event.storageArea !== localStorage || (event.key !== SIDEBAR_HIDDEN_KEY && event.key !== null)) return;
    return loadSidebarHidden();
  } catch { return undefined; }
}
