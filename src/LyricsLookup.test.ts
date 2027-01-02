// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Svelte internal client runtime has no public declarations
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
const call = vi.fn();
vi.mock("./lib/api", async original => ({ ...await original<object>(), call: (...args: unknown[]) => call(...args) }));
import { createClassComponent } from "svelte/legacy";
import { translationModel } from "./lib/ai-tasks";
import LyricsLookupPopup from "./LyricsLookupPopup.svelte";
import { handleHostBack, installBackStack, resetBackStackForTests } from "./lib/back-stack";
import { timingContext } from "./test-lyrics-timing.svelte";
import LyricsPanel from "./LyricsPanel.svelte";
import LyricsLookupSettings from "./LyricsLookupSettings.svelte";
import { lyricsLookup, phraseModelsKey, setLyricsHost, type PhraseModel } from "./lib/lyrics-lookup.svelte";
import { translateLyricsInChunks, type TranslationProgress } from "./lib/lyrics-translation-progress";
import { lyricsTranslationChoice, lyricsTranslationOnKey } from "./lib/lyrics-translation-choice.svelte";

const track = { id: "s", provider: "youtube", providerId: "s", sourceUrl: "https://youtube.test/s", title: "Song", artist: "Artist", album: "Album", durationSeconds: 180, favorite: false, provenance: {} };
const LINES = ["Je t'aime et tu le sais", "Non, rien de rien, je ne suis pas là"].map((text, index) => ({ id: `l${index}`, timeSeconds: 10 + index * 10, text }));
const found = {
  word: "aime", page: "https://en.wiktionary.org/wiki/aime#French",
  entries: [{ word: "aime", kind: "Verb", base: "aimer", forms: ["first-person singular present of aimer"] }],
  senses: [{ word: "aimer", kind: "Verb", meanings: ["to love", "to like"], of: "aimer" }],
  tables: [{ word: "aimer", kind: "Verb", met: ["aime"], others: [{ name: "infinitive", met: false, singular: [], plural: [], any: ["aimer"] }], tenses: [{ name: "present", met: true, singular: [["aime"], ["aimes"], ["aime"]], plural: [], any: [] }] }],
  examples: [{ kind: "Verb", text: ["J'", "aime", " bien."], translation: ["I ", "like", " it."] }],
};
const FALLBACK: PhraseModel = { use: "fallback", baseUrl: "https://openrouter.ai/api/v1", model: "fixture" }, DIRECT: PhraseModel = { ...FALLBACK, use: "direct" };
let installed = true;
let answers: Record<string, (args: never) => unknown>;
let destroy: (() => void) | undefined;
const settle = async () => { for (let i = 0; i < 5; i++) { await new Promise(done => setTimeout(done, 0)); await tick(); } };
beforeEach(() => {
  HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) { this.open = true; };
  HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) { this.open = false; };
  Range.prototype.getBoundingClientRect ??= () => new DOMRect();
  installed = true;
  // Most tests press words to look them up; what a press does is tested by itself.
  lyricsLookup.setClick("word");
  answers = {
    list_dictionaries: () => ({ total: 3, hasMore: false, items: [{ language: "fr", name: "French", bytes: 6_198_933, installed }, { language: "es", name: "Spanish", bytes: 10_616_231, installed: false }, { language: "en", name: "English", bytes: 38_732_230, installed: false }] }),
    lookup_dictionary_word: ({ language }: { language: string }) => ({ language, name: "French", installed, bytes: 6_198_933, found: installed ? found : null }),
    download_dictionary: () => { installed = true; return { started: true }; },
    remove_dictionary: () => { installed = false; return { removed: true }; },
    translate_lyrics_phrase: ({ meanings }: { meanings?: boolean }) => ({ text: "I love you", targetLanguage: "en", provider: "googleFree", ...(meanings ? { meanings: [{ kind: "verb", words: ["love", "like"] }] } : {}) }),
    lookup_word_online: ({ language }: { language: string }) => ({ language, name: "French", found: { ...found, tables: [] } }),
    explain_lyrics_word: () => ({ meaning: "feels love", base: "aimer", grammar: "verb, present", idiom: "", model: "fixture" }),
  };
  call.mockReset();
  call.mockImplementation(async (name: string, args: never) => { if (!answers[name]) throw new Error(`no answer for ${name}`); return answers[name](args); });
});
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ""; localStorage.removeItem("burrata.lyrics-song-languages.v1"); setLyricsHost("here"); for (const model of [FALLBACK, DIRECT]) lyricsLookup.allowModel(model, false); lyricsTranslationChoice.set(false); lyricsLookup.set(false); window.getSelection()?.removeAllRanges(); });

async function show(props: Record<string, unknown> = {}, lyrics: Record<string, unknown> = { status: "synced", lines: LINES }) {
  const target = document.createElement("div"); document.body.append(target);
  const onSeek = vi.fn();
  const instance = mount(LyricsPanel, { target, context: timingContext(target), props: { track, absolutePosition: 0, pinned: true, onSeek, loadLyrics: async () => ({ provider: "lrclib", sourceHash: "h", ...lyrics }), wordLookup: { manage: true, translate: true, explain: true, words: true, ai: FALLBACK }, translateLyrics: vi.fn(), translationEnabled: true, translationCredentialPresent: true, ...props } as never });
  destroy = () => unmount(instance);
  await settle();
  return { target, onSeek };
}
const word = (text: string) => [...document.querySelectorAll<HTMLElement>("[data-word]")].find(node => node.textContent === text)!;
const popup = () => document.querySelector<HTMLElement>("dialog[aria-label='Dictionary'], dialog[aria-label='Translation']");
const button = (label: RegExp) => [...document.querySelectorAll<HTMLButtonElement>("button")].find(node => label.test(node.textContent ?? ""))!;
const click = async (node: HTMLElement) => { node.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 })); await settle(); };
const toggleTranslation = () => click(document.querySelector<HTMLElement>("[aria-label='Show translation']")!);
const pointer = (node: EventTarget, type: string, init: PointerEventInit = {}) => node.dispatchEvent(new PointerEvent(`pointer${type}`, { bubbles: true, cancelable: true, isPrimary: true, pointerId: 1, pointerType: "mouse", ...init }));
const rest = (ms: number) => new Promise(done => setTimeout(done, ms));
/** A press of this long, with the click a browser adds at its end. */
const press = async (node: HTMLElement, ms: number, init: PointerEventInit = {}) => { pointer(node, "down", init); await rest(ms); pointer(node, "up", init); await click(node); };
const lookups = () => call.mock.calls.filter(([name]) => name === "lookup_dictionary_word").map(([, args]) => args);

