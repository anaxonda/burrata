/**
 * Saving generated text as a file. A browser downloads it through a temporary link. The Android WebView ignores such
 * links, so the app asks the shell for the system's save dialog instead.
 */
import { androidCall, androidPort, checkAndroidResult, localAndroidControls } from "./android-bridge";
import { inAndroidApp } from "./android-app";

/** The app cannot save here: an older shell without the call, or a page the bridge refuses (another server's). */
export class CannotSaveFileError extends Error {
  constructor() {
    super("This version of the app cannot save the file.");
  }
}

/**
 * Resolves to the saved file's name, or `null` when the person cancels the save dialog. In the app it resolves only
 * after the file is written; anything else throws.
 */
export async function saveTextFile(fileName: string, text: string, type = "text/plain;charset=utf-8", timeoutMs = 600_000): Promise<string | null> {
  const port = androidPort();
  if (!port && !inAndroidApp()) {
    downloadThroughLink(fileName, text, type);
    return fileName;
  }
  if (!port || !localAndroidControls()) throw new CannotSaveFileError();
  const result = await androidCall("saveTextFile", [fileName, text], port, timeoutMs);
  if (result === undefined) throw new Error("The file picker did not answer");
  if (!result || typeof result !== "object") throw new CannotSaveFileError();
  // A shell without this call answers "unavailable"; a remote page is "refused" or "not-ready".
  if ("error" in result && ["unavailable", "refused", "not-ready"].includes(String(result.error))) throw new CannotSaveFileError();
  checkAndroidResult(result);
  return "label" in result && typeof result.label === "string" && result.label ? result.label : null;
}

function downloadThroughLink(fileName: string, text: string, type: string): void {
  const url = URL.createObjectURL(new Blob([text], { type }));
  const link = document.createElement("a");
  link.href = url;
  link.download = fileName;
  document.body.appendChild(link);
  link.click();
  link.remove();
  setTimeout(() => URL.revokeObjectURL(url), 0);
}
