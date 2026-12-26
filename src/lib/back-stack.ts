/**
 * History-state back handling for the phone layout: the browser / Android back
 * gesture closes the top sheet, then steps back through pages, before it leaves
 * the app. Every open sheet owns one history entry; pages share one sentinel
 * entry (index 1) that is re-armed after each page step back.
 *
 *
 * Page history mode (`installPageHistory`): every real page change is its own entry carrying the in-app depth, so
 * browser Back/Forward, mouse side buttons, the Android back and the visible arrows all move through the same
 * entries. Sheets stay layers above the current page entry and close first.
 *
 * Works in the daemon web UI and in a Tauri webview alike (both are plain
 * documents with a session history).
 */
type Layer = { close: () => void; index: number; dead: boolean };
/** Index of a sheet whose history entry is not pushed yet (above every real entry). */
const WAITING = Number.MAX_SAFE_INTEGER;

const KEY = "burrataLayer";
const stack: Layer[] = [];
let installed = false;
let suppress = 0;
let current = 0; // index of the history entry we believe we are on
/** `sheetsOnly`: a page without pages of its own (party guest); every entry it adds belongs to an open sheet. */
export type BackStackHandlers = { canGoBack: () => boolean; goBack: () => void; sheetsOnly?: boolean };
let pageBack: BackStackHandlers | null = null;
/** On such a page: the entry it stands on. Its sheet entries carry their distance from it, so a reload can leave them again. */
let sheetBase = 0;
const SHEETS = "burrataSheets";
const staleSheets = (state: unknown): number => {
  const value = (state as Record<string, unknown> | null)?.[SHEETS];
  return typeof value === "number" && value > 0 ? value : 0;
};

/** One physical gesture can reach us twice (the OS back gesture and the in-page edge swipe): drop the second. */
const GESTURE_DEDUPE_MS = 700;
let lastPageStepAt = -Infinity;
let lastPageStepSource: "swipe" | "history" = "history";
const now = () => (typeof performance !== "undefined" ? performance.now() : Date.now());
/** Call before an in-page step back that does not come through history (edge swipe). False: a step just happened, skip it. */
export function claimPageStep(source: "swipe" | "history" = "swipe"): boolean {
  const t = now();
  // Only the other input path is a duplicate; two quick gestures on the same path are two steps.
  if (source !== lastPageStepSource && t - lastPageStepAt < GESTURE_DEDUPE_MS) return false;
  lastPageStepAt = t; lastPageStepSource = source;
  return true;
}

const stateIndex = (state: unknown): number => {
  const value = (state as Record<string, unknown> | null)?.[KEY];
  return typeof value === "number" ? value : 0;
};

/** Page history: the in-app route stack mirrored into session-history entries (see `installPageHistory`). */
export type PageHistoryHandlers = {
  /** Number of pages behind the current one (the in-app back stack length). */
  depth: () => number;
  /** The browser moved `delta` pages (negative: back). Step the in-app stacks the same way. */
  travel: (delta: number) => void | Promise<unknown>;
  /** The browser landed on an entry this page model did not create (an earlier visit): show the page its address names. */
  openAddress: (hash: string) => void;
  /** The page as it is now (depth and address), read again after the app has finished moving. */
  snapshot: () => { depth: number; hash: string };
  /** Hashes this model may write; others (#guest, #kiosk, party codes) are never touched. */
  ownsHash: (hash: string) => boolean;
};
let ph: PageHistoryHandlers | null = null;
let sid = "";
let believedPage = 0;
const newSid = () => Math.random().toString(36).slice(2) + Date.now().toString(36);

function entryState(layer: boolean): Record<string, unknown> {
  if (ph) return { [KEY]: current, sid, page: believedPage, layer };
  return pageBack?.sheetsOnly ? { [KEY]: current, [SHEETS]: current - sheetBase } : { [KEY]: current };
}

function push(layer = true): number {
  current += 1;
  history.pushState(entryState(layer), "");
  return current;
}

function stepBackSilently() {
  suppress += 1;
  history.back();
}

