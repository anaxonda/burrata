/** Whether the person left lyric translation switched on. Stored on this device and shared by every lyrics view. */
export const lyricsTranslationOnKey = "burrata.lyrics-translation-on.v1";
function stored(): boolean { try { return localStorage.getItem(lyricsTranslationOnKey) === "1"; } catch { return false; } }
let on = $state(stored());
if (typeof window !== "undefined") window.addEventListener("storage", event => {
  if (event.key === lyricsTranslationOnKey || event.key === null) on = stored();
});
export const lyricsTranslationChoice = {
  // A new song can load before another tab's storage event arrives.
  get on() { return on && stored(); },
  set(value: boolean) { on = value; try { localStorage.setItem(lyricsTranslationOnKey, value ? "1" : "0"); } catch { /* A manual request still works, but cannot enable automatic requests. */ } },
};
