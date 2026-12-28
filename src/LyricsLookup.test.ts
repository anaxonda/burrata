// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Svelte internal client runtime has no public declarations
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
const call = vi.fn();
vi.mock("./lib/api", async original => ({ ...await original<object>(), call: (...args: unknown[]) => call(...args) }));
import LyricsPanel from "./LyricsPanel.svelte";
import LyricsLookupSettings from "./LyricsLookupSettings.svelte";
import { lyricsLookup } from "./lib/lyrics-lookup.svelte";

const track = { id: "s", provider: "youtube", providerId: "s", sourceUrl: "https://youtube.test/s", title: "Song", artist: "Artist", album: "Album", durationSeconds: 180, favorite: false, provenance: {} };
const LINES = ["Je t'aime et tu le sais", "Non, rien de rien, je ne suis pas là"].map((text, index) => ({ id: `l${index}`, timeSeconds: 10 + index * 10, text }));
const found = {
  word: "aime", page: "https://en.wiktionary.org/wiki/aime#French",
  entries: [{ word: "aime", kind: "Verb", base: "aimer", forms: ["first-person singular present of aimer"] }],
  senses: [{ word: "aimer", kind: "Verb", meanings: ["to love", "to like"], of: "aimer" }],
  tables: [{ word: "aimer", kind: "Verb", met: ["aime"], others: [{ name: "infinitive", met: false, singular: [], plural: [], any: ["aimer"] }], tenses: [{ name: "present", met: true, singular: [["aime"], ["aimes"], ["aime"]], plural: [], any: [] }] }],
  examples: [{ kind: "Verb", text: ["J'", "aime", " bien."], translation: ["I ", "like", " it."] }],
};
let installed = true;
let answers: Record<string, (args: never) => unknown>;
let destroy: (() => void) | undefined;
const settle = async () => { for (let i = 0; i < 5; i++) { await new Promise(done => setTimeout(done, 0)); await tick(); } };
beforeEach(() => {
  HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) { this.open = true; };
  HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) { this.open = false; };
  installed = true;
  answers = {
    list_dictionaries: () => ({ dictionaries: [{ language: "fr", name: "French", bytes: 6_198_933, installed }, { language: "es", name: "Spanish", bytes: 10_616_231, installed: false }] }),
    lookup_dictionary_word: ({ language }: { language: string }) => ({ language, name: "French", installed, bytes: 6_198_933, found: installed ? found : null }),
    download_dictionary: () => { installed = true; return { started: true }; },
    remove_dictionary: () => { installed = false; return { removed: true }; },
    translate_lyrics_phrase: () => ({ text: "I love you", targetLanguage: "en" }),
  };
  call.mockReset();
  call.mockImplementation(async (name: string, args: never) => { if (!answers[name]) throw new Error(`no answer for ${name}`); return answers[name](args); });
});
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ""; lyricsLookup.set(false); window.getSelection()?.removeAllRanges(); });

async function show(props: Record<string, unknown> = {}, lyrics: Record<string, unknown> = { status: "synced", lines: LINES }) {
  const target = document.createElement("div"); document.body.append(target);
  const onSeek = vi.fn();
  const instance = mount(LyricsPanel, { target, props: { track, absolutePosition: 0, pinned: true, onSeek, loadLyrics: async () => ({ provider: "lrclib", sourceHash: "h", ...lyrics }), wordLookup: { manage: true, translate: true }, translateLyrics: vi.fn(), translationEnabled: true, translationCredentialPresent: true, ...props } as never });
  destroy = () => unmount(instance);
  await settle();
  return { target, onSeek };
}
const word = (text: string) => [...document.querySelectorAll<HTMLElement>("[data-word]")].find(node => node.textContent === text)!;
const popup = () => document.querySelector<HTMLElement>("dialog[aria-label='Dictionary'], dialog[aria-label='Translation']");
const button = (label: RegExp) => [...document.querySelectorAll<HTMLButtonElement>("button")].find(node => label.test(node.textContent ?? ""))!;
const click = async (node: HTMLElement) => { node.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true })); await settle(); };
const lookups = () => call.mock.calls.filter(([name]) => name === "lookup_dictionary_word").map(([, args]) => args);

describe("looking up words in lyrics", () => {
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
    for (const part of ["aime", "first-person singular present of aimer", "to love", "present", "je", "aimes", "like", "CC BY-SA 4.0"]) expect(text).toContain(part);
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

  it("downloads a missing dictionary only when asked, then shows the word", async () => {
    installed = false; lyricsLookup.set(true);
    await show();
    await click(word("sais"));
    expect(popup()!.textContent).toContain("The French dictionary is not installed yet.");
    expect(call.mock.calls.some(([name]) => name === "download_dictionary")).toBe(false);
    await click(button(/^Download \(6 MB\)$/));
    expect(call).toHaveBeenCalledWith("download_dictionary", { language: "fr" });
    expect(popup()!.textContent).toContain("to love");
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
    expect(popup()!.textContent).toContain("The host has no French dictionary.");
    expect(button(/^Download/)).toBeUndefined();
    await click(popup()!.querySelector<HTMLElement>("[aria-label='Close']")!);
    window.getSelection()!.selectAllChildren(document.querySelector("[data-lyric-line]")!);
    document.dispatchEvent(new Event("selectionchange")); await new Promise(done => setTimeout(done, 300)); await settle();
    expect(document.querySelector(".phrase-translate")).toBeNull();
  });

  it("asks for the language when the song does not tell, and keeps the choice for the song", async () => {
    lyricsLookup.set(true);
    await show({}, { status: "unsynced", plainLyrics: "Oh la la\nHey hey" });
    await click(word("Hey"));
    expect(popup()!.textContent).toContain("Choose the language of the lyrics.");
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
    range.getBoundingClientRect = () => new DOMRect(10, 10, 50, 20);
    const selection = window.getSelection()!; selection.removeAllRanges(); selection.addRange(range);
    await click(word("rien"));
    expect(popup()).toBeNull(); expect(onSeek).not.toHaveBeenCalled();
    document.dispatchEvent(new Event("selectionchange")); await new Promise(done => setTimeout(done, 300)); await settle();
    await click(document.querySelector<HTMLElement>(".phrase-translate")!);
    expect(call).toHaveBeenCalledWith("translate_lyrics_phrase", { text: "tu le sais\nNon, rien", context: LINES.map(line => line.text).join("\n") });
    expect(popup()!.textContent).toContain("I love you");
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
    const select = target.querySelector<HTMLSelectElement>("select")!;
    select.value = "fr"; select.dispatchEvent(new Event("change", { bubbles: true })); await settle();
    await click(button(/^Download$/));
    expect(call).toHaveBeenCalledWith("download_dictionary", { language: "fr" });
    expect(target.textContent).toContain("French dictionary");
  });
  it("has no dictionaries to manage for a guest", async () => {
    lyricsLookup.set(true);
    const target = await open(false);
    expect(target.querySelector("select, button:not(details button)")).toBeNull();
    expect(call).not.toHaveBeenCalled();
  });
});
