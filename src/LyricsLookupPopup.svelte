<script module lang="ts">
  import type { MenuAnchorRect } from "./lib/menu-geometry";
  /** `rect`: of the word across, of the lines it is in down, which stay in view. */
  export type LookupRequest = { rect: MenuAnchorRect; /** Text in the lyrics is selected and may still be extended: they stay in reach. */ page: boolean } & (
    | { kind: "word"; word: string; longer: string[]; startsLine: boolean; /** The line it is in, and those beside it. */ line: string; before: string[]; after: string[]; /** Of the line, when the song is translated. */ lineTranslation?: string; /** Seconds of a line that can be played from. */ time?: number }
    | { kind: "phrase"; text: string; context: string });
</script>
<script lang="ts">
  /** What a word of the lyrics means, or the translation of some words: a popover on wide screens, a bottom sheet on phones. */
  import { onDestroy, tick, untrack } from "svelte";
  import ActionMenu from "./ActionMenu.svelte";
  import LanguageList from "./LanguageList.svelte";
  import PhoneSheet from "./PhoneSheet.svelte";
  import { cleanErrorText } from "./lib/not-shared";
  import { isPhone } from "./lib/phone.svelte";
  import { downloadDictionary, explainWord, listDictionaries, lookupWord, lookupWordOnline, megabytes, translatePhrase, type DictionaryListing, type FormGroup, type FormTable, type FoundWord, type PhraseAnswer, type WordAnswer, type WordExplanation } from "./lib/dictionaries";
  import MenuIcon from "./MenuIcon.svelte";
  import { lyricsLookup, modelProvider, TRANSLATES_KNOWN_WORDS, type PhraseModel } from "./lib/lyrics-lookup.svelte";
  import { pieces } from "./lib/lyrics-words";
  import { sameLanguage } from "./lib/translation-target";
  import { personRows, wordSenses, type WordSense } from "./lib/word-forms";
  let { request, language: songs, onLanguage, target = "en", main = "en", last = null, onTarget, manage = false, translate = false, explain = false, machineWords = false, ai = null, reload, playerHeight = 0, translationReady = false, openTranslationSettings, onSeek, onClose }: {
    request: LookupRequest;
    /** Of the word in the song; null when the song did not tell. */
    language: string | null; onLanguage: (language: string) => void;
    /** What this song is translated into; null when that must be asked. `main`: what the host translates into by itself. */
    target?: string | null; main?: string; last?: string | null; onTarget?: (language: string) => Promise<unknown> | void;
    /** May download dictionaries to the host. */
    manage?: boolean; /** May use the translation connection of the host, and its AI model. */ translate?: boolean; explain?: boolean; /** Words may go to the translation service without asking. */ machineWords?: boolean; /** The AI model of the connection, unless only the free service is set up. */ ai?: PhraseModel | null; /** Reads the connection settings of the host again. */ reload?: () => Promise<unknown>; playerHeight?: number; translationReady?: boolean; openTranslationSettings?: () => void;
    onSeek?: (seconds: number) => void; onClose: () => void;
  } = $props();
  let known = $state<DictionaryListing[]>([]);
  /** Words of the popup that were looked up from it, one from the other. */
  let trail = $state<{ word: string; language: string }[]>([]);
  const inner = $derived(trail[trail.length - 1]);
  const language = $derived(inner?.language ?? songs);
  const word = $derived(request.kind === "phrase" ? "" : inner?.word ?? request.word);
  /** Another selection starts anew. */
  $effect.pre(() => { void request; untrack(() => { if (trail.length) trail = []; }); });
  let answer = $state<WordAnswer | null>(null);
  /** From Wiktionary online, when no dictionary here has the word. */
  let page = $state<FoundWord | null>(null);
  let translated = $state<PhraseAnswer | null>(null);
  let failure = $state("");
  let busy = $state(false);
  let progress = $state<number | null>(null);
  /** Senses that show all their meanings, and whether all senses are shown. */
  let opened = $state<number[]>([]);
  let allSenses = $state(false);
  let epoch = 0;
  let waiting: AbortController | null = null;
  onDestroy(() => { epoch++; waiting?.abort(); });
  const MEANINGS = 3, SENSES = 4;
  const found = $derived(answer?.found ?? page);
  const languageLabel = $derived(known.find(item => item.language === language)?.name ?? answer?.name ?? "");
  const title = $derived(request.kind === "phrase" ? request.text.replace(/\s*\n\s*/g, " / ") : found?.word ?? word);
  const senses = $derived(found ? wordSenses(found) : []);
  const current = $derived(senses.filter(sense => !sense.old));
  const old = $derived(senses.filter(sense => sense.old));
  /** Forms of a word that has no meaning here. */
  const unexplained = $derived(found && !senses.length ? found.entries.filter(entry => entry.base) : []);
  const nameOf = (code: string) => { try { return new Intl.DisplayNames(["en"], { type: "language" }).of(code) ?? code; } catch { return code; } };
  /** Machines have nothing to say about a word that is in the target language already. */
  const native = $derived(Boolean(target && language && sameLanguage(target, language)));
  /** The dictionaries explain in English only. */
  const foreign = $derived(Boolean(target && !sameLanguage(target, "en") && !native));
  const into = $derived(target && target !== main ? target : undefined);
  /** The only condition for sending a word that a dictionary may know as well. */
  const translatesFirst = $derived(TRANSLATES_KNOWN_WORDS && foreign && machineWords && translate && translationReady);
  /** There is no dictionary for this language, here or online. */
  const wordless = $derived(Boolean(language && known.length && !known.some(item => item.language === language)));
  /** Whether the choice of languages is open. */
  let choosing = $state(false);
  /** As the translation of the whole song says it. */
  const service = (from: PhraseAnswer) => from.model ? `${from.provider === "openRouter" ? "OpenRouter · " : ""}${from.model}` : from.provider === "googleFree" ? "Google Translate" : from.provider;
  let viewportHeight = $state(0);
  const TITLE = 62, SHEET_TITLE = 108;
  /** What is left beside the lines the word is in, which the popup must not cover. */
  const room = $derived.by(() => {
    const { top, bottom } = request.rect;
    if (isPhone()) return Math.max(120, viewportHeight - bottom - 8 - SHEET_TITLE);
    return Math.min(400, Math.max(180, viewportHeight - playerHeight - bottom - 16, top - 16)) - TITLE;
  });
  const text = (error: unknown) => {
    const message = cleanErrorText(error instanceof Error ? error.message : String(error));
    return /^(Google|Free translation).*(fallback|rate limited|temporarily|took too long)/i.test(message) ? "Google Translate isn't available right now. Try again later." : message;
  };
  /** Another device changed the connection: with the settings of now, the person is asked again. */
  const changed = async (message: string) => { if (/^The AI connection was changed/.test(message)) await reload?.().catch(() => {}); };

  const listing = listDictionaries().then(list => { known = list; return list; }, () => null /* the lookup says what is wrong */);
  async function look() {
    const mine = ++epoch;
    waiting?.abort(); progress = null; failure = ""; undone = ""; answer = null; page = null; opened = []; allSenses = false; translated = null; asking = false; refused = ""; choosing = false; explaining = false; told = null; untold = "";
    try {
      if (request.kind === "phrase") {
        const model = ai && lyricsLookup.allowsModel(ai) ? ai : undefined;
        if (!translationReady || !target || !(machineWords || model)) return;
        busy = true;
        const result = await translatePhrase({ text: request.text, context: request.context, language, into, model });
        if (mine === epoch) translated = result;
      } else {
        busy = true;
        if (translatesFirst) void translateWord();
        const longer = inner ? [] : request.longer, startsLine = !inner && request.startsLine;
        // Captions may be in a language that nothing here can look up: then only the translation service helps.
        const list = language ? await listing : null;
        if (mine !== epoch) return;
        if (language && !(list?.length && !list.some(item => item.language === language))) {
          const result = await lookupWord(language, word, longer, startsLine);
          if (mine !== epoch) return;
          answer = result;
          if (result.found || !translate) return;
          const online = await lookupWordOnline(language, word, longer, startsLine);
          if (mine !== epoch) return;
          page = online.found;
        }
        if (!page && online && target && !native && !translated && machineWords) await translateWord();
      }
    } catch (error) { if (mine === epoch) { failure = text(error); await changed(failure); } }
    finally { if (mine === epoch) busy = false; }
  }
  $effect(() => { void language; void word; void request; void target; untrack(() => void look()); });
  const online = $derived(translate && translationReady);
  let asking = $state(false);
  let refused = $state("");
  /** Nobody answered at all, as when offline. */
  const unreachable = (message: string) => navigator.onLine === false || /request failed|timed out|took too long|check the network/i.test(message);
  const trouble = (message: string) => unreachable(message) ? `No connection to look this word up${offered ? `, and the ${languageLabel} dictionary is not installed` : ""}.` : message;
  /** What the translation service says a word can mean. */
  async function translateWord(model?: PhraseModel) {
    if (request.kind !== "word" || asking) return;
    const mine = epoch;
    asking = true; refused = "";
    try { const result = await translatePhrase({ text: word, context: inner ? "" : request.line, language, into, meanings: true, model }); if (mine === epoch) translated = result; }
    catch (error) { if (mine === epoch) { refused = text(error); await changed(refused); } }
    finally { if (mine === epoch) asking = false; }
  }
  let explaining = $state(false);
  let told = $state<WordExplanation | null>(null);
  let untold = $state("");
  /** Only when asked: what the word means in this line, by the AI model. */
  async function explainHere() {
    if (request.kind !== "word" || explaining) return;
    const mine = epoch, { word, line, before, after } = request;
    explaining = true; untold = "";
    try { const result = await explainWord(word, { line, before, after }, language, into); if (mine === epoch) { told = result; await tick(); box?.querySelector(".explained")?.scrollIntoView?.({ block: "nearest" }); } }
    catch (error) { if (mine === epoch) untold = text(error); }
    finally { if (mine === epoch) explaining = false; }
  }
  /** The dictionary of this language, when it can still be downloaded. */
  const offered = $derived(manage && answer && !answer.installed ? answer : null);
  /** Why a download failed. */
  let undone = $state("");
  async function download() {
    if (!language) return;
    const mine = epoch;
    waiting = new AbortController(); progress = 0; undone = "";
    try {
      await downloadDictionary(language, part => { if (mine === epoch) progress = part; }, waiting.signal);
      if (mine === epoch) await look();
    } catch (error) { if (mine === epoch) { undone = text(error); progress = null; } }
  }
  const personWidth = (table: FormTable) => 1 + Math.max(...table.tenses.flatMap(group => personRows(language ?? "", group).map(row => row.person.length)), 0);
  /** Whether there is more below what can be seen. */
  let below = $state(false);
  let box = $state<HTMLElement>();
  const measure = () => { below = Boolean(box && box.scrollHeight - box.clientHeight - box.scrollTop > 12); };
  $effect(() => {
    if (!box || typeof ResizeObserver !== "function") return;
    const sizes = new ResizeObserver(measure), content = new MutationObserver(measure);
    sizes.observe(box); content.observe(box, { childList: true, subtree: true, attributes: true, attributeFilter: ["open"] });
    return () => { sizes.disconnect(); content.disconnect(); };
  });
  /** A word of the popup itself. */
  function lookInside(event: MouseEvent) {
    const node = event.target instanceof Element ? event.target.closest<HTMLElement>("[data-inside]") : null;
    if (!node || !(window.getSelection()?.isCollapsed ?? true)) return;
    const next = { word: node.textContent!.trim(), language: node.dataset.inside! };
    if (next.word !== word || next.language !== language) trail = [...trail, next];
  }
  const back = () => { trail = trail.slice(0, -1); };
  const cells = (forms: string[][]) => forms[0] ?? [];
  const columns = (groups: FormGroup[]) => groups.some(group => group.singular.length || group.plural.length);
