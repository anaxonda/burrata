<script lang="ts">
  import SettingChoice from "./SettingChoice.svelte";
  import SettingRow from "./SettingRow.svelte";
  import { onDestroy } from "svelte";
  import { cleanErrorText } from "./lib/not-shared";
  import { lyricsLookup, modelProvider, type PhraseModel } from "./lib/lyrics-lookup.svelte";
  import { downloadDictionary, listDictionaries, megabytes, removeDictionary, type DictionaryListing } from "./lib/dictionaries";
  /** `manage`: this client may add and remove dictionaries of the host. */
  /** `ai`: the AI model that the translation connection of the host uses; null without one. */
  let { manage = false, ai = null }: { manage?: boolean; ai?: PhraseModel | null } = $props();
  let list = $state<DictionaryListing[]>([]);
  let chosen = $state("");
  let busy = $state("");
  let progress = $state<number | null>(null);
  let failure = $state("");
  const ending = new AbortController();
  onDestroy(() => ending.abort());
  const missing = $derived(list.filter(item => !item.installed));
  const installed = $derived(list.filter(item => item.installed));
  async function refresh() { list = await listDictionaries(); if (!missing.some(item => item.language === chosen)) chosen = missing[0]?.language ?? ""; }
  async function run(language: string, action: () => Promise<unknown>) {
    busy = language; failure = "";
    try { await action(); if (!ending.signal.aborted) await refresh(); }
    catch (error) { failure = cleanErrorText(error instanceof Error ? error.message : String(error)); }
    finally { busy = ""; progress = null; }
  }
  $effect(() => { if (lyricsLookup.on && manage) void refresh().catch(error => { failure = cleanErrorText(String(error)); }); });
</script>

<SettingRow label="Look up words in lyrics" hint={manage ? "Some words are looked up online even with a dictionary installed." : "If the host’s dictionary has no entry, the server sends the word to Wiktionary."} infoLabel="About looking up words in lyrics" info="Meanings of a word come from a dictionary on the host, or else from Wiktionary online. They are in English. If you use a free lyrics translation service, a word that neither has goes to it. When you translate into another language than English, every word you look up goes to it, also when its dictionary is installed. Words you select together are translated with your lyrics translation connection; an AI model gets them with their lines, and only after you allow it. It is never sent which song it is. Each dictionary is a separate download (1 to 39 MB) that adds all forms of a word and finds meanings without a connection. It is kept until you remove it. Dictionary texts are from Wiktionary, CC BY-SA 4.0.">
  <input type="checkbox" id="lyrics-lookup-setting" aria-label="Look up words in lyrics" checked={lyricsLookup.on} onchange={event => lyricsLookup.set(event.currentTarget.checked)} />
</SettingRow>
{#if ai}
  <SettingRow indent label="Translate selected lyrics with AI" hint={`${ai.use === "fallback" ? "Only when Google Translate fails. " : ""}Sends the words you select and their lines to ${modelProvider(ai)}. This can cost money.`}>
    <input type="checkbox" id="lyrics-ai-setting" aria-label="Translate selected lyrics with AI" checked={lyricsLookup.allowsModel(ai)} onchange={event => lyricsLookup.allowModel(ai, event.currentTarget.checked)} />
  </SettingRow>
{/if}
{#if lyricsLookup.on}
  <SettingRow indent wrap={false} label="Click or tap in lyrics" hint={lyricsLookup.click === "jump" ? "Press and hold a word to look it up." : "Press and hold a word to jump to its line."}>
    <SettingChoice label="Click or tap in lyrics" value={lyricsLookup.click} id="lyrics-click-setting" options={[{ value: "jump", label: "Jump to that position" }, { value: "word", label: "Look up the word" }]} onchange={value => lyricsLookup.setClick(value === "word" ? "word" : "jump")} />
  </SettingRow>
{/if}
{#if lyricsLookup.on && manage}
  {#each installed as item (item.language)}
    <SettingRow indent wrap={false} label={`${item.name} dictionary`} hint={megabytes(item.bytes)}>
      <button type="button" disabled={Boolean(busy)} aria-label={`Remove the ${item.name} dictionary`} onclick={() => void run(item.language, () => removeDictionary(item.language))}>{busy === item.language ? "Removing…" : "Remove"}</button>
    </SettingRow>
  {/each}
  {#if missing.length}
    <SettingRow indent wide wrap={false} label="Add a dictionary" hint={progress === null ? "" : `Downloading… ${Math.round(progress * 100)}%`}>
      <span class="add-dictionary">
        <select aria-label="Dictionary to download" bind:value={chosen} disabled={Boolean(busy)}>{#each missing as item (item.language)}<option value={item.language}>{item.name} ({megabytes(item.bytes)})</option>{/each}</select>
        <button type="button" disabled={!chosen || Boolean(busy)} onclick={() => void run(`+${chosen}`, () => { progress = 0; return downloadDictionary(chosen, part => { progress = part; }, ending.signal); })}>Download</button>
      </span>
    </SettingRow>
  {/if}
  {#if failure}<p class="lookup-failure" role="alert">{failure}</p>{/if}
{/if}

<style>
  .add-dictionary { display: flex; align-items: center; gap: 8px; }
  .add-dictionary select { flex: 0 1 auto; width: auto; min-width: 0; margin: 0; }
  .lookup-failure { margin: 4px 0; color: var(--danger, #e79a93); font-size: 13px; }
</style>
