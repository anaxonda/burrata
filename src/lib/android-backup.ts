/**
 * Backup file bridge of the Android app (`BurrataAndroid` is injected by the native shell only).
 *
 * The WebView cannot read a document the system picker returns, so the shell copies the picked backup into
 * app storage and hands back that path (for `inspect_backup`); saving copies the newest backup out to a document the
 * person created (Storage Access Framework), so a backup survives an uninstall.
 */
import { androidCall, localAndroidControls, checkAndroidResult, androidPort, type AndroidHost } from "./android-bridge";
type Host = AndroidHost;

const MINUTES = 60_000;

export function androidBackupPickerAvailable(host: Host = globalThis as unknown as Host): boolean {
  return localAndroidControls() && androidPort(host) !== undefined;
}

export function androidBackupSaveAvailable(host: Host = globalThis as unknown as Host): boolean {
  return localAndroidControls() && androidPort(host) !== undefined;
}

function backupResult(value: unknown): { path?: string; label?: string } {
  checkAndroidResult(value);
  if (value === undefined) throw new Error("The file picker did not answer");
  if (!value || typeof value !== "object") throw new Error("Unexpected file picker response");
  return value;
}

/**
 * Let the person choose a `.burrata-backup` file. Resolves to the app-storage path of a copy of it
 * (the path the daemon inspects), or `null` when they cancel.
 */
export async function pickAndroidBackupFile(host: Host = globalThis as unknown as Host, timeoutMs = 10 * MINUTES): Promise<string | null> {
  if (!androidBackupPickerAvailable(host)) throw new Error("The backup picker is not available here");
  const result = backupResult(await androidCall("pickBackupFile", [], androidPort(host), timeoutMs));
  return result.path ? result.path : null;
}

/**
 * Save a copy of the newest backup (or of `fileName`) to a document the person chooses. Resolves to the saved
 * file's readable name, or `null` when they cancel.
 */
export async function saveAndroidBackupFile(fileName = "", host: Host = globalThis as unknown as Host, timeoutMs = 10 * MINUTES): Promise<string | null> {
  if (!androidBackupSaveAvailable(host)) throw new Error("Saving a backup file is not available here");
  const result = backupResult(await androidCall("saveBackupFile", [fileName], androidPort(host), timeoutMs));
  return result.label ? result.label : null;
}
