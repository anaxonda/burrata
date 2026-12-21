/**
 * Backup file bridge of the Android app (`BurrataAndroid` is injected by the native shell only).
 *
 * The WebView cannot read a document the system picker returns, so the shell copies the picked backup into
 * app storage and hands back that path (for `inspect_backup`); saving copies the newest backup out to a document the
 * person created (Storage Access Framework), so a backup survives an uninstall.
 */
import { androidCall, androidPort, type AndroidHost } from "./android-bridge";
type Host = AndroidHost & {
  __burrataBackupPicked?: (result: string) => void;
  __burrataBackupSaved?: (result: string) => void;
};

const MINUTES = 60_000;

export function androidBackupPickerAvailable(host: Host = globalThis as unknown as Host): boolean {
  return androidPort(host) !== undefined;
}

export function androidBackupSaveAvailable(host: Host = globalThis as unknown as Host): boolean {
  return androidPort(host) !== undefined;
}

/** Result the shell sends back: `{path}` on success, `{}` when cancelled, `{error}` when it failed. */
function parseResult(raw: string): { path?: string; label?: string; error?: string } {
  try {
    const value = JSON.parse(raw) as unknown;
    return value && typeof value === "object" ? (value as { path?: string; label?: string; error?: string }) : {};
  } catch {
    return { error: "The file picker answered unexpectedly" };
  }
}

function roundTrip(
  host: Host,
  callback: "__burrataBackupPicked" | "__burrataBackupSaved",
  start: () => Promise<unknown>,
  timeoutMs: number,
): Promise<{ path?: string; label?: string; error?: string }> {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      host[callback] = undefined;
      reject(new Error("The file picker did not answer"));
    }, timeoutMs);
    host[callback] = (raw: string) => {
      clearTimeout(timer);
      host[callback] = undefined;
      resolve(parseResult(raw));
    };
    void start().then((ok) => {
      if (ok || !host[callback]) return;
      clearTimeout(timer);
      host[callback] = undefined;
      reject(new Error("File picker unavailable"));
    });
  });
}

/**
 * Let the person choose a `.burrata-backup` file. Resolves to the app-storage path of a copy of it
 * (the path the daemon inspects), or `null` when they cancel.
 */
export async function pickAndroidBackupFile(host: Host = globalThis as unknown as Host, timeoutMs = 10 * MINUTES): Promise<string | null> {
  if (!androidBackupPickerAvailable(host)) throw new Error("The backup picker is not available here");
  const result = await roundTrip(host, "__burrataBackupPicked", () => androidCall("pickBackupFile", [], androidPort(host)), timeoutMs);
  if (result.error) throw new Error(result.error);
  return result.path ? result.path : null;
}

/**
 * Save a copy of the newest backup (or of `fileName`) to a document the person chooses. Resolves to the saved
 * file's readable name, or `null` when they cancel.
 */
export async function saveAndroidBackupFile(fileName = "", host: Host = globalThis as unknown as Host, timeoutMs = 10 * MINUTES): Promise<string | null> {
  if (!androidBackupSaveAvailable(host)) throw new Error("Saving a backup file is not available here");
  const result = await roundTrip(host, "__burrataBackupSaved", () => androidCall("saveBackupFile", [fileName], androidPort(host)), timeoutMs);
  if (result.error) throw new Error(result.error);
  return result.label ? result.label : null;
}