describe("looking up words in lyrics", () => {
  it("keeps repeated timing taps out of lookup and seeking", async () => {
    lyricsLookup.set(true);
    const { target, onSeek } = await show({ absolutePosition: 10 });
    await click(button(/^Timing…$/));
    await click(button(/^Tap along$/));
    const line = target.querySelector<HTMLElement>(".lyrics-set-line")!;
    await press(line, 10);
    await press(line, 10);
    expect(target.querySelector(".lyrics-timing-notice")?.textContent).toContain("2 taps");
    expect(lookups()).toEqual([]);
    expect(onSeek).not.toHaveBeenCalled();
    await click(button(/^Done$/));
    expect(word("t'aime")).toBeDefined();
  });

  it.each([false, true])("resizes without seeking or looking up words (lookup %s)", async enabled => {
    lyricsLookup.set(enabled);
    const { target, onSeek } = await show();
    const node = enabled ? word("t'aime") : target.querySelector<HTMLElement>(".lyrics-seek-line")!;
    const size = target.querySelector('[aria-label="Reset lyrics text size"]')!;
    const wheel = (ctrlKey: boolean) => node.dispatchEvent(new WheelEvent("wheel", { ctrlKey, deltaY: -1, bubbles: true, cancelable: true }));
    const touch = (type: string, ...xs: number[]) => node.dispatchEvent(Object.assign(new Event(type, { bubbles: true, cancelable: true }),
      { touches: xs.map(clientX => ({ target: node, clientX, clientY: 0 })) }));
    try {
      expect(wheel(false)).toBe(true);
      expect(wheel(true)).toBe(false);
      await click(node);
      expect(size.textContent).toBe("115%");
      pointer(node, "down", { pointerType: "touch" });
      expect(touch("touchstart", 0)).toBe(true);
      pointer(node, "down", { pointerType: "touch", pointerId: 2, isPrimary: false });
      expect(touch("touchstart", 0, 100)).toBe(false);
      expect(touch("touchmove", 0, 125)).toBe(false);
      await tick();
      expect(size.textContent).toBe("115%");
      expect(touch("touchmove", 0, 140)).toBe(false);
      await tick();
      expect(size.textContent).toBe("130%");
      expect(touch("touchmove", 0, 100)).toBe(false);
      expect(touch("touchend", 0)).toBe(false);
      pointer(node, "up", { pointerType: "touch" });
      expect(touch("touchend")).toBe(false);
      await click(node);
      expect(size.textContent).toBe("115%");
      expect(onSeek).not.toHaveBeenCalled();
      expect(lookups()).toEqual([]);
      expect(popup()).toBeNull();
      await press(node, 0);
      if (enabled) expect(popup()).toBeTruthy();
      else expect(onSeek).toHaveBeenCalledWith(10);
    } finally { localStorage.removeItem("burrata.lyrics-text-size.v1"); }
  });

  it.each(["inside", "outside"])("ignores a finger outside lyrics when lifting %s first", async first => {
    lyricsLookup.set(false);
    const { target, onSeek } = await show();
    const node = target.querySelector<HTMLElement>(".lyrics-seek-line")!;
    const outside = { target, clientX: 0, clientY: 0 };
    const inside = { target: node, clientX: 100, clientY: 0 };
    const touch = (contact: typeof inside, type: string, ...touches: typeof inside[]) =>
      contact.target.dispatchEvent(Object.assign(new Event(type, { bubbles: true, cancelable: true }), { touches }));
    touch(outside, "touchstart", outside);
    pointer(node, "down", { pointerType: "touch", pointerId: 2, isPrimary: false });
    expect(touch(inside, "touchstart", outside, inside)).toBe(true);
    inside.clientX = 150;
    expect(touch(inside, "touchmove", outside, inside)).toBe(true);
    const [a, b] = first === "inside" ? [inside, outside] : [outside, inside];
    touch(a, "touchend", b);
    touch(b, "touchend");
    await press(node, 0, { pointerType: "touch" });
    expect(target.querySelector('[aria-label="Reset lyrics text size"]')!.textContent).toBe("100%");
    expect(onSeek).toHaveBeenCalledWith(10);
  });

  it("changes nothing while it is off, or where it is not offered", async () => {
    const { target, onSeek } = await show();
    const plain = target.querySelector(".lyrics-scroll")!.outerHTML;
    expect(target.querySelector("[data-word], [data-lyric-line], .word-lookup, [tabindex='0']")).toBeNull();
    await click(target.querySelector<HTMLElement>(".lyrics-line-row p")!);
    expect(onSeek).not.toHaveBeenCalled();
    await click(target.querySelector<HTMLElement>(".lyrics-seek-line")!);
    expect(onSeek).toHaveBeenCalledWith(10);
    expect(call).not.toHaveBeenCalled();
    destroy?.(); document.body.innerHTML = "";
    lyricsLookup.set(true);
    const none = await show({ wordLookup: null });
    expect(none.target.querySelector(".lyrics-scroll")!.outerHTML).toBe(plain);
  });

  it("shows meaning, grammar, forms, examples and the source of a word", async () => {
    lyricsLookup.set(true);
    const { onSeek } = await show();
    await click(word("t'aime"));
    expect(lookups()).toEqual([{ language: "fr", word: "t'aime" }]);
    const text = popup()!.textContent!;
    for (const part of ["aime", "aime: 1st person singular present of aimer", "to love", "present", "je", "aimes", "like", "CC BY-SA 4.0"]) expect(text).toContain(part);
    expect([...popup()!.querySelectorAll(".met")].map(node => node.textContent)).toEqual(["aime", "aime"]);
    expect(popup()!.querySelector<HTMLAnchorElement>(".credit a")!.href).toBe(found.page);
    expect(onSeek).not.toHaveBeenCalled();
    await click(button(/Play from this line/));
    expect(onSeek).toHaveBeenCalledWith(10);
    expect(popup()).toBeNull();
  });

  it("still seeks beside the words, and by keyboard chooses a word", async () => {
    lyricsLookup.set(true);
    const { target, onSeek } = await show();
    await click(target.querySelectorAll<HTMLElement>(".lyrics-line-row p")[1]!);
    expect(onSeek).toHaveBeenLastCalledWith(20);
    await click(target.querySelector<HTMLElement>(".lyrics-seek-line")!);
    expect(onSeek).toHaveBeenLastCalledWith(10);
    const list = target.querySelector<HTMLElement>(".lyrics-scroll")!;
    const press = async (key: string) => { list.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true })); await settle(); };
    await press("Enter");
    expect(popup()).toBeNull();
    await press("ArrowRight"); await press("ArrowRight"); await press("Enter");
    expect(lookups()).toEqual([{ language: "fr", word: "t'aime" }]);
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true })); await settle();
    expect(popup()).toBeNull();
  });

  it("marks search hits inside words and keeps the text whole", async () => {
    lyricsLookup.set(true);
    const { target } = await show();
    await click(target.querySelector<HTMLElement>("[aria-label='Search lyrics']")!);
    const input = target.querySelector<HTMLInputElement>("input[type=search]")!;
    input.value = "ien, j"; input.dispatchEvent(new Event("input", { bubbles: true })); await settle();
    expect([...target.querySelectorAll("mark")].map(node => node.textContent).join("")).toBe("ien, j");
    expect(target.querySelectorAll("[data-lyrics-search-index]")).toHaveLength(1);
    expect([...target.querySelectorAll("[data-lyric-line]")].map(node => node.textContent)).toEqual(LINES.map(line => line.text));
  });

  const asked = () => call.mock.calls.map(([name]) => name).filter(name => name !== "list_dictionaries");

  it("answers from Wiktionary online without a dictionary, and downloads one only when asked", async () => {
    installed = false; lyricsLookup.set(true);
    await show();
    await click(word("sais"));
    expect(asked()).toEqual(["lookup_dictionary_word", "lookup_word_online"]);
    expect(call).toHaveBeenLastCalledWith("lookup_word_online", { language: "fr", word: "sais" });
    expect(popup()!.textContent).toContain("to love");
    expect(popup()!.textContent).toContain("CC BY-SA 4.0");
    await click(button(/^Download the French dictionary \(6 MB\) for all forms and offline use$/));
    expect(call).toHaveBeenCalledWith("download_dictionary", { language: "fr" });
    expect(popup()!.textContent).toContain("present");
    expect(button(/^Download/)).toBeUndefined();
  });

  it("asks the translation service about a word that Wiktionary does not have, unless that costs", async () => {
    installed = false; lyricsLookup.set(true);
    answers.lookup_word_online = () => ({ language: "fr", name: "French", found: null });
    await show();
    await click(word("sais"));
    expect(call).toHaveBeenLastCalledWith("translate_lyrics_phrase", { text: "sais", context: LINES[0]!.text, language: "fr", meanings: true });
    for (const part of ["I love you", "love, like", "Machine translation by Google Translate"]) expect(popup()!.textContent).toContain(part);
    destroy?.(); document.body.innerHTML = ""; call.mockClear();
    await show({ wordLookup: { manage: true, translate: true, words: false, ai: DIRECT } });
    await click(word("sais"));
    expect(asked()).toEqual(["lookup_dictionary_word", "lookup_word_online"]);
    expect(popup()!.textContent).toContain("There is no entry for this word.");
    await click(button(/^Translate with AI$/));
    expect(popup()!.textContent).toContain("love, like");
  });

  it("asks an AI model about the word in its line only on the button", async () => {
    lyricsLookup.set(true);
    await show();
    await click(word("sais"));
    expect(asked()).toEqual(["lookup_dictionary_word"]);
    await click(button(/^Explain with AI$/));
    expect(call).toHaveBeenLastCalledWith("explain_lyrics_word", { word: "sais", line: LINES[0]!.text, before: [], after: [LINES[1]!.text], language: "fr" });
    expect(popup()!.textContent).toContain("feels love");
    destroy?.(); document.body.innerHTML = "";
    await show({ wordLookup: { manage: true, translate: true, explain: false } });
    await click(word("sais"));
    expect(button(/^Explain with AI$/)).toBeUndefined();
  });

  it("looks up a word of the popup, and goes back", async () => {
    lyricsLookup.set(true);
    await show();
    await click(word("sais"));
    const inside = [...popup()!.querySelectorAll<HTMLElement>("[data-inside]")];
    await click(inside.find(node => node.textContent === "love" && node.dataset.inside === "en")!);
    expect(lookups().slice(-1)[0]).toEqual({ language: "en", word: "love" });
    expect(button(/Play from this line/)).toBeUndefined();
    await click(button(/Back/));
    expect(lookups().slice(-1)[0]).toEqual({ language: "fr", word: "sais" });
    expect(button(/Play from this line/)).toBeDefined();
    expect(button(/Back/)).toBeUndefined();
  });

  it("says plainly that there is no connection and no dictionary", async () => {
    installed = false; lyricsLookup.set(true);
    answers.lookup_word_online = () => { throw new Error("Wiktionary request failed; check the network"); };
    await show();
    await click(word("sais"));
    expect(popup()!.querySelector("[role=alert]")!.textContent).toBe("No connection to look this word up, and the French dictionary is not installed.");
    expect(button(/^Download the French/)).toBeDefined();
    expect(asked()).not.toContain("translate_lyrics_phrase");
  });

  it("shows the translation of the line that is there already", async () => {
    lyricsLookup.set(true);
    const translateLyrics = vi.fn(async (sourceHash: string, lines: { id: string }[]) => ({ sourceHash, targetLanguage: "en", provider: "googleFree", fallbackUsed: false, lines: lines.map((line, index) => ({ id: line.id, text: `line ${index + 1}` })) }));
    await show({ translateLyrics, translationLanguage: "en" });
    await click(word("rien"));
    expect(popup()!.querySelector(".this-line")).toBeNull();
    await click(popup()!.querySelector<HTMLElement>("[aria-label='Close']")!);
    await toggleTranslation();
    await click(word("rien"));
    expect(popup()!.querySelector(".this-line")!.textContent).toBe("This line: line 2");
    expect(translateLyrics).toHaveBeenCalledTimes(1);
    lyricsTranslationChoice.set(false);
  });

  it("tells why a download failed", async () => {
    installed = false; lyricsLookup.set(true);
    answers.download_dictionary = () => { throw new Error("No room"); };
    await show();
    await click(word("sais")); await click(button(/^Download/));
    expect(popup()!.querySelector("[role=alert]")!.textContent).toBe("No room");
  });

  it("gives a guest the words but neither downloads nor translation", async () => {
    installed = false; lyricsLookup.set(true);
    await show({ wordLookup: { manage: false, translate: false }, translateLyrics: null });
    await click(word("sais"));
    expect(popup()!.textContent).toContain("to love");
    expect(button(/^Download/)).toBeUndefined();
    expect(asked()).toEqual(["lookup_dictionary_word", "lookup_word_online"]);
    await click(popup()!.querySelector<HTMLElement>("[aria-label='Close']")!);
    window.getSelection()!.selectAllChildren(document.querySelector("[data-lyric-line]")!);
    document.dispatchEvent(new Event("selectionchange")); await new Promise(done => setTimeout(done, 300)); await settle();
    expect(popup()).toBeNull(); expect(asked()).not.toContain("translate_lyrics_phrase");
  });

  it("asks for the language when the song does not tell, and keeps the choice for the song", async () => {
    lyricsLookup.set(true);
    await show({}, { status: "unsynced", plainLyrics: "Oh la la\nHey hey" });
    await click(word("Hey"));
    expect(popup()!.textContent).toContain("Choose the language of the lyrics to see the entry");
    const select = popup()!.querySelector<HTMLSelectElement>("select")!;
    select.value = "es"; select.dispatchEvent(new Event("change", { bubbles: true })); await settle();
    expect(lookups()).toEqual([{ language: "es", word: "Hey", startsLine: true }]);
    expect(button(/Play from this line/)).toBeUndefined();
    await click(popup()!.querySelector<HTMLElement>("[aria-label='Close']")!);
    await click(word("la"));
    expect(lookups()[1].language).toBe("es");
  });

  it("translates selected words with the lines they are from", async () => {
    lyricsLookup.set(true);
    const { onSeek } = await show();
    const range = document.createRange();
    range.setStartBefore(word("tu")); range.setEndAfter(word("rien"));
    const selection = window.getSelection()!; selection.removeAllRanges(); selection.addRange(range);
    // The click at the end of the drag is no press.
    pointer(word("tu"), "down"); pointer(word("rien"), "move", { clientX: 80 });
    await rest(700); expect(popup()).toBeNull();
    pointer(word("rien"), "up", { clientX: 80 }); await click(word("rien"));
    expect(popup()).toBeNull();
    await rest(350); await settle();
    expect(call).toHaveBeenCalledWith("translate_lyrics_phrase", { text: "tu le sais\nNon, rien", context: LINES.map(line => line.text).join("\n"), language: "fr" });
    expect(popup()!.textContent).toContain("I love you");
    expect(popup()!.textContent).toContain("tu le sais / Non, rien");
    expect([...document.querySelectorAll(".asked")].map(node => node.textContent)).toEqual(["tu", "le", "sais", "Non", "rien"]);
    expect(popup()!.textContent).toContain("French to English · Machine translation by Google Translate");
    // Closing a phrase also releases the selection.
    await click(popup()!.querySelector<HTMLElement>("[aria-label='Close']")!);
    lyricsLookup.setClick("jump");
    await press(word("sais"), 0);
    expect(selection.isCollapsed).toBe(true);
    await rest(350); await settle();
    expect(popup()).toBeNull(); expect(lookups()).toEqual([]);
    expect(onSeek).toHaveBeenCalledWith(10);
  });

  it("asks again when only the lyrics translation task model changes", async () => {
    const settings = { model: DIRECT.model, taskModels: { lyricsTranslation: "  ", wordExplanations: "explain" } };
    const connection = () => ({ ...DIRECT, model: translationModel(settings) });
    lyricsLookup.allowModel(DIRECT, true);
    const component = createClassComponent({ component: LyricsLookupSettings, target: document.body, props: { ai: connection() } });
    destroy = () => component.$destroy();
    const checked = () => document.querySelector<HTMLInputElement>("#lyrics-ai-setting")!.checked;
    await settle();
    expect(checked()).toBe(true);
    settings.taskModels.lyricsTranslation = " new-translator ";
    component.$set({ ai: connection() });
    await settle();
    expect(connection().model).toBe("new-translator");
    expect(checked()).toBe(false);
  });

  it("requires a new word translation decision after the connection changes", async () => {
    const replacement = { ...DIRECT, model: "dearer" };
    const reload = vi.fn(async () => { component.$set({ ai: replacement }); });
    const component = createClassComponent({ component: LyricsLookupPopup, target: document.body, props: {
      request: { kind: "word", word: "sais", line: LINES[0]!.text, longer: [], before: [], after: [], startsLine: false, page: false, rect: new DOMRect() },
      language: "fr", onLanguage: vi.fn(), onClose: vi.fn(), translate: true, translationReady: true, ai: DIRECT, reload,
    } });
    destroy = () => component.$destroy();
    await settle();
    expect(popup()!.textContent).toContain("Sends this word and its line to OpenRouter (fixture). This can cost money.");
    answers.translate_lyrics_phrase = () => { throw new Error("The AI connection was changed. Allow it again to use it"); };
    await click(button(/^Translate with AI$/));
    expect(reload).toHaveBeenCalledOnce();
    expect(phrases()).toEqual([expect.objectContaining({ allowModel: DIRECT })]);
    expect(button(/^Retry$/)).toBeUndefined();
    expect(popup()!.textContent).toContain("OpenRouter (dearer)");
    await click(button(/^Translate with AI$/));
    expect(phrases()[1]).toHaveProperty("allowModel", replacement);
    expect(lyricsLookup.allowsModel(replacement)).toBe(false);
  });

  it("honors another window's revocation before its storage event and keeps it revoked on edit", async () => {
    lyricsLookup.set(true);
    lyricsLookup.allowModel(DIRECT, true);
    const { target } = await show({ wordLookup: { manage: true, translate: true, words: false, ai: DIRECT } });
    const frame = document.createElement("iframe");
    document.body.append(frame);
    const other = frame.contentWindow!.localStorage;
    const settings = mount(LyricsLookupSettings, { target: document.body, props: { ai: DIRECT } });
    const closePanel = destroy;
    destroy = () => { unmount(settings); closePanel?.(); };
    await settle();
    const box = document.querySelector<HTMLInputElement>("#lyrics-ai-setting")!;
    expect(box.checked).toBe(true);
    const grant = other.getItem(phraseModelsKey)!;
    other.setItem(phraseModelsKey, "[]");
    await settle();
    expect(box.checked).toBe(false);
    other.setItem(phraseModelsKey, grant);
    await settle();
    expect(box.checked).toBe(true);
    // Delay delivery to exercise the independent check at submission and write time.
    const delay = (event: StorageEvent) => event.stopImmediatePropagation();
    window.addEventListener("storage", delay, true);
    try {
      other.setItem(phraseModelsKey, "[]");
      await select(target.querySelector("[data-lyric-line]")!);
      expect(phrases()).toEqual([]);
      expect(button(/^Allow AI for selected lyrics$/)).toBeDefined();
      lyricsLookup.allowModel(FALLBACK, true);
      for (const storage of [other, localStorage]) {
        expect(JSON.parse(storage.getItem(phraseModelsKey)!)).toEqual([expect.stringContaining("fallback")]);
      }
    } finally { window.removeEventListener("storage", delay, true); }
  });

  it("keeps an open phrase actionable when another tab grants permission", async () => {
    lyricsLookup.set(true);
    lyricsLookup.allowModel(DIRECT, true);
    const grant = localStorage.getItem(phraseModelsKey)!;
    lyricsLookup.allowModel(DIRECT, false);
    await show({ wordLookup: { manage: true, translate: true, words: false, ai: DIRECT } });
    await select(document.querySelector("[data-lyric-line]")!);
    expect(button(/^Allow AI for selected lyrics$/)).toBeDefined();
    const frame = document.createElement("iframe");
    document.body.append(frame);
    frame.contentWindow!.localStorage.setItem(phraseModelsKey, grant);
    await settle();
    expect(phrases()).toEqual([]);
    await click(button(/^Allow AI for selected lyrics$/));
    expect(phrases()).toEqual([expect.objectContaining({ allowModel: DIRECT })]);
    expect(popup()!.textContent).toContain("I love you");
  });

  it("asks an AI model for a phrase only on the button", async () => {
    lyricsLookup.set(true);
    await show({ wordLookup: { manage: true, translate: true, words: false, ai: DIRECT } });
    window.getSelection()!.selectAllChildren(document.querySelector("[data-lyric-line]")!);
    document.dispatchEvent(new Event("selectionchange")); await rest(350); await settle();
    expect(asked()).toEqual([]);
    await click(button(/^Allow AI for selected lyrics$/));
    expect(popup()!.textContent).toContain("I love you");
    // Once agreed, the next phrase is translated at once.
    expect(phrases()).toEqual([expect.objectContaining({ allowModel: DIRECT })]);
  });

  it("asks before a phrase may cost money when the free service fails", async () => {
    lyricsLookup.set(true);
    answers.translate_lyrics_phrase = ({ allowModel }: { allowModel?: object }) => { if (!allowModel) throw new Error("Google Translate is temporarily rate limited; try again later or retry with fallback"); return { text: "from the model", targetLanguage: "en", provider: "openRouter", model: "fixture" }; };
    await show({ wordLookup: { manage: true, translate: true, explain: false, words: true, ai: FALLBACK } });
    await select(document.querySelector("[data-lyric-line]")!);
    expect(phrases()).toHaveLength(1); expect(phrases()[0]).not.toHaveProperty("allowModel");
    expect(popup()!.querySelector("[role=alert]")!.textContent).toBe("Google Translate isn't available right now. Try again later.");
    await click(button(/^Retry$/));
    expect(phrases()[1]).not.toHaveProperty("allowModel");
    await click(button(/^Allow AI for selected lyrics$/));
    expect(phrases()).toHaveLength(3); expect(phrases()[2]).toHaveProperty("allowModel", FALLBACK);
    expect(popup()!.textContent).toContain("from the model");
    // Without an AI service there is nothing to allow.
    destroy!(); document.body.innerHTML = "";
    await show({ wordLookup: { manage: true, translate: true, explain: false, words: true, ai: null } });
    await select(document.querySelector("[data-lyric-line]")!);
    expect(button(/^Retry$/)).toBeDefined(); expect(button(/^Allow AI for selected lyrics$/)).toBeUndefined();
  });

  it("asks again for another use, model or host, and when the host knows better", async () => {
    lyricsLookup.set(true); setLyricsHost("here");
    lyricsLookup.allowModel(FALLBACK, true);
    const open = async (ai: PhraseModel, more = {}) => {
      destroy?.(); document.body.innerHTML = ""; window.getSelection()!.removeAllRanges(); call.mockClear();
      await show({ wordLookup: { manage: true, translate: true, explain: true, words: ai.use === "fallback", ai, ...more } });
      await select(document.querySelector("[data-lyric-line]")!);
    };
    await open(FALLBACK);
    expect(phrases()).toEqual([expect.objectContaining({ allowModel: FALLBACK })]);
    // Allowed for a failure of the free service: not for every phrase.
    await open(DIRECT);
    expect(phrases()).toEqual([]); expect(button(/^Allow AI for selected lyrics$/)).toBeDefined();
    expect(popup()!.textContent).toContain("go to OpenRouter (fixture) and may cost money.");
    await open({ ...FALLBACK, model: "dearer" });
    expect(phrases()).toHaveLength(1); expect(phrases()[0]).not.toHaveProperty("allowModel");
    setLyricsHost("elsewhere"); await open(FALLBACK);
    expect(phrases()[0]).not.toHaveProperty("allowModel");
    setLyricsHost("here");
    // Changed on another device: the settings are read again.
    answers.translate_lyrics_phrase = () => { throw new Error("The AI connection was changed. Allow it again to use it"); };
    const reload = vi.fn(async () => {});
    await open(FALLBACK, { reload });
    expect(reload).toHaveBeenCalledTimes(1); expect(phrases()).toHaveLength(1);
    expect(localStorage.getItem(phraseModelsKey)).not.toContain("key");
  });

  it.each(["enabled", "revoked", "delayed"])("never sends the song from the lookup picker with whole-song translation %s", async state => {
    lyricsLookup.set(true);
    lyricsTranslationChoice.set(true);
    let connection = DIRECT;
    const translateLyrics = vi.fn(async (sourceHash: string, _lines: unknown, _progress: unknown, _signal: AbortSignal, options?: {targetLanguage?: string}) => ({ sourceHash, targetLanguage: options?.targetLanguage ?? "en", provider: "openRouter", model: connection.model, fallbackUsed: false, lines: LINES }));
    const props = { translateLyrics, changeTranslationLanguage: vi.fn(async () => {}), wordLookup: { manage: true, translate: true, words: false, ai: DIRECT } };
    const { target } = await show(props);
    expect(translateLyrics).toHaveBeenCalledOnce();
    translateLyrics.mockClear();
    await click(word("sais"));
    const frame = document.createElement("iframe");
    document.body.append(frame);
    const delay = (event: StorageEvent) => event.stopImmediatePropagation();
    if (state === "delayed") window.addEventListener("storage", delay, true);
    try {
      if (state !== "enabled") {
        frame.contentWindow!.localStorage.setItem(lyricsTranslationOnKey, "0");
        connection = { ...DIRECT, model: "dearer" };
        await settle();
      }
      expect(target.querySelector("[aria-label='Show translation']")!.getAttribute("aria-pressed")).toBe(state === "revoked" ? "false" : "true");
      await click(popup()!.querySelector<HTMLElement>(".lookup-language")!);
      await choose("Swedish");
      expect(popup()!.querySelector(".lookup-language")!.textContent).toContain("Swedish");
      expect(translateLyrics).not.toHaveBeenCalled();
      expect(phrases()).toEqual([]);
      if (state === "enabled") {
        await click(popup()!.querySelector<HTMLElement>("[aria-label='Close']")!);
        const retry = target.querySelector<HTMLButtonElement>(".translation-notice button")!;
        expect(retry?.textContent).toBe("Retry translation");
        expect(translateLyrics).not.toHaveBeenCalled();
        await click(retry);
        expect(translateLyrics).toHaveBeenCalledOnce();
        expect(translateLyrics.mock.calls[0]?.[4]?.targetLanguage).toBe("sv");
        expect(target.querySelector(".translation-notice")).toBeNull();
      }
      if (state === "delayed") {
        destroy!(); document.body.innerHTML = "";
        await show({ ...props, track: { ...track, id: "next", title: "Next" }, wordLookup: { ...props.wordLookup, ai: connection } });
        expect(translateLyrics).not.toHaveBeenCalled();
      }
    } finally { window.removeEventListener("storage", delay, true); }
  });

  it.each([
    { revoke: "storage", transcript: false },
    { revoke: "switch", transcript: true },
    { revoke: "storage", transcript: true },
  ])("stops whole-song batches after revocation via $revoke (transcript: $transcript)", async ({ revoke, transcript }) => {
    const lines = Array.from({ length: 30 }, (_, i) => ({ id: String(i), text: LINES[0]!.text, timeSeconds: i }));
    let release!: () => void;
    const pending = new Promise<void>(resolve => { release = resolve; });
    const request = vi.fn(async (start: number, end: number) => {
      await pending;
      return { sourceHash: "h", targetLanguage: "en", lines: lines.slice(start, end) };
    });
    let translationSignal!: AbortSignal;
    const translateLyrics = (hash: string, source: typeof lines, progress: TranslationProgress, signal: AbortSignal) => {
      translationSignal = signal;
      return translateLyricsInChunks(hash, source, request, progress, signal);
    };
    const captions = vi.fn(() => ({ language: "fr", lines: LINES }));
    answers.get_current_youtube_transcript = captions;
    const { target } = await show({ translateLyrics, track: { ...track, providerId: "abcdefghijk" } }, { status: "synced", lines });
    const toggle = () => click(target.querySelector<HTMLButtonElement>("[aria-label='Show translation']")!);
    if (transcript) {
      await click(button(/^Show YouTube transcript$/));
      await click(button(/^Show song lyrics$/));
    }
    await toggle();
    expect(request).toHaveBeenCalledTimes(2);
    if (revoke === "switch") {
      await toggle();
      expect(translationSignal.aborted).toBe(true);
    } else localStorage.setItem(lyricsTranslationOnKey, "0");
    if (transcript) {
      await click(button(/^Show YouTube transcript$/));
      expect(target.querySelector("h2")?.textContent).toBe("YouTube transcript");
      expect(captions).toHaveBeenCalledOnce();
    }
    release();
    await settle();
    expect(request).toHaveBeenCalledTimes(2);
  });

  it("does not translate a bilingual song when only the target changes", async () => {
    lyricsLookup.set(true);
    const lines = ["Светлая заря", "The morning shines", "Тихое море", "The sea is calm", "Раннее лето", "The summer is warm", "Синее небо", "The sky is blue"].map((text, index) => ({ id: `b${index}`, timeSeconds: null, text }));
    const translateLyrics = vi.fn(async (sourceHash: string) => ({ sourceHash, targetLanguage: "sv", provider: "openRouter", model: "fixture", fallbackUsed: false, lines: lines.map(line => ({ id: line.id, text: "sv" })) }));
    const { target } = await show({ translateLyrics, wordLookup: { manage: true, translate: true, explain: true, words: false, ai: DIRECT } }, { status: "unsynced", plainLyrics: lines.map(line => line.text).join("\n"), lines });
    expect(target.querySelector(".translated-line")!.textContent).toBe("The morning shines");
    await click(word("заря")); await click(popup()!.querySelector<HTMLElement>(".lookup-language")!); await choose("Swedish");
    expect(popup()!.querySelector(".lookup-language")!.textContent).toContain("Swedish");
    expect(translateLyrics).not.toHaveBeenCalled(); expect(phrases()).toEqual([]);
    expect(target.querySelector(".translated-line")!.textContent).toBe("The morning shines");
    // Switched on by hand (first off, because the lyrics' own translation is shown).
    for (let i = 0; i < 2; i++) { await toggleTranslation(); }
    expect(translateLyrics).toHaveBeenCalledTimes(1);
  });

  it("asks again for the same words at another place", async () => {
    lyricsLookup.set(true);
    const lines = ["Oh ma vie", "Tu es dans la nuit", "Oh ma vie"].map((text, index) => ({ id: `p${index}`, timeSeconds: 10 + index, text }));
    await show({}, { status: "synced", lines });
    const at = (index: number) => document.querySelectorAll("[data-lyric-line]")[index]!;
    await select(at(0)); await select(at(0));
    expect(phrases()).toHaveLength(1);
    const first = popup();
    await select(at(2));
    expect(phrases()).toHaveLength(2); expect(first).not.toBeNull();
    expect(at(2).querySelectorAll(".asked")).toHaveLength(3); expect(at(0).querySelector(".asked")).toBeNull();
  });

  it("looks up a single word that is selected by dragging", async () => {
    lyricsLookup.set(true); lyricsLookup.setClick("jump");
    const { onSeek } = await show();
    pointer(word("sais"), "down"); pointer(word("sais"), "move", { clientX: 30 });
    window.getSelection()!.selectAllChildren(word("sais"));
    document.dispatchEvent(new Event("selectionchange"));
    pointer(word("sais"), "up", { clientX: 30 }); await click(word("sais")); await rest(350); await settle();
    expect(lookups()).toEqual([{ language: "fr", word: "sais" }]);
    expect(popup()!.getAttribute("aria-label")).toBe("Dictionary");
    document.dispatchEvent(new Event("selectionchange")); await rest(350); await settle();
    expect(lookups()).toHaveLength(1); expect(onSeek).not.toHaveBeenCalled(); expect(phrases()).toEqual([]);
  });

  it("tells a refrain by its place, not by its text", async () => {
    lyricsLookup.set(true);
    const lines = ["Je suis là pour toi", "Oh ma vie", "Tu es dans la nuit", "Oh ma vie", "Et le vent est froid"].map((text, index) => ({ id: `r${index}`, timeSeconds: 10 + index, text }));
    const translateLyrics = vi.fn(async (sourceHash: string) => ({ sourceHash, targetLanguage: "en", provider: "googleFree", fallbackUsed: false, lines: lines.map((line, index) => ({ id: line.id, text: `translated ${index}` })) }));
    for (const status of ["synced", "unsynced"]) {
      call.mockClear();
      await show({ translateLyrics }, { status, lines: lines.map(line => ({ ...line, timeSeconds: status === "synced" ? line.timeSeconds : null })) });
      const second = () => [...document.querySelectorAll<HTMLElement>("[data-word]")].filter(node => node.textContent === "vie")[1]!;
      await click(second()); await click(button(/^Explain with AI$/));
      expect(call).toHaveBeenCalledWith("explain_lyrics_word", expect.objectContaining({ line: "Oh ma vie", before: ["Je suis là pour toi", "Oh ma vie", "Tu es dans la nuit"], after: ["Et le vent est froid"] }));
      await click(popup()!.querySelector<HTMLElement>("[aria-label='Close']")!);
      await toggleTranslation();
      await click(second());
      expect(popup()!.querySelector(".this-line")!.textContent).toContain("translated 3");
      destroy!(); destroy = undefined; document.body.innerHTML = ""; lyricsTranslationChoice.set(false);
    }
  });

  it("translates captions in a language without a dictionary, also in a browser that cannot cut its words", async () => {
    lyricsLookup.set(true);
    const text = "ฉันรักเธอมาก", captions = { language: "th", automatic: false, lines: [{ id: "c1", timeSeconds: 1, text }] };
    answers.get_current_youtube_transcript = () => captions;
    const playing = { ...track, providerId: "_l1DbqVacBc", sourceUrl: "https://www.youtube.com/watch?v=_l1DbqVacBc" };
    const open = async () => { await show({ transcriptTrack: playing }); await click(button(/^Show YouTube transcript$/)); };
    await open();
    await select(document.querySelector("[data-lyric-line]")!);
    expect(phrases()).toEqual([expect.objectContaining({ text, language: "th" })]);
    await click(popup()!.querySelector<HTMLElement>("[aria-label='Close']")!);
    window.getSelection()!.removeAllRanges();
    await click(document.querySelector<HTMLElement>("[data-word]")!);
    // Nothing here can look it up: only the translation service is asked.
    expect(lookups()).toEqual([]); expect(asked()).not.toContain("lookup_word_online");
    expect(phrases()[1]).toMatchObject({ language: "th", meanings: true });
    expect(popup()!.querySelector(".lookup-language")!.textContent).toContain("Thai → English");
    destroy!(); destroy = undefined; document.body.innerHTML = ""; call.mockClear();
    const Segmenter = Object.getOwnPropertyDescriptor(Intl, "Segmenter")!;
    Object.defineProperty(Intl, "Segmenter", { configurable: true, value: undefined });
    try {
      // Another language, because the way to cut one is kept.
      captions.language = "lo"; captions.lines[0]!.text = "ຂ້ອຍຮັກເຈົ້າ";
      await open();
      expect(document.querySelectorAll("[data-word]")).toHaveLength(1);
      const letters = document.createTreeWalker(document.querySelector("[data-word]")!, NodeFilter.SHOW_TEXT).nextNode()!, range = document.createRange();
      range.setStart(letters, 0); range.setEnd(letters, 7);
      window.getSelection()!.removeAllRanges(); window.getSelection()!.addRange(range);
      document.dispatchEvent(new Event("selectionchange")); await rest(350); await settle();
      expect(phrases()).toEqual([expect.objectContaining({ text: "ຂ້ອຍຮັກ", language: "lo" })]);
    } finally { Object.defineProperty(Intl, "Segmenter", Segmenter); }
  });

  it("never jumps when a held touch is taken over or the lyrics scroll, whatever holding does", async () => {
    lyricsLookup.set(true);
    const touch = { pointerType: "touch" };
    for (const click of ["jump", "word"] as const) for (const scrolls of [false, true]) {
      lyricsLookup.setClick(click);
      const { target, onSeek } = await show();
      pointer(word("sais"), "down", touch); await rest(500);
      expect(document.querySelector(".held")).not.toBeNull();
      if (scrolls) target.querySelector(".lyrics-scroll")!.dispatchEvent(new Event("scroll"));
      pointer(word("sais"), "cancel", touch); document.dispatchEvent(new Event("selectionchange")); await rest(350); await settle();
      expect(onSeek, `${click} ${scrolls}`).not.toHaveBeenCalled();
      expect(document.querySelector(".held")).toBeNull();
      // Holding for a lookup is what the browser's own selection takes over.
      expect(popup() !== null, `${click} ${scrolls}`).toBe(click === "jump" && !scrolls);
      destroy!(); destroy = undefined; document.body.innerHTML = ""; window.getSelection()!.removeAllRanges();
    }
  });

  it("offers Google's opinion as a link beside Wiktionary when a word has meanings", async () => {
    lyricsLookup.set(true);
    await show();
    await click(word("sais"));
    const link = button(/^Google Translate$/);
    expect(link.closest(".credit")!.textContent).toContain("Wiktionary");
    expect(popup()!.textContent).toContain("sends this word and nearby lines to your AI service and may cost money.");
    expect(popup()!.querySelector(".lookup-tools")!.textContent).toBe("Explain with AI Play from this line");
    await click(link);
    expect(popup()!.textContent).toContain("love, like");
    expect(button(/^Google Translate$/)).toBeUndefined();
  });

  const phrases = () => call.mock.calls.filter(([name]) => name === "translate_lyrics_phrase").map(([, args]) => args);
  const select = async (node: Node) => { window.getSelection()!.selectAllChildren(node); document.dispatchEvent(new Event("selectionchange")); await rest(350); await settle(); };
  const ENGLISH = { status: "synced", lines: ["I was walking in the rain and you were there", "All that we have is the road and the light", "Do not tell me what you want"].map((text, index) => ({ id: `e${index}`, timeSeconds: 10 + index * 10, text })) };
  const choose = (name: string) => click([...popup()!.querySelectorAll<HTMLElement>("[role=option]")].find(node => node.textContent!.includes(name))!);

  it("shows both languages and lets the target be changed for this song", async () => {
    lyricsLookup.set(true);
    const changeTranslationLanguage = vi.fn(async () => {});
    await show({ changeTranslationLanguage });
    await click(word("sais"));
    const header = () => popup()!.querySelector<HTMLElement>(".lookup-language")!;
    expect(header().textContent).toContain("French → English");
    expect(popup()!.querySelector("[role=listbox]")).toBeNull();
    expect(asked()).not.toContain("translate_lyrics_phrase");
    await click(header()); await choose("Swedish");
    expect(changeTranslationLanguage).toHaveBeenCalledWith("sv");
    expect(header().textContent).toContain("French → Swedish");
    expect(popup()!.querySelector("[role=listbox]")).toBeNull();
    // The dictionary is in English: the translation comes first, and the meanings say so.
    expect(call).toHaveBeenCalledWith("translate_lyrics_phrase", { text: "sais", context: LINES[0]!.text, language: "fr", targetLanguage: "sv", meanings: true });
    const text = popup()!.querySelector(".lookup")!.textContent!;
    expect(text.indexOf("I love you")).toBeLessThan(text.indexOf("In English"));
    expect(text.indexOf("In English")).toBeLessThan(text.indexOf("to love"));
    await click(button(/^Explain with AI$/));
    expect(call).toHaveBeenCalledWith("explain_lyrics_word", expect.objectContaining({ targetLanguage: "sv" }));
    // Remembered for the song.
    destroy!(); document.body.innerHTML = "";
    await show(); await click(word("sais"));
    expect(header().textContent).toContain("French → Swedish");
  });

  it("corrects the language of the song below the target", async () => {
    lyricsLookup.set(true);
    await show();
    await click(word("sais")); await click(popup()!.querySelector<HTMLElement>(".lookup-language")!);
    const select = popup()!.querySelector<HTMLSelectElement>("select[aria-label='Language of the lyrics']")!;
    expect(select.compareDocumentPosition(popup()!.querySelector("[role=listbox]")!) & Node.DOCUMENT_POSITION_PRECEDING).toBeTruthy();
    select.value = "es"; select.dispatchEvent(new Event("change", { bubbles: true })); await settle();
    expect(lookups().slice(-1)[0]!.language).toBe("es");
    expect(popup()!.querySelector(".lookup-language")!.textContent).toContain("Spanish → English");
  });

  it("asks once what a phrase of a song in the main language is translated into", async () => {
    lyricsLookup.set(true);
    const changeTranslationLanguage = vi.fn(async () => {});
    await show({ changeTranslationLanguage }, ENGLISH);
    window.getSelection()!.selectAllChildren(document.querySelector("[data-lyric-line]")!);
    document.dispatchEvent(new Event("selectionchange")); await rest(350); await settle();
    expect(asked()).not.toContain("translate_lyrics_phrase");
    await choose("French");
    expect(changeTranslationLanguage).toHaveBeenCalledWith("fr");
    expect(call).toHaveBeenCalledWith("translate_lyrics_phrase", expect.objectContaining({ language: "en", targetLanguage: "fr" }));
    expect(popup()!.textContent).toContain("I love you");
  });

  it("uses the second language for songs in the main one, and never one a guest cannot use", async () => {
    lyricsLookup.set(true);
    await show({ translationOthers: { last: "fr" } }, ENGLISH);
    await click(word("rain"));
    expect(popup()!.querySelector(".lookup-language")!.textContent).toContain("English → French");
    expect(call).toHaveBeenCalledWith("translate_lyrics_phrase", expect.objectContaining({ text: "rain", targetLanguage: "fr" }));
    destroy!(); document.body.innerHTML = ""; call.mockClear();
    await show({ wordLookup: { manage: false, translate: false }, translateLyrics: null }, ENGLISH);
    await click(word("rain"));
    expect(popup()!.querySelector(".lookup-language")!.textContent).not.toContain("→");
    await click(popup()!.querySelector<HTMLElement>(".lookup-language")!);
    expect(popup()!.querySelector("[role=listbox]")).toBeNull();
    expect(asked()).not.toContain("translate_lyrics_phrase");
  });

  it("translates the whole song by the same rule", async () => {
    const translateLyrics = vi.fn(async (sourceHash: string, lines: { id: string }[], _progress: unknown, _signal: unknown, options?: { targetLanguage?: string }) => ({ sourceHash, targetLanguage: options?.targetLanguage ?? "en", provider: "googleFree", fallbackUsed: false, lines: lines.map((line, index) => ({ id: line.id, text: `rad ${index + 1}` })) }));
    const changeTranslationLanguage = vi.fn(async () => {});
    const { target } = await show({ translateLyrics, changeTranslationLanguage }, ENGLISH);
    await toggleTranslation();
    expect(translateLyrics).not.toHaveBeenCalled();
    expect(target.querySelector(".translation-ask span")!.textContent).toBe("These lyrics are already in English.");
    await click(target.querySelector<HTMLElement>("[aria-label='Translate into']")!);
    await click([...target.querySelectorAll<HTMLElement>("[role=option]")].find(node => node.textContent!.includes("Swedish"))!);
    expect(changeTranslationLanguage).toHaveBeenCalledWith("sv");
    expect(translateLyrics).toHaveBeenCalledTimes(1);
    expect(translateLyrics.mock.calls[0]![4]).toEqual({ targetLanguage: "sv" });
    expect(target.textContent).toContain("rad 1");
  });

  it("jumps on a click and looks up on hold, or the other way round", async () => {
    lyricsLookup.set(true); lyricsLookup.setClick("jump");
    const { target, onSeek } = await show();
    expect(target.querySelector(".word-press")).toBeNull();
    await press(word("sais"), 100);
    expect(onSeek).toHaveBeenCalledWith(10); expect(popup()).toBeNull(); onSeek.mockClear();
    pointer(word("sais"), "down"); await rest(500);
    expect(word("sais").classList.contains("held")).toBe(true);
    pointer(word("sais"), "up"); await click(word("sais"));
    expect(word("sais").classList.contains("held")).toBe(false);
    expect(popup()).not.toBeNull(); expect(onSeek).not.toHaveBeenCalled();
    // The word stays marked while the popup is open.
    expect([...document.querySelectorAll(".asked")]).toEqual([word("sais")]);
    await click(popup()!.querySelector<HTMLElement>("[aria-label='Close']")!);
    expect(document.querySelector(".asked")).toBeNull();
    lyricsLookup.setClick("word"); await settle();
    expect(target.querySelector(".word-press")).not.toBeNull();
    await press(word("sais"), 500);
    expect(onSeek).toHaveBeenCalledWith(10); expect(popup()).toBeNull();
    await press(word("sais"), 100);
    expect(popup()).not.toBeNull();
  });

  it("is no hold when the finger moves, the lyrics scroll or a second finger comes", async () => {
    lyricsLookup.set(true); lyricsLookup.setClick("jump");
    const { target, onSeek } = await show(), touch = { pointerType: "touch" };
    for (const disturb of [
      () => pointer(word("sais"), "move", { ...touch, clientY: 30 }),
      () => target.querySelector(".lyrics-scroll")!.dispatchEvent(new Event("scroll")),
      () => pointer(word("tu"), "down", { ...touch, pointerId: 2, isPrimary: false }),
    ]) {
      pointer(word("sais"), "down", touch); await rest(50); disturb(); await rest(500);
      pointer(word("sais"), "cancel", touch); await settle();
      expect(popup()).toBeNull(); expect(document.querySelector(".held")).toBeNull();
    }
    expect(onSeek).not.toHaveBeenCalled();
  });

  it.each(["Close", "Back", "outside"])("jumps on the first tap after dismissing a held word with %s", async way => {
    lyricsLookup.set(true); lyricsLookup.setClick("jump");
    const { onSeek } = await show(), touch = { pointerType: "touch" };
    pointer(word("tu"), "down", touch);
    if (way === "Back") installBackStack({ canGoBack: () => false, goBack: vi.fn() });
    // Native selection uses the text node. Replacing it with a new range can lose the handles.
    const text = document.createTreeWalker(word("tu"), NodeFilter.SHOW_TEXT).nextNode()!;
    window.getSelection()!.setBaseAndExtent(text, 0, text, 2);
    await rest(500);
    pointer(word("tu"), "cancel", touch); // browser takes over
    document.dispatchEvent(new Event("selectionchange")); await rest(350); await settle();
    expect(popup()).not.toBeNull();
    expect(window.getSelection()!.anchorNode).toBe(text);
    if (way === "Close") await click(popup()!.querySelector<HTMLElement>("[aria-label='Close']")!);
    else if (way === "Back") { handleHostBack(); resetBackStackForTests(); }
    else pointer(document.body, "down", touch);
    await settle();
    expect(popup()).toBeNull();
    expect(window.getSelection()!.isCollapsed).toBe(true);
    await press(word("rien"), 0, touch);
    expect(onSeek).toHaveBeenCalledWith(20);
  });

  it("keeps a phrase extended before the browser takes over the first hold", async () => {
    lyricsLookup.set(true); lyricsLookup.setClick("jump");
    await show();
    pointer(word("tu"), "down", { pointerType: "touch" });
    await rest(500);
    window.getSelection()!.getRangeAt(0).setEndAfter(word("rien"));
    pointer(word("tu"), "cancel", { pointerType: "touch" });
    await settle();
    expect(call).toHaveBeenCalledWith("translate_lyrics_phrase", expect.objectContaining({ text: "tu le sais\nNon, rien" }));
    expect(lookups()).toEqual([]);
  });

  it("selects a word held with a finger, and translates once it is extended to a phrase", async () => {
    lyricsLookup.set(true); lyricsLookup.setClick("jump");
    const { onSeek } = await show(), touch = { pointerType: "touch" };
    pointer(word("tu"), "down", touch); await rest(500);
    expect(window.getSelection()!.toString()).toBe("tu");
    // The browser takes over for its handles.
    pointer(word("tu"), "cancel", touch); await settle();
    expect(lookups()).toEqual([{ language: "fr", word: "tu" }]);
    // The lyrics stay in reach: the popup is not modal.
    expect(popup()!.getAttribute("aria-modal")).toBeNull();
    window.getSelection()!.getRangeAt(0).setEndAfter(word("rien"));
    document.dispatchEvent(new Event("selectionchange")); await rest(350); await settle();
    expect(call).toHaveBeenLastCalledWith("translate_lyrics_phrase", expect.objectContaining({ text: "tu le sais\nNon, rien" }));
    expect(document.querySelectorAll("dialog[open]")).toHaveLength(1);
    expect(popup()!.textContent).toContain("I love you");
    expect(onSeek).not.toHaveBeenCalled();
  });

  it("looks up on a click where there is nothing to jump to: without times, and on the radio", async () => {
    lyricsLookup.set(true); lyricsLookup.setClick("jump");
    const { target } = await show({}, { status: "unsynced", plainLyrics: LINES.map(line => line.text).join("\n") });
    expect(target.querySelector(".word-press")).not.toBeNull();
    await press(word("sais"), 0);
    expect(popup()).not.toBeNull();
    destroy?.(); document.body.innerHTML = "";
    const radio = await show({ track: { ...track, provider: "radio" } });
    await press(word("sais"), 0);
    expect(popup()).not.toBeNull(); expect(radio.onSeek).not.toHaveBeenCalled();
    expect(button(/Play from this line/)).toBeUndefined();
  });

  it("looks up words and translates the active radio line on the song clock without offering a jump", async () => {
    lyricsLookup.set(true); lyricsLookup.setClick("jump");
    const { target, onSeek } = await show({
      track: { ...track, provider: "radio_song" }, onStation: true, absolutePosition: 505,
      radio: { artist: track.artist, title: track.title, durationSeconds: 180,
        clock: { position: 500, songSeconds: 7, speed: 1, easeSeconds: 0, easeOver: 1 } },
    });
    // Stream second 505 is song second 12, before the second line.
    expect(word("t'aime").closest("p")?.getAttribute("aria-current")).toBe("true");
    await press(word("t'aime"), 0);
    expect(lookups()).toEqual([{ language: "fr", word: "t'aime" }]);
    expect(target.querySelector(".lyrics-seek-line")).toBeNull();
    expect(button(/Play from this line/)).toBeUndefined();
    await click(popup()!.querySelector<HTMLElement>("[aria-label='Close']")!);
    await select(target.querySelector('p[aria-current="true"] [data-lyric-line]')!);
    expect(phrases()).toContainEqual({ text: LINES[0]!.text, context: LINES[0]!.text, language: "fr" });
    expect(onSeek).not.toHaveBeenCalled();
  });

  it("gives Enter the click and Shift+Enter the other", async () => {
    lyricsLookup.set(true); lyricsLookup.setClick("jump");
    const { target, onSeek } = await show();
    const key = async (key: string, shiftKey = false) => { target.querySelector(".lyrics-scroll")!.dispatchEvent(new KeyboardEvent("keydown", { key, shiftKey, bubbles: true, cancelable: true })); await settle(); };
    await key("ArrowRight"); await key("Enter");
    expect(onSeek).toHaveBeenCalledWith(10); expect(popup()).toBeNull();
    await key("Enter", true);
    expect(lookups()).toHaveLength(1); expect(popup()).not.toBeNull();
  });

  it("does not follow the song while a word is open", async () => {
    lyricsLookup.set(true);
    const scrollTo = vi.fn();
    const target = document.createElement("div"); document.body.append(target);
    const { default: Harness } = await import("./LyricsLookupHarness.svelte");
    const instance = mount(Harness, { target, props: { lines: LINES, track } as never });
    destroy = () => unmount(instance);
    await settle();
    target.querySelector<HTMLElement>(".lyrics-scroll")!.scrollTo = scrollTo as never;
    const at = async (label: string) => { await click(target.querySelector<HTMLElement>(`[data-at="${label}"]`)!); };
    await click(word("sais"));
    await at("12");
    expect(scrollTo).not.toHaveBeenCalled();
    await click(popup()!.querySelector<HTMLElement>("[aria-label='Close']")!);
    await at("22");
    expect(scrollTo).toHaveBeenCalled();
  });
});

