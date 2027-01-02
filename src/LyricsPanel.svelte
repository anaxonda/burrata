<script lang="ts">
  import { copyText } from "./lib/copy-text";
  import { confirmDialog } from "./lib/confirm.svelte";
  import Dialog from "./Dialog.svelte";
  import { lyricsTooLong, pastedLyrics } from "./lib/pasted-lyrics";
  import { androidCall, androidPort } from "./lib/android-bridge";
  import { isTrackDownloaded } from "./lib/track-sort";
  import { lyricTapOffset } from "./lib/tap-delay";
  import MenuIcon from "./MenuIcon.svelte";
  import { topModal } from "./lib/modal-stack";
  import { dismissDetails, escapeLayerInside } from "./lib/dismiss";
  import { NO_ARTIST_LYRICS } from "./lib/guest-gate";
  import { cleanErrorText } from "./lib/not-shared";
  import { scrollByApp } from "./lib/scroll-away";
  import SortMenu from "./SortMenu.svelte";
  import { TIMING_MENU, timedLine, timingMismatchFor, type TimingMenu } from "./lib/timing-menu";
  import { getContext, tick, untrack, onDestroy, onMount } from "svelte";
  import { sortLyricCandidates, lyricRuntime, lyricDurationDifference, type LyricResultSort } from "./lib/lyric-candidates";
  import LanguagePicker from "./LanguagePicker.svelte";
  import { lyricsTiming } from "./lib/lyrics-timing.svelte";
  import LyricsLookupPopup, { type LookupRequest } from "./LyricsLookupPopup.svelte";
  import { lyricsSize, resizeLyrics, sizes } from "./lib/lyrics-size";
  import { lyricsPress, type LyricsPressOptions } from "./lib/lyrics-press";
  import { lyricsAction, lyricsLookup, type PhraseModel } from "./lib/lyrics-lookup.svelte";
  import { rememberSongLanguages, sameLanguage as sameTongue, songLanguageChoice, translationTarget, type SongLanguageChoice } from "./lib/translation-target";
  import { detectLanguages, languageScript, cutsWords, longerWords, mainLanguage, pieces, scriptOf, type Script } from "./lib/lyrics-words";
  import { lyricsTranslationChoice } from "./lib/lyrics-translation-choice.svelte";
  import type { Track } from "./lib/types";
  import { call } from "./lib/api";
  import { isPhone } from "./lib/phone.svelte";
  import { lyricsPlaybackPosition, visibleLyricsTrack } from "./lib/lyrics-request";
  import { radioRecordingKey, radioSongPosition, type RadioLyrics } from "./lib/radio-lyrics";
  import { projected, scheduleCue, type PositionSample } from "./lib/visual-time";
  import { validateLyricsTranslation, validateLyricsTranslationProgress, type LyricsTranslationResult } from "./lib/lyrics-translation";

  export type LyricCandidate = { id: string; trackName: string; artistName: string; albumName?: string | null; durationSeconds: number; hasSynced: boolean; automaticMatch: boolean; plainTextMatch?: boolean; explanation: string; sourceUrl: string };
  export type LyricCandidates = { scopeId: string; status: string; candidates: LyricCandidate[] };
  export type CurrentTrackLyrics = {
    scopeId?: string; candidates?: LyricCandidate[]; selectionNotice?: string;
    status: "synced" | "unsynced" | "instrumental" | "notFound" | "unmatched" | "unavailable" | "noCurrentTrack" | "invalidRequest" | "providerUnavailable";
    pastedText?: string;
    /** Shazam or AI matching can still be tried; asked for once while the lyrics are open. */
    more?: boolean;
    /** The person may ask Shazam to name this song. */
    canIdentify?: boolean;
    provider: "pasted" | "lrclib" | "youtubeMusic" | "shazam" | "localLrc" | "embeddedLyrics" | "youtubeTranscript";
    sourceHash?: string;
    sourceOffsetSeconds?: number;
    match?: { trackName: string; artistName: string; albumName?: string | null; durationSeconds?: number | null; durationDeltaSeconds?: number | null };
    lines?: { id?: string; timeSeconds: number | null; text: string }[];
    plainLyrics?: string;
  };
  type YoutubeTranscript = { language: string; automatic: boolean; lines: NonNullable<CurrentTrackLyrics["lines"]> };
  export type LyricsSyncResult = { offsetSeconds: number };
  type Loader = (search?: "further" | "shazam") => Promise<CurrentTrackLyrics>;
  type TranslationLine = { id: string; timeSeconds: number | null; text: string };
  type Translator = (sourceHash: string, lines: TranslationLine[], progress?: (result: LyricsTranslationResult)=>void, signal?:AbortSignal, options?:{useFallback?:boolean;targetLanguage?:string;sourceLanguage?:string}) => Promise<LyricsTranslationResult>;
  let { untimed = false, onStation, radio, onRadioLyricsShown, sample, inlineRequested = false, fullscreenRequested = false, onFullscreenClose, track, transcriptTrack, absolutePosition, loadLyrics, findLyrics, chooseLyrics, syncLyrics, syncScope = "", saveLyrics, exportLyrics, translationLanguage = "en", translationOthers = {}, changeTranslationLanguage, translationEnabled = false, translationCredentialPresent = false, translationFallbackAvailable = false, translateLyrics, bottomInset = 0, outputDelayMs = 0, playing = false, playbackIdentity = "", onSeek, onNoLyrics, playbackControlsId = "burrata-playback-controls", pinned = false, openTranslationSettings, wordLookup = null, actionsHost = null }: { /** Another performance plays: timed lines would not fit it. */ untimed?: boolean; /** Phone: the song row above the tabs takes the panel's buttons, so the text gets their row. */ actionsHost?: HTMLElement | null; /** A live station plays. Its recognized song looks like any other track. */ onStation?: boolean; /** The recognized radio song; undefined: nothing times lyrics on this radio song. */ radio?: RadioLyrics | null; /** Said again and again while radio lyrics are on screen and could be timed. */ onRadioLyricsShown?: () => void; sample?: PositionSample; inlineRequested?: boolean; fullscreenRequested?: boolean; onFullscreenClose?: () => void; track: Track; transcriptTrack?: Track; absolutePosition: number; loadLyrics: Loader; findLyrics?: () => Promise<LyricCandidates>; chooseLyrics?: (scopeId: string, candidateId: string, text?: string, expectedPaste?: string) => Promise<CurrentTrackLyrics>; syncLyrics?: () => Promise<LyricsSyncResult | null>; syncScope?: string; saveLyrics?: (sourceHash: string) => Promise<unknown>; exportLyrics?: (sourceHash: string, text: string) => Promise<{cancelled?: boolean}>; /** The main one. */ translationLanguage?: string; /** For songs that are in the main one. */ translationOthers?: { second?: string | null; last?: string | null }; /** Keeps the last one that was chosen for a song. */ changeTranslationLanguage?: (language: string) => Promise<unknown>; translationEnabled?: boolean; translationCredentialPresent?: boolean; translationFallbackAvailable?: boolean; translateLyrics?: Translator | null; bottomInset?: number; outputDelayMs?: number; playing?: boolean; playbackIdentity?: string; onSeek?: (seconds:number) => void; /** Told whether the opened panel found that this track has nothing to read. */ onNoLyrics?: (none: boolean) => void; playbackControlsId?:string; /** Lyrics beside the artwork: open for every song until the layout is switched off. */ pinned?: boolean; /** Opens the translation connection in Settings, where this client can change it. */ openTranslationSettings?: () => void; /** Whether words can be looked up here, and what else this client may do with them. */ wordLookup?: { manage: boolean; translate: boolean; explain?: boolean; /** Words may go to the translation service by themselves: it is free. */ words?: boolean; ai?: PhraseModel | null; reload?: () => Promise<unknown> } | null } = $props();

  let open = $state(false);
  let fullscreen = $state(false);
  let panel = $state<HTMLElement | null>(null);
  let optionsMenu = $state<HTMLDetailsElement | null>(null);
  let expandButton = $state<HTMLButtonElement | null>(null);
  let destroyed = false;
  onDestroy(() => { translationAbort?.abort(); destroyed = true; if (fullscreen) panel?.remove(); });
  $effect(() => {
    if (!fullscreen || !panel) return;
    const node = panel, marker = document.createComment("lyrics-panel");
    // Inside the app's root element, which holds the theme colours (a menu had no background without them).
    const home = node.closest(".app-shell") ?? document.body;
    node.before(marker);
    home.append(node);
    node.focus();
    return () => { if (destroyed || !marker.isConnected) { node.remove(); marker.remove(); } else { marker.replaceWith(node); expandButton?.focus(); } };
  });
  function lyricsKeys(event: KeyboardEvent) {
    if (event.key !== "Escape" || event.defaultPrevented) return;
    // An open menu or list in this panel closes first, one level per key.
    if (escapeLayerInside(panel)) return;
    if (timingFromLine) {
      finishTiming(true);
    } else if (lyricsSearchOpen && lyricsSearchQuery.trim()) {
      updateLyricsSearch("");
      lyricsSearchOpen = false;
    } else if (!fullscreen) {
      return;
    } else {
      lyricsSearchOpen = false;
      closeFullscreen();
    }
    event.preventDefault();
    event.stopPropagation();
  }
  function captureLyricsKey(event: KeyboardEvent) {
    if (timingFromLine && (event.code === "Space" || event.key === " ") && !event.defaultPrevented
        && !event.altKey && !event.ctrlKey && !event.metaKey && !topModal()
        && !(event.target instanceof Element && event.target.closest("input, textarea, select, [contenteditable], button:not(.lyrics-set-line), summary"))) {
      event.preventDefault();
      event.stopImmediatePropagation();
      if (!event.repeat) alignTimingToLine();
      return;
    }
    if (!fullscreen || topModal()) return;
    lyricsKeys(event);
  }
  function fullscreenFocusableElements(root:HTMLElement | null):HTMLElement[] {
    if(!root)return [];
    return [...root.querySelectorAll<HTMLElement>("button:not(:disabled),input:not(:disabled),select:not(:disabled),textarea:not(:disabled),a[href],summary,[tabindex]:not([tabindex='-1'])")]
      .filter(node=>!node.closest("[hidden],[inert],[aria-hidden='true']")
        && (node.tagName==="SUMMARY" || !node.closest("details:not([open])")));
  }
  function trapFullscreenTab(event:KeyboardEvent) {
    if(!fullscreen || event.key!=="Tab" || !panel || topModal())return;
    const footer=playbackControlsId ? document.getElementById(playbackControlsId) : null;
    const targets=[...fullscreenFocusableElements(panel),...fullscreenFocusableElements(footer)];
    if(!targets.length){event.preventDefault();panel.focus();return;}
    const current=document.activeElement as HTMLElement | null;
    const index=current ? targets.indexOf(current) : -1;
    const next=index<0 ? (event.shiftKey ? targets.length-1 : 0) : (index+(event.shiftKey?-1:1)+targets.length)%targets.length;
    event.preventDefault();targets[next]?.focus();
  }
  let loading = $state(false);
  let candidatePage = $state<LyricCandidates | null>(null);
  let candidatesOpen = $state(false);
  let candidatesBusy = $state<false | "search" | "select">(false);
  let candidateMessage = $state("");
  let candidateSort = $state<LyricResultSort>("match");
  const LYRIC_SORTS = [["match", "Best match"], ["duration", "Closest duration"], ["shortest", "Shortest first"], ["longest", "Longest first"]].map(([id, label]) => ({ id: id!, label: label!, fixed: true, group: "Order" }));
  let failure = $state("");
  let songLyrics = $state<CurrentTrackLyrics | null>(null);
  let transcript = $state<YoutubeTranscript | null>(null);
  let transcriptOpen = $state(false);
  let transcriptBusy = $state(false);
  let transcriptMessage = $state("");
  const transcriptVideoId = $derived.by(() => {
    const source = transcriptTrack ?? track;
    return source.provider === "youtube" && /^[A-Za-z0-9_-]{11}$/.test(source.providerId) ? source.providerId : null;
  });
  const lyrics = $derived<CurrentTrackLyrics | null>(transcriptOpen && transcript
    ? { status: "synced", provider: "youtubeTranscript", lines: transcript.lines }
    : untimed && songLyrics?.status === "synced" ? { ...songLyrics, status: "unsynced", lines: songLyrics.lines?.map(line => ({ ...line, timeSeconds: null })) } : songLyrics);
  // While the next track's lyrics load, the last answer stands (no layout flip between two tracks without lyrics).
  $effect(() => {
    if (!open) onNoLyrics?.(false);
    else if (!loading && lyrics) onNoLyrics?.(lyrics.status === "notFound" || lyrics.status === "instrumental");
    else if (!loading && failure) onNoLyrics?.(false); // the error and its Retry belong in the lyrics column
  });
  const displayedCandidates = $derived(sortLyricCandidates(candidatePage?.candidates ?? lyrics?.candidates ?? [], track.durationSeconds, candidateSort));

  const onRadio = $derived(onStation || ["radio", "radioparadise", "internet-radio"].includes(track.provider));
  let temporaryTimingOffset = $state(0);
  const timingKey=$derived(!onRadio && lyrics?.status==="synced" && lyrics.sourceHash ? JSON.stringify([track.provider,track.providerId||track.id,lyrics.sourceHash,lyrics.sourceOffsetSeconds??0]) : null);
  const timingOffset=$derived(timingKey ? lyricsTiming.get(timingKey) : temporaryTimingOffset);
  let timingFromLine = $state(false);
  let timingNotice = $state("");
  let taps = $state<number[]>([]);
  let originalTiming = 0;
  let originalAnchor: number | null = null;
  let anchorOffset = $state<number | null>(null);
  let syncing = $state(false);
  let syncMessage = $state("");
  let translation = $state<LyricsTranslationResult | null>(null);
  let translating = $state(false);
  let translationMessage = $state("");
  let translationFailed = $state(false);
  let translationEpoch = 0;
  let translationAbort: AbortController | null = null;
  let pairAlternatingLines = $state(false);
  let sourceTranslationEnabled = $state(true);
  let showTranslation = $state(false);
  let savingLyrics = $state(false);
  let saveMessage = $state("");
  let lyricsSearchQuery = $state("");
  let lyricsSearchOpen = $state(false);
  let lyricsSearchIndex = $state(0);
  let lyricsSearchNodes = $state<(HTMLElement | undefined)[]>([]);
  let lyricsSearchInput = $state<HTMLInputElement | null>(null);
  /** The service returned the lyrics unchanged: they are already in the target language, so one column is enough. */
  const sameLanguage = $derived.by(() => {
    if (!translation || translating || !lyrics) return false;
    const letters = (text: string) => text.normalize("NFKC").toLowerCase().replace(/[^\p{L}\p{N}]+/gu, "");
    const translated = new Map(translation.lines.map(line => [line.id, line.text]));
    const source = displaySourceLines(lyrics).filter(line => letters(line.text));
    return source.length > 0 && source.every(line => letters(translated.get(line.id ?? "") ?? "") === letters(line.text));
  });
  const translationColumns = $derived.by(() => showTranslation && !sameLanguage && Boolean(target || translation));
  function languageName(code: string): string {
    try { return new Intl.DisplayNames(["en"], { type: "language" }).of(code) ?? code; } catch { return code; }
  }
  const sourcePlainLines = $derived((lyrics?.plainLyrics || lyrics?.lines?.map(line => line.text).join("\n") || "").split("\n"));
  const pairedSourceLines = $derived(sourcePlainLines.filter(line => line.trim()));
  type SearchItem = { key:string; text:string };
  const lyricsSearchItems = $derived.by(():SearchItem[] => {
    if (lyrics?.status === "synced") return (lyrics.lines ?? []).flatMap((line,index) => [
      {key:`source-${index}`,text:line.text},
      ...(translationColumns ? [{key:`translation-${index}`,text:translation?.lines.find(item=>item.id===line.id)?.text ?? ""}] : []),
    ]);
    if (lyrics?.status !== "unsynced") return [];
    const pairedGrid=translationColumns && (Boolean(translation) || !pairAlternatingLines || !sourceTranslationEnabled);
    if (pairedGrid) return displaySourceLines(lyrics).flatMap((line,index) => [
      {key:`source-${index}`,text:line.text},
      ...(translationColumns ? [{key:`translation-${index}`,text:translation?.lines.find(item=>item.id===line.id)?.text ?? ""}] : []),
    ]);
    if (pairAlternatingLines) {
      const nonempty=pairedSourceLines;
      return nonempty.filter((_,index)=>index%2===0).flatMap((text,index) => [
        {key:`paired-source-${index}`,text},
        ...(showTranslation && sourceTranslationEnabled ? [{key:`paired-translation-${index}`,text:nonempty[index*2+1] ?? ""}] : []),
      ]);
    }
    return sourcePlainLines.map((text,index)=>({key:`plain-${index}`,text}));
  });
  function rangesIn(text:string) {
    const query=lyricsSearchQuery.trim();
    if(!query)return [] as {start:number;end:number}[];
    const escaped=query.replace(/[.*+?^${}()|[\]\\]/g,"\\$&"), expression=new RegExp(escaped,"giu"), ranges:{start:number;end:number}[]=[];
    for(const match of text.matchAll(expression)){const start=match.index;if(start!==undefined)ranges.push({start,end:start+match[0].length});}
    return ranges;
  }
  const lyricsSearchMatches = $derived.by(() => lyricsSearchItems.flatMap(item=>rangesIn(item.text).map(range=>({key:item.key,...range}))));
  $effect(() => {const count=lyricsSearchMatches.length;if(!count)lyricsSearchIndex=0;else if(lyricsSearchIndex>=count)lyricsSearchIndex=count-1;});
  function searchParts(key:string,text:string) {
    const itemIndex=lyricsSearchItems.findIndex(item=>item.key===key);
    const base=lyricsSearchItems.slice(0,Math.max(0,itemIndex)).reduce((count,item)=>count+rangesIn(item.text).length,0);
    const ranges=rangesIn(text), parts:{text:string;match:boolean;index:number}[]=[];
    let offset=0;
    for(let index=0;index<ranges.length;index++){const range=ranges[index]!;if(range.start>offset)parts.push({text:text.slice(offset,range.start),match:false,index:-1});parts.push({text:text.slice(range.start,range.end),match:true,index:base+index});offset=range.end;}
    if(offset<text.length||!parts.length)parts.push({text:text.slice(offset),match:false,index:-1});
    return parts;
  }
  async function navigateLyricsSearch(delta:number) {
    if(!lyricsSearchMatches.length)return;
    lyricsSearchIndex=(lyricsSearchIndex+delta+lyricsSearchMatches.length)%lyricsSearchMatches.length;
    await tick();
    lyricsSearchNodes[lyricsSearchIndex]?.scrollIntoView?.({block:"center",behavior:"smooth"});
  }
  async function toggleLyricsSearch() {
    lyricsSearchOpen=!lyricsSearchOpen;
    if(!lyricsSearchOpen)updateLyricsSearch("");
    else {await tick();lyricsSearchInput?.focus();}
  }
  function updateLyricsSearch(value:string) {
    lyricsSearchQuery=value;
    lyricsSearchIndex=0;
    lyricsSearchNodes=[];
    void tick().then(()=>lyricsSearchNodes[0]?.scrollIntoView?.({block:"center",behavior:"smooth"}));
  }
  /** What was chosen for this song by hand, for its translation and for words of it. */
  let songChoice = $derived.by((): SongLanguageChoice => { void recordingScope; return untrack(() => songLanguageChoice(track)); });
  const toldLanguage = $derived(transcriptOpen ? (transcript?.language ?? "").split("-")[0]! : "");
  const songMain = $derived(mainLanguage(sourcePlainLines));
  const songTongue = $derived(songMain ? songChoice.source?.[songMain.script] ?? (toldLanguage || songMain.language) : Object.values(songChoice.source ?? {})[0] ?? (toldLanguage || null));
  /** What this song is translated into; null when that must be asked. */
  const target = $derived(translationTarget(songTongue, { main: translationLanguage, ...translationOthers }, songChoice.target));
  const firstLanguages = $derived([translationLanguage, translationOthers.last, translationOthers.second].filter((code): code is string => Boolean(code)));
  function chooseSource(script: Script, language: string) { songChoice = { ...songChoice, source: { ...songChoice.source, [script]: language } }; rememberSongLanguages(track, songChoice); }
  function clearTranslation() {
    translationAbort?.abort(); translationEpoch++; translation = null; translationMessage = ""; translating = false; translationFailed = false;
  }
  async function chooseTarget(language: string, from: "song" | "lookup" = "song") {
    const expectedScope = scope, expectedHash = lyrics?.sourceHash;
    if (!sameTongue(language, translationLanguage)) await changeTranslationLanguage?.(language);
    if (scope !== expectedScope) return;
    songChoice = { ...songChoice, target: language }; rememberSongLanguages(track, songChoice);
    if (lyrics?.sourceHash !== expectedHash) return;
    clearTranslation();
    // The lookup picker remembers the same language, but never requests the song.
    if (from === "lookup") {
      if (showTranslation && !(pairAlternatingLines && sourceTranslationEnabled)) {
        translationFailed = true;
        translationMessage = "Translation language changed. Retry translation.";
      }
      return;
    }
    if (!lyricsTranslationChoice.on) return;
    sourceTranslationEnabled = false;
    if (showTranslation) void translateLoadedLyrics();
  }
  // Looking up words. The text then lies over the line's seek button: a word is looked up, the rest of the line still seeks.
  const lookupOn = $derived(Boolean(wordLookup && lyricsLookup.on));
  let lookup = $state<LookupRequest | null>(null);
  /** Which words are selected, by their place: a refrain has the same ones again. Not asked twice in a row. */
  let phrase = "";
  const songLanguages = $derived.by((): Partial<Record<Script, string>> => {
    if (!lookupOn) return {};
    const told = toldLanguage;
    return { ...detectLanguages(sourcePlainLines.join("\n")), ...(told ? { [languageScript(told)]: told } : {}) };
  });
  const languageOf = (word: string) => { const script = scriptOf(word) ?? "other"; return songChoice.source?.[script] ?? songLanguages[script] ?? null; };
  /** How lines are cut into words: by the language of most of the song. */
  const cutLanguage = $derived(songLanguages.cjk ?? songLanguages.hangul ?? Object.values(songLanguages)[0] ?? "");
  /** Holding jumps: on a touch screen the browser must not select text then, which would take the touch away. */
  const holdJumps = $derived.by(() => wordPress && lyricsAction(true, canSeekLyricLines) === "jump");
  const wordPress = $derived.by(() => lookupOn && !timingFromLine && lyricsAction(false, canSeekLyricLines) === "word");
  let wordCursor: HTMLElement | null = null;
  $effect(() => { void lyrics; void lookupOn; untrack(() => { lookup = null; phrase = ""; raised = false; wordCursor = null; }); });
  function lookUp(node: HTMLElement, page = false) {
    const line = node.closest<HTMLElement>("[data-lyric-line]");
    if (!line) return;
    const list = pieces(line.textContent ?? "", cutLanguage), at = list.findIndex(piece => piece.start === Number(node.dataset.word));
    if (!list[at]) return;
    const time = canSeekLyricLines ? lyrics?.lines?.[Number(line.closest<HTMLElement>("[data-lyric-index]")?.dataset.lyricIndex)]?.timeSeconds : null;
    asked = [node];
    // The selection that this answers is not a new one.
    if (page) phrase = selectedWords()?.place ?? "";
    const { lines: all, at: place, translated } = placeOf(line), text = line.textContent ?? "";
    const beside = (lines: string[]) => lines.filter(one => one.trim()).map(one => one.slice(0, 1000));
    const wanted = { kind: "word", word: list[at].text, line: text.slice(0, 1000), before: beside(all.slice(0, place)).slice(-4), after: beside(all.slice(place + 1)).slice(0, 4), lineTranslation: translated, longer: longerWords(list, at), startsLine: !list.slice(0, at).some(piece => piece.word), ...(typeof time === "number" ? { time } : {}) } as const;
    void openBeside([line], node, rect => ({ ...wanted, rect, page }), page);
  }
  /** Which line of the song a shown line is (a refrain has the same text more than once), and its translation if there is one here already. */
  function placeOf(line: HTMLElement): { lines: string[]; at: number; translated?: string } {
    const [, kind, number] = /^(.*)-(\d+)$/.exec(line.dataset.lyricLine ?? "") ?? [], at = Number(number);
    const shown = !lyrics || kind !== "source" ? [] : lyrics.status === "synced" ? lyrics.lines ?? [] : displaySourceLines(lyrics);
    const texts = kind === "source" ? shown.map(one => one.text) : kind === "paired-source" ? pairedSourceLines.filter((_, index) => index % 2 === 0) : sourcePlainLines;
    // Lyrics without times are shown as text; their lines are the same ones when they have the same place and text.
    const one = kind === "source" ? shown[at] : kind === "plain" && lyrics?.lines?.[at]?.text === texts[at] ? lyrics?.lines?.[at] : undefined;
    const found = one?.id && translation?.lines.find(item => item.id === one.id)?.text || line.closest(".lyrics-line-row")?.querySelector(".translated-line")?.textContent;
    return { lines: texts, at, translated: found?.trim() || undefined };
  }
  /** The words that the popup is about; they stay marked while it is open. */
  let asked: HTMLElement[] = [];
  $effect(() => {
    const words = lookup ? asked : [];
    for (const word of words) word.classList.add("asked");
    return () => { for (const word of words) word.classList.remove("asked"); };
  });
  /** Room for the handles under selected text. */
  const HANDLES = 44;
  /** Lines that go to the top of the screen, so that the sheet of a phone does not cover them. */
  let raised = $state(false);
  async function openBeside(lines: HTMLElement[], across: Element | Range, request: (rect: LookupRequest["rect"]) => LookupRequest, page: boolean) {
    if (isPhone() && !(lookup && raised)) {
      raised = true;
      await tick();
      const first = lines[0], up = () => first?.scrollIntoView?.({ block: "start", behavior: "instant" });
      up();
      // The bar above the lyrics stays in place and covers what scrolls under it.
      const covered = (panel?.querySelector(".lyrics-heading")?.getBoundingClientRect().bottom ?? 0) + 8 - (first?.getBoundingClientRect().top ?? 0);
      if (first && covered > 0) { first.style.scrollMarginTop = `${12 + covered}px`; up(); first.style.scrollMarginTop = ""; }
    }
    const { left, right } = across.getBoundingClientRect(), rows = lines.map(line => line.getBoundingClientRect());
    lookup = request({ left, right, top: Math.min(...rows.map(row => row.top)), bottom: Math.max(...rows.map(row => row.bottom)) + (page ? HANDLES : 0) });
  }
  const wordOf = (target: HTMLElement) => target.closest<HTMLElement>("[data-word]");
  const lineTime = (target: HTMLElement) => lyrics?.lines?.[Number(target.closest<HTMLElement>("[data-lyric-index]")?.dataset.lyricIndex)]?.timeSeconds;
  function pressed(target: HTMLElement, other: boolean, page = false, cancelled = false) {
    const word = wordOf(target);
    // Beside the words there is nothing to look up.
    if (word && lyricsAction(other, canSeekLyricLines) === "word") {
      // The native selection may already span more than the held word at pointercancel.
      const selected = page && window.getSelection()?.toString().trim();
      if (selected && selected !== word.textContent?.trim()) selectedPhrase();
      else lookUp(word, page);
    } else if (!cancelled) { if (page) window.getSelection()?.removeAllRanges(); seekToLyricLine(lineTime(target)); }
  }
  const press: LyricsPressOptions = {
    enabled: () => lookupOn && !timingFromLine,
    canHold: target => !target.closest("button:not(.lyrics-seek-line), a") && (wordOf(target) ? lyricsAction(true, canSeekLyricLines) === "word" || typeof lineTime(target) === "number" : false),
    holding: (target, on, touch) => {
      const word = wordOf(target)!, looksUp = lyricsAction(true, canSeekLyricLines) === "word";
      (looksUp ? word : word.closest("[data-lyric-line]") ?? word).classList.toggle("held", on);
      // The browser puts its handles on the word, to make it a phrase.
      const selection = window.getSelection();
      if (on && touch && looksUp && selection?.isCollapsed) selection.selectAllChildren(word);
    },
    // Unless its handles were moved, the word that holding selected goes with it.
    dropped: target => { if (window.getSelection()?.toString().trim() === wordOf(target)?.textContent?.trim()) window.getSelection()?.removeAllRanges(); },
    act: pressed,
  };
  /** Left and right choose a word, Enter does what a click does and Shift+Enter what holding does; the other keys keep scrolling. */
  function lyricsWordKeys(event: KeyboardEvent & { currentTarget: HTMLElement }) {
    if (timingFromLine || !lookupOn || event.target !== event.currentTarget || event.ctrlKey || event.metaKey || event.altKey || event.shiftKey && event.key !== "Enter") return;
    const step = event.key === "ArrowRight" ? 1 : event.key === "ArrowLeft" ? -1 : 0;
    if (!step && !(event.key === "Enter" && wordCursor?.isConnected)) return;
    event.preventDefault(); event.stopPropagation();
    if (!step) { pressed(wordCursor!, event.shiftKey); return; }
    const words = [...event.currentTarget.querySelectorAll<HTMLElement>("[data-word]")];
    const from = wordCursor?.isConnected ? words.indexOf(wordCursor) : words.findIndex(word => word.closest(".active")) - Math.max(0, step);
    wordCursor?.classList.remove("word-cursor");
    wordCursor = words[Math.max(0, Math.min(words.length - 1, from + step))] ?? null;
    wordCursor?.classList.add("word-cursor");
    wordCursor?.scrollIntoView?.({ block: "nearest" });
  }
  function leaveWords() { wordCursor?.classList.remove("word-cursor"); wordCursor = null; }
  function closeLookup() {
    const selection = window.getSelection();
    if (lookup?.page && selection && panel?.contains(selection.anchorNode)) selection.removeAllRanges();
    clearTimeout(selectionTimer);
    phrase = "";
    lookup = null;
    raised = false;
  }
  function selectedWords() {
    const selection = window.getSelection();
    if (!panel || !selection?.rangeCount || selection.isCollapsed) return null;
    const range = selection.getRangeAt(0);
    const lines = [...panel.querySelectorAll<HTMLElement>("[data-lyric-line]")].filter(line => range.intersectsNode(line));
    const within = (node: HTMLElement) => {
      const part = document.createRange();
      part.selectNodeContents(node);
      if (node.contains(range.startContainer)) part.setStart(range.startContainer, range.startOffset);
      if (node.contains(range.endContainer)) part.setEnd(range.endContainer, range.endOffset);
      return part;
    };
    const selected = (node: HTMLElement) => within(node).toString().trim();
    const text = lines.map(selected).filter(Boolean).join("\n");
    const place = lines.filter(selected).map(line => {
      const part = within(line), before = document.createRange();
      before.selectNodeContents(line); before.setEnd(part.startContainer, part.startOffset);
      const words = part.toString();
      return `${line.dataset.lyricLine}:${before.toString().length + words.length - words.trimStart().length}:${words.trim()}`;
    }).join("\n");
    return { range, lines, selected, text, place };
  }
  function selectedPhrase() {
    if (!lookupOn || lookup && !lookup.page) return;
    const found = selectedWords();
    if (!found || found.place === phrase) return;
    const { range, lines, selected, text, place } = found;
    const words = lines.flatMap(line => [...line.querySelectorAll<HTMLElement>("[data-word]")]).filter(word => range.intersectsNode(word) && selected(word));
    if (!words.length) return;
    // One word is looked up. Where words cannot be told apart, some letters of a line are a phrase.
    if (words.length === 1 && (cutsWords(text, cutLanguage) || selected(words[0]!) === words[0]!.textContent?.trim())) {
      phrase = place;
      if (!lookup || asked[0] !== words[0] || asked.length > 1) lookUp(words[0]!, true);
      return;
    }
    if (!wordLookup?.translate || text.length > 500) return;
    phrase = place;
    asked = words;
    const context = lines.map(line => line.textContent ?? "").join("\n").slice(0, 2000);
    void openBeside(lines, range, rect => ({ kind: "phrase", text, context, rect, page: true }), true);
  }
  let selectionTimer: ReturnType<typeof setTimeout> | undefined, pointerDown = false;
  /** Once nothing is pressed and the handles rest. */
  function selectionChanged() { if (window.getSelection()?.isCollapsed ?? true) phrase = ""; clearTimeout(selectionTimer); selectionTimer = setTimeout(() => { if (!pointerDown) selectedPhrase(); }, 300); }
  $effect(() => {
    if (timingFromLine || !lookupOn || !open) return;
    const down = () => { pointerDown = true; }, up = () => { pointerDown = false; selectionChanged(); };
    document.addEventListener("selectionchange", selectionChanged);
    window.addEventListener("pointerdown", down, true);
    for (const type of ["pointerup", "pointercancel"]) window.addEventListener(type, up, true);
    return () => {
      clearTimeout(selectionTimer); pointerDown = false;
      document.removeEventListener("selectionchange", selectionChanged);
      window.removeEventListener("pointerdown", down, true);
      for (const type of ["pointerup", "pointercancel"]) window.removeEventListener(type, up, true);
    };
  });
  /** A line as words, each with the parts that a search marks. */
  function wordParts(key: string, text: string) {
    const parts = searchParts(key, text);
    return pieces(text, cutLanguage).map(piece => {
      const end = piece.start + piece.text.length;
      let at = 0;
      return { ...piece, parts: parts.flatMap(part => {
        const start = at; at += part.text.length;
        const from = Math.max(start, piece.start), to = Math.min(at, end);
        return from < to ? [{ ...part, text: text.slice(from, to), first: from === start }] : [];
      }) };
    });
  }

  let lyricScroll = $state<HTMLDivElement | null>(null);
  let lineNodes = $state<(HTMLDivElement | undefined)[]>([]);
  let requestedScope = "";
  let requestedRecordingScope = "";
  let requestEpoch = 0;
  let syncEpoch = 0;
  let requestedSyncScope = "";
  $effect(() => {
    const wanted=(target ?? translationLanguage).trim().toLowerCase(), cached=translation;
    if (cached && cached.targetLanguage.trim().toLowerCase()!==wanted) {translationAbort?.abort(); translationEpoch++;translation=null;translating=false;translationFailed=true;translationMessage="Translation language changed. Retry translation.";}
  });
  const unidentifiedRadio = $derived(onRadio && (track.provenance as {radioMetadata?: unknown} | null)?.radioMetadata === null);
  const identifiedSong = $derived(!onRadio || track.provider === "radio_song" || visibleLyricsTrack(track)?.radio === true);
  const recordingScope = $derived([unidentifiedRadio, track.id, track.provider, track.providerId, track.sourceUrl, track.artist, track.assetId ?? "", track.localPath ?? "", track.title, track.version ?? "", track.album ?? ""].join("\0"));
  const scope = $derived(`${recordingScope}\0${track.durationSeconds ?? ""}\0${transcriptVideoId ?? ""}`);
  const timingMismatch = $derived(timingMismatchFor(lyrics));
  const canSeekLyricLines = $derived.by(() => {
    const provenance=track.provenance && typeof track.provenance==="object" ? track.provenance as Record<string,unknown> : {};
    return Boolean(onSeek && !onRadio && lyrics?.status==="synced" && !timingMismatch && !lyrics.selectionNotice
      && (transcriptOpen || (!provenance.activeLyricsDetection && !provenance.approximateExcerpt)));
  });
  function seekToLyricLine(time:unknown) {
    if(!canSeekLyricLines || timingFromLine || typeof time!=="number" || !Number.isFinite(time) || time<0)return;
    if (transcriptOpen) { onSeek?.(time); return; }
    const sourceStart=track.playbackRange?.startTime ?? 0;
    onSeek?.(Math.max(0,time-timingOffset-(anchorOffset??0)-sourceTimingOffset()+sourceStart));
  }
  // Only infer an already bilingual source for clear alternating scripts or
  // repeated English sentence markers. Ordinary plain lyrics stay in source order.
  function sourceHasAlternatingLanguages(document: CurrentTrackLyrics): boolean {
    const lines = (document.plainLyrics || document.lines?.map(line => line.text).join("\n") || "").split("\n").filter(line => line.trim());
    if (lines.length < 4 || lines.length % 2) return false;
    const english = (text: string) => /^(?:the |a |an |and |but |so |it |she |he |i |you |we |they |underneath |unwanted |then |when |there |that |this )/i.test(text.trim()) || /\b(?:was|were|did|does|don't|didn't)\b/i.test(text);
    const cyrillic = (text: string) => /[\u0400-\u04ff]/.test(text);
    const left=lines.filter((_,i)=>i%2===0), right=lines.filter((_,i)=>i%2===1);
    return [english,cyrillic].some(matches => (matches !== english || lines.length >= 8) && ((left.filter(matches).length/left.length >= .75 && right.filter(matches).length/right.length <= .25) || (right.filter(matches).length/right.length >= .75 && left.filter(matches).length/left.length <= .25)));
  }
  function displayedLyricsText(): string {
    if (!lyrics) return "";
    if (translation && translationColumns) return displaySourceLines(lyrics).map(line => [line.text,translation!.lines.find(item=>item.id===line.id)?.text ?? ""].join("\t")).join("\n");
    if (pairAlternatingLines) return pairedSourceLines.filter((_,index)=>index%2===0).map((text,index)=>showTranslation ? `${text}\t${pairedSourceLines[index*2+1] ?? ""}` : text).join("\n");
    return lyrics.plainLyrics || lyrics.lines?.map(line=>line.text).join("\n") || "";
  }
  function displaySourceLines(document: CurrentTrackLyrics) {
    const lines = document.lines ?? [];
    return pairAlternatingLines ? lines.filter(line=>line.text.trim()).filter((_,index)=>index%2===0) : lines;
  }
  function translationSourceLines(document: CurrentTrackLyrics): TranslationLine[] | null {
    if ((document.status !== "synced" && document.status !== "unsynced") || !Array.isArray(document.lines) || !document.lines.length) return null;
    const lines: TranslationLine[] = [];
    for (const line of document.lines) {
      if (!line || typeof line.id !== "string" || !line.id.trim() || typeof line.text !== "string") return null;
      if (document.status === "synced" ? !Number.isFinite(line.timeSeconds) || (line.timeSeconds as number) < 0 : line.timeSeconds !== null) return null;
      lines.push({ id: line.id, timeSeconds: line.timeSeconds, text: line.text });
    }
    return lines;
  }
  const outputDelaySec = $derived(Number.isFinite(outputDelayMs) ? outputDelayMs / 1000 : 0);
  const liveTiming = $derived(onRadio && !transcriptOpen);
  const cueSpeed = $derived(liveTiming ? radio?.clock?.speed ?? 1 : 1);
  const exactCorrection = $derived(timingOffset + (anchorOffset ?? 0));
  const cueOffset = $derived((transcriptOpen ? 0 : exactCorrection + sourceTimingOffset()) - (liveTiming ? 0 : outputDelaySec));
  // When playback supplies no timestamp, keep the same sample for taps and highlights between reports.
  const cueSample = $derived.by(() => {
    if (sample) return sample;
    void absolutePosition; void playbackIdentity; void playing;
    const now = performance.now();
    return { at: now, received: now, rate: 1, stamped: false };
  });
  let lyricsClock = $state(0);
  let visible = $state(true);
  $effect(() => {
    const changed = () => { visible = !document.hidden; };
    changed();
    document.addEventListener("visibilitychange", changed);
    return () => document.removeEventListener("visibilitychange", changed);
  });
  $effect(() => {
    void playbackIdentity;
    if (!open || !visible || lyrics?.status !== "synced") return;
    const lines = lyrics.lines ?? [];
    const offset = cueOffset;
    const song = track, transcriptMode = transcriptOpen;
    const live = liveTiming, clock = radio?.clock;
    // A station's own position says nothing about its song.
    if (live && (!clock || !radio?.durationSeconds || radioTimedFor !== radioKey)) { lyricsClock = NaN; return; }
    const heardSongTime = (position: number) => radioSongPosition(clock!, position - outputDelaySec);
    const cueTime = (position: number) => (live ? heardSongTime(position) : transcriptMode ? position : lyricsPlaybackPosition(song, position)) + offset;
    const speed = cueSpeed;
    return scheduleCue(absolutePosition, cueSample, playing, position => {
      const current = cueTime(position);
      const next = lines.find(line => typeof line.timeSeconds === "number" && line.timeSeconds > current);
      return next?.timeSeconds == null ? undefined : position + (next.timeSeconds - current) / speed;
    }, position => {
      // Past the end of the recording: the next song plays, and it is not known yet.
      const over = live && radio?.durationSeconds != null && heardSongTime(position) > radio.durationSeconds;
      lyricsClock = over ? NaN : cueTime(position);
    });
  });
  const nextTimedLine=$derived(lyrics?.status==="synced" ? lyrics.lines?.find(line=>typeof line.timeSeconds==="number"&&line.timeSeconds>lyricsClock) : undefined);
  const activeLine = $derived.by(() => {
    if (lyrics?.status !== "synced" || timingMismatch || !Number.isFinite(lyricsClock)) return -1;
    let active = -1;
    for (let index = 0; index < (lyrics.lines?.length ?? 0); index++) {
      const line = lyrics.lines![index]!;
      if (typeof line.timeSeconds !== "number" || !Number.isFinite(line.timeSeconds) || line.timeSeconds < 0 || typeof line.text !== "string" || !line.text.trim()) continue;
      if (line.timeSeconds <= lyricsClock) active = index;
      else break;
    }
    return active;
  });

  $effect(() => {
    const currentScope = scope;
    if (requestedScope === currentScope) return;
    const sameRecording = requestedRecordingScope === recordingScope;
    const wasOpen = untrack(() => open);
    const keepOpen = wasOpen && sameRecording;
    const stays = untrack(() => pinned);
    const reload = !stays && (keepOpen || wasOpen && onRadio);
    requestedScope = currentScope;
    requestedRecordingScope = recordingScope;
    requestEpoch++;
    open = keepOpen || stays;
    lyricsSearchOpen=false;lyricsSearchQuery="";lyricsSearchIndex=0;lyricsSearchNodes=[];
    fullscreen = (keepOpen || stays) && untrack(() => fullscreen);
    temporaryTimingOffset = 0;
    timingFromLine = false; timingNotice = "";
    loading = false;
    if (!sameRecording) { editing = false; draft = ""; }
    choiceError = "";
    songLyrics = null;
    transcript = null; transcriptOpen = false; transcriptBusy = false; transcriptMessage = "";
    pairAlternatingLines = false; sourceTranslationEnabled = true; showTranslation = false; saveMessage = "";
    candidatePage = null; candidatesOpen = false; candidatesBusy = false; candidateMessage = "";
    failure = ""; radioLoadedFor = radioTimedFor = ""; radioGaveUp = false;
    anchorOffset = null;
    clearTranslation();
    if (reload) void tick().then(() => { if (!destroyed && scope === currentScope) void showLyrics(); });
  });
  $effect(() => {
    const currentSyncScope = JSON.stringify(onRadio ? [scope, syncScope, playbackIdentity, radioKey] : [scope, syncScope]);
    if (requestedSyncScope === currentSyncScope) return;
    requestedSyncScope = currentSyncScope;
    syncEpoch++;
    syncing = false;
    syncMessage = "";
    anchorOffset = null;
    originalAnchor = null;
    if (onRadio) {
      temporaryTimingOffset = 0;
      finishTiming();
    }
  });
  /** The usual place of the sung line: 40% down; tall wrapped rows are centred or show their start. */
  const cueInset = (height: number, line: HTMLElement) => Math.max(0, Math.min(height * 0.4, (height - line.offsetHeight) / 2));
  function showCue(container: HTMLElement, line: HTMLElement) {
    container.scrollTo?.({ top: Math.max(0, line.offsetTop - container.offsetTop - cueInset(container.clientHeight, line)), behavior: "smooth" });
  }
  /** The listener moved the text since the song last did: a resize leaves it there. */
  let scrolledByHand = false;
  $effect(() => {
    void $lyricsSize; // Re-measure the active row after wrapping changes.
    const active = activeLine, content = lyrics, container = lyricScroll;
    if (active < 0 || !container || content?.status !== "synced" || lyricsSearchQuery.trim() || lookup || phrase) return;
    const inTab = inlineRequested && !fullscreen;
    void tick().then(() => {
      const line = lineNodes[active];
      if (!line || lyricScroll !== container) return;
      scrolledByHand = false;
      const tab = inTab && container.closest<HTMLElement>('[role="tabpanel"]');
      if (tab) {
        const top = tab.scrollTop + line.getBoundingClientRect().top - tab.getBoundingClientRect().top;
        // The sticky lyrics toolbar sits below the bars covered by the tab's scroll padding.
        const style = getComputedStyle(tab);
        const toolbar = panel?.querySelector<HTMLElement>(".lyrics-heading")?.offsetHeight ?? 0;
        const above = (parseFloat(style.scrollPaddingTop) || 0) + toolbar;
        const below = parseFloat(style.scrollPaddingBottom) || 0;
        scrollByApp(tab, { top: Math.max(0, top - above - cueInset(tab.clientHeight - above - below, line)), behavior: "smooth" });
        return;
      }
      showCue(container, line);
    });
  });
  // The playback bar coming and going, or full screen opening, changes the height: the sung line goes back to its place.
  $effect(() => {
    const container = lyricScroll;
    if (!container || typeof ResizeObserver !== "function") return;
    const byHand = () => { scrolledByHand = true; };
    const inputs = ["wheel", "touchmove", "pointerdown", "keydown"] as const;
    for (const name of inputs) container.addEventListener(name, byHand, { passive: true });
    let height = 0;
    const observer = new ResizeObserver(() => {
      const before = height;
      height = container.clientHeight;
      const line = lineNodes[activeLine];
      if (height === before || !line || scrolledByHand || lyricsSearchQuery.trim() || lookup || phrase) return;
      showCue(container, line);
    });
    observer.observe(container);
    return () => { observer.disconnect(); for (const name of inputs) container.removeEventListener(name, byHand); };
  });

  function usableLyrics(result: CurrentTrackLyrics): CurrentTrackLyrics {
    if (!result || !["synced", "unsynced", "instrumental", "notFound", "unmatched", "unavailable", "noCurrentTrack", "invalidRequest", "providerUnavailable"].includes(result.status))
      return { status: "unavailable", provider: "lrclib" };
    if (result.status !== "synced") return result;
    const lines = (Array.isArray(result.lines) ? result.lines : []).filter(timedLine).slice().sort((a, b) => a.timeSeconds - b.timeSeconds);
    return lines.length ? { ...result, lines } : { status: "unavailable", provider: "lrclib" };
  }

  /** The later steps for a song with no words. They may take a while and fail quietly. */
  let identifying = $state(false);
  async function lookFurther(search: "further" | "shazam") {
    const epoch = requestEpoch, expected = scope;
    const current = () => epoch === requestEpoch && expected === scope && !destroyed;
    identifying = search === "shazam";
    try {
      const result = await loadLyrics(search);
      // A choice made meanwhile stays.
      if (current() && !songLyrics?.lines?.length && !songLyrics?.pastedText && !candidatesBusy) songLyrics = usableLyrics(result);
    } catch { /* What is on screen stays. */ }
    finally { identifying = false; }
  }

  async function showLyrics() {
    open = true;
    if (songLyrics || loading || unidentifiedRadio) return;
    const epoch = ++requestEpoch, expectedScope = scope, key = radioKey;
    candidatesBusy = false;
    loadingKey = key;
    const current = () => epoch === requestEpoch && expectedScope === scope && key === radioKey && !destroyed;
    loading = true; failure = "";
    try {
      const result = await loadLyrics();
      if (!current()) return;
      songLyrics = usableLyrics(result);
      if (songLyrics.more) void lookFurther("further");
      if (key && radio?.durationSeconds) {
        if (songLyrics.status === "synced") radioTimedFor = key;
        if (songLyrics.status === "synced" || songLyrics.status === "unsynced") radioLoadedFor = key;
      }
      pairAlternatingLines = lyrics?.status === "unsynced" && sourceHasAlternatingLanguages(lyrics); sourceTranslationEnabled = sameTongue(target ?? translationLanguage,"en"); showTranslation = pairAlternatingLines && sourceTranslationEnabled;
    } catch (error) {
      // A server refuses a guest's lookup without an artist as "not shared".
      if (current() && !track.artist?.trim()) songLyrics = { status: "invalidRequest", provider: "lrclib" };
      else if (current()) failure = error instanceof Error ? error.message : String(error);
    } finally {
      if (epoch === requestEpoch) loading = false;
    }
  }

  // Radio lyrics load at once as plain text. When the recognized recording and its length are known, synced lyrics of
  // that length take their place, once; without them the plain text stays.
  const radioKey = $derived(onRadio ? radioRecordingKey(radio) : "");
  let loadingKey = "", previousKey = "";
  let radioLoadedFor = $state(""), radioTimedFor = $state(""), radioGaveUp = $state(false);
  const radioCanTime = $derived(radio !== undefined && onRadio && open && visible && !transcriptOpen && !unidentifiedRadio
    && (!radioGaveUp || Boolean(radio?.durationSeconds)) && (!radioKey || radioTimedFor === radioKey || radioLoadedFor !== radioKey));
  $effect(() => {
    const key = radioKey;
    if (previousKey !== key) {
      previousKey = key;
      untrack(() => {
        if (loading && loadingKey === key) return;
        requestEpoch++;
        radioLoadedFor = radioTimedFor = "";
        candidatePage = null; candidatesOpen = false; candidatesBusy = false;
        if (loading) {
          loading = false;
          if (open) void showLyrics();
        }
      });
    }
    if (!key || !radio?.durationSeconds || !open || loading || !songLyrics) return;
    untrack(() => {
      if (radioLoadedFor === key) return;
      radioLoadedFor = key;
      const epoch = requestEpoch, expected = scope;
      void loadLyrics().then(result => {
        if (epoch !== requestEpoch || expected !== scope || key !== radioKey || destroyed) return;
        const lines = result?.status === "synced" ? (result.lines ?? []).filter(line => typeof line?.timeSeconds === "number" && Number.isFinite(line.timeSeconds) && line.timeSeconds >= 0 && line.text?.trim()).sort((a, b) => a.timeSeconds! - b.timeSeconds!) : [];
        if (lines.length || result?.status === "unsynced") {
          translationAbort?.abort(); translationEpoch++; translation = null; translating = false;
          songLyrics = lines.length ? { ...result, lines } : result; pairAlternatingLines = false;
          if (lines.length) radioTimedFor = key;
        }
      }, () => { /* Keep the previous text readable without timing. */ });
    });
  });
  $effect(() => {
    if (!radioCanTime || !onRadioLyricsShown) return;
    // A song nobody recognizes, or without a known length, cannot be timed: asking for it stops after a while.
    let without = 0;
    const say = () => {
      without = untrack(() => radio?.durationSeconds) ? 0 : without + 1;
      if (without > 6) radioGaveUp = true; else onRadioLyricsShown?.();
    };
    say();
    const timer = setInterval(say, 12000);
    return () => clearInterval(timer);
  });

  async function toggleYoutubeTranscript() {
    if (transcriptOpen) {
      transcriptOpen = false;
      return;
    }
    if (!transcriptVideoId || transcriptBusy) return;
    const expected = scope;
    transcriptBusy = true;
    transcriptMessage = "";
    try {
      const result = transcript ?? await call<YoutubeTranscript | null>("get_current_youtube_transcript", { videoId: transcriptVideoId });
      if (destroyed || scope !== expected) return;
      if (!result?.lines.length) {
        transcriptMessage = "YouTube has no timed captions for this video.";
        return;
      }
      transcript = result;
      transcriptOpen = true;
      candidatesOpen = false;
      timingFromLine = false;
      timingNotice = "";
      showTranslation = false;
      lyricsSearchQuery = "";
    } catch {
      if (scope === expected) transcriptMessage = "Could not load the YouTube transcript. Try again.";
    } finally {
      if (scope === expected) transcriptBusy = false;
    }
  }
  async function showCandidates() {
    candidatesOpen = !candidatesOpen;
    if (!candidatesOpen || !findLyrics || candidatesBusy) return;
    const expected = scope, epoch = requestEpoch;
    candidatesBusy = "search"; candidateMessage = "";
    try {
      const result = await findLyrics();
      if (scope !== expected || epoch !== requestEpoch) return;
      candidatePage = result;
      if (!result.candidates.length) candidateMessage = result.status === "providerUnavailable" ? "Lyric search is temporarily unavailable. Try again." : "No other lyric results found.";
    } catch (error) { if (scope === expected) candidateMessage = cleanErrorText(String(error)); }
    finally { if (scope === expected && epoch === requestEpoch) candidatesBusy = false; }
  }
  let editing = $state(false);
  let draft = $state("");
  let choiceError = $state("");
  const preview = $derived(editing ? pastedLyrics(draft) : null);
  function closeEditor() {
    if (candidatesBusy) return "kept";
    editing = false;
    draft = choiceError = "";
  }
  async function webSearch() {
    if (optionsMenu) optionsMenu.open = false;
    choiceError = "";
    const query = [track.artist?.trim(), track.title.trim(), "lyrics"].filter(Boolean).join(" ");
    try {
      if (androidPort()) {
        if (await androidCall("searchLyrics", [query]) !== true) throw new Error();
      } else await call("open_external_url", { url: "https://www.google.com/search?q=" + encodeURIComponent(query) });
    } catch { choiceError = "Could not open the browser."; }
  }
  async function selectCandidate(id: string, text?: string) {
    const page = id === "paste" || id === "online" ? lyrics : candidatePage ?? lyrics;
    if (!chooseLyrics || !page?.scopeId || candidatesBusy) return;
    const paste = songLyrics?.pastedText ? songLyrics : null;
    if (id !== "paste" && paste) {
      const original = paste, before = requestEpoch;
      const message = original.scopeId === "guest"
        ? "This deletes your pasted lyrics for this song from this browser."
        : "This deletes your pasted lyrics for this song here and on devices that sync settings.";
      if (!await confirmDialog(message, {
        title: "Delete pasted lyrics?", confirmLabel: "Delete and use online lyrics", danger: true
      })) return;
      if (destroyed || before !== requestEpoch || songLyrics !== original || candidatesBusy) return;
    }
    const expected = scope, epoch = ++requestEpoch, key = radioKey;
    finishTiming();
    syncEpoch++;
    syncing = false;
    pairAlternatingLines = false; sourceTranslationEnabled = true; showTranslation = false; saveMessage = "";
    clearTranslation();
    candidatesBusy = "select";
    try {
      choiceError = "";
      // Owner paste scopes carry the revision. Guest text stays in this browser.
      const scopeId = paste?.scopeId ?? page.scopeId;
      const result = paste?.scopeId === "guest"
        ? await chooseLyrics(scopeId, id, text, paste.pastedText)
        : text === undefined ? await chooseLyrics(scopeId, id) : await chooseLyrics(scopeId, id, text);
      if (expected !== scope || epoch !== requestEpoch || key !== radioKey) return;
      editing = false; draft = "";
      if (id === "paste" || id === "online") candidatePage = null;
      radioTimedFor = result.status === "synced" ? key : "";
      songLyrics = result; candidatesOpen = false; pairAlternatingLines = result.status === "unsynced" && sourceHasAlternatingLanguages(result); sourceTranslationEnabled = sameTongue(target ?? translationLanguage,"en"); showTranslation = pairAlternatingLines && sourceTranslationEnabled; temporaryTimingOffset = 0; anchorOffset = null; syncMessage = "";
    } catch (error) {
      if (expected !== scope || epoch !== requestEpoch) return;
      const message = cleanErrorText(String(error));
      if (id === "paste" || id === "online") {
        choiceError = message.startsWith("Lyrics changed.") ? message : "Could not change lyrics. Try again.";
      } else candidateMessage = message;
    }
    finally { if (expected === scope && epoch === requestEpoch) candidatesBusy = false; }
  }
  function closeFullscreen() { fullscreen = false; onFullscreenClose?.(); }
  $effect(() => {
    const requested = fullscreenRequested || inlineRequested, currentScope = scope, stays = pinned;
    if ((requested || stays) && currentScope) untrack(() => { void showLyrics(); if (requested) fullscreen = fullscreenRequested; });
  });
  function hideLyrics() { finishTiming(); closeFullscreen(); open = false; }
  function retry() { candidatePage = null; candidatesOpen = false; candidateMessage = ""; songLyrics = null; clearTranslation(); failure = ""; void showLyrics(); }
  async function syncToAudio() {
    if (lyrics?.selectionNotice) return;
    if (!syncLyrics || syncing) return;
    const epoch = ++syncEpoch;
    syncing = true; syncMessage = "";
    try {
      const result = await syncLyrics();
      if (epoch !== syncEpoch) return;
      if (result && Number.isFinite(result.offsetSeconds) && Math.abs(result.offsetSeconds) <= 30) {
        if (Math.abs(timingOffset + result.offsetSeconds) > 30) {
          syncMessage = "Combined adjustment exceeds 30 seconds. Lyrics timing unchanged.";
          return;
        }
        anchorOffset = result.offsetSeconds;
        syncMessage = `Synced to the identified audio (${delayText(anchorOffset)}).`;
      } else {
        syncMessage = "No matching timing anchor was available; lyrics were not shifted.";
      }
    } catch (error) {
      if (epoch === syncEpoch) syncMessage = error instanceof Error ? error.message : "Audio identification failed.";
    } finally { if (epoch === syncEpoch) syncing = false; }
  }
  function sourceTimingOffset() {
    const offset=lyrics?.sourceOffsetSeconds;
    return typeof offset==="number" && Number.isFinite(offset) && Math.abs(offset)<=300 ? offset : 0;
  }
  // A positive stored offset advances the cue clock, so the displayed delay has the opposite sign.
  const correction = $derived(Math.round(exactCorrection * 10) / 10);
  function delayText(offset: number) {
    return `${offset < 0 ? "+" : offset > 0 ? "−" : ""}${Math.abs(offset).toFixed(1)} s`;
  }
  function setTimingOffset(seconds: number) {
    const next = Math.max(-30, Math.min(30, Math.round(seconds * 10) / 10));
    anchorOffset = null;
    syncMessage = "";
    if (timingKey) lyricsTiming.set(timingKey, next);
    else temporaryTimingOffset = next;
  }
  function finishTiming(cancel = false) {
    if (cancel && taps.length) {
      setTimingOffset(originalTiming);
      anchorOffset = originalAnchor;
    }
    timingFromLine = false;
    timingNotice = "";
  }
  function beginLineTiming() {
    syncEpoch++;
    syncing = false;
    candidatesOpen = false;
    taps = [];
    originalTiming = timingOffset;
    originalAnchor = anchorOffset;
    timingFromLine = true;
    timingNotice = "";
    lookup = null;
    raised = false;
    phrase = "";
    if(optionsMenu)optionsMenu.open=false;
    void tick().then(()=>panel?.querySelector<HTMLButtonElement>(`[data-lyric-index="${Math.max(0,activeLine)}"] .lyrics-set-line`)?.focus({preventScroll:true}));
  }
  function alignTimingToLine(index?: number) {
    if (!timingFromLine || !canTime || !lyrics?.lines?.length) return;
    const position = projected(absolutePosition, cueSample, playing, performance.now());
    const lyricPosition = onRadio ? (radio?.clock ? radioSongPosition(radio.clock, position - outputDelaySec) : NaN) : lyricsPlaybackPosition(track, position) - outputDelaySec;
    const heard = lyricPosition + sourceTimingOffset();
    if (!Number.isFinite(heard)) return;
    const distance = (line: { timeSeconds: number | null }) => Math.abs((line.timeSeconds ?? Infinity) - (heard + exactCorrection));
    const line = index === undefined
      ? lyrics.lines.reduce((best, next) => distance(next) < distance(best) ? next : best)
      : lyrics.lines[index];
    if (line?.timeSeconds == null) return;
    const offset = line.timeSeconds - heard;
    if (Math.abs(offset) > 30) {
      timingNotice = "Choose a line within 30 seconds of the current playback position.";
      return;
    }
    timingNotice = "";
    taps.push(offset);
    setTimingOffset(lyricTapOffset(taps));
  }
  const readable = $derived(!unidentifiedRadio && !timingMismatch && !transcriptOpen
    && (lyrics?.status === "synced" || lyrics?.status === "unsynced") && Boolean(displayedLyricsText().trim()));
  const canEmbed = $derived(saveLyrics && lyrics?.sourceHash && !onRadio && !track.playbackRange
    && track.localPath?.trim() && isTrackDownloaded(track));
  const canFindOthers = $derived(findLyrics && chooseLyrics && track.artist?.trim() && track.title?.trim()
    && !unidentifiedRadio && !loading && !timingFromLine && lyrics?.status !== "noCurrentTrack" && lyrics?.status !== "invalidRequest");
  const canTime = $derived(candidatesBusy !== "select" && readable && lyrics?.status === "synced" && !lyrics.selectionNotice
    && (!onRadio || Boolean(radio?.clock)) && Number.isFinite(lyricsClock));
  const timingMenu = getContext<TimingMenu | undefined>(TIMING_MENU);
  // The UI shows delay, while the lyric clock stores an advance.
  const adjustment = {
    get target() { return JSON.stringify([recordingScope, radioKey, timingKey]); },
    get line() { return lyrics?.lines?.[activeLine]?.text ?? ""; },
    tap: beginLineTiming,
    get seconds() { return -correction; },
    setSeconds: (delay: number) => setTimingOffset(-delay),
  };
  $effect(() => {
    if (open) return timingMenu?.register({
      get adjustment() { return canTime && !timingFromLine ? adjustment : null; },
    });
  });
  $effect(() => {
    if (timingFromLine && !canTime) finishTiming();
  });
  const translationSetupMissing = $derived(!translationEnabled || !translationCredentialPresent || !translateLyrics);
  const canRetry = $derived(readable && translationFailed && !translating && !translationSetupMissing
    && showTranslation && target && lyrics?.sourceHash && translationSourceLines(lyrics) && !(pairAlternatingLines && sourceTranslationEnabled));

  // Translation left on carries to every following song until it is switched off. It calls the service only then.
  let translationAppliedTo = "";
  $effect(() => {
    const current = lyrics, key = `${scope}\0${current?.sourceHash ?? ""}`;
    if (!lyricsTranslationChoice.on) {
      // Leave supplied bilingual lines alone unless the whole-song toggle was active.
      if (translationAppliedTo === key) showTranslation = false;
      translationAppliedTo = "";
      return;
    }
    if (transcriptOpen || !translateLyrics || !translationEnabled || !translationCredentialPresent) { translationAppliedTo = ""; return; }
    if (!current?.sourceHash || (current.status !== "synced" && current.status !== "unsynced") || translationAppliedTo === key) return;
    translationAppliedTo = key;
    untrack(() => {
      showTranslation = true;
      if (!translation && !(current.status === "unsynced" && pairAlternatingLines && sourceTranslationEnabled)) void translateLoadedLyrics();
    });
  });
  /** The translation toggle of the header button. */
  function toggleTranslation() {
    showTranslation = !showTranslation;
    if (!showTranslation && translating) {
      // Stop further batches. A complete response already in flight can still be cached.
      translationAbort?.abort();
      translation = null;
      translating = false;
    }
    lyricsTranslationChoice.set(showTranslation);
    translationAppliedTo = `${scope}\0${lyrics?.sourceHash ?? ""}`;
    // The translation in the lyrics is English; the language may have been changed since.
    if (showTranslation) sourceTranslationEnabled &&= sameTongue(target ?? translationLanguage, "en");
    if (showTranslation && !translation && !(lyrics?.status === "unsynced" && pairAlternatingLines && sourceTranslationEnabled)) void translateLoadedLyrics();
  }
  // Without a set-up translation service, trying again cannot help: the way on is the setting.
  async function translateLoadedLyrics(useFallback=false) {
    const document = lyrics;
    if (translationSetupMissing || !translateLyrics) { translationFailed=true; translationMessage = "Configure lyric translation in Settings → Connections."; return; }
    if (translating || (document?.status !== "synced" && document?.status !== "unsynced") || !document.sourceHash) return;
    const wanted = target;
    // The lyrics are in the main language: which other one is asked in the panel.
    if (!wanted) return;
    const sourceHash = document.sourceHash;
    const lines = translationSourceLines(document);
    if (!lines) return;
    const expectedScope = scope, expectedLanguage = wanted.trim().toLowerCase(), epoch = ++translationEpoch;
    translationAbort?.abort(); const controller = new AbortController(); translationAbort=controller;
    translating = true; translationFailed=false; translationMessage = "";
    const current=()=>epoch===translationEpoch && expectedScope===scope && lyrics?.sourceHash===sourceHash && expectedLanguage===target?.trim().toLowerCase() && !controller.signal.aborted;
    const corrected = songMain?.whole ? songChoice.source?.[songMain.script] : undefined;
    const options = useFallback || wanted !== translationLanguage || corrected ? { ...(useFallback ? { useFallback } : {}), ...(wanted !== translationLanguage ? { targetLanguage: wanted } : {}), ...(corrected ? { sourceLanguage: corrected } : {}) } : undefined;
    try {
      const result = await translateLyrics(sourceHash, lines, partial=>{
        // Workers can request another batch even while the transcript hides the song.
        if (epoch !== translationEpoch) return;
        if (!lyricsTranslationChoice.on && partial.lines.length < lines.length) { clearTranslation(); return; }
        if (!current()) return;
        if (partial.targetLanguage.trim().toLowerCase() !== expectedLanguage) return;
        const checked=validateLyricsTranslationProgress(sourceHash,lines,partial);if(checked)translation=checked;
      }, controller.signal, options);
      if (epoch !== translationEpoch || expectedScope !== scope || lyrics?.sourceHash !== sourceHash) return;
      if (expectedLanguage !== target?.trim().toLowerCase()) { translationFailed=true; translationMessage = "Translation language changed. Retry translation."; return; }
      const checked = validateLyricsTranslation(sourceHash, lines, result);
      if (!checked) { translationFailed=true; translationMessage = "The translation did not match these lyrics. The original is unchanged."; return; }
      if (checked.targetLanguage.trim().toLowerCase() !== expectedLanguage) { translationFailed=true; translationMessage = "The service returned a different translation language. Retry translation."; return; }
      translation = checked;
      translationMessage = `Translated to ${checked.targetLanguage}${checked.model ? ` · ${checked.provider === "openRouter" ? "OpenRouter · " : ""}${checked.model}` : checked.provider === "googleFree" ? " · Google Translate" : ""}${checked.fallbackUsed ? checked.provider === "googleFree" ? " · fallback" : " · API fallback" : ""}.`;
    } catch (error) {
      if (!controller.signal.aborted && epoch === translationEpoch && expectedScope === scope) { translationFailed=true; translationMessage = (error instanceof Error ? error.message : typeof error === "string" ? error : "Translation failed. Check the provider settings and try again.").slice(0,400); }
    } finally {
      if (epoch === translationEpoch) translating = false;
    }
  }

  /** Puts the buttons in the host while there is one, and back where they were when it goes. */
  function moveTo(node: HTMLElement, host: HTMLElement | null) {
    const home = node.parentElement!;
    const place = (next: HTMLElement | null) => {
      if (next) next.appendChild(node);
      else if (node.parentElement !== home) home.prepend(node);
    };
    place(host);
    return { update: place, destroy: () => node.remove() };
  }
