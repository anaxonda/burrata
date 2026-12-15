<script lang="ts">
  let { name, bannerName = null }: { name: string; bannerName?: string | null } = $props();
  // Only suppress the same identity. Labels such as Album or Library still give
  // context when the banner names an individual release or artist.
  const repeated = $derived(Boolean(bannerName?.trim()) && name.trim() === bannerName?.trim());
</script>

<div class:sr-only={repeated}>
  {#if !repeated}<div class="eyebrow">DISCOVER · AUDITION · COLLECT</div>{/if}
  <h1>{name}</h1>
</div>
