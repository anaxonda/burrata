<script lang="ts">
  import SettingRow from "./SettingRow.svelte";
  import { onDestroy } from "svelte";
  import { cleanErrorText } from "./lib/not-shared";
  import { lyricsLookup } from "./lib/lyrics-lookup.svelte";
  import { downloadDictionary, listDictionaries, megabytes, removeDictionary, type DictionaryListing } from "./lib/dictionaries";
  /** `manage`: this client may add and remove dictionaries of the host. */
  let { manage = false }: { manage?: boolean } = $props();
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

<SettingRow label="Look up words in lyrics" hint="Click or tap a word in the lyrics to see what it means." infoLabel="About looking up words in lyrics" info="Shows the meaning, grammar and forms of a word from an offline dictionary, in English. Select several words to translate them with your lyrics translation connection. Each language is a separate download (1 to 39 MB) that is kept until you remove it; looking up a word sends nothing. To play from a line, click beside its words. The dictionaries are made from Wiktionary, CC BY-SA 4.0.">
  <input type="checkbox" id="lyrics-lookup-setting" aria-label="Look up words in lyrics" checked={lyricsLookup.on} onchange={event => lyricsLookup.set(event.currentTarget.checked)} />
</SettingRow>
{#if lyricsLookup.on && manage}
  {#each installed as item (item.language)}
    <SettingRow indent wrap={false} label={`${item.name} dictionary`} hint={megabytes(item.bytes)}>
      <button type="button" disabled={Boolean(busy)} aria-label={`Remove the ${item.name} dictionary`} onclick={() => void run(item.language, () => removeDictionary(item.language))}>{busy === item.language ? "Removing…" : "Remove"}</button>
    </SettingRow>
  {/each}
  {#if missing.length}
    <SettingRow indent wrap={false} label="Add a dictionary" hint={progress === null ? "" : `Downloading… ${Math.round(progress * 100)}%`}>
      <span class="add-dictionary">
        <select aria-label="Dictionary to download" bind:value={chosen} disabled={Boolean(busy)}>{#each missing as item (item.language)}<option value={item.language}>{item.name} ({megabytes(item.bytes)})</option>{/each}</select>
        <button type="button" disabled={!chosen || Boolean(busy)} onclick={() => void run(`+${chosen}`, () => { progress = 0; return downloadDictionary(chosen, part => { progress = part; }, ending.signal); })}>Download</button>
      </span>
    </SettingRow>
  {/if}
  {#if failure}<p class="lookup-failure" role="alert">{failure}</p>{/if}
{/if}

<style>
  .add-dictionary { display: flex; flex-wrap: wrap; gap: 8px; justify-content: flex-end; }
  .add-dictionary select { flex: 1 1 150px; min-width: 0; }
  .lookup-failure { margin: 4px 0; color: var(--danger, #e79a93); font-size: 13px; }
</style>
