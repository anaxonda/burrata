// The page's side of "Keep playing when the window is closed": it says whether
// it is still needed, and hands over what has to survive it.
import { pageUnloadBlockers, type PageUse } from "./page-unload";

const REPORT_EVERY_MS = 5000;
const REOPEN_KEY = "burrata.reopen.v1";

export interface ClosedWindowPage {
  use: () => PageUse;
  /** The page itself makes sound right now. */
  pagePlaying: () => boolean;
  /** What has to come back with a new page. */
  remember: () => unknown;
  /** What a backup asks the page for. */
  checkpoint: () => { frontendPreferences: unknown; webviewPlayback: unknown };
  listen: (event: string, handler: () => void) => Promise<() => void>;
  report: (report: { playing: boolean; needed: boolean; working: boolean; checkpoint: unknown }) => Promise<unknown>;
}

export function watchClosedWindow(page: ClosedWindowPage, storage: Pick<Storage, "setItem" | "removeItem"> = localStorage): () => void {
  let timer: ReturnType<typeof setInterval> | undefined, stopped = false;
  const offs: (() => void)[] = [];
  const report = () => {
    const use = page.use();
    const needed = pageUnloadBlockers(use).length > 0;
    let checkpoint: unknown = null;
    if (!needed) {
      try { storage.setItem(REOPEN_KEY, JSON.stringify(page.remember())); } catch { /* The window then opens on its usual page. */ }
      // Everything that saves when a page goes away hears it here: a dropped window gives no event.
      window.dispatchEvent(new Event("pagehide"));
      checkpoint = page.checkpoint();
    }
    void page.report({ playing: page.pagePlaying(), needed, working: use.pageWork, checkpoint }).catch(() => {});
  };
  const stopReporting = () => { clearInterval(timer); timer = undefined; };
  const on = (event: string, handler: () => void) => void page.listen(event, handler)
    .then(off => { if (stopped) off(); else offs.push(off); }).catch(() => {});
  on("window-closed", () => { stopReporting(); timer = setInterval(report, REPORT_EVERY_MS); report(); });
  on("window-reopened", () => {
    stopReporting();
    try { storage.removeItem(REOPEN_KEY); } catch { /* Nothing was kept. */ }
  });
  return () => { stopped = true; stopReporting(); offs.forEach(off => off()); };
}

/** What the page before this one kept, once. */
export function takeReopenState<T>(storage: Pick<Storage, "getItem" | "removeItem"> = localStorage): T | null {
  try {
    const kept = storage.getItem(REOPEN_KEY);
    storage.removeItem(REOPEN_KEY);
    return kept ? JSON.parse(kept) as T : null;
  } catch {
    return null;
  }
}
