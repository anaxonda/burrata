/** Whether words in lyrics can be looked up. Off until the person switches it on; stored on this device. */
export const lyricsLookupKey = "burrata.lyrics-lookup.v1";
function stored(): boolean { try { return localStorage.getItem(lyricsLookupKey) === "1"; } catch { return false; } }
let on = $state(stored());
export const lyricsLookup = {
  get on() { return on; },
  set(value: boolean) { on = value; try { localStorage.setItem(lyricsLookupKey, value ? "1" : "0"); } catch { /* this session only */ } },
};
