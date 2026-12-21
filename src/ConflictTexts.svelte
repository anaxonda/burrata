<script lang="ts">
  import { call } from "./lib/api";

  let { domain, recordId, count = 0, useText }: {
    domain: "note" | "bookmark";
    recordId: string;
    count?: number;
    useText: (text: string) => void;
  } = $props();
  let open = $state(false);
  let index = $state(0);
  let page = $derived(open && count ? call<{ text: string | null }>("notes_get", {
    args: { conflictDomain: domain, recordId, versionIndex: index },
  }) : null);
  $effect(() => {
    recordId;
    index = 0;
    open = false;
  });
</script>

{#if count}
  <details bind:open>
    <summary>Saved sync versions ({count})</summary>
    {#if page}
      <p>Copy the parts you want to keep, or replace your draft and edit it before saving. Saved versions remain available.</p>
      <button type="button" disabled={index === 0} onclick={() => index--}>Previous</button>
      {index + 1} of {count}
      <button type="button" class="next" disabled={index + 1 >= count} onclick={() => index++}>Next</button>
      {#await page}
        <p>Loading version…</p>
      {:then result}
        {@const text = result.text}
        {#if typeof text === "string"}
          <pre>{text}</pre>
          <button type="button" class="use" onclick={() => useText(text)}>Use this version</button>
        {:else}
          <p>Version unavailable. Reopen the editor to refresh.</p>
        {/if}
      {:catch}
        <p>Could not load this version. Close and reopen saved versions to retry.</p>
      {/await}
    {/if}
  </details>
{/if}

<style>
  details { font-size: 13px }
  pre { white-space: pre-wrap; overflow-wrap: anywhere; max-height: 12rem; overflow: auto; font: inherit; user-select: text }
</style>
