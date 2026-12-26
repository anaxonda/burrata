/** The web player as a home-screen app. Adding it is left to the browser's own menu (public/manifest.webmanifest). */

export const isIosDevice = (userAgent: string, maxTouchPoints: number): boolean =>
  /iPad|iPhone|iPod/.test(userAgent) || (/Macintosh/.test(userAgent) && maxTouchPoints > 1);

/** Already running as an installed app (display-mode: standalone, or iOS `navigator.standalone`). */
export function isStandalone(win: Pick<Window, "matchMedia"> & { navigator: Navigator & { standalone?: boolean } } = window): boolean {
  return win.matchMedia?.("(display-mode: standalone)").matches === true || win.navigator.standalone === true;
}