describe("the setting", () => {
  it("allows AI for the connection of now, whether lookup is on or not", async () => {
    setLyricsHost("here");
    const at = async (ai: PhraseModel | null) => {
      destroy?.(); document.body.innerHTML = "";
      const target = document.createElement("div"); document.body.append(target);
      const instance = mount(LyricsLookupSettings, { target, props: { ai } });
      destroy = () => unmount(instance);
      await settle();
      return target.querySelector<HTMLInputElement>("#lyrics-ai-setting");
    };
    expect(await at(null)).toBeNull();
    const box = (await at(FALLBACK))!;
    expect(box.checked).toBe(false);
    expect(document.body.textContent).toContain("Only when Google Translate fails. Sends the words you select and their lines to OpenRouter (fixture). This can cost money.");
    box.click(); await settle();
    expect(lyricsLookup.allowsModel(FALLBACK)).toBe(true);
    expect((await at(DIRECT))!.checked).toBe(false);
    expect(document.body.textContent).not.toContain("Only when Google Translate fails.");
    await at({ ...DIRECT, model: "dearer" });
    expect(document.body.textContent).toContain("OpenRouter (dearer)");
    const again = (await at(FALLBACK))!;
    expect(again.checked).toBe(true);
    again.click(); await settle();
    expect(lyricsLookup.allowsModel(FALLBACK)).toBe(false);
  });

  const open = async (manage: boolean) => {
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(LyricsLookupSettings, { target, props: { manage } });
    destroy = () => unmount(instance);
    await settle();
    return target;
  };
  it("is off at first, is kept on this device, and shows dictionaries only when on", async () => {
    const target = await open(true);
    const box = target.querySelector<HTMLInputElement>("#lyrics-lookup-setting")!;
    expect([box.checked, call.mock.calls.length]).toEqual([false, 0]);
    box.click(); await settle();
    expect(localStorage.getItem("burrata.lyrics-lookup.v1")).toBe("1");
    expect(target.textContent).toContain("French dictionary");
    await click(target.querySelector<HTMLElement>("[aria-label='Remove the French dictionary']")!);
    expect(call).toHaveBeenCalledWith("remove_dictionary", { language: "fr" });
    expect(target.textContent).not.toContain("French dictionary");
    const select = target.querySelector<HTMLSelectElement>("[aria-label='Dictionary to download']")!;
    select.value = "fr"; select.dispatchEvent(new Event("change", { bubbles: true })); await settle();
    await click(button(/^Download$/));
    expect(call).toHaveBeenCalledWith("download_dictionary", { language: "fr" });
    expect(target.textContent).toContain("French dictionary");
  });
  it("chooses what a click does, and says what holding does", async () => {
    lyricsLookup.set(true); lyricsLookup.setClick("jump");
    const target = await open(false), choice = target.querySelector<HTMLButtonElement>("#lyrics-click-setting")!;
    expect(choice.getAttribute("aria-label")).toBe("Click or tap in lyrics: Jump to that position");
    expect(target.textContent).toContain("Press and hold a word to look it up.");
    await click(choice);
    await click(button(/Look up the word/));
    expect(localStorage.getItem("burrata.lyrics-click.v1")).toBe("word");
    expect(target.textContent).toContain("Press and hold a word to jump to its line.");
  });
  it("has no dictionaries to manage for a guest", async () => {
    lyricsLookup.set(true); lyricsLookup.setClick("jump");
    const target = await open(false);
    expect(target.textContent).toContain("the server sends the word to Wiktionary");
    // The one control beside the switch is the guest's own click setting: nothing of the host's dictionaries.
    expect(target.querySelector("[aria-label^='Dictionary to download'], select")).toBeNull();
    expect([...target.querySelectorAll("button:not(details button)")].map(item => item.getAttribute("aria-label"))).toEqual(["Click or tap in lyrics: Jump to that position"]);
    expect(call).not.toHaveBeenCalled();
  });
});