</script>

{#snippet forms(list: string[], table: FormTable)}{#each list as form, index}{#if index}{", "}{/if}<span class:met={table.met.includes(form)}>{@render words(form)}</span>{:else}<span class="none">–</span>{/each}{/snippet}
{#snippet words(text: string, code = language)}{#each pieces(text, code ?? "") as piece}{#if piece.word && code}<span class="inside" data-inside={code}>{piece.text}</span>{:else}{piece.text}{/if}{/each}{/snippet}
{#snippet marked(parts: string[], code = language)}{#each parts as part, index}{#if index % 2}<b>{@render words(part, code)}</b>{:else}{@render words(part, code)}{/if}{/each}{/snippet}

{#snippet meaning(sense: WordSense)}
  {@const at = senses.indexOf(sense)}
  <section>
    <h3>{@render words(sense.word)} <small>{[sense.kind.toLowerCase(), sense.gender].filter(Boolean).join(", ")}</small></h3>
    {#if sense.grammar}<p class="form">{sense.grammar}</p>{/if}
    <ol class:single={sense.meanings.length === 1}>{#each opened.includes(at) ? sense.meanings : sense.meanings.slice(0, MEANINGS) as text}<li>{@render words(text, "en")}</li>{/each}</ol>
    {#if sense.meanings.length > MEANINGS && !opened.includes(at)}<button type="button" class="lookup-link" aria-label={`More meanings of ${sense.word}`} onclick={() => { opened = [...opened, at]; }}>More</button>{/if}
  </section>
{/snippet}

{#snippet machine()}
      {#if translated}
        <section class:further={found && !foreign}>
          <p class="translation">{translated.text}</p>
          {#each translated.meanings ?? [] as group}<p class="class">{#if group.kind}<small>{group.kind}</small>{" "}{/if}{group.words.join(", ")}</p>{/each}
          <p class="credit">Machine translation by {service(translated)}</p>
        </section>
      {:else if asking}<p class="quiet">Translating…</p>
      {:else if refused}
        <p role="alert">{trouble(refused)}</p>
        {#if machineWords}<button type="button" class="lookup-button" onclick={() => void translateWord()}>Retry</button>{/if}
      {/if}
{/snippet}
{#snippet allowModel()}
  {#if ai}<p>Until you change this in Settings, selected words and their lines go to {modelProvider(ai)}{ai.use === "fallback" ? " if Google Translate fails" : ""} and may cost money.</p>
  <button type="button" class="lookup-button" onclick={() => { lyricsLookup.allowModel(ai, true); void look(); }}>Allow AI for selected lyrics</button>{/if}
{/snippet}
{#snippet songChoice()}
  {#if known.length}<label class="song-language"><span>{inner ? "Word is in" : "Lyrics are in"}</span><select aria-label={inner ? "Language of the word" : "Language of the lyrics"} value={language ?? ""} onchange={event => { const code = event.currentTarget.value; if (code && inner) trail = [...trail.slice(0, -1), { ...inner, language: code }]; else if (code) onLanguage(code); }}>
    {#if !language}<option value="">Choose…</option>{/if}
    {#if language && wordless}<option value={language}>{nameOf(language)}</option>{/if}
    {#each known as item (item.language)}<option value={item.language}>{item.name}</option>{/each}
  </select></label>{/if}
{/snippet}
{#snippet targetChoice(closeable: boolean)}
  <section><h3><small>Translate into</small></h3>
    <LanguageList value={target ?? ""} first={[main, last].filter((code): code is string => Boolean(code))} {closeable} onChange={code => onTarget?.(code)} onClose={() => { choosing = false; }} /></section>
{/snippet}

{#snippet body()}
  <!-- svelte-ignore a11y_click_events_have_key_events a11y_no_static_element_interactions -- words inside are an extra for a pointer; the buttons do the rest -->
  <div class="lookup-window" style:max-height={`${room}px`}>
  <div class="lookup" bind:this={box} onscroll={measure} onclick={lookInside} aria-live="polite" aria-busy={busy}>
    {#if request.kind === "phrase" && isPhone()}<div class="phrase-languages">{@render languageChoice()}</div>{/if}
    {#if choosing}
      {#if translate && onTarget}{@render targetChoice(true)}{/if}
      {@render songChoice()}
    {:else if request.kind === "phrase"}
      {#if !translationReady}
        <p>Configure lyric translation in Settings → Connections.</p>
        {#if openTranslationSettings}<button type="button" class="lookup-button" onclick={() => { openTranslationSettings(); onClose(); }}>Open settings</button>{/if}
      {:else if !target}{@render targetChoice(false)}
      {:else if translated}<p class="translation">{translated.text}</p>
        <p class="credit">{language ? `${nameOf(language)} to ${nameOf(translated.targetLanguage)}` : `To ${nameOf(translated.targetLanguage)}`} · Machine translation by {service(translated)}</p>
      {:else if !machineWords && ((!busy && !failure) || !lyricsLookup.allowsModel(ai))}{@render allowModel()}
      {:else if busy}<p class="quiet">Translating…</p>
      {:else if failure}<p role="alert">{failure}</p><button type="button" class="lookup-button" onclick={() => void look()}>Retry</button>
        {#if ai?.use === "fallback" && !lyricsLookup.allowsModel(ai)}{@render allowModel()}{/if}{/if}
    {:else}
      {#if inner && !isPhone()}<button type="button" class="lookup-link" onclick={back}>← Back</button>{/if}
      {#if foreign}{@render machine()}
      {:else if online && !target}<button type="button" class="lookup-link" onclick={() => { choosing = true; }}>Choose a language to translate into</button>{/if}
      {#if found}
        {#if foreign}<h3 class:further={translated || asking || refused}><small>In English</small></h3>{/if}
        {#each allSenses ? current : current.slice(0, SENSES) as sense}{@render meaning(sense)}{/each}
        {#if current.length > SENSES && !allSenses}<button type="button" class="lookup-link" onclick={() => { allSenses = true; }}>{current.length - SENSES} more</button>{/if}
        {#each unexplained as entry}<p class="form">{entry.word}: {entry.forms.join("; ") || `form of ${entry.base}`}</p>{/each}
        {#if !senses.length}<p class="quiet">The dictionary has this word but no meaning for it.</p>{/if}
        {#if old.length}<details><summary>Old words <small>{[...new Set(old.map(sense => sense.word))].join(", ")}</small></summary><div class="old">{#each old as sense}{@render meaning(sense)}{/each}</div></details>{/if}
        {#if found.examples.length}
          <details><summary>Examples</summary>
            <ul class="examples">{#each found.examples as example}<li>{@render marked(example.text)}{#if example.translation}<small>{@render marked(example.translation, "en")}</small>{/if}</li>{/each}</ul>
          </details>
        {/if}
        {#if found.tables.length}
          <details><summary>All forms</summary>
            {#each found.tables as table}
              {#if found.tables.length > 1}<h3>{table.word} <small>{table.kind.toLowerCase()}</small></h3>{/if}
              {#if table.tenses.length}<div class="tenses" style:--person={`${personWidth(table)}ch`}>
                {#each table.tenses as group}
                  <table class="persons"><caption>{group.name}</caption><tbody>{#each personRows(language ?? "", group) as row}<tr><th scope="row">{row.person}</th><td>{@render forms(row.forms, table)}</td></tr>{/each}</tbody></table>
                {/each}
              </div>{/if}
              {#if table.others.length}
                {@const named = table.others.some(group => group.name)}
                <table class="others">
                  {#if columns(table.others)}<thead><tr>{#if named}<td></td>{/if}<th scope="col">singular</th><th scope="col">plural</th></tr></thead>{/if}
                  <tbody>{#each table.others as group}<tr>{#if named}<th scope="row">{group.name}</th>{/if}
                    {#if group.singular.length || group.plural.length}<td>{@render forms(cells(group.singular), table)}</td><td>{@render forms(cells(group.plural), table)}</td>
                    {:else}<td colspan={columns(table.others) ? 2 : 1}>{@render forms(group.any, table)}</td>{/if}</tr>{/each}</tbody>
                </table>
              {/if}
            {/each}
          </details>
        {/if}
      {:else if failure}<p role="alert">{trouble(failure)}</p><button type="button" class="lookup-button" onclick={() => void look()}>Retry</button>
      {:else if busy && !asking}<p class="quiet">Looking up…</p>
      {:else if !busy && !language}<p class="quiet">Choose the language of the lyrics to see the entry of this word.</p>{@render songChoice()}
      {:else if !busy && !translated && !refused}
        {#if wordless}<p>There is no dictionary for {nameOf(language!)}.</p>
        {:else if translate || answer?.installed}<p>There is no entry for this word.</p>
        {:else}<p>The host has no {languageLabel} dictionary.</p>{/if}
      {/if}
      {#if !foreign}{@render machine()}{/if}
      {#if request.lineTranslation && !inner}<p class="this-line"><small>This line:</small> {request.lineTranslation}</p>{/if}
      {#if inner}{:else if told}
        <section class="further explained">
          <h3><small>In this line</small></h3>
          <p>{told.meaning}</p>
          {#if told.base || told.grammar}<p class="class">{#if told.base}<b>{told.base}</b>{/if}{told.base && told.grammar ? ", " : ""}{told.grammar}</p>{/if}
          {#if told.idiom}<p class="class"><small>Expression</small> {told.idiom}</p>{/if}
          <p class="credit">Explained by {told.model}</p>
        </section>
      {:else if explaining}<p class="quiet">Asking the model…</p>
      {:else if untold}<p role="alert">{untold}</p>{/if}
      {#if progress !== null}<p class="quiet">Downloading the {languageLabel} dictionary…</p><progress aria-label="Download" value={progress}></progress>
      {:else if offered}<p class="credit"><button type="button" class="lookup-link" onclick={() => void download()}>Download the {languageLabel} dictionary ({megabytes(offered.bytes ?? 0)}) for all forms and offline use</button></p>{/if}
      {#if undone}<p role="alert">{undone}</p>{/if}
      {@const second = online && target && !native && !busy && !translated && !asking && (!refused || !machineWords) && (machineWords || ai)}
      {#if found || second}<p class="credit">
        {#if found}<a href={found.page} target="_blank" rel="noreferrer">Wiktionary ↗︎</a>, <a href="https://creativecommons.org/licenses/by-sa/4.0/" target="_blank" rel="noreferrer">CC BY-SA 4.0</a>{/if}{#if found && second}{" · "}{/if}{#if second}
          {#if machineWords}<button type="button" class="lookup-link" onclick={() => void translateWord()}>Google Translate</button>
          {:else if ai}
            {inner ? "Sends this word" : "Sends this word and its line"} to {modelProvider(ai)}. This can cost money.
            <button type="button" class="lookup-link" onclick={() => void translateWord(ai!)}>Translate with AI</button>
          {/if}
        {/if}
      </p>{/if}
    {/if}
    {#if request.kind === "word" && !inner && !choosing && explain && !told && !explaining}<p class="credit">“Explain with AI” sends this word and nearby lines to your AI service and may cost money.</p>{/if}
    {#if below}<div class="below"><button type="button" aria-label="Show more" title="Show more" onclick={() => box?.scrollBy({ top: box.clientHeight * .8, behavior: "smooth" })}>⌄</button></div>{/if}
  </div>
  {#if request.kind === "word" && !inner && !choosing}
    {@const time = onSeek ? request.time : undefined}
    {@const explains = explain && !told && !explaining}
    {#if explains || time !== undefined}<div class="lookup-tools">
      {#if explains}<button type="button" class="lookup-button" title="Your AI model explains the word in this line. It gets the word, the line and the lines beside it." onclick={() => void explainHere()}>Explain with AI</button>{/if}
      {#if time !== undefined}<button type="button" class="lookup-button" onclick={() => { onSeek?.(time); onClose(); }}><MenuIcon name="play" />Play from this line</button>{/if}
    </div>{/if}
  {/if}
  </div>
{/snippet}
{#snippet languageChoice()}
  {@const from = language ? known.find(item => item.language === language)?.name ?? nameOf(language) : ""}
  {@const to = translate && !native ? target ? nameOf(target) : "…" : ""}
  {#if known.length || to}<button type="button" class="lookup-language" aria-label={`Languages: ${from || "not known"}${to && target ? ` to ${to}` : ""}`} title="Change the languages" aria-expanded={choosing} onclick={() => { choosing = !choosing; if (choosing) box?.scrollTo?.({ top: 0 }); }}>{from || "Language"}{#if to}{" → "}{to}{/if} <span aria-hidden="true">⌄</span></button>{/if}
{/snippet}

<svelte:window bind:innerHeight={viewportHeight} />
{#if isPhone()}
  <PhoneSheet label={request.kind === "word" ? "Dictionary" : "Translation"} {title} closeX footer={false} page={request.page} badge={request.kind === "word" ? languageChoice : undefined} onBack={inner ? back : undefined} {onClose}>{@render body()}</PhoneSheet>
{:else}
  <ActionMenu class="lookup-menu" label={request.kind === "word" ? "Dictionary" : "Translation"} {title} closeLabel="Close" anchorRect={request.rect} anchorAlign="start" page={request.page} badge={languageChoice} {playerHeight} {onClose}>{@render body()}</ActionMenu>
{/if}

<style>
  :global(.action-menu.lookup-menu) { width: min(400px, calc(100vw - 16px)); }
  :global(.action-menu.lookup-menu .action-menu-heading) { display: flex; flex-wrap: wrap; align-items: baseline; gap: 0 12px; }
  :global(.action-menu.lookup-menu .action-menu-heading strong) { font-size: 17px; color: var(--context-menu-text, var(--text)); user-select: text; }
  .lookup { --language-list: 160px; display: grid; grid-template-columns: minmax(0, 1fr); gap: 10px; padding: 2px 8px 8px; overflow-y: auto; overscroll-behavior: contain; font-size: 14px; line-height: 1.45; user-select: text; overflow-wrap: anywhere; }
  .lookup p, .lookup h3, .lookup ol, .lookup ul { margin: 0; }
  .lookup h3 { font-size: 14px; font-weight: 650; }
  .lookup h3 small, .form, .quiet, .credit { color: var(--context-menu-muted, var(--muted)); font-weight: 400; font-size: 13px; }
  .lookup summary small { color: var(--context-menu-muted, var(--muted)); font-weight: 400; font-size: 13px; }
  .old { display: grid; gap: 10px; padding-bottom: 10px; }
  .lookup ol { padding-inline-start: 22px; }
  .lookup ol.single { padding-inline-start: 0; list-style: none; }
  .translation { font-size: 16px; white-space: pre-line; }
  .further { border-top: 1px solid var(--context-menu-border, var(--line)); padding-top: 8px; }
  .class small, .this-line small { color: var(--context-menu-muted, var(--muted)); font-size: 13px; }
  .credit .lookup-link { display: inline; min-height: 0; padding: 0; font: inherit; text-align: start; white-space: normal; text-decoration: underline; }
  .lookup details { border-top: 1px solid var(--context-menu-border, var(--line)); }
  .lookup summary { display: flex; align-items: center; gap: 8px; min-height: 36px; cursor: pointer; font-weight: 600; }
  .lookup summary::before { content: "›"; transition: rotate 120ms; }
  .lookup details[open] > summary::before { rotate: 90deg; }
  .examples { padding: 0 0 8px; list-style: none; display: grid; gap: 8px; }
  .examples small { display: block; color: var(--context-menu-muted, var(--muted)); font-size: 13px; }
  .tenses { display: grid; grid-template-columns: repeat(auto-fill, minmax(150px, 1fr)); gap: 12px 16px; margin-bottom: 12px; }
  .lookup table { border-collapse: collapse; width: 100%; font-size: 13px; align-self: start; white-space: normal; }
  .lookup thead, .lookup tbody tr { position: static; height: auto; border: 0; background: none; cursor: auto; }
  .lookup caption { text-align: start; font-weight: 600; padding-bottom: 2px; }
  .lookup th, .lookup td { height: auto; padding: 2px 8px 2px 0; border: 0; color: inherit; font-size: 13px; text-align: start; vertical-align: top; white-space: normal; }
  .lookup th { color: var(--context-menu-muted, var(--muted)); font-weight: 400; }
  /* Lies over the last lines while there is more under them. */
  .below { position: sticky; bottom: -8px; z-index: 1; height: 44px; margin: -54px 0 -8px; pointer-events: none; display: grid; place-items: end center; background: linear-gradient(transparent, var(--surface) 75%); }
  .lookup .below button { width: 64px; min-width: 0; height: 32px; min-height: 0; margin: 0; padding: 0 0 8px; pointer-events: auto; background: transparent; border: 0; box-shadow: none; color: var(--accent); font-size: 22px; line-height: 1; }
  /* The same in every tense, so that the forms stand under each other. */
  .persons th { width: var(--person); }
  .others { margin-bottom: 8px; }
  .met { font-weight: 700; color: var(--accent); }
  .inside { border-radius: 3px; }
  @media (hover: hover) { .inside:hover { background: color-mix(in srgb, var(--accent) 22%, transparent); cursor: help; } }
  .none { color: var(--context-menu-muted, var(--muted)); }
  /* The actions stay in view below what scrolls. */
  .lookup-window { display: grid; grid-template: minmax(0, 1fr) auto / minmax(0, 1fr); }
  .lookup-tools { display: flex; gap: 8px; padding: 8px; }
  .lookup-tools .lookup-button { display: inline-flex; align-items: center; gap: 6px; width: auto; margin: 0; padding: 4px 10px; font-size: 13px; white-space: nowrap; }
  .lookup-tools :global(svg) { width: 14px; height: 14px; flex: none; }
  .lookup-language { flex: none; width: auto; min-width: 0; margin: 0; padding: 2px 0; background: transparent; border: 0; box-shadow: none; color: var(--context-menu-muted, var(--muted)); font-size: 13px; font-weight: 400; white-space: nowrap; }
  :global(:is(.app-shell, .party-guest).phone .phone-actions.phone-sheet :is(.phone-sheet-title, .phrase-languages) button.lookup-language) { width: auto; font-size: 13px; }
  :global(:is(.app-shell, .party-guest).phone .phone-actions.phone-sheet .lookup .song-language select) { width: auto; margin: 0; }
  /* Its text stands at the top, as close to the title as the text of a single word; below it the button reaches under what follows, to be large enough for a finger. */
  .phrase-languages { margin-bottom: -22px; }
  :global(:is(.app-shell, .party-guest).phone .phone-actions.phone-sheet:has(.phrase-languages) .phone-sheet-title) { margin-bottom: 0; padding-bottom: 0; }
  /* The words are marked in the lyrics too, which must stay in view: the title of a long selection is cut. */
  :global(:is(.app-shell, .party-guest).phone .phone-actions.phone-sheet:has(.phrase-languages) .phone-sheet-title h2) { display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 3; line-clamp: 3; margin: 0; overflow: hidden; }
  @media (max-height: 500px) { :global(:is(.app-shell, .party-guest).phone .phone-actions.phone-sheet:has(.phrase-languages) .phone-sheet-title h2) { -webkit-line-clamp: 2; line-clamp: 2; } }
  :global(:is(.app-shell, .party-guest).phone .phone-actions.phone-sheet .lookup .phrase-languages button.lookup-language) { display: block; min-height: 44px; margin: 0; padding: 0; line-height: 1.45; text-align: start; vertical-align: top; }
  .lookup .song-language { display: flex; flex-direction: row; justify-content: flex-start; margin: 0; align-items: center; gap: 10px; font-size: 13px; }
  .song-language select { width: auto; margin: 0; }
  .lookup-button { max-width: 100%; white-space: normal; overflow-wrap: anywhere; justify-self: start; }
  .lookup-link { justify-self: start; padding: 4px 0; background: transparent; border: 0; color: var(--accent); }
  .lookup progress { width: 100%; accent-color: var(--accent); }
  .credit a { color: inherit; }
  @media (max-width: PHONE_MAX_WIDTH) {
    .lookup { padding: 0 11px 8px; font-size: 15px; }
    .lookup summary { min-height: 44px; }
    :global(.phone-sheet) .lookup > * .lookup-link, :global(.phone-sheet) .lookup > .lookup-link { width: auto; }
    .lookup-tools { padding: 8px 3px 0; }
    :global(.phone-sheet) .lookup-tools .lookup-button { width: auto; margin: 0; padding: 4px 9px; }
    .lookup { --language-list: 128px; }
  }
  @media (max-width: 340px) {
    .lookup-tools { gap: 6px; }
    :global(.phone-sheet) .lookup-tools .lookup-button { padding: 4px 5px; gap: 4px; }
  }
</style>
