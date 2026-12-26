/** Whether the person left lyric translation switched on. Stored on this device and shared by every lyrics view. */
export const lyricsTranslationOnKey = "burrata.lyrics-translation-on.v1";
function stored(): boolean { try { return localStorage.getItem(lyricsTranslationOnKey) === "1"; } catch { return false; } }
let on = $state(stored());
export const lyricsTranslationChoice = {
  get on() { return on; },
  set(value: boolean) { on = value; try { localStorage.setItem(lyricsTranslationOnKey, value ? "1" : "0"); } catch { /* this session only */ } },
};
