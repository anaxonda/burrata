<script lang="ts">
  import type { createAlbumDownloadOwnership } from "./lib/album-download-ownership.svelte";

  let { ownership }: { ownership: ReturnType<typeof createAlbumDownloadOwnership> } = $props();
</script>

{#if ownership.skip || ownership.error}
  <div class="banner notice">
    <span role="status">{ownership.error || `Skipping ${ownership.skip?.count} you already own`}</span>
    {#if ownership.skip}
      <button type="button" disabled={ownership.busy} onclick={ownership.skip.download}>Download anyway</button>
    {/if}
    <button class="notification-close" type="button" aria-label="Dismiss album ownership notice" onclick={ownership.dismiss}>×</button>
  </div>
{/if}
