/**
 * Saving files from an iOS home-screen app over plain http. The app cannot save by itself, but an address on another
 * origin opens in a window of iOS with an X that leads back, and a download works in there. The server has a small page
 * for it on a second port (crates/burrata-daemon/src/save_window.rs). iOS allows the window only directly in a tap, so it
 * opens before anything is known; the app then tells the server what the window's ticket is for. The window waits for
 * that by asking the server, not this page: iOS may stop the page for as long as the window covers it.
 */
import { isIosHomeScreenApp, sharesFiles } from "./guest-store";

/** The server's port for such windows when this page has to use one, or null. */
export function neededSaveWindow(port: number | null | undefined): number | null {
  return port && location.protocol === "http:" && isIosHomeScreenApp() && !sharesFiles() ? port : null;
}

/** Open the window; only works directly in a tap. Its ticket, or null when the browser refused. */
export function openSaveWindow(port: number, kind: "song" | "zip", name: string): string | null {
  // Not randomUUID: that needs https.
  const ticket = Array.from(crypto.getRandomValues(new Uint8Array(16)), byte => byte.toString(16).padStart(2, "0")).join("");
  const about = new URLSearchParams({ ticket, kind, name: name.slice(0, 300) });
  return window.open(`http://${location.hostname}:${port}/#${about}`, "_blank") ? ticket : null;
}
