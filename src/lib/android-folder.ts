/** Folder picker bridge of the Android app (`BurrataAndroid` is injected by the native shell only). */
type Bridge = { pickFolder?: () => void; pickLibraryFolder?: () => void; exportFolder?: () => string; clearExportFolder?: () => void; batteryExempt?: () => boolean; requestBatteryExemption?: () => void };
type Host = { BurrataAndroid?: Bridge; __burrataFolderPicked?: (label: string) => void };

export function androidFolderPickerAvailable(host: Host = window as unknown as Host): boolean {
  return typeof host.BurrataAndroid?.pickFolder === "function";
}

/**
 * Ask the system folder picker (Storage Access Framework) for a folder. The app keeps the grant for that one
 * folder; no path and no broad storage permission is involved. Resolves with the folder's readable name
 * ("Download/Burrata"), or null when cancelled.
 */
export function pickAndroidFolder(host: Host = window as unknown as Host, timeoutMs = 10 * 60_000): Promise<string | null> {
  return new Promise((resolve, reject) => {
    if (!androidFolderPickerAvailable(host)) { reject(new Error("The folder picker is not available here")); return; }
    const timer = setTimeout(() => { host.__burrataFolderPicked = undefined; resolve(null); }, timeoutMs);
    host.__burrataFolderPicked = (label: string) => {
      clearTimeout(timer);
      host.__burrataFolderPicked = undefined;
      resolve(typeof label === "string" && label ? label : null);
    };
    try { host.BurrataAndroid!.pickFolder!(); } catch (error) { clearTimeout(timer); host.__burrataFolderPicked = undefined; reject(error); }
  });
}

/** Grant a music folder for the library through the system picker; resolves with its readable name, or null when cancelled. */
export function pickAndroidLibraryFolder(host: Host = window as unknown as Host, timeoutMs = 10 * 60_000): Promise<string | null> {
  return new Promise((resolve, reject) => {
    if (typeof host.BurrataAndroid?.pickLibraryFolder !== "function") { reject(new Error("The folder picker is not available here")); return; }
    const timer = setTimeout(() => { host.__burrataFolderPicked = undefined; resolve(null); }, timeoutMs);
    host.__burrataFolderPicked = (label: string) => {
      clearTimeout(timer);
      host.__burrataFolderPicked = undefined;
      resolve(typeof label === "string" && label ? label : null);
    };
    try { host.BurrataAndroid.pickLibraryFolder(); } catch (error) { clearTimeout(timer); host.__burrataFolderPicked = undefined; reject(error); }
  });
}

/** The chosen download folder's readable name, or "" when none is set or its access was lost. */
export function androidDownloadFolder(host: Host = window as unknown as Host): string {
  try { return host.BurrataAndroid?.exportFolder?.() ?? ""; } catch { return ""; }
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
