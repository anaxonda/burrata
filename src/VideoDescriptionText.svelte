<script lang="ts">
  let { text }: { text: string } = $props();

  // Render provider text literally. Only absolute HTTP(S) URLs become links.
  const parts = $derived(text.split(/(https?:\/\/[^\s<>"']+)/iu));

  function externalUrl(value: string): string | undefined {
    if (!/^https?:\/\//i.test(value)) return undefined;
    try {
      const url = new URL(value);
      return url.host && !url.username && !url.password ? url.href : undefined;
    } catch {
      return undefined;
    }
  }
</script>

<p class="video-description-text">{#each parts as part, index (index)}{@const href = index % 2 ? externalUrl(part) : undefined}{#if href}<a {href} target="_blank" rel="noopener noreferrer">{part}</a>{:else}{part}{/if}{/each}</p>

<style>
  p { margin: 0; white-space: pre-wrap; overflow-wrap: anywhere; }
  a { color: var(--accent); text-decoration: underline; }
</style>
