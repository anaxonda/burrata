<script lang="ts">
  import type { Snippet } from "svelte";
  import { collectionPlay } from "./lib/collection-play.svelte";
  import { isPhone } from "./lib/phone.svelte";

  let { name, disabled = false, busy = false, playTitle, onPlay, onShuffle, class: className = "", children }: {
    name: string; disabled?: boolean; busy?: boolean; playTitle?: string; class?: string;
    onPlay: () => void; onShuffle: () => void; children?: Snippet;
  } = $props();
  let row = $state<HTMLElement | null>(null);
  let visible = $state(true);
  const owner = Symbol("collection-actions");

  // The row scrolls away with the page header. While it is out of view the top bar offers Play.
  $effect(() => {
    if (!row || typeof IntersectionObserver === "undefined") return;
    const observer = new IntersectionObserver(entries => { const last = entries[entries.length - 1]; if (last) visible = last.isIntersecting; });
    observer.observe(row);
    return () => observer.disconnect();
  });
  $effect(() => {
    // On a phone the header Play button is never pinned into the top bar: it scrolls away with the header.
    if (visible || isPhone()) return;
    collectionPlay.current = { owner, label: name, disabled: disabled || busy, play: onPlay };
    return () => { if (collectionPlay.current?.owner === owner) collectionPlay.current = null; };
  });
</script>

<div class={`collection-actions ${className}`} role="group" aria-label={`Actions for ${name}`} bind:this={row}>
  <button type="button" class="collection-play primary" aria-label={`Play ${name}`} title={playTitle ?? `Play ${name}`} aria-busy={busy} {disabled} onclick={onPlay}>
    <svg viewBox="0 0 24 24" width="22" height="22" aria-hidden="true"><path d="M8 5.5v13l11-6.5z" fill="currentColor" /></svg>
  </button>
  <button type="button" class="collection-shuffle" aria-label={`Shuffle ${name}`} title={`Shuffle ${name}`} {disabled} onclick={onShuffle}>
    <svg viewBox="0 0 24 24" width="20" height="20" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M16 3h5v5M4 20 21 3M21 16v5h-5M15 15l6 6M4 4l5 5" /></svg>
  </button>
  {@render children?.()}
</div>

<style>
  .collection-actions { display: flex; flex-wrap: wrap; align-items: center; gap: .4rem; min-width: 0; }
  .collection-actions > :global(button), .collection-actions > :global(summary) { min-height: 44px; min-width: 44px; }
  .collection-play { display: grid; place-items: center; width: 48px; height: 48px; min-width: 48px; padding: 0; border-radius: 50%; }
  .collection-actions :global(.collection-download), .collection-actions :global(.collection-more) { display: grid; place-items: center; width: 44px; height: 44px; padding: 0; border-radius: 50%; }
  .collection-shuffle { display: grid; place-items: center; width: 44px; height: 44px; padding: 0; border-radius: 50%; }
</style>
