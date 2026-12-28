/** Whether words in lyrics can be looked up, and what a click or tap in them does. Off until switched on; stored on this device. */
export const lyricsLookupKey = "burrata.lyrics-lookup.v1", lyricsClickKey = "burrata.lyrics-click.v1";
export type LyricsAction = "jump" | "word";
const read = (key: string) => { try { return localStorage.getItem(key); } catch { return null; } };
const write = (key: string, value: string) => { try { localStorage.setItem(key, value); } catch { /* this session only */ } };
let on = $state(read(lyricsLookupKey) === "1");
let click = $state<LyricsAction>(read(lyricsClickKey) === "word" ? "word" : "jump");
export const lyricsLookup = {
  get on() { return on; },
  set(value: boolean) { on = value; write(lyricsLookupKey, value ? "1" : "0"); },
  get click() { return click; },
  setClick(value: LyricsAction) { click = value; write(lyricsClickKey, value); },
};

/**
 * What a press on a word in the lyrics does while lookup is on; the only place that decides it, for mouse, touch and keys.
 * `other`: held, or with Shift. Lyrics that cannot be played from (no times, radio) have only the lookup.
 */
export const lyricsAction = (other: boolean, canJump: boolean): LyricsAction =>
  !canJump ? "word" : (click === "jump") !== other ? "jump" : "word";
