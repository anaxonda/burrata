/** Device-local "Double tap on artwork" preferences for Now Playing (touch only). */
export type SideTapAction = "skip" | "track";
export const SIDE_TAP_ACTIONS: readonly { id: SideTapAction; label: string }[] = [
  { id: "skip", label: "Skip within the song" }, { id: "track", label: "Previous or next track" },
];
export const SKIP_SECONDS = [5, 10, 15, 30] as const;
const KEY = "burrata.artwork-gestures.v1";
type Stored = { doubleTap: boolean; sides: SideTapAction; skipSeconds: number };
const DEFAULTS: Stored = { doubleTap: true, sides: "skip", skipSeconds: 10 };

function load(): Stored {
  try {
    const raw = typeof localStorage === "undefined" ? null : localStorage.getItem(KEY);
    const parsed = raw ? JSON.parse(raw) as Partial<Stored> : {};
    return {
      doubleTap: parsed.doubleTap !== false, // default on; only an explicit stored false keeps it off
      sides: SIDE_TAP_ACTIONS.some(action => action.id === parsed.sides) ? parsed.sides! : DEFAULTS.sides,
      skipSeconds: SKIP_SECONDS.some(seconds => seconds === parsed.skipSeconds) ? parsed.skipSeconds! : DEFAULTS.skipSeconds,
    };
  } catch { return { ...DEFAULTS }; }
}

class ArtworkGesturePrefs {
  #state = $state<Stored>(load());
  get doubleTap() { return this.#state.doubleTap; }
  get sides() { return this.#state.sides; }
  get skipSeconds() { return this.#state.skipSeconds; }
  set(patch: Partial<Stored>) {
    this.#state = { ...this.#state, ...patch };
    try { localStorage.setItem(KEY, JSON.stringify(this.#state)); } catch { /* private mode */ }
  }
  reload() { this.#state = load(); }
}
export const artworkGesturePrefs = new ArtworkGesturePrefs();