</script>

{#snippet translationHeadings(language: string)}
  <div class="lyrics-column-headings" aria-hidden="true"><span>Original</span><span>Translation · {language}</span></div>
{/snippet}
{#snippet lyricLine(key: string, text: string)}
  {#if lookupOn && !timingFromLine}<span data-lyric-line={key}>{#each wordParts(key,text) as piece}{#snippet inside()}{#each piece.parts as part}{#if !part.match}{part.text}{:else if part.first}<mark bind:this={lyricsSearchNodes[part.index]} class:current-search-match={part.index===lyricsSearchIndex} data-lyrics-search-index={part.index}>{part.text}</mark>{:else}<mark class:current-search-match={part.index===lyricsSearchIndex}>{part.text}</mark>{/if}{/each}{/snippet}{#if piece.word}<span class="lyric-word" data-word={piece.start}>{@render inside()}</span>{:else}{@render inside()}{/if}{/each}</span>{:else}{@render searchableText(key,text)}{/if}
{/snippet}
{#snippet searchableText(key: string, text: string)}
  {#each searchParts(key,text) as part}
    {#if part.match}<mark bind:this={lyricsSearchNodes[part.index]} class:current-search-match={part.index===lyricsSearchIndex} data-lyrics-search-index={part.index}>{part.text}</mark>{:else}{part.text}{/if}
  {/each}
{/snippet}

<svelte:window onkeydowncapture={captureLyricsKey} onkeydown={trapFullscreenTab} />
{#snippet lyricActions(menu: boolean)}
  {#if !unidentifiedRadio && track.title.trim()}
    {#if chooseLyrics && identifiedSong && lyrics?.scopeId && (track.artist?.trim() || lyrics.scopeId !== "guest")}
      <button type="button" class:dropdown-option={menu} disabled={Boolean(candidatesBusy)} onclick={() => {
        if (optionsMenu) optionsMenu.open = false;
        choiceError = ""; draft = lyrics?.pastedText ?? ""; editing = true;
      }}>Paste lyrics</button>
      {#if lyrics.pastedText}
        <button type="button" class:dropdown-option={menu} disabled={Boolean(candidatesBusy)} onclick={() => {
          if (optionsMenu) optionsMenu.open = false;
          void selectCandidate("online");
        }}>Use online lyrics again</button>
      {/if}
    {/if}
    {#if menu && lyrics?.canIdentify}
      <button type="button" class="dropdown-option" disabled={identifying} onclick={() => {
        if (optionsMenu) optionsMenu.open = false;
        void lookFurther("shazam");
      }}>{identifying ? "Listening…" : "Identify with Shazam"}</button>
    {/if}
    <button type="button" class:dropdown-option={menu} title="Send the artist and title to Google in your browser." onclick={webSearch}>Search the web</button>
  {/if}
{/snippet}

{#if editing}
  <Dialog title="Paste lyrics" subtitle={[track.artist, track.title].filter(Boolean).join(" · ")} onClose={closeEditor} closeDisabled={Boolean(candidatesBusy)}>
    <p>{lyrics?.scopeId === "guest" ? "Saved only in this browser." : "Saved with this song and shared with devices that sync settings."}</p>
    <textarea aria-label="Lyrics" rows="12" style="width:100%;box-sizing:border-box" bind:value={draft} disabled={Boolean(candidatesBusy)}></textarea>
    <p role="status">{preview ? (preview.status === "synced" ? "synced" : "plain") : lyricsTooLong(draft) ? "Lyrics are too long. Shorten them to 200 KB or less." : "Use plain text or LRC up to 200 KB."}</p>
    {#if choiceError}<p role="alert">{choiceError}</p>{/if}
    {#snippet footer()}
      <button type="button" disabled={Boolean(candidatesBusy)} onclick={closeEditor}>Cancel</button>
      <button type="button" class="primary" disabled={!preview || Boolean(candidatesBusy)} onclick={() => void selectCandidate("paste", draft)}>Save</button>
    {/snippet}
  </Dialog>
{/if}

<!-- svelte-ignore a11y_no_noninteractive_tabindex a11y_no_noninteractive_element_interactions -->
<article class="lyrics-panel" style:--lyrics-scale={$lyricsSize / 100} class:fullscreen bind:this={panel} style:bottom={fullscreen ? `${Math.max(0,Number.isFinite(bottomInset)?bottomInset:0)}px` : undefined} tabindex={fullscreen ? -1 : undefined} role={fullscreen ? "dialog" : undefined} aria-modal={fullscreen ? "true" : undefined} aria-owns={fullscreen ? playbackControlsId : undefined} aria-label={fullscreen ? "Fullscreen lyrics" : "Lyrics"} onkeydown={lyricsKeys}>
  <div class="lyrics-heading" class:actions-away={Boolean(actionsHost)}>{#if !inlineRequested && !pinned || transcriptOpen}<h2 title={lyrics?.provider === "shazam" ? "Lyrics from Shazam identification" : undefined}>{transcriptOpen ? "YouTube transcript" : "Lyrics"}</h2>{/if}<div class="lyrics-actions" use:moveTo={actionsHost}>
    {#if open}
      {#if lyricsSearchItems.length}<button type="button" aria-label="Search lyrics" aria-expanded={lyricsSearchOpen} title="Search lyrics" onclick={()=>void toggleLyricsSearch()}>⌕</button>{/if}
      {#if translateLyrics !== null && !transcriptOpen && (lyrics?.status === "synced" || lyrics?.status === "unsynced")}
        <span class="lyrics-translation-controls"><button type="button" class:enabled={showTranslation} aria-busy={translating} aria-label="Show translation" aria-pressed={showTranslation} title={showTranslation ? "Hide translation" : "Show translation"} onclick={toggleTranslation}><svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" aria-hidden="true"><path d="M3 5h12M9 2v3M5 5c1 5 4 8 8 10M13 5c-1 5-4 8-9 11M13 21l4-10 4 10M14.5 18h5"/></svg></button></span>
      {/if}
      <details use:dismissDetails class="lyrics-menu" bind:this={optionsMenu}><summary class="dropdown-trigger" aria-label="Lyrics options" title="Lyrics options"><MenuIcon name="more" /></summary><div class="lyrics-menu-content dropdown-menu">
        <div class="lyrics-size">
          <span>Text size</span>
          <button type="button" aria-label="Smaller lyrics" disabled={$lyricsSize === sizes[0]} onclick={() => resizeLyrics(-1)}>−</button>
          <button type="button" aria-label="Reset lyrics text size" onclick={() => resizeLyrics(0)}>{$lyricsSize}%</button>
          <button type="button" aria-label="Larger lyrics" disabled={$lyricsSize === sizes[sizes.length - 1]} onclick={() => resizeLyrics(1)}>+</button>
        </div>
        {#if !transcriptOpen}
          {#if canTime && !timingFromLine}
            <button type="button" class="dropdown-option lyrics-timing-link" onclick={() => {
              if (optionsMenu) optionsMenu.open = false;
              timingMenu?.open();
            }}>Timing…</button>
          {/if}
          {#if readable && changeTranslationLanguage}<LanguagePicker value={target ?? ""} first={firstLanguages} onChange={chooseTarget} />{/if}
          {#if syncLyrics && canTime && !timingFromLine && !onRadio && !track.playbackRange}
            <div class="lyrics-sync">
              {#if syncing}<span role="status">Identifying audio…</span>{:else}<button type="button" onclick={() => void syncToAudio()}>Sync with audio identification</button>{/if}
              <small>When you click, a short sample from current native playback is sent for song recognition. The returned timing is used only for these lyrics.</small>
              {#if syncMessage}<p role="status">{syncMessage}</p>{/if}
            </div>
          {/if}
          {#if readable}
            {#if lyrics?.status === "unsynced" && pairedSourceLines.length > 1 && !translation}<button class="lyrics-pair-lines dropdown-option" type="button" aria-pressed={pairAlternatingLines} onclick={() => {pairAlternatingLines = !pairAlternatingLines; sourceTranslationEnabled = sameTongue(target ?? translationLanguage,"en"); showTranslation = pairAlternatingLines && sourceTranslationEnabled;}}>Source has alternating bilingual lines</button>{/if}
            {#if translationMessage && (translation || !showTranslation)}<p class="lyrics-status" role="status">{translationMessage}</p>{/if}
            {#if canRetry}
              <button type="button" class="dropdown-option" onclick={() => void translateLoadedLyrics()}>Retry translation</button>
              {#if translationFallbackAvailable}
                <button type="button" class="dropdown-option" title="Retry with the fallback service, which may cost money" onclick={() => void translateLoadedLyrics(true)}>Retry with fallback</button>
              {/if}
            {/if}
            <button type="button" class="dropdown-option" onclick={async () => {try {await copyText(displayedLyricsText());saveMessage="Lyrics copied.";} catch {saveMessage="Could not copy lyrics to the clipboard.";}}}>Copy lyrics</button>
            {#if exportLyrics && lyrics?.sourceHash}<button type="button" class="dropdown-option" onclick={async () => {try {const result=await exportLyrics!(lyrics!.sourceHash!,displayedLyricsText());saveMessage=result.cancelled ? "" : "Lyrics saved as text.";} catch(error){saveMessage=String(error);}}}>Save lyrics as text file</button>{/if}
            {#if canEmbed}
              {#if savingLyrics}<span role="status">Saving…</span>{:else}
                <button type="button" class="dropdown-option" title="Embed original source lyrics in this downloaded audio file" onclick={async () => {savingLyrics = true; saveMessage = ""; try {await saveLyrics!(lyrics!.sourceHash!); saveMessage = "Lyrics saved to audio file.";} catch(error) {saveMessage = String(error);} finally {savingLyrics = false;}}}>Embed lyrics in audio file</button>
              {/if}
            {/if}
            {#if saveMessage}<p role="status">{saveMessage}</p>{/if}
          {/if}
          {#if !timingFromLine}{@render lyricActions(true)}{/if}
          {#if canFindOthers}<button class="lyrics-other-results dropdown-option" type="button" aria-expanded={candidatesOpen} onclick={() => {if(optionsMenu)optionsMenu.open=false; void showCandidates();}}>Other lyric results</button>{/if}
          {#if lyrics?.match?.artistName}<small class="lyrics-source">Lyrics credit: {lyrics.match.artistName}{#if lyrics.match.albumName}{" · "}{lyrics.match.albumName}{/if} · {lyrics.provider === "lrclib" ? "LRCLIB" : lyrics.provider === "youtubeMusic" ? "YouTube Music" : lyrics.provider}</small>{/if}
          {#if lyrics?.selectionNotice}<p class="lyrics-status" role="status">{lyrics.selectionNotice}</p>{/if}
          {#if candidatesOpen}<small class="lyrics-external-source">Other transcriptions: <a href={`https://www.google.com/search?q=${encodeURIComponent(`site:lyricstranslate.com ${track.title} lyrics`)}`} target="_blank" rel="noreferrer">Search LyricsTranslate ↗︎</a>. Performances and repetitions may differ.</small>{/if}
        {/if}
        {#if transcriptVideoId && !transcriptBusy && !timingFromLine}<button type="button" class="dropdown-option" onclick={() => { if (optionsMenu) optionsMenu.open = false; void toggleYoutubeTranscript(); }}>{transcriptOpen ? "Show song lyrics" : "Show YouTube transcript"}</button>{/if}
      </div></details>
      {#if !inlineRequested}
      <button bind:this={expandButton} type="button" aria-label={fullscreen ? "Exit fullscreen lyrics" : "Maximize lyrics"} title={fullscreen ? "Exit fullscreen (Escape)" : "Maximize lyrics"} onclick={() => { if (fullscreen) closeFullscreen(); else fullscreen = true; }}>{fullscreen ? "⤢" : "⛶"}</button>
      {#if !pinned}<button type="button" aria-label="Hide lyrics" title="Hide lyrics" onclick={hideLyrics}>×</button>{/if}
      {/if}
    {:else if !pinned}<button type="button" class="lyrics-open" aria-expanded={open} onclick={() => void showLyrics()}>Show lyrics</button>{/if}
  </div>
    <!-- In the heading, which stays in view: the lyrics scroll to the current line on their own. -->
    {#if open}
      {#if timingFromLine}
        <div class="lyrics-timing-notice">
          <div>
            <span role="status">{timingNotice || (taps.length ? `${taps.length} ${taps.length === 1 ? "tap" : "taps"} · ${delayText(correction)}` : "Tap each line when it starts")}</span>
            <small class="lyrics-timing-preview">{#if nextTimedLine && typeof nextTimedLine.timeSeconds==="number"}Next line in {Math.max(0,(nextTimedLine.timeSeconds-lyricsClock)/cueSpeed).toFixed(1)} s{:else if Number.isFinite(lyricsClock)}Last timed line{/if}</small>
          </div>
          <button type="button" onclick={() => finishTiming()}>Done</button>
          <button type="button" onclick={() => finishTiming(true)}>Cancel</button>
        </div>
      {/if}
      {#if showTranslation && lyricsTranslationChoice.on && !target && !translationSetupMissing}
        <div class="translation-ask"><span role="status">These lyrics are already in {languageName(translationLanguage)}.</span><LanguagePicker label="Translate into" value="" first={firstLanguages} onChange={chooseTarget} /></div>
      {:else if showTranslation && (translating || translationFailed || !translation) && !(pairAlternatingLines && sourceTranslationEnabled)}
        <div class="translation-notice" role="status">{#if translating}<span>Translating…</span>{:else if translationMessage}<span>{translationMessage}</span>{#if canRetry}<button type="button" onclick={() => void translateLoadedLyrics()}>Retry translation</button>{:else if translationSetupMissing && openTranslationSettings}<button type="button" onclick={openTranslationSettings}>Open settings</button>{/if}{/if}</div>
      {/if}
    {/if}
  </div>
  {#if open}
    {#if radioCanTime && !radio?.clock && playing && (lyrics?.status === "synced" || lyrics?.status === "unsynced")}<p class="lyrics-status" role="status">Timing lyrics…</p>{/if}
    {#if transcriptBusy}<p class="lyrics-status" role="status">Loading YouTube transcript…</p>{/if}
    {#if transcriptMessage}<p class="lyrics-status" role="status">{transcriptMessage}</p>{/if}
    {#if transcriptOpen && transcript}<p class="lyrics-status">{transcript.automatic ? "Automatic captions" : "Creator captions"} · {transcript.language}</p>{/if}
    {#if lyricsSearchOpen && lyricsSearchItems.length}
      <div class="lyrics-search" role="search" aria-label="Search lyrics">
        <input bind:this={lyricsSearchInput} type="search" aria-label="Search lyrics text" placeholder="Search lyrics" value={lyricsSearchQuery} oninput={(event)=>updateLyricsSearch(event.currentTarget.value)} onkeydown={(event)=>{if(event.key==="Enter"){event.preventDefault();void navigateLyricsSearch(event.shiftKey?-1:1);}}} />
        <span class="lyrics-search-count" aria-live="polite">{lyricsSearchMatches.length ? `${lyricsSearchIndex+1} of ${lyricsSearchMatches.length}` : lyricsSearchQuery.trim() ? "0 matches" : ""}</span>
        <button type="button" aria-label="Previous lyric match" title="Previous match" disabled={!lyricsSearchMatches.length} onclick={()=>void navigateLyricsSearch(-1)}>↑</button>
        <button type="button" aria-label="Next lyric match" title="Next match" disabled={!lyricsSearchMatches.length} onclick={()=>void navigateLyricsSearch(1)}>↓</button>
      </div>
    {/if}
    {#if showTranslation && sameLanguage && translation}<p class="lyrics-status same-language" role="status">These lyrics are already in {languageName(translation.targetLanguage)}.</p>{/if}
    {#if candidatesOpen || (lyrics?.candidates?.length && !lyrics?.lines?.length)}
      <div class="lyric-candidates" class:results-only={!lyrics?.lines?.length} aria-label="Lyric results">
        {#if candidatesBusy}<p role="status">Looking up lyric results…</p>{/if}
        {#if candidateMessage}<p role="status">{candidateMessage}</p>{/if}
        <div class="candidate-sort"><SortMenu label="Sort lyric results" options={LYRIC_SORTS} field={candidateSort} dir="asc" defaultField="match" onchange={field => candidateSort = field as LyricResultSort} />{#if track.durationSeconds}<span>Playing {lyricRuntime(track.durationSeconds)}</span>{/if}</div>
        {#each displayedCandidates as candidate (candidate.id)}
          <article><strong>{candidate.trackName}</strong><p>{candidate.artistName}{#if candidate.albumName}{" · "}{candidate.albumName}{/if} · {lyricRuntime(candidate.durationSeconds)}{lyricDurationDifference(candidate.durationSeconds, track.durationSeconds) ? ` · ${lyricDurationDifference(candidate.durationSeconds, track.durationSeconds)}` : ""} · {candidate.hasSynced ? candidate.automaticMatch ? "Timed lyrics" : "Timed source · displayed as plain text" : "Plain lyrics"}</p><small>{candidate.explanation}</small>
          <div><button type="button" disabled={Boolean(candidatesBusy)} onclick={() => void selectCandidate(candidate.id)}>Show these lyrics</button> <a href={candidate.sourceUrl} target="_blank" rel="noreferrer">LRCLIB source ↗︎</a></div></article>
        {/each}
      </div>
    {/if}
    {#if choiceError && !editing}<p role="alert">{choiceError}</p>{/if}
    {#if !loading && !transcriptOpen && !unidentifiedRadio && (timingMismatch || !["synced","unsynced"].includes(lyrics?.status ?? ""))}
      <div class="lyrics-status">{@render lyricActions(false)}</div>
    {/if}
    {#if unidentifiedRadio}<p class="lyrics-status" role="status">No song identified yet</p>
    {:else if loading && !transcriptOpen}<p class="lyrics-status" role="status">Looking up lyrics for this track…</p>
    {:else if failure && !transcriptOpen}<p class="lyrics-error" role="alert">Could not load lyrics: {failure} <button type="button" onclick={retry}>Retry</button></p>
    {:else if (candidatePage?.candidates.length ?? lyrics?.candidates?.length ?? 0) > 0 && !lyrics?.lines?.length && !(lyrics?.status === "unsynced" && lyrics.plainLyrics)}<p class="lyrics-status" role="status">Choose a lyric result above. The exact recording has not been confirmed.</p>
    {:else if timingMismatch || lyrics?.status === "unmatched"}<p class="lyrics-status" role="status">A lyrics result did not match this recording's title, performers, or duration. It is not displayed.</p>
    {:else if lyrics?.status === "instrumental"}<p class="lyrics-status" role="status">This recording is marked instrumental.</p>
    {:else if lyrics?.status === "notFound"}<p class="lyrics-status" role="status">No lyrics were found for this track.</p>
    {:else if lyrics?.status === "noCurrentTrack"}<p class="lyrics-status" role="status">{#if onRadio}Waiting for the current radio song to be identified.{:else}No current full-track metadata is available for lyrics. Start playback of a track with a title, artist, and duration; excerpts are not matched as full songs.{/if}</p>
    {:else if lyrics?.status === "invalidRequest"}<p class="lyrics-status" role="status">{track.artist?.trim() ? "Lyrics can only be looked up with a title, artist and length. This track is missing one of them." : NO_ARTIST_LYRICS}</p>
    {:else if lyrics?.status === "providerUnavailable"}<p class="lyrics-status" role="status">Lyrics are temporarily unavailable. <button type="button" onclick={retry}>Retry</button></p>
    {:else if lyrics?.status === "unavailable"}<p class="lyrics-status" role="status">Lyrics are currently unavailable.</p>
    {:else if lyrics?.status === "unsynced"}
      {#if translationColumns && (translation || !pairAlternatingLines || !sourceTranslationEnabled)}
        {@render translationHeadings(translation?.targetLanguage ?? translationLanguage)}
        <!-- svelte-ignore a11y_no_static_element_interactions a11y_no_noninteractive_tabindex a11y_click_events_have_key_events a11y_no_noninteractive_element_interactions -->
        <div class="lyrics-scroll lyrics-plain-rows" aria-label="Original and translated lyrics" class:word-lookup={lookupOn && !timingFromLine} class:word-press={wordPress} class:hold-jumps={holdJumps} class:raised tabindex={lookupOn ? 0 : undefined} use:lyricsPress={press} onkeydown={lyricsWordKeys} onblur={leaveWords}>
          {#each displaySourceLines(lyrics) as line, index (line.id)}
            {@const translatedLine = translation?.lines.find(item => item.id === line.id)}
            <div class="lyrics-line-row translated-row"><p>{@render lyricLine(`source-${index}`,line.text || " ")}</p><p class="translated-line" aria-label={translatedLine ? `Translated paragraph ${index + 1}` : undefined}>{@render searchableText(`translation-${index}`,translatedLine?.text || " ")}</p></div>
          {/each}
        </div>
      {:else}
        {#if pairAlternatingLines}
          <!-- svelte-ignore a11y_no_static_element_interactions a11y_no_noninteractive_tabindex a11y_click_events_have_key_events a11y_no_noninteractive_element_interactions -->
          <div class="lyrics-scroll lyrics-plain-rows" aria-label="Paired source lyrics" class:word-lookup={lookupOn && !timingFromLine} class:word-press={wordPress} class:hold-jumps={holdJumps} class:raised tabindex={lookupOn ? 0 : undefined} use:lyricsPress={press} onkeydown={lyricsWordKeys} onblur={leaveWords}>
            {#each pairedSourceLines.filter((_, index) => index % 2 === 0) as line, index}
              <div class="lyrics-line-row" class:translated-row={showTranslation && sourceTranslationEnabled}><p>{@render lyricLine(`paired-source-${index}`,line || " ")}</p>{#if showTranslation && sourceTranslationEnabled}<p class="translated-line">{@render searchableText(`paired-translation-${index}`,pairedSourceLines[index * 2 + 1] || " ")}</p>{/if}</div>
            {/each}
          </div>
        {:else}
          <!-- svelte-ignore a11y_no_static_element_interactions a11y_no_noninteractive_tabindex a11y_click_events_have_key_events a11y_no_noninteractive_element_interactions -->
          <p class="lyrics-unsynced" class:word-lookup={lookupOn && !timingFromLine} class:word-press={wordPress} class:hold-jumps={holdJumps} class:raised tabindex={lookupOn ? 0 : undefined} use:lyricsPress={press} onkeydown={lyricsWordKeys} onblur={leaveWords}>{#each sourcePlainLines as line,index}{@render lyricLine(`plain-${index}`,line)}{#if index<sourcePlainLines.length-1}<br />{/if}{/each}</p>{/if}
      {/if}
    {:else if lyrics?.status === "synced"}
      {#if translationColumns}{@render translationHeadings(translation?.targetLanguage ?? "")}{/if}
      <!-- svelte-ignore a11y_no_static_element_interactions a11y_no_noninteractive_tabindex a11y_click_events_have_key_events a11y_no_noninteractive_element_interactions -->
      <div class="lyrics-scroll" bind:this={lyricScroll} aria-label="Synchronized lyrics" class:word-lookup={lookupOn && !timingFromLine} class:word-press={wordPress} class:hold-jumps={holdJumps} class:raised tabindex={lookupOn ? 0 : undefined} use:lyricsPress={press} onkeydown={lyricsWordKeys} onblur={leaveWords}>
        {#each lyrics.lines ?? [] as line, index (line.id ?? line.timeSeconds + ":" + index)}
          {@const translatedLine = translation?.lines.find(item => item.id === line.id)}
          <div bind:this={lineNodes[index]} class:translated-row={translationColumns} class:setting-timing={timingFromLine} class="lyrics-line-row" data-lyric-index={index}>
            {#if canSeekLyricLines && !timingFromLine && typeof line.timeSeconds==="number" && Number.isFinite(line.timeSeconds) && line.timeSeconds>=0 && line.text.trim()}<button type="button" class="lyrics-seek-line" aria-label={`Seek playback to lyric line ${index+1}: ${line.text}`} title={`Seek to ${line.timeSeconds.toFixed(1)} seconds`} onclick={()=>seekToLyricLine(line.timeSeconds)}></button>{/if}
            {#if timingFromLine}<button type="button" class="lyrics-set-line" aria-label={`Align lyric line ${index + 1} to current playback: ${line.text}`} onclick={()=>alignTimingToLine(index)}></button>{/if}
            <p class:active={index === activeLine} aria-current={index === activeLine ? "true" : undefined}>{@render lyricLine(`source-${index}`,line.text)}</p>
            {#if translationColumns}<p class="translated-line" class:active={index === activeLine} aria-current={index === activeLine && translatedLine ? "true" : undefined} aria-label={translatedLine ? `Translated line ${index + 1}` : undefined}>{@render searchableText(`translation-${index}`,translatedLine?.text || " ")}</p>{/if}
          </div>
        {/each}
      </div>

    {/if}
  {/if}
</article>
{#if lookup}
  {@const wanted = lookup}
  {@const word = wanted.kind === "word" ? wanted.word : wanted.text}
  <LyricsLookupPopup request={wanted} language={languageOf(word)} target={target} main={translationLanguage} last={translationOthers.last} onTarget={language => chooseTarget(language, "lookup")} onLanguage={language=>{chooseSource(scriptOf(word)??"other",language);}} manage={wordLookup?.manage} translate={wordLookup?.translate} explain={wordLookup?.explain} machineWords={wordLookup?.words} ai={wordLookup?.ai} reload={wordLookup?.reload} playerHeight={bottomInset} translationReady={!translationSetupMissing} {openTranslationSettings} onSeek={seekToLyricLine} onClose={closeLookup} />
{/if}

<style>
  .candidate-sort{display:flex;align-items:center;justify-content:space-between;gap:12px;margin:0 0 14px;font-size:12px;color:var(--muted)}
  .translation-notice{display:flex;align-items:center;gap:.75rem;color:var(--muted);font-size:.85rem}.translation-notice:empty{display:none}.translation-notice button{flex:none}
  .lyrics-size{display:grid;grid-template-columns:1fr 36px 60px 36px;align-items:center;padding:0 6px;font-size:14px}
  .lyrics-size button{min-height:36px;padding:0;font-variant-numeric:tabular-nums}
  .lyrics-menu{position:relative}
  @media(max-width:500px){
    .lyrics-menu{position:static}
  }
  .lyrics-menu summary{display:grid;place-items:center;width:34px;height:34px;cursor:pointer;list-style:none;font-size:18px}
  .lyrics-menu summary::-webkit-details-marker{display:none}
  .lyrics-menu-content{position:absolute;right:0;top:calc(100% + 4px);z-index:3;width:min(350px,calc(100vw - 48px));max-height:65vh;overflow:auto;overscroll-behavior:contain;box-sizing:border-box;display:grid;gap:4px}
  @media(max-width:500px){.lyrics-menu-content{right:8px}}
  .lyrics-translation-controls button{display:flex;align-items:center;justify-content:center;width:36px;height:34px;flex-shrink:0}.lyrics-translation-controls button.enabled{color:var(--accent);background:color-mix(in srgb,var(--accent) 12%,transparent)}
  .lyric-candidates { max-height:20rem; overflow:auto; margin:.5rem 0; }
  .fullscreen .lyric-candidates.results-only { flex:1; min-height:0; max-height:none; }
  .lyric-candidates a, .lyrics-external-source a { color:var(--text); text-decoration-color:var(--muted); }
  .lyric-candidates article { padding:.7rem; border-bottom:1px solid var(--line); }
  .lyric-candidates p { margin:.3rem 0; }
  .lyric-candidates small { display:block; color:var(--muted); margin-bottom:.4rem; }

  .lyrics-panel{min-width:0}
  .lyrics-search{display:flex;align-items:center;gap:.4rem;flex:none;padding:.1rem 0}.lyrics-search input{min-width:0;flex:1;padding:.45rem .6rem;border:1px solid var(--line,#454a50);border-radius:var(--preset-corner, 6px);background:var(--surface,#18221d);color:var(--text,#e5ebe7)}.lyrics-search-count{min-width:4.2rem;text-align:center;color:var(--muted,#9ca69f);font-size:.78rem;font-variant-numeric:tabular-nums}.lyrics-search button{min-width:32px;padding:.35rem}.lyrics-panel :global(mark){background:#a4dc72;color:#172019;border-radius:var(--preset-corner, 2px)}.lyrics-panel :global(mark.current-search-match){background:#ffcf58;color:#17130b;outline:2px solid #fff2a8;outline-offset:1px}
  .lyrics-panel.fullscreen{position:fixed;inset:0;z-index:2000;box-sizing:border-box;padding:12px clamp(20px,4vw,60px) 0;background:var(--surface,#18221d);color:var(--text,#e5ebe7);display:flex;flex-direction:column;gap:6px;overflow:hidden;border-radius:0}
  .fullscreen .lyrics-heading{position:relative;z-index:4;align-items:center;min-height:34px}.fullscreen .lyrics-heading h2{margin:0;font-size:18px}
  .fullscreen .lyrics-scroll,.fullscreen .lyrics-unsynced{flex:1;min-height:0;max-height:none;font-size:calc(clamp(18px,2.5vw,32px) * var(--lyrics-scale))}
  .fullscreen .lyrics-scroll p{font-size:inherit}
  /* The text runs to the panel's edge; the room below the last line is part of what scrolls. */
  .fullscreen .lyrics-scroll,.fullscreen .lyrics-unsynced{margin-block-end:0;padding-block-end:20px}
  .fullscreen > :last-child:not(.lyrics-scroll,.lyrics-unsynced){margin-block-end:20px}
  .lyrics-actions{display:flex;align-items:center;gap:.5rem;flex-shrink:0}.lyrics-actions .lyrics-translation-controls{padding:0}
.lyrics-heading{display:flex;flex-wrap:wrap;align-items:start;justify-content:space-between;gap:0 1rem}.lyrics-heading > h2{flex:1 1 0;min-width:0}.translation-ask{display:grid;gap:4px;font-size:13px;color:var(--muted)}.lyrics-heading > :is(.translation-ask,.translation-notice,.lyrics-timing-notice){flex:1 0 100%;box-sizing:border-box;padding-block:.2rem}
  /* The toolbar (search, translation, options) stays in view while the lyrics scroll or auto-scroll: sticky to the top of whatever scrolls. */
  .lyrics-panel:not(.fullscreen) .lyrics-heading{position:sticky;top:0;z-index:4;margin:0 -.45rem;padding:.2rem .45rem;background:color-mix(in srgb,var(--surface,#18221d) 82%,transparent);backdrop-filter:blur(10px);-webkit-backdrop-filter:blur(10px);border-radius:var(--preset-corner, 10px)}
  .lyrics-panel:not(.fullscreen) .lyrics-heading .lyrics-translation-controls{padding-top:0}
  .lyrics-panel:not(.fullscreen) .lyrics-heading.actions-away{padding-block:0}
  .lyrics-actions .lyrics-translation-controls{padding:0}
  h2{font-size:24px;margin:0 0 8px}.lyrics-status{margin:.15rem 0 .8rem;color:var(--muted,#b5beb8);font-size:.83rem;line-height:1.45}
  
  .lyrics-open{flex:none}.lyrics-scroll{max-height:min(42vh,420px);overflow:auto;overscroll-behavior:contain;scroll-behavior:smooth;padding:.25rem .45rem}
  .lyrics-scroll p{margin:0;padding:.5rem .3rem;color:var(--muted,#9ca69f);line-height:1.5;font-size:calc(1rem * var(--lyrics-scale))}
  .raised{padding-bottom:90dvh !important}
  .raised [data-lyric-line]{scroll-margin-top:12px}
  .lyrics-scroll p.active{color:var(--text,#f0f4f1);font-weight:650}
  .lyrics-line-row.setting-timing,.lyrics-line-row:has(.lyrics-seek-line){position:relative;border-radius:var(--preset-corner, 6px)}.lyrics-line-row.setting-timing:has(.lyrics-set-line:hover),.lyrics-line-row.setting-timing:has(.lyrics-set-line:focus-visible){background:#ffffff0a;outline:1px solid var(--accent,#b7e88b)}.lyrics-set-line,.lyrics-seek-line{position:absolute;inset:0;z-index:1;width:100%;height:100%;padding:0;border:0;background:transparent;cursor:crosshair}.lyrics-seek-line{cursor:pointer}.lyrics-seek-line:focus-visible{outline:2px solid var(--accent,#b7e88b);outline-offset:1px}.lyrics-timing-notice{display:flex;align-items:center;gap:.7rem;padding:.3rem .15rem;color:var(--muted,#b5beb8);font-size:.82rem}.lyrics-timing-notice button{padding:.2rem .4rem;font-size:inherit}
  .lyrics-translation-controls{display:flex;align-items:center;gap:.65rem;flex-wrap:wrap;padding:.65rem .15rem 0}.lyrics-line-row{min-width:0}.lyrics-line-row.translated-row{display:grid;grid-template-columns:minmax(0,1fr) minmax(0,1fr);gap:1rem;padding:0}.lyrics-line-row.translated-row p{margin:0;min-width:0;overflow-wrap:anywhere}.lyrics-plain-rows .translated-line{color:var(--text,#f0f4f1)}
  .lyrics-column-headings{display:grid;grid-template-columns:minmax(0,1fr) minmax(0,1fr);gap:1rem;padding:0 .75rem;color:var(--muted,#8f9c94);font-size:.72rem;text-transform:uppercase;letter-spacing:.08em;flex:none;position:relative;z-index:1;padding-block:.2rem .4rem}
  .lyrics-scroll,.lyrics-unsynced{overflow-wrap:anywhere;touch-action:pan-y;min-width:0}
  .lyrics-unsynced{font-size:calc(1em * var(--lyrics-scale));max-height:min(42vh,420px);overflow:auto;white-space:pre-wrap;line-height:1.65;color:var(--text,#f0f4f1)}
  .lyrics-sync{display:grid;justify-items:start;gap:.35rem;padding:.7rem .15rem 0}.lyrics-sync small{max-width:42rem;color:var(--muted,#8f9c94);line-height:1.4}.lyrics-sync p{margin:0;color:var(--muted,#b5beb8);font-size:.85rem}
  .lyrics-timing-preview{display:block;font-variant-numeric:tabular-nums}
  .lyrics-timing-link,.lyrics-timing-notice button{min-height:44px;min-width:44px}

  /* Over the line's seek button, so that words can be pressed and selected. */
  .word-lookup .lyrics-line-row p{position:relative;z-index:2;cursor:pointer}.word-lookup .lyric-word{border-radius:var(--preset-corner, 4px)}.word-press .lyric-word{cursor:help}.word-press .lyric-word:hover,.word-lookup .lyric-word:global(.word-cursor),.word-lookup :global(.held){background:color-mix(in srgb,var(--accent) 22%,transparent)}
  @media (pointer:coarse){.hold-jumps{user-select:none;-webkit-user-select:none;-webkit-touch-callout:none}}
  .word-lookup .lyric-word:global(.asked){color:var(--accent-ink);background:var(--accent)}
  @media (hover:none){.word-press .lyric-word:not(:global(.word-cursor),:global(.held)):hover{background:none}}
  .word-lookup:focus-visible{outline:2px solid var(--accent);outline-offset:-2px}
  .lyrics-error{color:var(--danger,#ff8c8c)}.lyrics-error button{margin-left:.4rem}
</style>
