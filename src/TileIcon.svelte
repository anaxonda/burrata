<script lang="ts">
  /** A tile icon drawn as an SVG, so it is centred and never clipped whatever font the system falls back to. */
  let { glyph, size = "1.15em" }: { glyph: string; size?: string } = $props();
  const mark = $derived(glyph.replace("\ufe0e", "").trim());
  const kind = $derived(mark === "♥" ? "heart" : mark === "◷" ? "history" : mark === "▤" ? "list" : "");
</script>
{#if kind}
  <svg class="tile-icon" viewBox="0 0 24 24" width={size} height={size} aria-hidden="true" focusable="false" fill="currentColor" stroke="none">
    {#if kind === "heart"}<path d="M12 21.2l-1.4-1.27C5.4 15.24 2 12.17 2 8.4 2 5.3 4.42 3 7.5 3c1.74 0 3.41.81 4.5 2.09A6.04 6.04 0 0 1 16.5 3C19.58 3 22 5.3 22 8.4c0 3.77-3.4 6.84-8.6 11.53L12 21.2z"/>
    {:else if kind === "history"}<path d="M12 3a9 9 0 1 0 9 9h-2a7 7 0 1 1-2.05-4.95L14 10h7V3l-2.64 2.64A8.96 8.96 0 0 0 12 3zm-1 5v5l4.25 2.52.75-1.23-3.5-2.08V8H11z"/>
    {:else}<path d="M4 5h16v2H4V5zm0 6h16v2H4v-2zm0 6h10v2H4v-2z"/>{/if}
  </svg><span class="tile-glyph-text">{glyph}</span>
{:else}{glyph}{/if}
<style>.tile-icon { display: block; flex: none; margin: auto; } .tile-glyph-text { position: absolute; width: 0; height: 0; overflow: hidden; }</style>
