// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { timingContext } from "./test-lyrics-timing.svelte";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Svelte internal client runtime has no public declarations
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import { guestPaste, rememberGuestLyrics, setGuestPaste, writeGuestLyrics } from "./lib/guest-lyrics";
import { answerConfirm, confirmState } from "./lib/confirm.svelte";
import { webRadioTrack } from "./lib/radio-song-identity";
import LyricsPanelScopeHarness from "./LyricsPanelScopeHarness.svelte";
import { chooseSort } from "./test-list-controls";
import LyricsPanel, { type CurrentTrackLyrics } from "./LyricsPanel.svelte";
import { writableLyricsAsset } from "./lib/lyrics-request";
import {lyricsTiming} from "./lib/lyrics-timing.svelte";
import {lyricsTranslationChoice} from "./lib/lyrics-translation-choice.svelte";

let destroy: (() => void) | undefined;
let savedStorageDescriptor:PropertyDescriptor|undefined;
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ""; lyricsTiming.clear();lyricsTranslationChoice.set(false);localStorage.removeItem("burrata.lyrics-song-languages.v1");if(savedStorageDescriptor){Object.defineProperty(window,"localStorage",savedStorageDescriptor);savedStorageDescriptor=undefined;}vi.restoreAllMocks(); });
async function settle() { for (let i = 0; i < 8; i++) await Promise.resolve(); await tick(); await new Promise(resolve => setTimeout(resolve, 0)); await tick(); }
async function openTiming(...targets: HTMLElement[]) {
  for (const target of targets) target.querySelector<HTMLButtonElement>(".lyrics-timing-link")!.click();
  await settle();
}
const track = { id: "synthetic-song", provider: "youtube", providerId: "synthetic", sourceUrl: "https://youtube.test/watch?v=synthetic", title: "Synthetic Song", artist: "Synthetic Artist", album: "Synthetic Album", durationSeconds: 180, favorite: false, provenance: {} };
function render(result: CurrentTrackLyrics, absolutePosition = 0, extra: Record<string, unknown> = {}, trackValue: typeof track & {localPath?:string} = track) {
  const target = document.createElement("div"); document.body.append(target);
  const loadLyrics = vi.fn(async () => result);
  const instance = mount(LyricsPanel, { target, context: timingContext(target), props: { track: trackValue, absolutePosition, loadLyrics, ...extra } as never });
  destroy = () => unmount(instance);
  return { target, call: loadLyrics, instance };
}