let swallow = 0;
function onPopState(event: PopStateEvent) {
  if (swallow > 0) { swallow -= 1; return; }
  const landed = stateIndex(event.state);
  if (suppress > 0) {
    suppress -= 1; current = landed;
    if (ph && typeof (event.state as { page?: unknown } | null)?.page === "number") believedPage = (event.state as { page: number }).page;
    // Back from sheets of the guest page that stood here before: this is where the app's pages start.
    else if (ph && !(event.state as { sid?: unknown } | null)?.sid) history.replaceState({ [KEY]: landed, sid, page: believedPage, layer: false }, "");
    if (suppress === 0) { resync(); pushWaiting(); }
    return;
  }
  if (ph) { const previous = current; current = landed; pagePop(event.state as Record<string, unknown> | null, landed, previous); return; }
  if (landed >= current) { current = landed; return; } // forward navigation: nothing to close
  current = landed;
  const closing: Layer[] = [];
  while (stack.length && stack[stack.length - 1]!.index > landed) closing.push(stack.pop()!);
  for (const layer of closing) if (!layer.dead) layer.close();
  if (closing.length) {
    // A sheet released out of order left a dead entry behind: skip it.
    const top = stack[stack.length - 1];
    if (top?.dead && top.index === current) { stack.pop(); stepBackSilently(); }
    return;
  }
  // No sheet above: step back through pages, then re-arm the sentinel entry.
  if (landed === 0 && pageBack?.canGoBack()) { if (claimPageStep("history")) pageBack.goBack(); push(false); }
}

function pagePop(state: Record<string, unknown> | null, landed: number, previous: number) {
  const forward = landed > previous;
  const mine = state?.sid === sid && typeof state.page === "number";
  const closing: Layer[] = [];
  while (stack.length && stack[stack.length - 1]!.index > landed) closing.push(stack.pop()!);
  for (const layer of closing) if (!layer.dead) layer.close();
  if (!mine) {
    // An entry from an earlier visit (reload) or an earlier set of tabs: its address is the only truth about it.
    // The app resets its stacks to show that page; the entry is adopted as the new start.
    ph!.openAddress(location.hash);
    believedPage = ph!.depth();
    history.replaceState({ [KEY]: landed, sid, page: believedPage, layer: false }, "");
    return;
  }
  const page = state!.page as number;
  if (forward && state!.layer === true && !stack.some(layer => layer.index === landed)) { stepBackSilently(); return; }
  const top = stack[stack.length - 1];
  const buried = Boolean(top?.dead && top.index === landed);
  if (buried) stack.pop();
  believedPage = page;
  const delta = page - ph!.depth();
  if (delta !== 0) {
    if (delta > 0 || claimPageStep("history")) void Promise.resolve(ph!.travel(delta)).then(resync, resync);
    else resync();
  } else if (!forward && !closing.length && landed === 0 && pageBack?.canGoBack()) {
    if (claimPageStep("history")) pageBack.goBack();
    push(false);
  }
  if (buried) stepBackSilently();
}

function resync() { if (ph) { const now = ph.snapshot(); syncPage(now.depth, now.hash); } }

/** Mirror the in-app page (depth + address) into the session history: a new page pushes an entry, the same page updates its address. */
export function syncPage(depth: number, hash: string) {
  if (!ph || typeof window === "undefined" || suppress > 0) return;
  const url = ph.ownsHash(location.hash) ? hash : undefined;
  if (depth === believedPage + 1) {
    believedPage = depth;
    current += 1;
    history.pushState({ [KEY]: current, sid, page: depth, layer: false }, "", url);
  } else if (depth === believedPage) {
    if (url !== undefined && location.hash !== url && !(url === "#/" && location.hash === "")) {
      history.replaceState({ ...(history.state ?? entryState(false)) }, "", url);
    }
  } else {
    // The stacks were replaced wholesale (tab switch): entries made so far no longer describe them.
    sid = newSid(); believedPage = depth;
    history.replaceState({ [KEY]: current, sid, page: depth, layer: false }, "", url);
  }
}

/**
 * The app moved `delta` pages itself (arrow, Alt+Arrow, side button, swipe): move the session history the same distance
 * without telling the app again. False: not possible now (a sheet is open); the app still moves, the next sync re-bases.
 */
export function pageStep(delta: number): boolean {
  if (!ph || stack.length > 0 || suppress > 0 || delta === 0) return false;
  suppress += 1;
  believedPage += delta;
  history.go(delta);
  return true;
}

