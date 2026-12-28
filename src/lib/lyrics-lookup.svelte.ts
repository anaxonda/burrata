/** Whether words in lyrics can be looked up, and what a click or tap in them does. Off until switched on; stored on this device. */
export const lyricsLookupKey = "burrata.lyrics-lookup.v1", lyricsClickKey = "burrata.lyrics-click.v1", phraseModelsKey = "burrata.lyrics-phrase-models.v2";
/** The AI model of the host's translation connection, and when it gets words: only after the free service failed, or every time. */
export type PhraseModel = { use: "fallback" | "direct"; baseUrl: string; model: string };
export type LyricsAction = "jump" | "word";
const read = (key: string) => { try { return localStorage.getItem(key); } catch { return null; } };
const write = (key: string, value: string) => { try { localStorage.setItem(key, value); } catch { /* this session only */ } };
let on = $state(read(lyricsLookupKey) === "1");
let click = $state<LyricsAction>(read(lyricsClickKey) === "word" ? "word" : "jump");
// Storage events refresh open controls. A lookup or edit can beat the event, so always read storage.
let permissionRevision = $state(0);
if (typeof window !== "undefined") window.addEventListener("storage", event => {
  if (event.key === phraseModelsKey || event.key === null) permissionRevision++;
});
function permissions(): string[] {
  try {
    const list: unknown = JSON.parse(read(phraseModelsKey) ?? "[]");
    return Array.isArray(list) ? list.filter(item => typeof item === "string") : [];
  } catch { return []; }
}
/** The host that the models belong to. A desktop app may show the one of another device. */
let host = typeof location === "undefined" ? "" : location.origin;
export const setLyricsHost = (id: string) => { host = id; };
const permission = (model: PhraseModel) => JSON.stringify([host, model.use, model.baseUrl.trim(), model.model.trim()]);
/** Who gets the words, for people. */
export const modelProvider = ({ baseUrl, model }: PhraseModel): string => {
  let name = ""; try { name = new URL(baseUrl.trim()).host; } catch { /* named below */ }
  const provider = name === "openrouter.ai" ? "OpenRouter" : name === "api.openai.com" ? "OpenAI" : name || "your AI provider";
  return `${provider} (${model.trim()})`;
};
export const lyricsLookup = {
  get on() { return on; },
  set(value: boolean) { on = value; write(lyricsLookupKey, value ? "1" : "0"); },
  get click() { return click; },
  setClick(value: LyricsAction) { click = value; write(lyricsClickKey, value); },
  /** Whether selected words may go to this AI model, which can cost money. Another model, use or host is another question. */
  allowsModel: (model: PhraseModel | null | undefined) => {
    void permissionRevision;
    return Boolean(model && permissions().includes(permission(model)));
  },
  allowModel(model: PhraseModel, value: boolean) {
    const one = permission(model);
    const allowed = [...permissions().filter(item => item !== one), ...(value ? [one] : [])];
    write(phraseModelsKey, JSON.stringify(allowed));
    permissionRevision++;
  },
};

/**
 * What a press on a word in the lyrics does while lookup is on; the only place that decides it, for mouse, touch and keys.
 * `other`: held, or with Shift. Lyrics that cannot be played from (no times, radio) have only the lookup.
 */
export const lyricsAction = (other: boolean, canJump: boolean): LyricsAction =>
  !canJump ? "word" : (click === "jump") !== other ? "jump" : "word";

/**
 * Whether a word that a dictionary knows also goes to the translation service by itself, when the song is translated into
 * another language than the English of the dictionaries. Switched off, the service is a link beside the meanings, as for English.
 */
export const TRANSLATES_KNOWN_WORDS = true;