describe("LyricsPanel", () => {
  it("multiplies the synced, plain and fullscreen font sizes by the selected scale", async () => {
    // jsdom has no text layout. Check the declarations that consume the panel's scale.
    const css = (await import("./LyricsPanel.svelte?raw")).default.split("<style>")[1].replace(/\s+/g, " ");
    expect(css).toMatch(/\.lyrics-scroll p\s*\{[^}]*font-size:\s*calc\(1rem \* var\(--lyrics-scale\)\)/);
    expect(css).toMatch(/\.lyrics-unsynced\s*\{[^}]*font-size:\s*calc\(1em \* var\(--lyrics-scale\)\)/);
    expect(css).toMatch(/\.fullscreen \.lyrics-scroll,\s*\.fullscreen \.lyrics-unsynced\s*\{[^}]*font-size:\s*calc\(clamp\([^)]+\) \* var\(--lyrics-scale\)\)/);
  });

  it("keeps the start of a tall 200% cue below the sticky toolbar on a 320×568 phone", async () => {
    const key = "burrata.lyrics-text-size.v1";
    localStorage.setItem(key, "175");
    try {
      const { target } = render({ status: "synced", provider: "lrclib",
        lines: [{ timeSeconds: 1, text: "A long wrapped lyric line ".repeat(12) }] }, 2, { inlineRequested: true });
      target.setAttribute("role", "tabpanel");
      target.style.scrollPaddingTop = "108px";
      target.style.scrollPaddingBottom = "120px";
      Object.defineProperties(target, { clientWidth: { value: 320 }, clientHeight: { value: 568 } });
      await settle();
      const heading = target.querySelector<HTMLElement>(".lyrics-heading")!;
      const row = target.querySelector("p.active")!.parentElement!;
      Object.defineProperty(heading, "offsetHeight", { value: 52 });
      Object.defineProperty(row, "offsetHeight", { value: 480 });
      row.getBoundingClientRect = () => new DOMRect(0, 700, 320, row.offsetHeight);
      const scroll = vi.fn();
      target.scrollTo = scroll;
      target.querySelector<HTMLButtonElement>('[aria-label="Larger lyrics"]')!.click();
      await settle();
      expect(target.querySelector('[aria-label="Reset lyrics text size"]')!.textContent).toBe("200%");
      expect(scroll).toHaveBeenCalledWith({ top: 700 - 108 - 52, behavior: "smooth" });
    } finally { localStorage.removeItem(key); }
  });

  it("steps through saved text sizes without closing the menu, restores and resets them", async () => {
    const key = "burrata.lyrics-text-size.v1";
    localStorage.setItem(key, "120");
    try {
      const { target } = render({ status: "synced", provider: "lrclib",
        lines: [{ timeSeconds: 1, text: "A long line" }] }, 2, { pinned: true });
      await settle();
      const menu = target.querySelector<HTMLDetailsElement>(".lyrics-menu")!;
      menu.querySelector("summary")!.click();
      const button = (label: string) => menu.querySelector<HTMLButtonElement>(`[aria-label="${label}"]`)!;
      const smaller = button("Smaller lyrics"), larger = button("Larger lyrics"), reset = button("Reset lyrics text size");
      const scroll = target.querySelector<HTMLElement>(".lyrics-scroll")!;
      scroll.scrollTo = vi.fn();
      expect(reset.textContent).toBe("100%");
      Object.defineProperty(scroll, "clientHeight", { value: 200 });
      Object.defineProperties(scroll.querySelector(".lyrics-line-row")!, {
        offsetTop: { value: 500 }, offsetHeight: { value: 120 },
      });
      const step = async (control: HTMLButtonElement, size: number) => {
        control.click();
        await tick();
        expect(menu.open).toBe(true);
        expect(reset.textContent).toBe(size + "%");
        expect(smaller.disabled).toBe(size === 70);
        expect(larger.disabled).toBe(size === 200);
        expect(target.querySelector<HTMLElement>(".lyrics-panel")!.style.getPropertyValue("--lyrics-scale")).toBe(String(size / 100));
      };
      for (const size of [90, 80, 70, 70]) await step(smaller, size);
      for (const size of [80, 90, 100, 115, 130, 150, 175, 200, 200]) await step(larger, size);
      expect(scroll.scrollTo).toHaveBeenCalledWith({ top: 460, behavior: "smooth" });
      expect(localStorage.getItem(key)).toBe("200");
      await destroy?.();
      const plain = render({ status: "unsynced", provider: "lrclib", plainLyrics: "Plain lyrics" }, 0, { inlineRequested: true });
      await settle();
      const restored = plain.target.querySelector<HTMLButtonElement>('[aria-label="Reset lyrics text size"]')!;
      expect(restored.textContent).toBe("200%");
      plain.target.querySelector("summary")!.click();
      restored.click();
      await tick();
      expect(restored.closest("details")!.open).toBe(true);
      expect(restored.textContent).toBe("100%");
      expect(localStorage.getItem(key)).toBe("100");
    } finally { localStorage.removeItem(key); }
  });

  it("keeps timing and language ahead of song actions, including guest paste without search", async () => {
    const {target} = render({status:"synced", provider:"lrclib", scopeId:"guest", lines:[{timeSeconds:1,text:"Verse"}]},
      2, {pinned:true, chooseLyrics:vi.fn(), changeTranslationLanguage:vi.fn(), syncLyrics:vi.fn()});
    await settle();
    const menu = target.querySelector(".lyrics-menu-content")!;
    const labels = menu.textContent!.replace(/\s+/g, " ");
    expect(labels).toMatch(/Text size.*Timing….*Translation language/);
    for (const action of ["Sync with audio identification", "Copy lyrics", "Paste lyrics", "Search the web"]) {
      expect(labels.indexOf(action)).toBeGreaterThan(labels.indexOf("Translation language"));
    }
    expect(labels).not.toContain("Other lyric results");
    [...menu.querySelectorAll("button")].find(button => button.textContent === "Paste lyrics")!.click();
    await settle();
    expect(target.querySelector("dialog")?.textContent).toContain("Saved only in this browser.");
  });

  it("pastes, edits and removes a song choice from the empty state and options", async () => {
    const chooseLyrics = vi.fn(async (scopeId: string, id: string, text?: string) => id === "online"
      ? {scopeId, status:"unsynced", provider:"lrclib", plainLyrics:"Online result"}
      : {scopeId, status:"unsynced", provider:"pasted", pastedText:text, plainLyrics:text});
    const {target} = render({status:"notFound",provider:"lrclib",scopeId:"song"},0,{inlineRequested:true,chooseLyrics});
    await settle();
    const button = (label:string) => [...target.querySelectorAll("button")].find(b=>b.textContent===label)!;
    const paste = [...target.querySelectorAll("button")].filter(b=>b.textContent==="Paste lyrics");
    expect(paste).toHaveLength(2);
    paste[1].click(); await settle();
    const input = target.querySelector("textarea")!;
    const enter = async (value:string) => { input.value=value; input.dispatchEvent(new Event("input")); await tick(); };
    await enter("é".repeat(102401));
    expect(button("Save").disabled).toBe(true);
    expect(target.querySelector("dialog")?.textContent).toContain("Lyrics are too long. Shorten them to 200 KB or less.");
    await enter('"'.repeat(150 * 1024));
    expect(button("Save").disabled).toBe(false);
    await enter("[00:02.20]Example");
    expect(target.querySelector("dialog")?.textContent).toContain("synced");
    await enter("<b>Example</b>");
    expect(target.querySelector("dialog")?.textContent).toContain("plain");
    button("Save").click(); await settle();
    expect(chooseLyrics).toHaveBeenCalledWith("song","paste","<b>Example</b>");
    expect(target.textContent).toContain("<b>Example</b>");
    expect(target.querySelector("b")).toBeNull();
    button("Paste lyrics").click(); await settle();
    expect(target.querySelector("textarea")?.value).toBe("<b>Example</b>");
    button("Cancel").click(); await settle();
    button("Use online lyrics again").click(); await settle();
    expect(chooseLyrics).toHaveBeenCalledOnce();
    expect(confirmState.current?.confirmLabel).toBe("Delete and use online lyrics");
    answerConfirm(true); await settle();
    expect(chooseLyrics).toHaveBeenLastCalledWith("song","online");
    expect(target.textContent).toContain("Online result");
  });

  it.each(["song", "guest"])("asks before replacing a %s paste with another result", async scopeId => {
    const chooseLyrics = vi.fn(async () => ({scopeId, status:"unsynced", provider:"lrclib", plainLyrics:"Online result"}));
    const findLyrics = async () => ({scopeId:"results", status:"ok", candidates:[
      {id:"42", trackName:"Song", artistName:"Artist", durationSeconds:180, sourceUrl:"https://example.test"}
    ]});
    const {target} = render({scopeId, status:"unsynced", provider:"pasted", pastedText:"My words", plainLyrics:"My words"},
      0, {inlineRequested:true, chooseLyrics, findLyrics});
    await settle();
    const button = (label:string) => [...target.querySelectorAll("button")].find(b=>b.textContent===label)!;
    button("Other lyric results").click(); await settle();
    button("Show these lyrics").click(); await settle();
    expect(chooseLyrics).not.toHaveBeenCalled();
    expect(confirmState.current?.message).toContain(scopeId === "guest" ? "this browser" : "devices that sync settings");
    answerConfirm(false); await settle();
    expect(chooseLyrics).not.toHaveBeenCalled();
    expect(target.textContent).toContain("My words");
    button("Paste lyrics").click(); await settle();
    expect(target.querySelector("textarea")?.value).toBe("My words");
    button("Cancel").click(); await settle();
    button("Show these lyrics").click(); await settle();
    answerConfirm(true); await settle();
    if (scopeId === "guest") expect(chooseLyrics).toHaveBeenCalledExactlyOnceWith("guest", "42", undefined, "My words");
    else expect(chooseLyrics).toHaveBeenCalledExactlyOnceWith("song", "42");
    expect(target.textContent).toContain("Online result");
  });

  it.each([undefined, "Old draft"])("protects a newer guest paste when the panel saw %s", async previous => {
    const song = {trackName:track.title, artistName:track.artist};
    if (previous) setGuestPaste(localStorage, song, previous);
    const findLyrics = async () => ({scopeId:"results", status:"ok", candidates:[
      {id:"42", trackName:"Song", artistName:"Artist", durationSeconds:180, sourceUrl:"https://example.test"}
    ]});
    const chooseLyrics = async (_scope:string, id:string, _text?:string, expected?:string) => {
      if (id === "paste") {
        await writeGuestLyrics(() => setGuestPaste(localStorage, song, _text, expected));
        return guestPaste(localStorage, song)!;
      }
      await writeGuestLyrics(() => rememberGuestLyrics(localStorage, song, id, expected));
      return {scopeId:"guest", status:"unsynced", provider:"lrclib", plainLyrics:"Online result"};
    };
    const {target} = render(guestPaste(localStorage, song) ?? {scopeId:"guest", status:"unsynced", provider:"lrclib", plainLyrics:"Earlier"},
      0, {inlineRequested:true, chooseLyrics, findLyrics});
    await settle();
    const button = (label:string) => [...target.querySelectorAll("button")].find(b=>b.textContent===label)!;
    button("Other lyric results").click(); await settle();
    const first = destroy;
    const second = render(guestPaste(localStorage, song) ?? {scopeId:"guest", status:"notFound", provider:"lrclib"},
      0, {inlineRequested:true, chooseLyrics});
    destroy = () => { first?.(); unmount(second.instance); };
    await settle();
    const otherButton = (label:string) => [...second.target.querySelectorAll("button")].find(b=>b.textContent===label)!;
    otherButton("Paste lyrics").click(); await settle();
    const input = second.target.querySelector("textarea")!;
    input.value = "New draft"; input.dispatchEvent(new Event("input")); await tick();
    otherButton("Save").click(); await settle();
    expect(guestPaste(localStorage, song)?.pastedText).toBe("New draft");
    button("Show these lyrics").click(); await settle();
    if (previous) {
      answerConfirm(false); await settle();
      expect(guestPaste(localStorage, song)?.pastedText).toBe("New draft");
      button("Show these lyrics").click(); await settle();
      answerConfirm(true); await settle();
    }
    expect(guestPaste(localStorage, song)?.pastedText).toBe("New draft");
    expect(target.textContent).toContain("Lyrics changed.");
    button("Paste lyrics").click(); await settle();
    const staleInput = target.querySelector("textarea")!;
    staleInput.value = "Stale edit"; staleInput.dispatchEvent(new Event("input")); await tick();
    button("Save").click(); await settle();
    expect(target.querySelector("dialog")?.textContent).toContain("Lyrics changed.");
    expect(guestPaste(localStorage, song)?.pastedText).toBe("New draft");
    setGuestPaste(localStorage, song, undefined, "New draft");
  });

  it("opens the encoded search in the browser or the Android shell", async () => {
    const invoke = vi.fn();
    vi.stubGlobal("__TAURI__", {core:{invoke}});
    try {
      const {target} = render({status:"notFound",provider:"lrclib"},0,{inlineRequested:true},{...track,title:"A & B"});
      await settle();
      const buttons = [...target.querySelectorAll("button")].filter(b=>b.textContent==="Search the web");
      expect(buttons).toHaveLength(2);
      buttons[1].click();
      expect(invoke).toHaveBeenCalledExactlyOnceWith("open_external_url",{url:"https://www.google.com/search?q=Synthetic%20Artist%20A%20%26%20B%20lyrics"});
      const postMessage = vi.fn((message:string) => {
        const {id} = JSON.parse(message);
        port.onmessage?.({data:JSON.stringify({id,result:true})});
      });
      const port: import("./lib/android-bridge").AndroidPort = { postMessage };
      vi.stubGlobal("BurrataAndroid",port);
      buttons[0].click(); await settle();
      expect(JSON.parse(postMessage.mock.calls[0][0])).toMatchObject({method:"searchLyrics",args:["Synthetic Artist A & B lyrics"]});
      expect(invoke).toHaveBeenCalledOnce();
    } finally { vi.unstubAllGlobals(); }
  });

  it("offers paste for the radio song even before its length is known", async () => {
    const station = {...track,provider:"radio",provenance:{radioMetadata:{title:track.title, artist:track.artist}}};
    const {target} = render({status:"notFound",provider:"lrclib",scopeId:"recognised"},0,{inlineRequested:true,chooseLyrics:vi.fn()},station);
    await settle();
    expect(target.textContent).toContain("Paste lyrics");
  });

  it("hides paste on an unidentified station", async () => {
    const {target} = render({status:"notFound",provider:"lrclib",scopeId:"station"},0,{inlineRequested:true,chooseLyrics:vi.fn()},
      {...track,provider:"radio",provenance:{radioMetadata:null}});
    await settle();
    expect(target.textContent).toContain("No song identified yet");
    expect(target.textContent).not.toContain("Paste lyrics");
  });
  it("offers the setting, not a useless Retry, when translation is not set up", async () => {
    for (const openTranslationSettings of [vi.fn(), undefined]) {
      const { target } = render({ status: "unsynced", provider: "lrclib", sourceHash: "h", lines: [{ id: "a", timeSeconds: null, text: "Una línea" }] }, 0, { openTranslationSettings });
      await settle();
      target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();
      await settle();
      target.querySelector<HTMLButtonElement>('[aria-label="Show translation"]')!.click();
      await settle();
      const notice = target.querySelector(".translation-notice")!;
      expect(notice.textContent).toContain("Configure lyric translation in Settings → Connections.");
      expect(target.textContent).not.toContain("Retry translation");
      const link = notice.querySelector("button");
      expect(link?.textContent).toBe(openTranslationSettings ? "Open settings" : undefined);
      link?.click();
      if (openTranslationSettings) expect(openTranslationSettings).toHaveBeenCalledOnce();
      destroy?.(); destroy = undefined; document.body.innerHTML = ""; lyricsTranslationChoice.set(false);
    }
  });
  it("follows synchronized lines in the phone tab itself", async () => {
    const { target } = render({ status: "synced", provider: "lrclib",
      lines: [{ id: "a", timeSeconds: 10, text: "Current cue" }] }, 15, { inlineRequested: true });
    target.setAttribute("role", "tabpanel");
    target.scrollTo = vi.fn();
    await settle();
    expect(target.querySelector("p.active")?.textContent).toBe("Current cue");
    expect(target.scrollTo).toHaveBeenCalledWith({ top: 0, behavior: "smooth" });
  });

  it("selects a synced YouTube transcript for the exact playing video and switches back to song lyrics", async () => {
    const invoke = vi.fn(async () => ({ language: "en", automatic: true, lines: [
      { id: "caption-1", timeSeconds: 39, text: "First caption" },
      { id: "caption-2", timeSeconds: 44, text: "Second caption" },
    ] }));
    const onSeek = vi.fn();
    const playing = { ...track, id: "youtube:_l1DbqVacBc", providerId: "_l1DbqVacBc" };
    vi.stubGlobal("__TAURI__", { core: { invoke } });
    try {
      const { target } = render({ status: "unsynced", provider: "lrclib", plainLyrics: "Song lyrics here" }, 40, { onSeek, transcriptTrack: playing });
      await settle();
      target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();
      await settle();
      expect(invoke).not.toHaveBeenCalled();
      [...target.querySelectorAll("button")].find(button => button.textContent === "Show YouTube transcript")!.click();
      await settle();
      expect(invoke).toHaveBeenCalledWith("get_current_youtube_transcript", { videoId: "_l1DbqVacBc" });
      expect(target.querySelector("h2")?.textContent).toBe("YouTube transcript");
      expect(target.querySelector("p.active")?.textContent).toBe("First caption");
      expect(target.textContent).toContain("Automatic captions · en");
      target.querySelectorAll<HTMLButtonElement>(".lyrics-seek-line")[1].click();
      expect(onSeek).toHaveBeenCalledWith(44);
      [...target.querySelectorAll("button")].find(button => button.textContent === "Show song lyrics")!.click();
      await settle();
      expect(target.querySelector("h2")?.textContent).toBe("Lyrics");
      expect(target.textContent).toContain("Song lyrics here");
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("keeps the current lyrics when a YouTube upload has no timed captions", async () => {
    const invoke = vi.fn(async () => null);
    vi.stubGlobal("__TAURI__", { core: { invoke } });
    try {
      const { target } = render({ status: "unsynced", provider: "lrclib", plainLyrics: "Keep these lyrics" }, 0, {},
        { ...track, id: "youtube:_l1DbqVacBc", providerId: "_l1DbqVacBc" });
      await settle();
      target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();
      await settle();
      [...target.querySelectorAll("button")].find(button => button.textContent === "Show YouTube transcript")!.click();
      await settle();
      expect(target.querySelector("h2")?.textContent).toBe("Lyrics");
      expect(target.textContent).toContain("YouTube has no timed captions for this video.");
      expect(target.textContent).toContain("Keep these lyrics");
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("updates the next-cue countdown immediately even when a small shift keeps the same line highlighted",async()=>{
    const {target}=render({status:"synced",provider:"lrclib",sourceHash:"countdown-source",lines:[{id:"a",timeSeconds:10,text:"Current cue"},{id:"b",timeSeconds:20,text:"Next cue"}]},10.1);
    await settle();target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();await settle();
    expect(target.querySelector(".lyrics-timing-link")?.textContent).toBe("Timing…");
    expect(target.querySelector(".lyrics-menu")?.textContent).not.toContain("Next line in");
    await openTiming(target);
    target.querySelector<HTMLButtonElement>(".lyrics-align-action")!.click(); await settle();
    const preview = target.querySelector(".lyrics-timing-notice small")!;
    expect(target.querySelector("p.active")?.textContent).toBe("Current cue");
    expect(preview.textContent).toBe("Next line in 9.9 s");
    target.querySelector<HTMLButtonElement>(".lyrics-set-line")!.click(); await settle();
    expect(target.querySelector("p.active")?.textContent).toBe("Current cue");
    expect(target.querySelector(".lyrics-timing-notice small")).toBe(preview);
    expect(preview.textContent).toBe("Next line in 10.0 s");
  });
  it("highlights a line later by the output delay, separate from the per-song timing offset",async()=>{
    const lines=[{id:"a",timeSeconds:10,text:"First"},{id:"b",timeSeconds:20,text:"Second"}];
    const noDelay=render({status:"synced",provider:"lrclib",sourceHash:"delay-source",lines},21,{inlineRequested:true});
    await settle();expect(noDelay.target.querySelector("p.active")?.textContent).toBe("Second");
    destroy?.();document.body.innerHTML="";
    // AirPlay at +1.84 s: position 21 means the singer is still on the first line.
    const delayed=render({status:"synced",provider:"lrclib",sourceHash:"delay-source",lines},21,{inlineRequested:true,outputDelayMs:1840});
    await settle();expect(delayed.target.querySelector("p.active")?.textContent).toBe("First");
  });
  it("shares and remembers timing per recording and source, and Reset clears the saved adjustment",async()=>{
    const saved=new Map<string,string>();savedStorageDescriptor=Object.getOwnPropertyDescriptor(window,"localStorage");
    Object.defineProperty(window,"localStorage",{configurable:true,value:{getItem:(key:string)=>saved.get(key)??null,setItem:(key:string,value:string)=>saved.set(key,value),removeItem:(key:string)=>saved.delete(key)}});
    const result:CurrentTrackLyrics={status:"synced",provider:"lrclib",sourceHash:"saved-timing-source",lines:[{id:"a",timeSeconds:10,text:"Saved timing line"}]};
    const a=render(result,10.05),b=render(result,10.05);
    destroy=()=>{void unmount(a.instance);void unmount(b.instance);};
    await settle();for(const panel of [a,b])panel.target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();await settle();
    await openTiming(a.target, b.target);
    a.target.querySelector<HTMLButtonElement>('[aria-label="Shift lyrics later by 0.1 seconds"]')!.click();await settle();
    expect(b.target.querySelector(".timing-stepper span")?.textContent).toBe("+0.1 s");expect(b.target.querySelector("p.active")).toBeNull();
    expect(Object.values(JSON.parse(window.localStorage.getItem("burrata.lyrics-timing.v1")!))).toEqual([expect.objectContaining({seconds:-0.1})]);
    const c=render(result,10.05);const other=render(result,10.05,{}, {...track,id:"another-recording",providerId:"another-recording"});
    destroy=()=>{for(const panel of [a,b,c,other])void unmount(panel.instance);};
    await settle();for(const panel of [c,other])panel.target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();await settle();
    await openTiming(c.target, other.target);
    expect(c.target.querySelector(".timing-stepper span")?.textContent).toBe("+0.1 s");
    expect(other.target.querySelector(".timing-stepper span")?.textContent).toBe("0.0 s");
    b.target.querySelector<HTMLButtonElement>(".timing-reset")!.click();await settle();
    expect(c.target.querySelector(".timing-stepper span")?.textContent).toBe("0.0 s");
    expect(JSON.parse(window.localStorage.getItem("burrata.lyrics-timing.v1")!)).toEqual({});
  });
  it("retries with the configured fallback only when its button is clicked",async()=>{
    const lines=[{id:"a",timeSeconds:null,text:"Transliterated source line"}];
    const translateLyrics=vi.fn(async(_hash:string,_lines:unknown,_progress:unknown,_signal:unknown,options?:{useFallback?:boolean})=>{
      if(!options?.useFallback)throw new Error("Google returned untranslated text");
      return{sourceHash:"fallback-source",targetLanguage:"en",lines:[{id:"a",text:"Meaningful translated line"}],provider:"openRouter"};
    });
    const {target}=render({status:"unsynced",provider:"lrclib",sourceHash:"fallback-source",lines},0,{translationFallbackAvailable:true,translationEnabled:true,translationCredentialPresent:true,translateLyrics,translationLanguage:"en"});
    await settle();target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();await settle();target.querySelector<HTMLButtonElement>('[aria-label="Show translation"]')!.click();await settle();
    expect(translateLyrics.mock.calls[0][4]).toBeUndefined();
    [...target.querySelectorAll<HTMLButtonElement>("button")].find(button=>button.textContent==="Retry with fallback")!.click();await settle();
    expect(translateLyrics.mock.calls[1][4]).toEqual({useFallback:true});expect(target.textContent).toContain("Meaningful translated line");
  });
  it("uses song time across seeks and pauses, filters slips, and cancels back to the saved delay", async () => {
    const target = document.createElement("div"); document.body.append(target);
    const lines = [10, 11, 20].map(timeSeconds => ({timeSeconds, text: String(timeSeconds)}));
    const loadLyrics = async () => ({status:"synced" as const, provider:"lrclib" as const, sourceHash:"tap", lines});
    const onSeek = vi.fn();
    const instance = mount(LyricsPanelScopeHarness, {target, context: timingContext(target), props:{initialTrack:track, initialPosition:10.6, outputDelayMs:200, pinned:true, loadLyrics, onSeek}});
    destroy = () => unmount(instance);
    await settle();
    const click = async (selector: string) => { target.querySelector<HTMLButtonElement>(selector)!.click(); await settle(); };
    const notice = () => target.querySelector(".lyrics-timing-notice span")?.textContent;
    await openTiming(target);
    expect([...target.querySelectorAll(".timing-stepper button")].map(b => b.textContent)).toEqual(["−1","−0.1","0.0 s","+0.1","+1"]);
    await click('[aria-label="Shift lyrics later by 1 second"]');
    expect(target.querySelector(".timing-value")?.textContent).toBe("+1.0 s");
    const menu = target.querySelector<HTMLDetailsElement>(".lyrics-menu")!;
    menu.open = true;
    await click(".lyrics-align-action");
    expect(menu.open).toBe(false);
    await click(".lyrics-set-line");
    expect(notice()).toBe("1 tap · +0.4 s");
    expect(target.querySelector(".lyrics-seek-line")).toBeNull();
    instance.replacePlaying(true); await settle();
    instance.seek(10.8); instance.replacePlaying(false); await settle();
    const space = new KeyboardEvent("keydown",{code:"Space",key:" ",bubbles:true,cancelable:true});
    window.dispatchEvent(space); await settle();
    expect(space.defaultPrevented).toBe(true);
    expect(notice()).toBe("2 taps · +0.5 s");
    await click('[data-lyric-index="2"] .lyrics-set-line');
    expect(notice()).toBe("3 taps · +0.5 s");
    instance.seek(10.5); await settle();
    await click(".lyrics-set-line");
    expect(notice()).toBe("4 taps · +0.4 s");
    expect(onSeek).not.toHaveBeenCalled();
    await click(".lyrics-timing-notice button:last-child");
    expect(target.querySelector(".timing-value")?.textContent).toBe("+1.0 s");
    await click(".lyrics-align-action");
    instance.replaceTrack({...track,id:"another",providerId:"another"}); await settle();
    expect(notice()).toBeUndefined();
  });

  it.each(["external-readonly", "managed"])("checks the registered asset before offering embedding for %s files", async processing => {
    const song = {...track, localPath:"/music/example.flac"};
    const asset = {id:"a", recordingId:song.id, path:song.localPath, hash:"h", sourceCodec:"flac", finalCodec:"flac", processing, track:song};
    const saveLyrics = writableLyricsAsset(song, asset) ? vi.fn() : undefined;
    const {target} = render({status:"unsynced",provider:"lrclib",sourceHash:"s",plainLyrics:"Verse"},0,{pinned:true,saveLyrics},song);
    await settle();
    expect(target.textContent?.includes("Embed lyrics in audio file")).toBe(processing === "managed");
    expect(writableLyricsAsset(song, {...asset,path:"/music/another.flac"})).toBe(false);
  });

  it.each([
    {extra:{}, hash:"s", save:true, find:true, sync:true},
    {extra:{localPath:"/missing",localAvailability:"missing"}, hash:undefined, save:false, find:true, sync:true},
    {extra:{artist:""}, hash:"s", save:true, find:false, sync:true},
    {extra:{localPath:"/part", playbackRange:{startSeconds:1,endSeconds:10}}, hash:"s", save:true, find:true, sync:false},
  ])("checks each action with callbacks for $extra", async ({extra,hash,save,find,sync}) => {
    const exportLyrics = vi.fn(async () => ({cancelled:false}));
    const syncLyrics = vi.fn(async () => ({offsetSeconds:1}));
    const findLyrics = vi.fn(async () => ({scopeId:"scope",status:"ok",candidates:[{id:"1",trackName:"Song",artistName:"Artist"}]}));
    const result:CurrentTrackLyrics = {status:"synced",provider:"lrclib",sourceHash:hash,lines:[{timeSeconds:1,text:"Verse"}]};
    const chooseLyrics = vi.fn(async () => result);
    const {target} = render(result,0,{pinned:true,saveLyrics:vi.fn(),findLyrics,chooseLyrics,exportLyrics,syncLyrics,
      translationEnabled:true,translationCredentialPresent:true,translateLyrics:vi.fn(),translationFallbackAvailable:true}, {...track,...extra});
    await settle();
    const menu = target.querySelector(".lyrics-menu")!;
    expect(menu.textContent).toContain("Copy lyrics");
    expect(menu.textContent).not.toMatch(/Embed lyrics|Retry with fallback/);
    for (const [label,available,callback] of [["Save lyrics as text file",save,exportLyrics],["Sync with audio identification",sync,syncLyrics],["Other lyric results",find,findLyrics]] as const) {
      const button = [...menu.querySelectorAll("button")].find(b => b.textContent === label);
      expect(Boolean(button),label).toBe(available);
      button?.click(); await settle();
      expect(callback).toHaveBeenCalledTimes(Number(available));
    }
    target.querySelector<HTMLButtonElement>(".lyric-candidates article button")?.click(); await settle();
    expect(chooseLyrics).toHaveBeenCalledTimes(Number(find));
  });

  it("isolates saved corrections and pending identification across a deferred result change", async () => {
    const key = (hash:string) => JSON.stringify([track.provider,track.providerId,hash,0]);
    lyricsTiming.set(key("old"), 2);
    lyricsTiming.set(key("new"), -3);
    let select!: (result:CurrentTrackLyrics) => void, identify!: (result:{offsetSeconds:number}) => void;
    const result:CurrentTrackLyrics = {status:"synced",provider:"lrclib",sourceHash:"old",lines:[{timeSeconds:1,text:"Verse"}]};
    const {target} = render(result,0,{pinned:true,
      findLyrics:async () => ({scopeId:"scope",status:"ok",candidates:[{id:"1",trackName:"Song",artistName:"Artist"}]}),
      chooseLyrics:() => new Promise(resolve => select = resolve),
      syncLyrics:() => new Promise(resolve => identify = resolve)});
    const click = async (selector:string) => { target.querySelector<HTMLButtonElement>(selector)!.click(); await settle(); };
    await settle();
    await click(".lyrics-sync button");
    await click(".lyrics-other-results");
    await click(".lyric-candidates article button");
    expect(target.querySelector(".lyrics-timing")).toBeNull();
    select({...result,sourceHash:"new"}); await settle();
    identify({offsetSeconds:4}); await settle();
    await openTiming(target);
    expect(target.querySelector(".timing-value")?.textContent).toBe("+3.0 s");
    await click(".lyrics-align-action");
    await click(".lyrics-set-line");
    await click(".lyrics-timing-notice button:last-child");
    expect(lyricsTiming.get(key("new"))).toBe(-3);
    expect(lyricsTiming.get(key("old"))).toBe(2);
  });

  it("discards identification that finishes after the song changes", async () => {
    const target = document.createElement("div"); document.body.append(target);
    let identify!: (result:{offsetSeconds:number}) => void;
    const syncLyrics = () => new Promise<{offsetSeconds:number}>(resolve => identify = resolve);
    const loadLyrics = vi.fn().mockResolvedValueOnce(timed("one","First")).mockResolvedValueOnce(timed("two","Second"));
    const instance = mount(LyricsPanelScopeHarness, {target, context: timingContext(target),props:{initialTrack:track, pinned:true, loadLyrics, syncLyrics}});
    destroy = () => unmount(instance);
    await settle();
    target.querySelector<HTMLButtonElement>(".lyrics-sync button")!.click(); await settle();
    instance.replaceTrack({...track,id:"next",providerId:"next"}); await settle();
    identify({offsetSeconds:4}); await settle();
    expect(target.textContent).toContain("Second");
    await openTiming(target);
    expect(target.querySelector(".timing-value")?.textContent).toBe("0.0 s");
    expect(target.querySelector(".lyrics-sync button")).not.toBeNull();
  });

  it.each([-1,1])("refuses combined corrections past the limit but accepts exactly 30 seconds (sign %i)", async sign => {
    lyricsTiming.set(JSON.stringify([track.provider,track.providerId,"limit",0]),29 * sign);
    const syncLyrics = vi.fn().mockResolvedValueOnce({offsetSeconds:5 * sign}).mockResolvedValueOnce({offsetSeconds:sign});
    const {target} = render({status:"synced",provider:"lrclib",sourceHash:"limit",lines:[{timeSeconds:1,text:"Verse"}]},0,{pinned:true,syncLyrics});
    await settle();
    const sync = async () => { target.querySelector<HTMLButtonElement>(".lyrics-sync button")!.click(); await settle(); };
    await sync();
    expect(target.querySelector(".lyrics-sync")?.textContent).toContain("Combined adjustment exceeds 30 seconds. Lyrics timing unchanged.");
    await openTiming(target);
    expect(target.querySelector(".timing-value")?.textContent).toContain("29.0 s");
    await sync();
    expect(target.querySelector(".timing-value")?.textContent).toContain("30.0 s");
    expect(target.querySelector(".lyrics-sync")?.textContent).toContain("Synced to the identified audio");
  });

  it("resets cancelling saved and identified offsets through a seek and remount", async () => {
    const key = JSON.stringify([track.provider, track.providerId, "cancel", 0]);
    lyricsTiming.set(key, 2);
    const result: CurrentTrackLyrics = {status:"synced", provider:"lrclib", sourceHash:"cancel", lines:[{timeSeconds:10,text:"Verse"}]};
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(LyricsPanelScopeHarness, {target, context: timingContext(target), props:{initialTrack:track, initialPosition:10, pinned:true,
      loadLyrics:async () => result, syncLyrics:async () => ({offsetSeconds:-2})}});
    destroy = () => unmount(instance);
    await settle();
    target.querySelector<HTMLButtonElement>(".lyrics-sync button")!.click(); await settle();
    await openTiming(target);
    expect(target.querySelector(".timing-reset")).toBeNull();
    target.querySelector<HTMLButtonElement>(".timing-value")!.click(); await settle();
    const field = target.querySelector<HTMLInputElement>(".timing-stepper input")!;
    field.value = "0";
    field.blur(); await settle();
    expect(target.querySelector("p.active")?.textContent).toBe("Verse");
    instance.seek(9); await settle();
    expect(target.querySelector("p.active")).toBeNull();
    expect(lyricsTiming.get(key)).toBe(0);
    await destroy();
    lyricsTiming.hydrateFromStorage(localStorage);
    expect(lyricsTiming.get(key)).toBe(0);
    const next = render(result, 9, {pinned:true}); await settle();
    await openTiming(next.target);
    expect(next.target.querySelector(".timing-value")?.textContent).toBe("0.0 s");
  });

  it("uses the unrounded identification offset for Space near the midpoint between cues", async () => {
    const {target} = render({status:"synced", provider:"lrclib", lines:[
      {timeSeconds:10,text:"First"}, {timeSeconds:11,text:"Second"},
    ]}, 10.48, {pinned:true, syncLyrics:async () => ({offsetSeconds:0.04})});
    await settle();
    target.querySelector<HTMLButtonElement>(".lyrics-sync button")!.click(); await settle();
    await openTiming(target);
    target.querySelector<HTMLButtonElement>(".lyrics-align-action")!.click(); await settle();
    window.dispatchEvent(new KeyboardEvent("keydown", {code:"Space", key:" ", bubbles:true, cancelable:true}));
    await settle();
    expect(target.querySelector(".lyrics-timing-notice span")?.textContent).toBe("1 tap · −0.5 s");
  });

  it("applies the phone menu rule and keeps the last action working with extra notices", async () => {
    // jsdom can check selector matching and activation, but has no layout or hit testing.
    // @ts-expect-error Node types are outside the app tsconfig.
    const { readFileSync } = await import("node:fs");
    const css = readFileSync("src/phone-layout.css", "utf8");
    const [, selector, rule] = css.match(/([^{}]*\.phone-player-tabs \.lyrics-menu-content)\s*\{([^}]+)\}/)!;
    const findLyrics = vi.fn(async () => ({scopeId:"scope",status:"ok",candidates:[]}));
    const {target} = render({status:"synced",provider:"lrclib",sourceHash:"phone",lines:[{timeSeconds:1,text:"Verse"}]},
      0, {inlineRequested:true, pinned:true, syncLyrics:async () => null, findLyrics, chooseLyrics:vi.fn()});
    const shell = document.createElement("div");
    shell.className = "app-shell phone phone-np np-expanded";
    shell.style.cssText = "width:320px;height:568px";
    document.body.append(shell);
    shell.append(target);
    target.className = "phone-player-tabs";
    await settle();
    target.querySelector<HTMLElement>(".lyrics-menu summary")!.click(); await settle();
    const menu = target.querySelector<HTMLElement>(".lyrics-menu-content")!;
    expect(menu.matches(selector!.trim())).toBe(true);
    menu.querySelector<HTMLButtonElement>(".lyrics-sync button")!.click(); await settle();
    expect(menu.querySelector(".lyrics-sync [role=status]")).toBeTruthy();
    const buttons = menu.querySelectorAll("button");
    const last = buttons[buttons.length - 1]!;
    expect(last.textContent).toBe("Other lyric results");
    last.click(); await settle();
    expect(findLyrics).toHaveBeenCalledOnce();
    expect(rule).toContain("top: min(100% + 4px, 56px)");
    expect(rule).toContain("max-height: calc(100dvh - var(--np-head) - 56px - var(--np-bar) - 8px)");
    expect(rule).toContain("overflow-y: auto");
  });

  it("aligns a chosen line against playback, source offset and audio anchor without changing source timestamps",async()=>{
    const lines=[{id:"a",timeSeconds:10,text:"First calibration line"},{id:"b",timeSeconds:14,text:"Next calibration line"}];
    const {target,call}=render({status:"synced",provider:"localLrc",sourceHash:"calibration",sourceOffsetSeconds:1.5,lines},12.5,{syncLyrics:async()=>({offsetSeconds:2})});
    await settle();target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();await settle();
    target.querySelector<HTMLButtonElement>(".lyrics-sync button")!.click();await settle();
    expect(target.querySelector("p.active")?.textContent).toBe("Next calibration line");
    await openTiming(target);
    target.querySelector<HTMLButtonElement>(".lyrics-align-action")!.click();await settle();
    expect(target.querySelector(".lyrics-timing-notice")?.textContent).toContain("Tap each line when it starts");
    target.querySelector<HTMLButtonElement>('[data-lyric-index="0"] .lyrics-set-line')!.click();await settle();
    expect(target.querySelector("p.active")?.textContent).toBe("First calibration line");
    expect(target.querySelector(".lyrics-timing-notice")?.textContent).toContain("1 tap · +4.0 s");
    target.querySelector<HTMLButtonElement>(".lyrics-timing-notice button")!.click();await settle();
    expect(target.querySelector(".timing-value")?.textContent).toBe("+4.0 s");
    expect(target.querySelector(".lyrics-set-line")).toBeNull();
    expect(lines.map(line=>line.timeSeconds)).toEqual([10,14]);expect(call).toHaveBeenCalledOnce();
    target.querySelector<HTMLButtonElement>(".timing-reset")!.click();await settle();
    expect(target.querySelector(".lyrics-timing")?.textContent).toContain("0.0 s");
  });
  it("uses the current playback position at the line click rather than when timing mode opened",async()=>{
    const target=document.createElement("div");document.body.append(target);
    const loadLyrics=vi.fn(async()=>({status:"synced" as const,provider:"lrclib" as const,lines:[{id:"a",timeSeconds:10,text:"Click at the entrance"}]}));
    const instance=mount(LyricsPanelScopeHarness,{target, context: timingContext(target),props:{initialTrack:track,initialPosition:8,loadLyrics}});destroy=()=>unmount(instance);
    await settle();target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();await settle();
    await openTiming(target);
    target.querySelector<HTMLButtonElement>(".lyrics-align-action")!.click();await settle();
    instance.replacePosition(9);await settle();target.querySelector<HTMLButtonElement>(".lyrics-set-line")!.click();await settle();
    expect(target.querySelector(".lyrics-timing-notice")?.textContent).toContain("−1.0 s");
    expect(target.querySelector("p.active")?.textContent).toBe("Click at the entrance");
  });
  it("rejects a distant line without silently clamping timing and lets Escape cancel",async()=>{
    const {target}=render({status:"synced",provider:"lrclib",lines:[{id:"far",timeSeconds:100,text:"Distant cue"}]},1);
    await settle();target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();await settle();
    await openTiming(target);
    target.querySelector<HTMLButtonElement>(".lyrics-align-action")!.click();await settle();
    target.querySelector<HTMLButtonElement>(".lyrics-set-line")!.click();await settle();
    expect(target.querySelector(".lyrics-timing-notice")?.textContent).toContain("within 30 seconds");
    target.querySelector(".lyrics-panel")!.dispatchEvent(new KeyboardEvent("keydown",{key:"Escape",bubbles:true,cancelable:true}));await settle();
    expect(target.querySelector(".lyrics-set-line")).toBeNull();
  });
  it("applies manual timing immediately and retains it through advancing playback and equivalent track updates",async()=>{
    const target=document.createElement("div");document.body.append(target);
    const lines=[{id:"a",timeSeconds:10,text:"First timing line"},{id:"b",timeSeconds:20,text:"Second timing line"}];
    const loadLyrics=vi.fn(async()=>({status:"synced" as const,provider:"lrclib" as const,lines}));
    const instance=mount(LyricsPanelScopeHarness,{target, context: timingContext(target),props:{initialTrack:track,initialPosition:10.05,loadLyrics}});destroy=()=>unmount(instance);
    await settle();target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();await settle();
    expect(target.querySelector("p.active")?.textContent).toBe("First timing line");
    await openTiming(target);
    target.querySelector<HTMLButtonElement>('[aria-label="Shift lyrics later by 0.1 seconds"]')!.click();await settle();
    expect(target.querySelector("p.active")).toBeNull();
    for(const position of [10.06,10.09,10.2,19.9,20.05]){instance.replacePosition(position);instance.replaceTrack({...track});await settle();expect(target.querySelector(".lyrics-timing")?.textContent).toContain("+0.1 s");}
    expect(target.querySelector("p.active")?.textContent).toBe("First timing line");
    instance.replacePosition(20.2);await settle();
    expect(target.querySelector("p.active")?.textContent).toBe("Second timing line");
    expect(loadLyrics).toHaveBeenCalledOnce();
  });
  it("applies source timing offset without rewriting lyric timestamps or resetting it with manual controls", async () => {
    const result: CurrentTrackLyrics = {status:"synced",provider:"localLrc",sourceOffsetSeconds:2,
      lines:[{timeSeconds:1,text:"First synthetic line"},{timeSeconds:3,text:"Next synthetic line"}]};
    const {target}=render(result,1.5);
    await settle();target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();await settle();
    expect(target.querySelector(".lyrics-scroll p.active")?.textContent).toBe("Next synthetic line");
    await openTiming(target);
    target.querySelector<HTMLButtonElement>('[aria-label="Shift lyrics later by 0.1 seconds"]')!.click();await settle();
    target.querySelector<HTMLButtonElement>(".timing-reset")!.click();await settle();
    expect(target.querySelector(".lyrics-scroll p.active")?.textContent).toBe("Next synthetic line");
    expect(result.lines![1].timeSeconds).toBe(3);
  });

  it("opens requested fullscreen lyrics immediately and reports close without an extra show click", async () => {
    const close=vi.fn();const {call}=render({status:"unsynced",provider:"lrclib",plainLyrics:"Direct fullscreen lyrics"},0,{fullscreenRequested:true,onFullscreenClose:close});
    await settle();expect(call).toHaveBeenCalledOnce();
    const dialog=document.body.querySelector<HTMLElement>('[aria-label="Fullscreen lyrics"]')!;
    expect(dialog.textContent).toContain("Direct fullscreen lyrics");
    dialog.querySelector<HTMLButtonElement>('[aria-label="Exit fullscreen lyrics"]')!.click();await settle();
    expect(close).toHaveBeenCalledOnce();
  });

  it("maximizes lyrics without instructional clutter and exits with Escape", async () => {
    const { target } = render({status:"synced",provider:"lrclib",lines:[{timeSeconds:0,text:"Fullscreen line"}]});
    await settle();target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();await settle();
    expect(target.textContent).not.toContain("loaded only");
    expect(target.textContent).not.toContain("enable a provider");
    expect(target.querySelector('[aria-label="Show translation"]')).not.toBeNull();
    target.querySelector<HTMLButtonElement>('[aria-label="Maximize lyrics"]')!.click();await settle();
    const dialog=document.body.querySelector<HTMLElement>('[role="dialog"][aria-label="Fullscreen lyrics"]')!;
    expect(dialog).not.toBeNull();expect(dialog.parentElement).toBe(document.body);
    expect(dialog.textContent).toContain("Fullscreen line");
    dialog.dispatchEvent(new KeyboardEvent("keydown",{key:"Escape",bubbles:true,cancelable:true}));await settle();
    expect(document.body.querySelector('[role="dialog"]')).toBeNull();
    expect(target.querySelector('.lyrics-panel')).not.toBeNull();
  });

  it("closes only the options menu on the first Escape in maximized lyrics", async () => {
    const { target } = render({status:"synced",provider:"lrclib",lines:[{timeSeconds:0,text:"Fullscreen line"}]});
    await settle();target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();await settle();
    target.querySelector<HTMLButtonElement>('[aria-label="Maximize lyrics"]')!.click();await settle();
    const dialog=()=>document.body.querySelector<HTMLElement>('[role="dialog"][aria-label="Fullscreen lyrics"]');
    const menu=dialog()!.querySelector<HTMLDetailsElement>(".lyrics-menu")!;menu.open=true;
    const escape=()=>menu.querySelector("summary")!.dispatchEvent(new KeyboardEvent("keydown",{key:"Escape",bubbles:true,cancelable:true}));
    escape();await settle();
    expect(menu.open).toBe(false);expect(dialog()).not.toBeNull();
    escape();await settle();
    expect(dialog()).toBeNull();
  });

  it("fetches only after opt-in and highlights the line at the absolute track timestamp", async () => {
    const result: CurrentTrackLyrics = { status: "synced", provider: "lrclib", lines: [
      { timeSeconds: 6, text: "Synthetic first line" }, { timeSeconds: 22, text: "Synthetic second line" },
    ] };
    const { target, call } = render(result, 10); await settle();
    expect(call).not.toHaveBeenCalled();
    target.querySelector<HTMLButtonElement>(".lyrics-open")!.click(); await settle();
    expect(call).toHaveBeenCalledWith();
    expect(target.querySelectorAll(".lyrics-scroll p")).toHaveLength(2);
    expect(target.querySelector(".lyrics-scroll p.active")?.textContent).toBe("Synthetic first line");
    expect(target.querySelectorAll(".lyrics-scroll p")[1]?.getAttribute("aria-current")).toBeNull();
  });

  it("applies a bounded local tenth-second timing correction without changing source timestamps", async () => {
    const lines = [{ timeSeconds: 6, text: "Synthetic first line" }, { timeSeconds: 10.05, text: "Synthetic next line" }];
    const { target } = render({ status: "synced", provider: "lrclib", lines }, 10);
    await settle(); target.querySelector<HTMLButtonElement>(".lyrics-open")!.click(); await settle();
    expect(target.querySelector(".lyrics-scroll p.active")?.textContent).toBe("Synthetic first line");
    await openTiming(target);
    target.querySelector<HTMLButtonElement>('[aria-label="Shift lyrics earlier by 0.1 seconds"]')!.click(); await settle();
    expect(target.querySelector(".lyrics-scroll p.active")?.textContent).toBe("Synthetic next line");
    expect(target.querySelector(".lyrics-timing")?.textContent).toContain("−0.1 s");
    expect(lines[1].timeSeconds).toBe(10.05);
    target.querySelector<HTMLButtonElement>(".timing-reset")!.click(); await settle();
    expect(target.querySelector(".lyrics-scroll p.active")?.textContent).toBe("Synthetic first line");
    for (let i = 0; i < 301; i++) target.querySelector<HTMLButtonElement>('[aria-label="Shift lyrics earlier by 0.1 seconds"]')!.click();
    await settle();
    expect(target.querySelector(".lyrics-timing")?.textContent).toContain("−30.0 s");
    expect(target.querySelector<HTMLButtonElement>('[aria-label="Shift lyrics earlier by 0.1 seconds"]')?.disabled).toBe(true);
  });

  it("moves the highlight in both directions by 0.1 seconds and resets without rewriting source timing", async () => {
    const lines=[{timeSeconds:10,text:"Offset boundary line"},{timeSeconds:20,text:"Later source line"}];
    const {target}=render({status:"synced",provider:"localLrc",sourceOffsetSeconds:2,lines},7.95);
    await settle();target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();await settle();
    expect(target.querySelector(".lyrics-scroll p.active")).toBeNull();
    await openTiming(target);
    target.querySelector<HTMLButtonElement>('[aria-label="Shift lyrics earlier by 0.1 seconds"]')!.click();await settle();
    expect(target.querySelector(".lyrics-scroll p.active")?.textContent).toBe("Offset boundary line");
    expect(target.querySelector(".lyrics-timing")?.textContent).toContain("−0.1 s");
    const later=target.querySelector<HTMLButtonElement>('[aria-label="Shift lyrics later by 0.1 seconds"]')!;later.click();later.click();await settle();
    expect(target.querySelector(".lyrics-scroll p.active")).toBeNull();
    expect(target.querySelector(".lyrics-timing")?.textContent).toContain("+0.1 s");
    target.querySelector<HTMLButtonElement>(".timing-reset")!.click();await settle();
    expect(target.querySelector(".lyrics-timing")?.textContent).toContain("0.0 s");
    expect(lines.map(line=>line.timeSeconds)).toEqual([10,20]);
  });

  it("adds an identified-audio anchor to manual timing and clears both with Reset", async () => {
    const syncLyrics = vi.fn(async () => ({ offsetSeconds: 2 }));
    const { target } = render({ status: "synced", provider: "lrclib", lines: [
      { timeSeconds: 6, text: "Synthetic first line" }, { timeSeconds: 12, text: "Synthetic next line" },
    ] }, 10, { syncLyrics, syncScope: "generation-1:seek-2" });
    await settle(); target.querySelector<HTMLButtonElement>(".lyrics-open")!.click(); await settle();
    expect(target.querySelector(".lyrics-sync")?.textContent).toContain("a short sample from current native playback is sent");
    await openTiming(target);
    target.querySelector<HTMLButtonElement>('[aria-label="Shift lyrics earlier by 0.1 seconds"]')!.click();
    target.querySelector<HTMLButtonElement>(".lyrics-sync button")!.click(); await settle();
    expect(syncLyrics).toHaveBeenCalledTimes(1);
    expect(target.querySelector(".lyrics-scroll p.active")?.textContent).toBe("Synthetic next line");
    expect(target.querySelector(".timing-value")?.textContent).toBe("−2.1 s");
    target.querySelector<HTMLButtonElement>(".timing-reset")!.click(); await settle();
    expect(target.querySelector(".lyrics-scroll p.active")?.textContent).toBe("Synthetic first line");
    expect(target.querySelector(".timing-value")?.textContent).toBe("0.0 s");
  });

  it("does not claim sync if identification has no timing anchor", async () => {
    const { target } = render({ status: "synced", provider: "lrclib", lines: [{ timeSeconds: 1, text: "Synthetic line" }] }, 5, {
      syncLyrics: async () => null, syncScope: "generation-1:seek-2",
    });
    await settle(); target.querySelector<HTMLButtonElement>(".lyrics-open")!.click(); await settle();
    target.querySelector<HTMLButtonElement>(".lyrics-sync button")!.click(); await settle();
    expect(target.querySelector(".lyrics-sync")?.textContent).toContain("No matching timing anchor was available");
    await openTiming(target);
    expect(target.querySelector(".timing-value")?.textContent).toBe("0.0 s");
  });

  it("shows unsynced plain text and never stretches lines across a mismatched duration", async () => {
    const plain = render({ status: "unsynced", provider: "lrclib", plainLyrics: "Synthetic unsynced verse\nAnother synthetic line" });
    await settle();
    plain.target.querySelector<HTMLButtonElement>(".lyrics-open")!.click(); await settle();
    expect(plain.target.querySelector(".lyrics-unsynced")?.textContent).toContain("Another synthetic line");
    destroy?.(); destroy = undefined; document.body.innerHTML = "";

    const mismatch = render({ status: "synced", provider: "lrclib", match: { trackName: "Synthetic Song", artistName: "Synthetic Artist", albumName: "Synthetic Album", durationSeconds: 220, durationDeltaSeconds: 40 }, lines: [{ timeSeconds: 0, text: "Do not display mismatched lyrics" }] }, 100);
    await settle();
    mismatch.target.querySelector<HTMLButtonElement>(".lyrics-open")!.click(); await settle();
    expect(mismatch.target.textContent).toContain("title, performers, or duration");
    expect(mismatch.target.textContent).not.toContain("Do not display mismatched lyrics");
    expect(mismatch.target.querySelector(".lyrics-scroll")).toBeNull();
  });

  it("reports unmatched and unavailable results without inventing lyric text", async () => {
    const result = render({ status: "unmatched", provider: "lrclib" });
    await settle();
    result.target.querySelector<HTMLButtonElement>(".lyrics-open")!.click(); await settle();
    expect(result.target.textContent).toContain("title, performers, or duration");
    expect(result.target.querySelector(".lyrics-scroll")).toBeNull();
  });

  it("distinguishes missing playback metadata, invalid metadata, and provider outages", async () => {
    for (const [status, expected] of [
      ["noCurrentTrack", "No current full-track metadata"],
      ["invalidRequest", "Lyrics can only be looked up with a title, artist and length"],
      ["providerUnavailable", "Lyrics are temporarily unavailable"],
    ] as const) {
      destroy?.(); destroy = undefined; document.body.innerHTML = "";
      const { target } = render({ status, provider: "lrclib" });
      await settle(); target.querySelector<HTMLButtonElement>(".lyrics-open")!.click(); await settle();
      expect(target.textContent).toContain(expected);
      expect(target.querySelector(".lyrics-scroll")).toBeNull();
    }
  });

  it("says what is missing when a server refuses a song without an artist", async () => {
    const refused = vi.fn(async () => { throw new Error("The host has not shared this with guests"); });
    for (const [artist, expected] of [["", "This song has no artist, so its lyrics can't be looked up."], ["Synthetic Artist", "The host has not shared this with guests"]] as const) {
      destroy?.(); destroy = undefined; document.body.innerHTML = "";
      const { target } = render({ status: "notFound", provider: "lrclib" }, 0, { loadLyrics: refused }, { ...track, artist });
      await settle(); target.querySelector<HTMLButtonElement>(".lyrics-open")!.click(); await settle();
      expect(target.textContent).toContain(expected);
    }
  });

  it("names YouTube Music as the source of its lyrics", async () => {
    const { target } = render({ status: "unsynced", provider: "youtubeMusic", plainLyrics: "One", match: { trackName: "Synthetic Song", artistName: "Synthetic Artist", albumName: null, durationSeconds: 200, durationDeltaSeconds: 0 }, lines: [{ id: "a", timeSeconds: null, text: "One" }] } as never);
    await settle(); target.querySelector<HTMLButtonElement>(".lyrics-open")!.click(); await settle();
    expect(target.querySelector(".lyrics-source")?.textContent).toContain("YouTube Music");
  });

  it("pairs bilingual source lines and the icon hides and restores the second column", async () => {
    const { target } = render({ status: "unsynced", provider: "lrclib", plainLyrics: "Zora svetla\nThe morning shines\nMore tiho\nThe sea is calm\nRano leto\nThe summer is warm\nNebo sine\nThe sky is blue" });
    await settle(); target.querySelector<HTMLButtonElement>(".lyrics-open")!.click(); await settle();
    expect(target.querySelector(".lyrics-unsynced")).toBeNull();
    const toggle = target.querySelector<HTMLButtonElement>('[aria-label="Show translation"]')!;
    const rows = [...target.querySelectorAll(".lyrics-line-row")];
    expect(rows).toHaveLength(4);
    expect([...rows[0]!.querySelectorAll("p")].map(p => p.textContent)).toEqual(["Zora svetla", "The morning shines"]);
    expect(toggle.getAttribute("aria-pressed")).toBe("true");
    toggle.click(); await settle();
    expect(target.querySelectorAll(".translated-line")).toHaveLength(0);
    expect(target.querySelectorAll(".translated-row")).toHaveLength(0);
    toggle.click(); await settle();
    expect(target.querySelectorAll(".translated-line")).toHaveLength(4);
  });

  it("shows one column and says so when the lyrics are already in the target language", async () => {
    const lines = [{ id: "a", timeSeconds: 1, text: "I'm a creep" }, { id: "b", timeSeconds: 2, text: "" }, { id: "c", timeSeconds: 3, text: "I'm a weirdo" }];
    const translateLyrics = vi.fn(async (sourceHash: string, requested: typeof lines) => ({ sourceHash, targetLanguage: "en",
      lines: requested.map(line => ({ id: line.id, text: line.text.replace("'", "\u2019") })) }));
    const { target } = render({ status: "synced", provider: "lrclib", sourceHash: "same-language", lines }, 0,
      { translationEnabled: true, translationCredentialPresent: true, translateLyrics, translationLanguage: "en" });
    await settle(); target.querySelector<HTMLButtonElement>(".lyrics-open")!.click(); await settle();
    target.querySelector<HTMLButtonElement>('[aria-label="Show translation"]')!.click(); await settle();
    expect(translateLyrics).toHaveBeenCalledTimes(1);
    expect(target.querySelectorAll(".translated-line, .translated-row, .lyrics-column-headings")).toHaveLength(0);
    expect(target.querySelector(".same-language")?.textContent).toBe("These lyrics are already in English.");
  });

  it("translates only after click and preserves each original timestamp and line", async () => {
    const lines = [
      { id: "source-line-1", timeSeconds: 4.25, text: "Synthetic original one" },
      { id: "source-line-2", timeSeconds: 9.5, text: "Synthetic original two" },
    ];
    const translateLyrics = vi.fn(async (sourceHash: string, requested: typeof lines) => ({
      sourceHash, targetLanguage: "es", lines: requested.map(line => ({ id: line.id, text: `Traducción ${line.id}` })),
    }));
    const { target } = render({ status: "synced", provider: "lrclib", sourceHash: "synthetic-source-hash", lines }, 10, {
      translationEnabled: true, translationCredentialPresent: true, translateLyrics, translationLanguage:"es",
    });
    await settle(); target.querySelector<HTMLButtonElement>(".lyrics-open")!.click(); await settle();
    expect(translateLyrics).not.toHaveBeenCalled();
    target.querySelector<HTMLButtonElement>(".lyrics-translation-controls button")!.click(); await settle();
    expect(translateLyrics.mock.calls[0].slice(0,2)).toEqual(["synthetic-source-hash", [
      { id: "source-line-1", timeSeconds: 4.25, text: "Synthetic original one" },
      { id: "source-line-2", timeSeconds: 9.5, text: "Synthetic original two" },
    ]]);
    expect(target.querySelectorAll(".lyrics-line-row.translated-row")).toHaveLength(2);
    expect(target.textContent).toContain("Synthetic original one");
    expect(target.textContent).toContain("Traducción source-line-1");
    expect(target.querySelector(".lyrics-scroll p.active")?.textContent).toBe("Synthetic original two");
    expect(target.querySelector(".translated-line.active")?.textContent).toBe("Traducción source-line-2");
    expect(target.querySelector('.translated-line[aria-current="true"]')?.textContent).toBe("Traducción source-line-2");
    await openTiming(target);
    const later=target.querySelector<HTMLButtonElement>('[aria-label="Shift lyrics later by 0.1 seconds"]')!;
    for(let i=0;i<6;i++){later.click();await settle();}
    expect(target.querySelector(".lyrics-scroll p.active")?.textContent).toBe("Synthetic original one");
    expect(target.querySelector(".translated-line.active")?.textContent).toBe("Traducción source-line-1");
    expect(target.querySelectorAll(".lyrics-scroll p.active")).toHaveLength(2);
    target.querySelector<HTMLButtonElement>(".timing-reset")!.click();await settle();
    expect(target.querySelector(".translated-line.active")?.textContent).toBe("Traducción source-line-2");
    expect(lines.map(line => line.timeSeconds)).toEqual([4.25, 9.5]);
    const toggle = target.querySelector<HTMLButtonElement>('[aria-label="Show translation"]')!;
    expect(toggle.getAttribute("aria-pressed")).toBe("true");
    toggle.click(); await settle();
    expect(target.querySelectorAll(".translated-line")).toHaveLength(0);
    expect(target.querySelectorAll(".lyrics-scroll p.active")).toHaveLength(1);
    expect(target.textContent).toContain("Synthetic original one");
    toggle.click(); await settle();
    expect(target.querySelectorAll(".translated-line")).toHaveLength(2);
    expect(translateLyrics).toHaveBeenCalledTimes(1);
  });
  it("searches original and displayed translated lyrics, navigates matches, and keeps fullscreen open when Escape clears a query",async()=>{
    const lines=[{id:"one",timeSeconds:2,text:"Morning starts here"},{id:"two",timeSeconds:8,text:"Morning comes again"}];
    const translateLyrics=vi.fn(async(sourceHash:string,requested:typeof lines)=>({sourceHash,targetLanguage:"es",lines:requested.map(line=>({id:line.id,text:`Traducción ${line.id}`}))}));
    const {target}=render({status:"synced",provider:"lrclib",sourceHash:"search-source",lines},0,{translationEnabled:true,translationCredentialPresent:true,translateLyrics,translationLanguage:"es"});
    await settle();target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();await settle();
    target.querySelector<HTMLButtonElement>('[aria-label="Search lyrics"]')!.click();await settle();
    const input=target.querySelector<HTMLInputElement>('[aria-label="Search lyrics text"]')!;
    input.value="morning";input.dispatchEvent(new Event("input",{bubbles:true}));await settle();
    expect(target.querySelector(".lyrics-search-count")?.textContent).toBe("1 of 2");
    expect(target.querySelectorAll("mark")).toHaveLength(2);
    target.querySelector<HTMLButtonElement>('[aria-label="Show translation"]')!.click();await settle();
    input.value="traducción";input.dispatchEvent(new Event("input",{bubbles:true}));await settle();
    expect(target.querySelector(".lyrics-search-count")?.textContent).toBe("1 of 2");
    expect(target.querySelectorAll("mark")).toHaveLength(2);
    target.querySelector<HTMLButtonElement>('[aria-label="Next lyric match"]')!.click();await settle();
    expect(target.querySelector(".lyrics-search-count")?.textContent).toBe("2 of 2");
    expect(target.querySelector("mark.current-search-match")?.textContent).toBe("Traducción");
    target.querySelector<HTMLButtonElement>('[aria-label="Maximize lyrics"]')!.click();await settle();
    input.value="morning";input.dispatchEvent(new Event("input",{bubbles:true}));await settle();
    input.dispatchEvent(new KeyboardEvent("keydown",{key:"Escape",bubbles:true}));await settle();
    expect(document.body.querySelector('[aria-label="Search lyrics text"]')).toBeNull();
    expect(document.body.querySelector('[role="dialog"][aria-label="Fullscreen lyrics"]')).not.toBeNull();
  });
  it("keeps the playbar inset in fullscreen and seeks source-offset lyric rows on either translation column",async()=>{
    const onSeek=vi.fn();
    const lines=[{id:"seek-line",timeSeconds:12,text:"Seek this lyric"}];
    const translateLyrics=vi.fn(async(sourceHash:string,requested:typeof lines)=>({sourceHash,targetLanguage:"es",lines:requested.map(line=>({id:line.id,text:"Traducción"}))}));
    const rangedTrack={...track,playbackRange:{parentTrackId:track.id,chapterId:"chapter",sourceUrl:track.sourceUrl,startTime:30,endTime:42,parentTitle:track.title}};
    render({status:"synced",provider:"lrclib",sourceHash:"seek-source",sourceOffsetSeconds:2,lines},0,{fullscreenRequested:true,bottomInset:76,onSeek,translationEnabled:true,translationCredentialPresent:true,translationLanguage:"es",translateLyrics},rangedTrack);
    await settle();
    const panel=document.body.querySelector<HTMLElement>('[role="dialog"][aria-label="Fullscreen lyrics"]')!;
    expect(panel.style.bottom).toBe("76px");
    panel.querySelector<HTMLButtonElement>(".lyrics-seek-line")!.click();await settle();
    expect(onSeek).toHaveBeenLastCalledWith(40);
    panel.querySelector<HTMLButtonElement>('[aria-label="Show translation"]')!.click();await settle();
    expect(panel.querySelector(".translated-line")?.textContent).toBe("Traducción");
    panel.querySelector<HTMLButtonElement>(".lyrics-seek-line")!.click();await settle();
    expect(onSeek).toHaveBeenCalledTimes(2);
    expect(onSeek).toHaveBeenLastCalledWith(40);
  });
  it("gives full-screen lyrics the playback bar's room only while the bar is out of sight",async()=>{
    // jsdom applies no component styles, so the rule's own selector is matched against the states the footer rules hide.
    // @ts-expect-error Node types are outside the app tsconfig.
    const { readFileSync } = await import("node:fs");
    const app=readFileSync("src/App.svelte","utf8");
    const rule=app.match(/:global\((\.app-shell:is\(.*\)) \.lyrics-panel\.fullscreen\) \{ bottom: 0 !important; \}/);
    expect(rule).not.toBeNull();
    const shell=document.createElement("div");shell.innerHTML='<footer class="player"><button type="button">Play</button></footer><article class="lyrics-panel fullscreen"></article>';
    document.body.append(shell);
    const panel=shell.querySelector("article")!,footer=shell.querySelector("footer")!,button=shell.querySelector("button")!;
    const full=(classes:string,bar="")=>{shell.className=`app-shell ${classes}`;footer.className=`player ${bar}`;return panel.matches(`${rule![1]} .lyrics-panel.fullscreen`);};
    expect(full("")).toBe(false);
    expect(full("np-idle")).toBe(true);
    expect(full("np-idle phone")).toBe(true);
    expect(full("np-gridbar")).toBe(true);
    expect(full("np-gridbar np-reveal")).toBe(false);
    expect(full("","immersive-hidden")).toBe(true);
    button.focus();
    expect(full("np-idle")).toBe(false);
    expect(full("","immersive-hidden")).toBe(false);
    shell.remove();
  });
  it("puts the sung line back at 30-50% of the height when the panel grows or shrinks, unless scrolled by hand",async()=>{
    let resized=()=>{};
    vi.stubGlobal("ResizeObserver",class{constructor(callback:()=>void){resized=callback;} observe(){} unobserve(){} disconnect(){}});
    const lines=Array.from({length:40},(_,i)=>({id:`l${i}`,timeSeconds:i,text:`Line ${i}`}));
    render({status:"synced",provider:"lrclib",lines},20.5,{fullscreenRequested:true});
    await settle();
    const container=document.body.querySelector<HTMLElement>(".lyrics-scroll")!,line=container.querySelector<HTMLElement>('[data-lyric-index="20"]')!;
    let height=900;
    Object.defineProperty(container,"clientHeight",{get:()=>height});
    Object.defineProperty(line,"offsetTop",{get:()=>1200});
    Object.defineProperty(line,"offsetHeight",{get:()=>60});
    container.scrollTo=((to:ScrollToOptions)=>{container.scrollTop=to.top!;}) as typeof container.scrollTo;
    const place=()=>(line.offsetTop-container.offsetTop-container.scrollTop)/height;
    for(const next of [900,1080,972,1080]){
      height=next;container.scrollTop=0;resized();
      expect(place()).toBeGreaterThanOrEqual(.3);expect(place()).toBeLessThanOrEqual(.5);
    }
    container.dispatchEvent(new Event("wheel"));container.scrollTop=5;height=900;resized();
    expect(container.scrollTop).toBe(5);
    vi.unstubAllGlobals();
  });
  it("keeps fullscreen tab focus within lyrics and the owned playback footer",async()=>{
    const target=document.createElement("div");document.body.append(target);
    const footer=document.createElement("footer");footer.id="lyrics-test-playback-controls";footer.innerHTML='<button type="button">Play</button><button type="button">Volume</button>';document.body.append(footer);
    const covered=document.createElement("button");covered.textContent="Covered page control";document.body.append(covered);
    const instance=mount(LyricsPanel,{target,props:{track,absolutePosition:0,loadLyrics:async()=>({status:"unsynced",provider:"lrclib",plainLyrics:"Fullscreen test"}),fullscreenRequested:true,playbackControlsId:footer.id} as never});
    destroy=()=>unmount(instance);await settle();
    const panel=document.body.querySelector<HTMLElement>('[role="dialog"][aria-label="Fullscreen lyrics"]')!;
    const play=footer.querySelector<HTMLButtonElement>("button")!,volume=footer.querySelectorAll<HTMLButtonElement>("button")[1]!;
    const hide=panel.querySelector<HTMLButtonElement>('[aria-label="Hide lyrics"]')!;
    expect(panel.getAttribute("aria-owns")).toBe(footer.id);
    const tab=(shiftKey=false)=>document.activeElement!.dispatchEvent(new KeyboardEvent("keydown",{key:"Tab",bubbles:true,cancelable:true,shiftKey}));
    hide.focus();tab();expect(document.activeElement).toBe(play);
    tab();expect(document.activeElement).toBe(volume);
    tab();expect(document.activeElement).toBe(panel.querySelector('[aria-label="Search lyrics"]'));
    tab(true);expect(document.activeElement).toBe(volume);
    expect(document.activeElement).not.toBe(covered);
  });
  it("does not offer line seeking for unsynced or detected lyrics",async()=>{
    const onSeek=vi.fn();
    const unsynced=render({status:"unsynced",provider:"lrclib",plainLyrics:"Untimed text",lines:[{id:"plain",timeSeconds:null,text:"Untimed text"}]},0,{onSeek});
    await settle();unsynced.target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();await settle();expect(unsynced.target.querySelector(".lyrics-seek-line")).toBeNull();
    destroy?.();destroy=undefined;document.body.innerHTML="";
    const detectedTrack={...track,provenance:{activeLyricsDetection:{detectedAtSeconds:12}}};
    const detected=render({status:"synced",provider:"lrclib",lines:[{id:"detected",timeSeconds:12,text:"Approximate detection"}]},12,{onSeek},detectedTrack);
    await settle();detected.target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();await settle();expect(detected.target.querySelector(".lyrics-seek-line")).toBeNull();
  });

  it("rejects a translation response for a different lyric source", async () => {
    const translateLyrics = vi.fn(async () => ({ sourceHash: "stale-source", targetLanguage: "es", lines: [{ id: "line-1", text: "Stale synthetic text" }] }));
    const { target } = render({ status: "synced", provider: "lrclib", sourceHash: "current-source", lines: [
      { id: "line-1", timeSeconds: 0, text: "Current synthetic text" },
    ] }, 0, { translationEnabled: true, translationCredentialPresent: true, translateLyrics });
    await settle(); target.querySelector<HTMLButtonElement>(".lyrics-open")!.click(); await settle();
    target.querySelector<HTMLButtonElement>(".lyrics-translation-controls button")!.click(); await settle();
    expect(target.textContent).toContain("translation did not match these lyrics");
    expect(target.textContent).not.toContain("Stale synthetic text");
    expect(target.querySelectorAll(".translated-line")?.[0]?.textContent).not.toContain("Stale synthetic text");
  });

  it("translates unsynchronized paragraphs without adding timestamps or dropping blank lines", async () => {
    const lines = [
      { id: "paragraph-1", timeSeconds: null, text: "Synthetic plain paragraph" },
      { id: "paragraph-2", timeSeconds: null, text: "" },
      { id: "paragraph-3", timeSeconds: null, text: "Another synthetic paragraph" },
    ];
    const translateLyrics = vi.fn(async (sourceHash: string, requested: typeof lines) => ({
      sourceHash, targetLanguage: "French", lines: requested.map(line => ({ id: line.id, text: line.text ? `Phrase ${line.id}` : "" })),
    }));
    const { target } = render({ status: "unsynced", provider: "lrclib", sourceHash: "plain-source-hash", plainLyrics: "Synthetic plain paragraph\n\nAnother synthetic paragraph", lines }, 0, {
      translationEnabled: true, translationCredentialPresent: true, translateLyrics, translationLanguage:"French",
    });
    await settle(); target.querySelector<HTMLButtonElement>(".lyrics-open")!.click(); await settle();
    target.querySelector<HTMLButtonElement>(".lyrics-translation-controls button")!.click(); await settle();
    expect(translateLyrics.mock.calls[0].slice(0,2)).toEqual(["plain-source-hash", lines]);
    expect(target.querySelectorAll(".lyrics-plain-rows .translated-row")).toHaveLength(3);
    expect(target.textContent).toContain("Synthetic plain paragraph");
    expect(target.textContent).toContain("Phrase paragraph-3");
    expect(target.querySelectorAll(".lyrics-plain-rows .translated-row")[1]?.textContent).not.toContain("Translation unavailable");
    expect(lines.every(line => line.timeSeconds === null)).toBe(true);
  });

  it("sorts lyric candidates by proximity to the current runtime and shows readable durations", async () => {
    const candidates = [
      {id:"a",trackName:"Synthetic Song",artistName:"First candidate",durationSeconds:174,hasSynced:false,automaticMatch:false,explanation:"Related",sourceUrl:"https://lrclib.net/api/get/1"},
      {id:"b",trackName:"Synthetic Song",artistName:"Closest candidate",durationSeconds:179,hasSynced:false,automaticMatch:false,explanation:"Related",sourceUrl:"https://lrclib.net/api/get/2"},
    ];
    const {target}=render({status:"unmatched",provider:"lrclib",candidates});
    await settle();target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();await settle();
    expect(target.textContent).toContain("Playing 3:00");
    await chooseSort(target,"duration");await settle();
    expect(target.querySelector(".lyric-candidates article")?.textContent).toContain("Closest candidate");
    expect(target.querySelector(".lyric-candidates article")?.textContent).toContain("2:59 · 0:01 shorter");
    expect(candidates[0].id).toBe("a");
  });

  it("keeps the same translation toggle and user choice while partial batches arrive",async()=>{
    const lines=[{id:"a",timeSeconds:1,text:"Synthetic first"},{id:"b",timeSeconds:2,text:"Synthetic second"}];
    let progress:((result:any)=>void)|undefined,finish:((result:any)=>void)|undefined;
    const translateLyrics=vi.fn((_hash:string,_lines:unknown,_progress?:any)=>{progress=_progress;return new Promise<any>(resolve=>{finish=resolve;});});
    const {target}=render({status:"synced",provider:"lrclib",sourceHash:"batch-source",lines},0,{translationEnabled:true,translationCredentialPresent:true,translationLanguage:"fr",translateLyrics});
    await settle();target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();await settle();
    const toggle=target.querySelector<HTMLButtonElement>('[aria-label="Show translation"]')!;toggle.click();await settle();
    progress!({sourceHash:"batch-source",targetLanguage:"fr",lines:[{id:"a",text:"Premier"}]});await settle();
    expect(target.textContent).toContain("Premier");expect(toggle.getAttribute("aria-pressed")).toBe("true");expect(target.querySelector('[aria-label="Show translation"]')).toBe(toggle);
    toggle.click();await settle();expect(toggle.getAttribute("aria-pressed")).toBe("false");
    finish!({sourceHash:"batch-source",targetLanguage:"fr",lines:[{id:"a",text:"Premier"},{id:"b",text:"Deuxième"}]});await settle();
    expect(toggle.getAttribute("aria-pressed")).toBe("false");expect(target.querySelector('[aria-label="Show translation"]')).toBe(toggle);
    toggle.click();await settle();expect(target.textContent).toContain("Deuxième");
  });

  it("keeps web radio lyrics open across unidentified and recognized songs", async () => {
    const target = document.createElement("div");
    document.body.append(target);
    const station = { ...track, provider: "radio", title: "Main Mix", provenance: { sourceKind: "radio" } };
    const loadLyrics = vi.fn().mockResolvedValueOnce({status:"unsynced", plainLyrics:"First text"})
      .mockResolvedValueOnce({status:"unsynced", plainLyrics:"Second text"});
    const unknown = webRadioTrack(station, null);
    const instance = mount(LyricsPanelScopeHarness, {target, props:{initialTrack:unknown, loadLyrics}});
    destroy = () => unmount(instance);
    await settle();
    target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();
    await settle();
    expect(target.textContent).toContain("No song identified yet");
    expect(loadLyrics).not.toHaveBeenCalled();
    for (const title of ["First", "Second"]) {
      instance.replaceTrack(webRadioTrack(station, { title, artist:"Singer", stationName:"Main Mix" }));
      await settle();
      expect(target.textContent).toContain(title + " text");
    }
    instance.replaceTrack(unknown);
    await settle();
    expect(target.textContent).toContain("No song identified yet");
    expect(target.textContent).not.toContain("Second text");
    expect(loadLyrics).toHaveBeenCalledTimes(2);
  });

  it("refreshes an open radio lyric panel for the next identified song and keeps it untimed",async()=>{
    const target=document.createElement("div");document.body.append(target);
    const loadLyrics=vi.fn().mockResolvedValueOnce({status:"unsynced",provider:"lrclib",plainLyrics:"First radio text",lines:[{id:"radio-1",timeSeconds:null,text:"First radio text"}]}).mockResolvedValueOnce({status:"unsynced",provider:"lrclib",plainLyrics:"Next radio text",lines:[{id:"radio-2",timeSeconds:null,text:"Next radio text"}]});
    const radio={...track,id:"radio:station",provider:"radio",title:"First radio song"};
    const instance=mount(LyricsPanelScopeHarness,{target,props:{initialTrack:radio,loadLyrics,fullscreenRequested:false}});destroy=()=>unmount(instance);
    await settle();target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();await settle();expect(target.textContent).toContain("First radio text");
    instance.replaceTrack({...radio,title:"Next radio song"});await settle();
    expect(loadLyrics).toHaveBeenCalledTimes(2);expect(target.textContent).toContain("Next radio text");expect(target.textContent).not.toContain("First radio text");expect(target.querySelector(".lyrics-timing")).toBeNull();
  });

  it("refreshes open lyrics when a duration-less saved song gets its playback duration", async () => {
    const target = document.createElement("div");
    document.body.append(target);
    let finishInitial: (response: CurrentTrackLyrics) => void = () => {};
    const initial = new Promise<CurrentTrackLyrics>(resolve => { finishInitial = resolve; });
    const loadLyrics = vi.fn<() => Promise<CurrentTrackLyrics>>().mockReturnValueOnce(initial)
      .mockResolvedValueOnce({ status: "unsynced", provider: "lrclib", plainLyrics: "Lyrics after playback starts" });
    const savedSong = { ...track, id: "radio_song:saved", provider: "radio_song", durationSeconds: undefined };
    const instance = mount(LyricsPanelScopeHarness, { target, props: { initialTrack: savedSong, loadLyrics } });
    destroy = () => unmount(instance);
    await settle();
    target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();
    await settle();
    expect(target.textContent).toContain("Looking up lyrics");

    instance.replaceTrack({ ...savedSong, durationSeconds: 177 });
    await settle();
    expect(loadLyrics).toHaveBeenCalledTimes(2);
    expect(target.textContent).toContain("Lyrics after playback starts");

    finishInitial({ status: "notFound", provider: "lrclib" });
    await settle();
    expect(target.textContent).toContain("Lyrics after playback starts");

    instance.replaceTrack({ ...savedSong, id: "radio_song:other", durationSeconds: 177 });
    await settle();
    expect(target.textContent).not.toContain("Lyrics after playback starts");
    expect(loadLyrics).toHaveBeenCalledTimes(2);
  });

  it("shows actionable provider failure for the reported collaboration track", async () => {
    const reportedTrack = { id: "reported-nunca", provider: "youtube", providerId: "reported", sourceUrl: "https://youtube.test/watch?v=reported", title: "Nunca vas a comprender", artist: "Rita Payés & Elisabeth Roma", album: "Como la piel", durationSeconds: 244.631, favorite: false, provenance: {} };
    const { target, call } = render({ status: "providerUnavailable", provider: "lrclib" }, 0, {}, reportedTrack);
    await settle(); target.querySelector<HTMLButtonElement>(".lyrics-open")!.click(); await settle();
    expect(call).toHaveBeenCalledTimes(1);
    expect(target.textContent).toContain("Lyrics are temporarily unavailable");
    expect(target.textContent).not.toContain("Check your internet connection");
    expect(target.querySelector<HTMLButtonElement>('[role="status"] button')?.textContent).toBe("Retry");
  });
  it("keeps extras inside the closed menu and copies or exports the displayed lyrics", async () => {
    const writeText=vi.fn(async()=>{}), exportLyrics=vi.fn(async()=>({cancelled:false})), saveLyrics=vi.fn(async()=>({saved:true}));
    const descriptor=Object.getOwnPropertyDescriptor(navigator,"clipboard");Object.defineProperty(navigator,"clipboard",{value:{writeText},configurable:true});
    try {
      const {target}=render({status:"unsynced",provider:"localLrc",sourceHash:"source-copy",plainLyrics:"A synthetic verse",lines:[{id:"copy-1",timeSeconds:null,text:"A synthetic verse"}],match:{artistName:"Synthetic credit",trackName:"Synthetic Song"}},0,{exportLyrics,saveLyrics},{...track,localPath:"/tmp/test-managed.flac"});
      await settle();target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();await settle();
      const menu=target.querySelector<HTMLDetailsElement>(".lyrics-menu")!;expect(menu.open).toBe(false);expect(menu.textContent).toContain("Lyrics credit");expect(target.querySelector(".lyrics-translation-controls button")?.textContent).toBe("");expect(target.textContent).not.toContain("Display sync only");
      const button=(text:string)=>[...menu.querySelectorAll<HTMLButtonElement>("button")].find(button=>button.textContent===text)!;
      button("Copy lyrics").click();await settle();expect(writeText).toHaveBeenCalledWith("A synthetic verse");
      button("Save lyrics as text file").click();await settle();expect(exportLyrics).toHaveBeenCalledWith("source-copy","A synthetic verse");
      button("Embed lyrics in audio file").click();await settle();expect(saveLyrics).toHaveBeenCalledWith("source-copy");
    } finally {if(descriptor)Object.defineProperty(navigator,"clipboard",descriptor);else delete (navigator as unknown as {clipboard?:unknown}).clipboard;}
  });

  it("shows one actionable failure instead of repeating an error in every lyric row", async () => {
    const lines=[{id:"a",timeSeconds:null,text:"Original one"},{id:"b",timeSeconds:null,text:""},{id:"c",timeSeconds:null,text:"Original two"}];
    const {target}=render({status:"unsynced",provider:"lrclib",sourceHash:"failure-source",plainLyrics:"Original one\n\nOriginal two",lines},0,{translationLanguage:"fr",translationEnabled:true,translationCredentialPresent:true,translateLyrics:vi.fn(async()=>{throw new Error("Translation service returned HTTP 401");})});
    await settle();target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();await settle();target.querySelector<HTMLButtonElement>('[aria-label="Show translation"]')!.click();await settle();
    expect(target.querySelector(".translation-notice")?.textContent).toContain("HTTP 401");
    expect(target.querySelector(".lyrics-menu")?.textContent).toContain("Retry translation");
    expect(target.textContent).not.toContain("Retry with fallback");
    expect(target.textContent?.match(/HTTP 401/g)).toHaveLength(1);
    expect(target.textContent).not.toContain("Translation unavailable for this line");
    expect([...target.querySelectorAll(".translated-line")].every(line=>!line.textContent?.trim())).toBe(true);
    expect(target.textContent).toContain("Original one");expect(target.textContent).toContain("Original two");
  });
  it("invalidates loaded lyrics when artist credit or selected local file changes", async () => {
    const target=document.createElement("div");document.body.append(target);
    let text="Old artist lyric";const load=vi.fn(async()=>({status:"unsynced" as const,provider:"embeddedLyrics" as const,plainLyrics:text}));
    const instance=mount(LyricsPanelScopeHarness,{target,props:{initialTrack:track,loadLyrics:load}});destroy=()=>unmount(instance);
    await settle();target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();await settle();expect(target.textContent).toContain("Old artist lyric");
    text="Corrected artist lyric";instance.replaceTrack({...track,artist:"Corrected Artist"});await settle();expect(target.textContent).not.toContain("Old artist lyric");target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();await settle();expect(target.textContent).toContain(text);
    text="Preferred file lyric";instance.replaceTrack({...track,artist:"Corrected Artist",assetId:"preferred",localPath:"/tmp/preferred.flac"});await settle();target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();await settle();expect(target.textContent).toContain(text);expect(load).toHaveBeenCalledTimes(3);
  });
  it("closes the language list first and the options menu with the next press outside", async () => {
    const {target}=render({status:"synced",provider:"lrclib",sourceHash:"levels",lines:[{id:"line",timeSeconds:0,text:"Original"}]},0,{translationLanguage:"en",changeTranslationLanguage:vi.fn(),translationEnabled:true,translationCredentialPresent:true,translateLyrics:vi.fn()});
    await settle();target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();await settle();
    const menu=target.querySelector<HTMLDetailsElement>("details.lyrics-menu")!;menu.open=true;menu.dispatchEvent(new Event("toggle"));await settle();
    target.querySelector<HTMLButtonElement>('[aria-label="Translation language"]')!.click();await settle();
    const list=()=>target.querySelector('[aria-label="Search translation languages"]');expect(list()).not.toBeNull();
    const press=async()=>{document.body.dispatchEvent(new Event("pointerdown",{bubbles:true}));await settle();};
    await press();expect(list()).toBeNull();expect(menu.open).toBe(true);
    await press();expect(menu.open).toBe(false);
  });
  it("does not reopen translation after it is hidden during a language save", async () => {
    let finish!:()=>void;const change=vi.fn(()=>new Promise<void>(resolve=>finish=resolve));
    const lines=[{id:"line",timeSeconds:0,text:"Original"}];const translate=vi.fn(async()=>({sourceHash:"toggle-language",targetLanguage:"en",lines:[{id:"line",text:"Translated"}]}));
    const {target}=render({status:"synced",provider:"lrclib",sourceHash:"toggle-language",lines},0,{translationLanguage:"en",changeTranslationLanguage:change,translationEnabled:true,translationCredentialPresent:true,translateLyrics:translate});
    await settle();target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();await settle();const toggle=target.querySelector<HTMLButtonElement>('[aria-label="Show translation"]')!;toggle.click();await settle();
    target.querySelector<HTMLButtonElement>('[aria-label="Translation language"]')!.click();await settle();const search=target.querySelector<HTMLInputElement>('[aria-label="Search translation languages"]')!;search.value="French";search.dispatchEvent(new Event("input",{bubbles:true}));await settle();target.querySelector<HTMLButtonElement>('[role="option"]')!.click();await settle();toggle.click();await settle();finish();await settle();expect(toggle.getAttribute("aria-pressed")).toBe("false");expect(translate).toHaveBeenCalledTimes(1);
  });
  it("offers several candidates and displays a selected related performance without timing", async () => {
    const candidates = [1,2].map(id => ({ id:String(id),trackName:"Synthetic Song",artistName:`Performer ${id}`,albumName:`Album ${id}`,durationSeconds:200,hasSynced:true,automaticMatch:false,explanation:"Related performance",sourceUrl:`https://lrclib.net/api/get/${id}` }));
    const find=vi.fn(async()=>({scopeId:"scope",status:"ok",candidates}));
    const choose=vi.fn(async()=>({status:"unsynced",provider:"lrclib",sourceHash:"selected",selectionNotice:"Related performance; timing disabled",match:{trackName:"Synthetic Song",artistName:"Performer 1",durationDeltaSeconds:20},lines:[{id:"line",timeSeconds:null,text:"Selected synthetic text"}]}));
    const {target}=render({status:"notFound",provider:"lrclib"},0,{findLyrics:find,chooseLyrics:choose});
    await settle();
    target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();await settle();
    target.querySelector<HTMLButtonElement>(".lyrics-other-results")!.click();await settle();
    expect(target.querySelectorAll(".lyric-candidates article")).toHaveLength(2);
    target.querySelector<HTMLButtonElement>(".lyric-candidates article button")!.click();await settle();
    expect(choose).toHaveBeenCalledWith("scope","1");
    expect(target.textContent).toContain("Selected synthetic text");
    expect(target.textContent).toContain("timing disabled");
    expect(target.textContent).not.toContain("It is not displayed");
  });

});

it("opens inline lyrics without starting a fullscreen dialog", async () => {
  const { target, call } = render({ status: "unsynced", provider: "lrclib", plainLyrics: "Inline verse" }, 0, { inlineRequested: true });
  await settle();
  expect(call).toHaveBeenCalledOnce();
  expect(target.textContent).toContain("Inline verse");
  expect(target.querySelector('[role="dialog"]')).toBeNull();
});
it("keeps the translation toggle in the sticky toolbar",async()=>{
  const translateLyrics=vi.fn(async()=>({sourceHash:"menu-source",targetLanguage:"en",lines:[{id:"a",text:"Translated from the toolbar"}],provider:"google"}));
  const {target}=render({status:"synced",provider:"lrclib",sourceHash:"menu-source",lines:[{id:"a",timeSeconds:1,text:"Original"}]},0,{translationEnabled:true,translationCredentialPresent:true,translateLyrics,translationLanguage:"en"});
  await settle();target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();await settle();
  const toggle=target.querySelector<HTMLButtonElement>('[aria-label="Show translation"]')!;
  toggle.click();await settle();
  expect(toggle.getAttribute("aria-pressed")).toBe("true");expect(translateLyrics).toHaveBeenCalledTimes(1);
  expect(target.textContent).toContain("Translated from the toolbar");
  toggle.click();await settle();
  expect(toggle.getAttribute("aria-pressed")).toBe("false");
  // The header that holds the toggle is the sticky toolbar (the rule lives in the component stylesheet).
  expect(target.querySelector(".lyrics-heading .lyrics-translation-controls")).not.toBeNull();
});
it("moves its buttons into the host it is given, so the text gains their row",async()=>{
  const actionsHost=document.createElement("div");document.body.append(actionsHost);
  const {target}=render({status:"synced",provider:"lrclib",sourceHash:"hosted",lines:[{id:"a",timeSeconds:1,text:"Original"}]},0,{inlineRequested:true,actionsHost});
  await settle();
  expect(actionsHost.querySelector('[aria-label="Lyrics options"]')).not.toBeNull();
  expect(target.querySelector(".lyrics-heading .lyrics-actions")).toBeNull();
  actionsHost.remove();
});

const timed = (hash: string, text: string): CurrentTrackLyrics => ({ status: "synced", provider: "lrclib", sourceHash: hash, lines: [{ id: "a", timeSeconds: 1, text }] });
const translator = () => vi.fn(async (hash: string) => ({ sourceHash: hash, targetLanguage: "en", lines: [{ id: "a", text: `Translated ${hash}` }], provider: "google" }));
const translating = (translateLyrics: unknown) => ({ pinned: true, translationEnabled: true, translationCredentialPresent: true, translateLyrics, translationLanguage: "en" });
it("beside the artwork: lyrics open by themselves, with no Show or Hide button, and follow the next song", async () => {
  const target = document.createElement("div"); document.body.append(target);
  const loadLyrics = vi.fn().mockResolvedValueOnce(timed("one", "First song")).mockResolvedValueOnce(timed("two", "Second song"));
  const instance = mount(LyricsPanelScopeHarness, { target, props: { initialTrack: track, loadLyrics, pinned: true } as never });
  destroy = () => unmount(instance);
  await settle();
  expect(target.textContent).toContain("First song");
  expect(target.querySelector(".lyrics-open")).toBeNull();
  expect(target.querySelector('[aria-label="Hide lyrics"]')).toBeNull();
  (instance as unknown as { replaceTrack: (next: unknown) => void }).replaceTrack({ ...track, id: "next", providerId: "next", title: "Next Song" });
  await settle();
  expect(loadLyrics).toHaveBeenCalledTimes(2);
  expect(target.textContent).toContain("Second song");
});
it("translates a new song only after the person switched translation on, until it is switched off", async () => {
  lyricsTranslationChoice.set(false);
  const translateLyrics = translator();
  const show = async (hash: string) => {
    destroy?.(); document.body.innerHTML = "";
    const view = render(timed(hash, `Original ${hash}`), 0, translating(translateLyrics)); await settle();
    return view.target;
  };
  let target = await show("one");
  expect(translateLyrics).not.toHaveBeenCalled();
  target.querySelector<HTMLButtonElement>('[aria-label="Show translation"]')!.click(); await settle();
  expect(translateLyrics).toHaveBeenCalledTimes(1);
  target = await show("two");
  expect(translateLyrics).toHaveBeenCalledTimes(2);
  expect(target.textContent).toContain("Translated two");
  target.querySelector<HTMLButtonElement>('[aria-label="Show translation"]')!.click(); await settle();
  target = await show("three");
  expect(translateLyrics).toHaveBeenCalledTimes(2);
  expect(target.textContent).not.toContain("Translated three");
});

it("keeps a pasted draft through a delayed duration but closes it for another recording", async () => {
  const target = document.createElement("div");
  document.body.append(target);
  const initialTrack = { ...track, durationSeconds: undefined };
  const loadLyrics = async () => ({ status: "unsynced", provider: "lrclib", scopeId: "fixture", plainLyrics: "Original" });
  const instance = mount(LyricsPanelScopeHarness, { target, props: { initialTrack, loadLyrics, chooseLyrics: loadLyrics } });
  destroy = () => unmount(instance);
  await settle();
  target.querySelector<HTMLButtonElement>(".lyrics-open")!.click();
  await settle();
  [...target.querySelectorAll("button")].find(b => b.textContent === "Paste lyrics")!.click();
  await settle();
  const input = target.querySelector("textarea")!;
  input.value = "Unfinished";
  input.dispatchEvent(new Event("input"));
  instance.replaceTrack({ ...initialTrack, durationSeconds: 178 });
  await settle();
  expect(target.querySelector("textarea")?.value).toBe("Unfinished");
  instance.replaceTrack({ ...initialTrack, id: "other" });
  await settle();
  expect(target.querySelector("textarea")).toBeNull();
});

describe("further lyric steps", () => {
  const missing: CurrentTrackLyrics = { status: "notFound", provider: "lrclib" };
  const found: CurrentTrackLyrics = { status: "unsynced", provider: "lrclib", plainLyrics: "Synthetic words" };
  function open(answers: CurrentTrackLyrics[]) {
    const target = document.createElement("div"); document.body.append(target);
    const loadLyrics = vi.fn(async (_search?: string) => answers.shift()!);
    const instance = mount(LyricsPanel, { target, context: timingContext(target), props: { track, absolutePosition: 0, loadLyrics, inlineRequested: true } as never });
    destroy = () => unmount(instance);
    return { target, loadLyrics };
  }
  const identify = (target: HTMLElement) => [...target.querySelectorAll("button")].filter(b => b.textContent === "Identify with Shazam");

  it("asks once more when there is more to try, and shows what it finds", async () => {
    const { target, loadLyrics } = open([{ ...missing, more: true }, found]);
    await settle();
    expect(loadLyrics.mock.calls.map(call => call[0])).toEqual([undefined, "further"]);
    expect(target.textContent).toContain("Synthetic words");
  });

  it("asks nothing more and hints at nothing otherwise", async () => {
    const { target, loadLyrics } = open([missing]);
    await settle();
    expect(loadLyrics).toHaveBeenCalledOnce();
    expect(identify(target)).toHaveLength(0);
    expect(target.textContent).not.toMatch(/Shazam|AI/);
  });

  it("offers Shazam and listens only when asked", async () => {
    const { target, loadLyrics } = open([{ ...missing, canIdentify: true }, found]);
    await settle();
    expect(loadLyrics).toHaveBeenCalledOnce();
    expect(identify(target)).toHaveLength(1);
    expect(identify(target)[0].closest(".lyrics-menu")).not.toBeNull();
    identify(target)[0].click();
    await settle();
    expect(loadLyrics.mock.calls[1][0]).toBe("shazam");
    expect(target.textContent).toContain("Synthetic words");
    expect(identify(target)).toHaveLength(0);
  });
});
