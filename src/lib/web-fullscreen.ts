/** The web "Full screen" page action: the Fullscreen API where it exists, a home-screen hint on iPhone Safari, nothing elsewhere. */
export type FullscreenOffer = { kind: "none" } | { kind: "api" } | { kind: "hint"; text: string };

export const IOS_FULLSCREEN_HINT = "Use Share → Add to Home Screen to open Burrata without browser bars";

export type FullscreenEnvironment = {
  /** Served to a browser by the daemon: not the desktop (Tauri) app, not the Android app. */
  browser: boolean;
  /** Already running as an installed web app (display-mode: standalone). */
  standalone: boolean;
  /** `document.fullscreenEnabled` with `requestFullscreen` on the root element. */
  apiAvailable: boolean;
  ios: boolean;
};

export function fullscreenOffer(env: FullscreenEnvironment): FullscreenOffer {
  if (!env.browser || env.standalone) return { kind: "none" };
  if (env.apiAvailable) return { kind: "api" };
  return env.ios ? { kind: "hint", text: IOS_FULLSCREEN_HINT } : { kind: "none" };
}

export function readFullscreenEnvironment(browser: boolean, standalone: boolean, ios: boolean, doc: Document = document): FullscreenEnvironment {
  return { browser, standalone, ios, apiAvailable: doc.fullscreenEnabled === true && typeof doc.documentElement.requestFullscreen === "function" };
}

/** Enter or leave full screen. Must run inside the user gesture. */
export async function toggleDocumentFullscreen(doc: Document = document): Promise<boolean> {
  if (doc.fullscreenElement) { await doc.exitFullscreen(); return false; }
  await doc.documentElement.requestFullscreen();
  return true;
}
