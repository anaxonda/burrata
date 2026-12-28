<script module lang="ts">
  import type { MenuAnchorRect } from "./lib/menu-geometry";
  export type LookupRequest = { rect: MenuAnchorRect } & (
    | { kind: "word"; word: string; longer: string[]; startsLine: boolean; /** Seconds of a line that can be played from. */ time?: number }
    | { kind: "phrase"; text: string; context: string });
</script>
<script lang="ts">
  /** What a word of the lyrics means, or the translation of some words: a popover on wide screens, a bottom sheet on phones. */
  import { onDestroy, untrack } from "svelte";
  import ActionMenu from "./ActionMenu.svelte";
  import PhoneSheet from "./PhoneSheet.svelte";
  import { cleanErrorText } from "./lib/not-shared";
  import { isPhone } from "./lib/phone.svelte";
  import { downloadDictionary, listDictionaries, lookupWord, megabytes, translatePhrase, type DictionaryListing, type FormGroup, type FormTable, type WordAnswer } from "./lib/dictionaries";
  import { personRows } from "./lib/word-forms";
  let { request, language, onLanguage, manage = false, playerHeight = 0, translationReady = false, openTranslationSettings, onSeek, onClose }: {
    request: LookupRequest;
    /** Of the word; null when the song did not tell. */
    language: string | null; onLanguage: (language: string) => void;
    /** May download dictionaries to the host. */
    manage?: boolean; playerHeight?: number; translationReady?: boolean; openTranslationSettings?: () => void;
    onSeek?: (seconds: number) => void; onClose: () => void;
  } = $props();
  let known = $state<DictionaryListing[]>([]);
  let answer = $state<WordAnswer | null>(null);
  let translated = $state("");
  let failure = $state("");
  let busy = $state(false);
  let progress = $state<number | null>(null);
  let allMeanings = $state(false);
  let epoch = 0;
  let waiting: AbortController | null = null;
  onDestroy(() => { epoch++; waiting?.abort(); });
  const MEANINGS = 5, SENSES = 4;
  const found = $derived(answer?.found ?? null);
  const languageLabel = $derived(known.find(item => item.language === language)?.name ?? answer?.name ?? "");
  const title = $derived(request.kind === "phrase" ? request.text : found?.word ?? request.word);
  const more = $derived(Boolean(found && (found.senses.length > SENSES || found.senses.some(sense => sense.meanings.length > MEANINGS))));
  const text = (error: unknown) => cleanErrorText(error instanceof Error ? error.message : String(error));

  if (untrack(() => request.kind) === "word") void listDictionaries().then(list => { known = list; }, () => { /* the lookup says what is wrong */ });
  async function look() {
    const mine = ++epoch;
    waiting?.abort(); progress = null; failure = ""; allMeanings = false;
    try {
      if (request.kind === "phrase") {
        if (!translationReady) return;
        busy = true;
        const result = await translatePhrase(request.text, request.context);
        if (mine === epoch) translated = result.text;
      } else if (language) {
        busy = true;
        const result = await lookupWord(language, request.word, request.longer, request.startsLine);
        if (mine === epoch) answer = result;
      }
    } catch (error) { if (mine === epoch) { failure = text(error); answer = null; } }
    finally { if (mine === epoch) busy = false; }
  }
  $effect(() => { void language; void request; untrack(() => void look()); });
  async function download() {
    if (!language) return;
    const mine = epoch;
    waiting = new AbortController(); progress = 0; failure = "";
    try {
      await downloadDictionary(language, part => { if (mine === epoch) progress = part; }, waiting.signal);
      if (mine === epoch) await look();
    } catch (error) { if (mine === epoch) { failure = text(error); progress = null; } }
  }
  const cells = (forms: string[][]) => forms[0] ?? [];
  const columns = (groups: FormGroup[]) => groups.some(group => group.singular.length || group.plural.length);
</script>

