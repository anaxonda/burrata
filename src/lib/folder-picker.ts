import { androidFolderPickerAvailable, pickAndroidFolder } from "./android-folder";

export type FolderPickMode = "android" | "native" | "text";

/** Which picker a folder prompt uses here: the Android system picker, the desktop dialog, or (web, no picker) typing. */
export function folderPickMode(nativeCommandSupported: boolean, host?: Parameters<typeof androidFolderPickerAvailable>[0]): FolderPickMode {
  if (androidFolderPickerAvailable(host)) return "android";
  return nativeCommandSupported ? "native" : "text";
}

/** Readable name for a folder path ("Download/Burrata", not the whole filesystem path). */
export function folderDisplayName(path: string): string {
  const clean = path.replace(/\/+$/, "");
  if (!clean) return "";
  const stripped = clean.replace(/^\/storage\/(emulated\/0|[A-Za-z0-9-]+)\//, "").replace(/^\/data\/user\/0\/[^/]+\/files\//, "App storage/");
  return stripped;
}

export async function pickFolder(mode: FolderPickMode, native: () => Promise<string | null>): Promise<string | null> {
  if (mode === "android") return pickAndroidFolder();
  if (mode === "native") return native();
  return null;
}
