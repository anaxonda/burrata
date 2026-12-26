<script lang="ts">
  import type { PlaylistOrigin } from "./lib/playlist-origin";
  let { origin, onOpen }: { origin: PlaylistOrigin; onOpen?: () => void } = $props();
  const full = $derived(`From: ${origin.name}${origin.service ? ` · ${origin.service}` : ""}`);
</script>

{#snippet text()}<span class="origin-name">From: {origin.name}</span>{#if origin.service}<span class="origin-service">&nbsp;· {origin.service}</span>{/if}{/snippet}
{#if onOpen}<button type="button" class="playlist-origin entity-link" title={full} onclick={onOpen}>{@render text()}</button>
{:else}<p class="playlist-origin" title={full}>{@render text()}</p>{/if}

<style>
  /* One line: a long playlist name is cut, the service stays readable. */
  .playlist-origin { display: flex; align-items: center; width: fit-content; max-width: 100%; min-width: 0; min-height: 28px; margin: 0; padding: 0; border: 0; background: transparent; box-shadow: none; color: var(--muted); font: inherit; font-size: 13px; line-height: 1.3; text-align: left; white-space: nowrap; }
  .origin-name { min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  .origin-service { flex: none; }
</style>
