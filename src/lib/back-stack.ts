/**
 * History-state back handling for the phone layout: the browser / Android back
 * gesture closes the top sheet, then steps back through pages, before it leaves
 * the app. Every open sheet owns one history entry; pages share one sentinel
 * entry (index 1) that is re-armed after each page step back.
 *
 * Works in the daemon web UI and in a Tauri webview alike (both are plain
 * documents with a session history).
 */
type Layer = { close: () => void; index: number; dead: boolean };

const KEY = "burrataLayer";
const stack: Layer[] = [];
let installed = false;
let suppress = 0;
let current = 0; // index of the history entry we believe we are on
let pageBack: { canGoBack: () => boolean; goBack: () => void } | null = null;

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

function push(): number {
  current += 1;
  history.pushState({ [KEY]: current }, "");
  return current;
}

function stepBackSilently() {
  suppress += 1;
  history.back();
}

function onPopState(event: PopStateEvent) {
  const landed = stateIndex(event.state);
  if (suppress > 0) { suppress -= 1; current = landed; return; }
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
  if (landed === 0 && pageBack?.canGoBack()) { if (claimPageStep("history")) pageBack.goBack(); push(); }
}

/** Start handling back gestures; `pageBack` steps back through in-app pages. Idempotent. */
export function installBackStack(handlers: { canGoBack: () => boolean; goBack: () => void }) {
  pageBack = handlers;
  if (installed || typeof window === "undefined") return;
  installed = true;
  current = stateIndex(history.state);
  if (current === 0 && handlers.canGoBack()) push();
  window.addEventListener("popstate", onPopState);
}

/** Call when in-app back history appears, so the next back gesture is handled in-app. */
export function armPageBack() {
  if (installed && current === 0 && stack.length === 0) push();
}

/** Register an open sheet. Returns a release function for when it closes by other means. */
export function pushLayer(close: () => void): () => void {
  if (!installed) return () => {};
  const layer: Layer = { close, index: push(), dead: false };
  stack.push(layer);
  return () => {
    const at = stack.indexOf(layer);
    if (at < 0) return; // already closed by the back gesture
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
  const top = stack[stack.length - 1];
  if (top) { top.close(); return true; }
  if (pageBack?.canGoBack()) { if (claimPageStep("swipe")) pageBack.goBack(); return true; }
  return false;
}
if (typeof window !== "undefined") (window as unknown as { __burrataBack?: () => boolean }).__burrataBack = () => handleHostBack();

/** Test hook. */
export function resetBackStackForTests() {
  if (typeof window !== "undefined" && installed) window.removeEventListener("popstate", onPopState);
  lastPageStepAt = -Infinity; lastPageStepSource = "history"; stack.length = 0; installed = false; suppress = 0; current = 0; pageBack = null;
}