{#snippet forms(list: string[], table: FormTable)}{#each list as form, index}{#if index}{", "}{/if}<span class:met={table.met.includes(form)}>{form}</span>{:else}<span class="none">–</span>{/each}{/snippet}
{#snippet marked(parts: string[])}{#each parts as part, index}{#if index % 2}<b>{part}</b>{:else}{part}{/if}{/each}{/snippet}

{#snippet body()}
  <div class="lookup" aria-live="polite" aria-busy={busy}>
    {#if request.kind === "phrase"}
      {#if !translationReady}
        <p>Configure lyric translation in Settings → Connections.</p>
        {#if openTranslationSettings}<button type="button" class="lookup-button" onclick={() => { openTranslationSettings(); onClose(); }}>Open settings</button>{/if}
      {:else if translated}<p class="translation">{translated}</p>
      {:else if busy}<p class="quiet">Translating…</p>
      {:else if failure}<p role="alert">{failure}</p><button type="button" class="lookup-button" onclick={() => void look()}>Retry</button>{/if}
    {:else}
      {#if found}
        {#each found.entries.filter(entry => entry.base) as entry}
          <p class="form">{#if entry.word !== found.word}<b>{entry.word}</b>{" "}{/if}{entry.kind.toLowerCase()}, {entry.forms.length ? entry.forms.join("; ") : `form of ${entry.base}`}</p>
        {/each}
        {#each allMeanings ? found.senses : found.senses.slice(0, SENSES) as sense}
          <section>
            <h3>{sense.word} <small>{[sense.kind.toLowerCase(), sense.gender].filter(Boolean).join(", ")}</small></h3>
            <ol class:single={sense.meanings.length === 1}>{#each allMeanings ? sense.meanings : sense.meanings.slice(0, MEANINGS) as meaning}<li>{meaning}</li>{/each}</ol>
          </section>
        {:else}<p class="quiet">The dictionary has this word but no meaning for it.</p>{/each}
        {#if more && !allMeanings}<button type="button" class="lookup-link" onclick={() => { allMeanings = true; }}>Show all meanings</button>{/if}
        {#if found.examples.length}
          <details><summary>Examples</summary>
            <ul class="examples">{#each found.examples as example}<li>{@render marked(example.text)}{#if example.translation}<small>{@render marked(example.translation)}</small>{/if}</li>{/each}</ul>
          </details>
        {/if}
        {#if found.tables.length}
          <details><summary>All forms</summary>
            {#each found.tables as table}
              {#if found.tables.length > 1}<h3>{table.word} <small>{table.kind.toLowerCase()}</small></h3>{/if}
              {#if table.tenses.length}<div class="tenses">
                {#each table.tenses as group}
                  <table><caption>{group.name}</caption><tbody>{#each personRows(language ?? "", group) as row}<tr><th scope="row">{row.person}</th><td>{@render forms(row.forms, table)}</td></tr>{/each}</tbody></table>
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
      {:else if failure}<p role="alert">{failure}</p><button type="button" class="lookup-button" onclick={() => void (answer && !answer.installed ? download() : look())}>Retry</button>
      {:else if progress !== null}<p class="quiet">Downloading the {languageLabel} dictionary…</p><progress aria-label="Download" value={progress}></progress>
      {:else if answer && !answer.installed}
        {#if manage}<p>The {languageLabel} dictionary is not installed yet.</p><button type="button" class="lookup-button" onclick={() => void download()}>Download ({megabytes(answer.bytes ?? 0)})</button>
        {:else}<p>The host has no {languageLabel} dictionary.</p>{/if}
      {:else if busy}<p class="quiet">Looking up…</p>
      {:else if answer}<p>The {languageLabel} dictionary does not have this word.</p>
      {:else if !language}<p>Choose the language of the lyrics.</p>{/if}
      <div class="lookup-tools">
        <select aria-label="Language of the lyrics" value={language ?? ""} onchange={event => { if (event.currentTarget.value) onLanguage(event.currentTarget.value); }}>
          {#if !language}<option value="">Language…</option>{/if}
          {#each known as item (item.language)}<option value={item.language}>{item.name}</option>{/each}
        </select>
        {#if onSeek && request.time !== undefined}{@const time = request.time}<button type="button" class="lookup-button" onclick={() => { onSeek(time); onClose(); }}>Play from this line</button>{/if}
      </div>
      {#if found}<p class="credit"><a href={found.page} target="_blank" rel="noreferrer">Wiktionary ↗︎</a>, <a href="https://creativecommons.org/licenses/by-sa/4.0/" target="_blank" rel="noreferrer">CC BY-SA 4.0</a></p>{/if}
    {/if}
  </div>
{/snippet}

{#if isPhone()}
  <PhoneSheet label={request.kind === "word" ? "Dictionary" : "Translation"} {title} closeX footer={false} {onClose}>{@render body()}</PhoneSheet>
{:else}
  <ActionMenu class="lookup-menu" label={request.kind === "word" ? "Dictionary" : "Translation"} {title} closeLabel="Close" anchorRect={request.rect} anchorAlign="start" {playerHeight} {onClose}>{@render body()}</ActionMenu>
{/if}

<style>
  /* Low enough to leave the line it is about in view. */
  :global(.action-menu.lookup-menu) { width: min(400px, calc(100vw - 16px)); max-height: min(400px, calc(100dvh - var(--menu-player-height, 90px) - 16px)) !important; }
  :global(.action-menu.lookup-menu .action-menu-heading strong) { font-size: 17px; color: var(--context-menu-text, var(--text)); user-select: text; }
  .lookup { display: grid; grid-template-columns: minmax(0, 1fr); gap: 10px; padding: 2px 8px 8px; font-size: 14px; line-height: 1.45; user-select: text; overflow-wrap: anywhere; }
  .lookup p, .lookup h3, .lookup ol, .lookup ul { margin: 0; }
  .lookup h3 { font-size: 14px; font-weight: 650; }
  .lookup h3 small, .form, .quiet, .credit { color: var(--context-menu-muted, var(--muted)); font-weight: 400; font-size: 13px; }
  .form b { color: var(--text); font-weight: 600; }
  .lookup ol { padding-inline-start: 22px; }
  .lookup ol.single { padding-inline-start: 0; list-style: none; }
  .translation { font-size: 16px; white-space: pre-line; }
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
  .others { margin-bottom: 8px; }
  .met { font-weight: 700; color: var(--accent); }
  .none { color: var(--context-menu-muted, var(--muted)); }
  .lookup-tools { display: flex; flex-wrap: wrap; gap: 8px; }
  .lookup-tools select { flex: 1 1 130px; min-width: 0; width: auto; }
  .lookup-button { justify-self: start; }
  .lookup-link { justify-self: start; padding: 4px 0; background: transparent; border: 0; color: var(--accent); }
  .lookup progress { width: 100%; accent-color: var(--accent); }
  .credit a { color: inherit; }
  @media (max-width: PHONE_MAX_WIDTH) {
    .lookup { padding: 0 11px 8px; font-size: 15px; }
    .lookup summary { min-height: 44px; }
    :global(.phone-sheet .lookup-tools) .lookup-button, .lookup-tools select { width: auto; margin: 0; }
  }
</style>
