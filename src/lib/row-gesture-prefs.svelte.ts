/** Device-local list-row touch preferences (Settings -> Rows): swipe actions and the optional split long-press. */
export type SwipeAction = "next" | "queue" | "like" | "none";
export const SWIPE_ACTIONS: readonly { id: SwipeAction; label: string }[] = [
  { id: "next", label: "Play next" }, { id: "queue", label: "Add to queue" }, { id: "like", label: "Add to Liked Songs" }, { id: "none", label: "Nothing" },
];
const KEY = "burrata.row-gestures.v1";
type Stored = { swipeRight: SwipeAction; swipeLeft: SwipeAction; splitLongPress: boolean; splitHintSeen: boolean };
const DEFAULTS: Stored = { swipeRight: "next", swipeLeft: "queue", splitLongPress: true, splitHintSeen: false };

function load(): Stored {
  try {
    const raw = typeof localStorage === "undefined" ? null : localStorage.getItem(KEY);
    const parsed = raw ? JSON.parse(raw) as Partial<Stored> : {};
    const valid = (value: unknown): value is SwipeAction => SWIPE_ACTIONS.some(action => action.id === value);
    return {
      swipeRight: valid(parsed.swipeRight) ? parsed.swipeRight : DEFAULTS.swipeRight,
      swipeLeft: valid(parsed.swipeLeft) ? parsed.swipeLeft : DEFAULTS.swipeLeft,
      splitLongPress: parsed.splitLongPress !== false, // default on; only an explicit stored false keeps it off
      splitHintSeen: parsed.splitHintSeen === true,
    };
  } catch { return { ...DEFAULTS }; }
}

class RowGesturePrefs {
  #state = $state<Stored>(load());
  get swipeRight() { return this.#state.swipeRight; }
  get swipeLeft() { return this.#state.swipeLeft; }
  get splitLongPress() { return this.#state.splitLongPress; }
  get splitHintSeen() { return this.#state.splitHintSeen; }
  set(patch: Partial<Stored>) {
    this.#state = { ...this.#state, ...patch };
    try { localStorage.setItem(KEY, JSON.stringify(this.#state)); } catch { /* private mode */ }
  }
  reload() { this.#state = load(); }
}
export const rowGesturePrefs = new RowGesturePrefs();

/** Where a long press landed on a row: the right third opens the menu when split long-press is on, anywhere else selects. */
export function longPressTarget(x: number, rect: { left: number; width: number }, split: boolean): "select" | "menu" {
  return split && rect.width > 0 && x >= rect.left + rect.width * (2 / 3) ? "menu" : "select";
}
