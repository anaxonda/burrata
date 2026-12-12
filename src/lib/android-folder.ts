/** Folder picker bridge of the Android app (`BurrataAndroid` is injected by the native shell only). */
type Bridge = { pickFolder?: () => void };
type Host = { BurrataAndroid?: Bridge; __burrataFolderPicked?: (path: string) => void };

export function androidFolderPickerAvailable(host: Host = window as unknown as Host): boolean {
  return typeof host.BurrataAndroid?.pickFolder === "function";
}

/** Ask the system folder picker for a folder. Resolves with its filesystem path, or null when cancelled. */
export function pickAndroidFolder(host: Host = window as unknown as Host, timeoutMs = 10 * 60_000): Promise<string | null> {
  return new Promise((resolve, reject) => {
    if (!androidFolderPickerAvailable(host)) { reject(new Error("The folder picker is not available here")); return; }
    const timer = setTimeout(() => { host.__burrataFolderPicked = undefined; resolve(null); }, timeoutMs);
    host.__burrataFolderPicked = (path: string) => {
      clearTimeout(timer);
      host.__burrataFolderPicked = undefined;
      resolve(typeof path === "string" && path.startsWith("/") ? path : null);
    };
    try { host.BurrataAndroid!.pickFolder!(); } catch (error) { clearTimeout(timer); host.__burrataFolderPicked = undefined; reject(error); }
  });
}
