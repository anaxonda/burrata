<script lang="ts">
  // SVG, not text: iOS draws ⏮︎ ⏭︎ as coloured emoji tiles and ⤨ far smaller than its neighbours.
  let { name }: { name: "previous" | "next" | "shuffle" | "play" | "pause" } = $props();
</script>

<svg aria-hidden="true" width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
  {#if name === "previous"}<path d="M6 5v14"/><path d="M19 5 9 12l10 7z" fill="currentColor"/>
  {:else if name === "next"}<path d="M18 5v14"/><path d="M5 5l10 7-10 7z" fill="currentColor"/>
  {:else if name === "play"}<path d="M7 5v14l12-7z" fill="currentColor"/>
  {:else if name === "pause"}<path d="M8 5v14M16 5v14" stroke-width="3.2"/>
  {:else}<path d="M3 6h3c5 0 7 12 12 12h3M3 18h3c5 0 7-12 12-12h3M18 3l3 3-3 3M18 15l3 3-3 3"/>{/if}
</svg>
