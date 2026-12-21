/** Folder picker bridge of the Android app (`BurrataAndroid` is injected by the native shell only). */
import { androidCall, androidPort, type AndroidHost } from "./android-bridge";
type Host = AndroidHost & { __burrataFolderPicked?: (label: string) => void };

export function androidFolderPickerAvailable(host: Host = window as unknown as Host): boolean {
  return androidPort(host) !== undefined;
}

/**
 * Ask the system folder picker (Storage Access Framework) for a folder. The app keeps the grant for that one
 * folder; no path and no broad storage permission is involved. Resolves with the folder's readable name
 * ("Download/Burrata"), or null when cancelled.
 */
export function pickAndroidFolder(host: Host = window as unknown as Host, timeoutMs = 10 * 60_000): Promise<string | null> {
  return pickTree(host, "pickFolder", timeoutMs);
}

/** Grant a music folder for the library through the system picker. */
export function pickAndroidLibraryFolder(host: Host = window as unknown as Host, timeoutMs = 10 * 60_000): Promise<string | null> {
  return pickTree(host, "pickLibraryFolder", timeoutMs);
}

function pickTree(host: Host, method: "pickFolder" | "pickLibraryFolder", timeoutMs: number): Promise<string | null> {
  const port = androidPort(host);
  if (!port) return Promise.reject(new Error("The folder picker is not available here"));
  return new Promise((resolve, reject) => {
    const done = (label: string) => {
      clearTimeout(timer);
      if (host.__burrataFolderPicked === done) host.__burrataFolderPicked = undefined;
      resolve(typeof label === "string" && label ? label : null);
    };
    const timer = setTimeout(() => done(""), timeoutMs);
    host.__burrataFolderPicked = done;
    void androidCall(method, [], port).then((ok) => {
      if (ok || host.__burrataFolderPicked !== done) return;
      clearTimeout(timer);
      host.__burrataFolderPicked = undefined;
      reject(new Error("Folder picker unavailable"));
    });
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
export async function androidDownloadFolder(host: Host = window as unknown as Host): Promise<string> {
  const label = await androidCall("exportFolder", [], androidPort(host));
  return typeof label === "string" ? label : "";
}

/**
 * Long-running work (sharing on the network, long downloads) needs the OS not to doze the app.
 * Ask for the battery-optimisation exemption only at that moment, once the app is not exempt yet.
 */
export async function requestBatteryExemptionIfNeeded(host: Host = window as unknown as Host): Promise<void> {
  const port = androidPort(host);
  if (port && await androidCall("batteryExempt", [], port) === false) await androidCall("requestBatteryExemption", [], port);
}