/** Start mirroring pages into the session history. Idempotent; replaces the handlers. */
export function installPageHistory(handlers: PageHistoryHandlers) {
  const first = !ph;
  ph = handlers;
  if (typeof window === "undefined" || !first) return;
  if (!sid) sid = newSid();
  believedPage = handlers.depth();
  // Still leaving stale sheet entries: the entry it lands on becomes the start (see onPopState).
  if (suppress === 0) { current = 0; history.replaceState({ [KEY]: 0, sid, page: believedPage, layer: false }, ""); }
  if (!installed) { installed = true; window.addEventListener("popstate", onPopState); }
}

/** Start handling back gestures; `pageBack` steps back through in-app pages. Idempotent. */
export function installBackStack(handlers: BackStackHandlers) {
  pageBack = handlers;
  if (installed || typeof window === "undefined") return;
  installed = true;
  current = stateIndex(history.state);
  window.addEventListener("popstate", onPopState);
  // Reloaded with a sheet open: the sheet is gone, so leave its entries too, or Back would first do nothing.
  const stale = staleSheets(history.state);
  sheetBase = current - stale;
  if (stale) { suppress += 1; history.go(-stale); return; }
  if (current === 0 && handlers.canGoBack()) push(false);
}

/** Call when in-app back history appears, so the next back gesture is handled in-app. */
export function armPageBack() {
  if (installed && current === 0 && stack.length === 0) push(false);
}

/** True while a sheet, dialog or full view is open above the current page. */
export function hasOpenLayer(): boolean { return topOpenLayer() !== undefined; }

/** The sheet the person sees on top. Closed sheets can still wait below for their history entry to be passed. */
function topOpenLayer(): Layer | undefined {
  for (let at = stack.length - 1; at >= 0; at -= 1) if (!stack[at]!.dead) return stack[at];
  return undefined;
}

/** Give sheets opened during a silent traversal their history entry, now that it has landed. */
function pushWaiting() {
  for (const layer of stack) if (layer.index === WAITING) layer.index = push();
}

/** Register an open sheet. Returns a release function for when it closes by other means. */
export function pushLayer(close: () => void): () => void {
  if (!installed) return () => {};
  // A sheet that replaces another (a row menu opening Track information) arrives while the old entry is still
  // unwinding. Pushing now would let that traversal eat the new entry, and Back would then leave the page.
  const layer: Layer = { close, index: suppress > 0 ? WAITING : push(), dead: false };
  stack.push(layer);
  return () => {
    const at = stack.indexOf(layer);
    if (at < 0) return; // already closed by the back gesture
    if (layer.index === WAITING) { stack.splice(at, 1); return; }
    if (at === stack.length - 1 && layer.index === current) {
      stack.pop();
      // Layers released earlier while buried left dead entries just below: unwind them in the same traversal.
      let steps = 1;
      while (stack.length && stack[stack.length - 1]!.dead && stack[stack.length - 1]!.index === layer.index - steps) { stack.pop(); steps += 1; }
      suppress += 1;
      history.go(-steps);
    } else layer.dead = true; // buried: its entry is skipped when back reaches it
  };
}

/**
 * Back requested by the host (the Android activity), independent of the session history: close the top sheet,
 * else step back one page. True when it was handled; false means "nothing to go back to: leave the app".
 * The history entries may be skipped by the WebView (entries added without a user gesture), so the host asks
 * the page instead of trusting `canGoBack`.
 */
export function handleHostBack(): boolean {
  const top = topOpenLayer();
  if (top) { top.close(); return true; }
  if (pageBack?.canGoBack()) { if (claimPageStep("swipe")) pageBack.goBack(); return true; }
  return false;
}
if (typeof window !== "undefined") (window as unknown as { __burrataBack?: () => boolean }).__burrataBack = () => handleHostBack();

/** The app is going away (or restarting): forget its handlers and entries so a new instance starts clean. */
export function uninstallPageHistory() {
  // Traversals this instance started may still be on their way: let the listener swallow exactly those.
  swallow = suppress;
  stack.length = 0; installed = false; suppress = 0; current = 0; pageBack = null;
  ph = null; sid = ""; believedPage = 0;
}

/** Test hook. */
export function resetBackStackForTests() {
  if (typeof window !== "undefined" && installed) window.removeEventListener("popstate", onPopState);
  swallow = 0;
  lastPageStepAt = -Infinity; lastPageStepSource = "history"; stack.length = 0; installed = false; suppress = 0; current = 0; pageBack = null;
  ph = null; sid = ""; believedPage = 0;
}
