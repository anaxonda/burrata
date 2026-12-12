/** Folder picker bridge of the Android app (`BurrataAndroid` is injected by the native shell only). */
type Bridge = { pickFolder?: () => void; batteryExempt?: () => boolean; requestBatteryExemption?: () => void };
type Host = { BurrataAndroid?: Bridge; __burrataFolderPicked?: (path: string) => void };

export function androidFolderPickerAvailable(host: Host = window as unknown as Host): boolean {
  return typeof host.BurrataAndroid?.pickFolder === "function";
}

/**
 * The native side reports a document-tree id (`primary:Music`, `1A2B-3C4D:Songs`); map it to the
 * filesystem path the daemon can read once all-files access is granted. Anything else is refused.
 */
export function treeIdToPath(id: string): string | null {
  const match = /^([A-Za-z0-9-]+):([^\0]*)$/.exec(id);
  if (!match) return null;
  const [, volume, rest] = match;
  if (rest.startsWith("/")) return null;
  const parts = rest.split("/").filter(Boolean);
  if (parts.some((part) => part === "." || part === "..")) return null;
  const base = volume === "primary" ? "/storage/emulated/0" : `/storage/${volume}`;
  return [base, ...parts].join("/");
}

/** Ask the system folder picker for a folder. Resolves with its filesystem path, or null when cancelled. */
export function pickAndroidFolder(host: Host = window as unknown as Host, timeoutMs = 10 * 60_000): Promise<string | null> {
  return new Promise((resolve, reject) => {
    if (!androidFolderPickerAvailable(host)) { reject(new Error("The folder picker is not available here")); return; }
    const timer = setTimeout(() => { host.__burrataFolderPicked = undefined; resolve(null); }, timeoutMs);
    host.__burrataFolderPicked = (path: string) => {
      clearTimeout(timer);
      host.__burrataFolderPicked = undefined;
      if (path === "!all-files") { reject(new Error("Allow all-files access for Burrata to use folders on this device")); return; }
      resolve(typeof path === "string" ? treeIdToPath(path) : null);
    };
    try { host.BurrataAndroid!.pickFolder!(); } catch (error) { clearTimeout(timer); host.__burrataFolderPicked = undefined; reject(error); }
  });
}

/**
 * Long-running work (sharing on the network, long downloads) needs the OS not to doze the app.
 * Ask for the battery-optimisation exemption only at that moment, once the app is not exempt yet.
 */
export function requestBatteryExemptionIfNeeded(host: Host = window as unknown as Host): void {
  const bridge = host.BurrataAndroid;
  try {
    if (bridge?.batteryExempt && bridge.requestBatteryExemption && !bridge.batteryExempt()) bridge.requestBatteryExemption();
  } catch { /* the page keeps working without the exemption */ }
}
