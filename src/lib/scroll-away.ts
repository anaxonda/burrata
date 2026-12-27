/**
 * When the phone's bottom tab bar slides away and when it comes back. Pure: the caller feeds it scroll positions.
 * It goes after a clear movement down and returns on the first small movement up.
 */
export interface ScrollAway {
  away: boolean;
  /** Where the current direction started: the highest point while shown, the lowest while away. */
  anchor: number;
  top: number;
  max: number;
}

const TOP_ZONE = 8;
const HIDE_AFTER = 24;
const SHOW_AFTER = 5;
/** Leaving gives the page this much more room; a page or a rest shorter than this keeps the bar. */
export const TAB_BAR_ROOM = 56;

export const scrollAwayStart = (): ScrollAway => ({ away: false, anchor: 0, top: 0, max: 0 });

/** `top` may lie outside 0..max while Safari rubber-bands: the overshoot is not a movement. */
export function scrollAway(state: ScrollAway, rawTop: number, rawMax: number, viewport: number): ScrollAway {
  const max = Math.max(0, rawMax);
  const top = Math.min(max, Math.max(0, rawTop));
  if (top <= TOP_ZONE) return { away: false, anchor: top, top, max };
  // The page changed its length (more rows, the bar's own room, a browser toolbar), or a script jumped: not a swipe.
  if (Math.abs(max - state.max) > 1 || Math.abs(top - state.top) > viewport) return { ...state, anchor: top, top, max };
  if (state.away) {
    const anchor = Math.max(state.anchor, top);
    return anchor - top >= SHOW_AFTER ? { away: false, anchor: top, top, max } : { away: true, anchor, top, max };
  }
  const anchor = Math.min(state.anchor, top);
  const room = max >= TAB_BAR_ROOM * 2 && max - top > TAB_BAR_ROOM;
  return room && top - anchor >= HIDE_AFTER ? { away: true, anchor: top, top, max } : { away: false, anchor, top, max };
}

/** The box the app itself is scrolling, until a finger moves again. */
let appScrolled: EventTarget | null = null;
/** Scroll without counting as the person's own scrolling (lyrics that follow the song). */
export function scrollByApp(element: HTMLElement, options: ScrollToOptions): void {
  appScrolled = element;
  element.scrollTo?.(options);
}
/** After the finger has left, scrolling runs on; a pause this long ends it. */
const RUN_ON_MS = 200;

/** Follow every scroll of `main` (or of the document, where the page itself scrolls). Returns the stop function.
 *  With `fingerOnly` only scrolling that a finger on `main` started counts, not the app's own. */
export function watchScrollAway(main: HTMLElement, page: { on: () => boolean; top: () => number }, onChange: (away: boolean) => void, { fingerOnly = false } = {}) {
  let state = scrollAwayStart();
  let touching = false, byFinger = false;
  let rest: ReturnType<typeof setTimeout> | undefined;
  const runOn = () => { clearTimeout(rest); if (!touching) rest = setTimeout(() => { byFinger = false; }, RUN_ON_MS); };
  const onTouch = (event: TouchEvent) => {
    touching = event.touches.length > 0;
    if (event.type === "touchmove") {
      // Another finger on a control outside (the player bar) keeps everything as it is.
      byFinger = [...event.touches].every(touch => touch.target instanceof Node && main.contains(touch.target));
      appScrolled = null;
    }
    runOn();
  };
  let scroller: EventTarget | null = null;
  const onScroll = (event: Event) => {
    const target = event.target;
    let top: number, max: number, viewport: number;
    if (page.on()) {
      if (target !== document) return;
      const root = document.documentElement;
      top = page.top(); viewport = window.innerHeight; max = root.scrollHeight - viewport;
    } else {
      // Only the page's own list, never a chip row or a small box inside it.
      if (!(target instanceof HTMLElement) || !main.contains(target) || target.clientHeight < main.clientHeight / 2) return;
      top = target.scrollTop; viewport = target.clientHeight; max = target.scrollHeight - viewport;
    }
    if (target !== scroller) { scroller = target; state = { ...state, anchor: top, top, max }; }
    if (fingerOnly) {
      runOn();
      if (!byFinger || appScrolled === target) {
        // A list that became too short to scroll (queue cleared) leaves no way to bring the bar back.
        const stuck = state.away && max <= TOP_ZONE;
        state = { away: state.away && !stuck, anchor: top, top, max };
        if (stuck) onChange(false);
        return;
      }
    }
    const next = scrollAway(state, top, max, viewport);
    const changed = next.away !== state.away;
    // First the state: the owner may answer with show().
    state = next;
    if (changed) onChange(next.away);
  };
  document.addEventListener("scroll", onScroll, { capture: true, passive: true });
  const touches = fingerOnly ? ["touchstart", "touchmove", "touchend", "touchcancel"] as const : [];
  for (const type of touches) document.addEventListener(type, onTouch, { capture: true, passive: true });
  return {
    show() { if (state.away) onChange(false); state = { ...state, away: false, anchor: state.top }; },
    stop() {
      clearTimeout(rest);
      document.removeEventListener("scroll", onScroll, { capture: true });
      for (const type of touches) document.removeEventListener(type, onTouch, { capture: true });
    },
  };
}
