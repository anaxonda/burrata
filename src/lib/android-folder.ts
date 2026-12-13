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

/**
 * Grant a music folder through the system picker and return it as a directory root (`saf:<id>`) of the shared
 * folder list. Nothing is imported here: the folder browser indexes the root in the background.
 */
export async function grantAndroidMusicFolder(
  call: <T>(tool: string, args?: Record<string, unknown>) => Promise<T>,
  host: Host = window as unknown as Host,
): Promise<{ rootId: string; label: string } | null> {
  const label = await pickAndroidLibraryFolder(host);
  if (!label) return null;
  const listed = await call<{ items: { id: string; label: string }[] }>("list_saf_library_folders");
  const folder = [...listed.items].reverse().find((item) => item.label === label);
  if (!folder) throw new Error("The folder was not granted");
  return { rootId: `saf:${folder.id}`, label };
}

export type SafImportProgress = { label: string; imported: number; failed: number; remaining: number };

/**
 * Add a music folder on Android: the system picker grants it, then its audio files are imported in batches
 * (tags and duration are read through the open documents). Resolves with the folder's name and the totals,
 * or null when the picker was cancelled.
 */
export async function addAndroidLibraryFolder(
  call: <T>(tool: string, args?: Record<string, unknown>) => Promise<T>,
  onProgress: (progress: SafImportProgress) => void = () => {},
  host: Host = window as unknown as Host,
): Promise<SafImportProgress | null> {
  const label = await pickAndroidLibraryFolder(host);
  if (!label) return null;
  const listed = await call<{ items: { id: string; label: string }[] }>("list_saf_library_folders");
  const folder = [...listed.items].reverse().find((item) => item.label === label);
  if (!folder) throw new Error("The folder was not granted");
  const totals: SafImportProgress = { label, imported: 0, failed: 0, remaining: 1 };
  while (totals.remaining > 0) {
    const batch = await call<{ imported: number; failed: number; remaining: number }>("import_saf_library_folder", { folderId: folder.id, limit: 100 });
    totals.imported += batch.imported; totals.failed += batch.failed; totals.remaining = batch.remaining;
    onProgress({ ...totals });
    // Files that failed are retried on the next call: stop when a batch made no progress.
    if (batch.imported === 0) break;
  }
  return totals;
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
