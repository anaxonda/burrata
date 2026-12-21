<script lang="ts">
  let { texts, useText }: { texts?: string[]; useText: (text: string) => void } = $props();
</script>

{#if texts?.length}
  <details>
    <summary>Saved sync versions ({texts.length})</summary>
    <p>Copy the parts you want to keep, or replace your draft and edit it before saving. Saved versions remain available.</p>
    {#each texts as text}
      <pre>{text}</pre>
      <button type="button" onclick={() => useText(text)}>Use this version</button>
    {/each}
  </details>
{/if}

<style>
  details { font-size: 13px }
  pre { white-space: pre-wrap; overflow-wrap: anywhere; max-height: 12rem; overflow: auto; font: inherit; user-select: text }
</style>
