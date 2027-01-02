<script lang="ts">
  import type { Snippet } from "svelte";
  import { webDevice } from "./lib/web-device.svelte";
  import { collectionPlay } from "./lib/collection-play.svelte";
  import { isPhone } from "./lib/phone.svelte";
  import MenuIcon from "./MenuIcon.svelte";

  /**
   * The one control row for a collection page: Play, Shuffle, Save (heart), then page extras (`children`), then More.
   * Download and other secondary actions belong inside More.
   */
  let { name, disabled = false, busy = false, playTitle, onPlay, onPause, onShuffle, save, onMore, moreLabel, class: className = "", children }: {
    name: string; disabled?: boolean; busy?: boolean; playTitle?: string; class?: string;
    onPlay: () => void; /** Given only while this collection is what is playing: the button then pauses. */ onPause?: () => void; /** Omit for a single stream (radio), where there is nothing to shuffle. */ onShuffle?: () => void; children?: Snippet;
    /** Save to Library toggle: a plus that becomes a check mark; the label says what it does. */
    save?: { saved: boolean; label: string; onToggle: () => void; disabled?: boolean };
    /** Opens the page's action menu; the button is the anchor. */
    onMore?: (button: HTMLElement) => void; moreLabel?: string;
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
    if (webDevice.party || visible || isPhone()) return;
    collectionPlay.current = { owner, label: name, disabled: disabled || busy, play: onPlay };
    return () => { if (collectionPlay.current?.owner === owner) collectionPlay.current = null; };
  });
</script>

<div class={`collection-actions ${className}`} role="group" aria-label={`Actions for ${name}`} bind:this={row}>
  {#if !webDevice.party}
  <button type="button" class="collection-play primary" aria-label={`${onPause ? "Pause" : "Play"} ${name}`} title={onPause ? `Pause ${name}` : playTitle ?? `Play ${name}`} aria-busy={busy} {disabled} onclick={() => (onPause ?? onPlay)()}>
    <svg viewBox="0 0 24 24" width="22" height="22" aria-hidden="true"><path d={onPause ? "M7 5h4v14H7zM13 5h4v14h-4z" : "M8 5.5v13l11-6.5z"} fill="currentColor" /></svg>
  </button>
  {#if onShuffle}<button type="button" class="collection-shuffle" aria-label={`Shuffle ${name}`} title={`Shuffle ${name}`} {disabled} onclick={onShuffle}>
    <svg viewBox="0 0 24 24" width="20" height="20" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M16 3h5v5M4 20 21 3M21 16v5h-5M15 15l6 6M4 4l5 5" /></svg>
  </button>{/if}
  {/if}
  {#if save}<button type="button" class="collection-save" aria-label={save.label} title={save.label} aria-pressed={save.saved} disabled={save.disabled} onclick={save.onToggle}><MenuIcon name={save.saved ? "check" : "plus"} /></button>{/if}
  {@render children?.()}
  {#if onMore}<button type="button" class="collection-more" aria-haspopup="dialog" aria-label={moreLabel ?? `More actions for ${name}`} title={moreLabel ?? "More actions"} onclick={event => onMore(event.currentTarget)}><MenuIcon name="more" /></button>{/if}
</div>

<style>
  .collection-actions { display: flex; flex-wrap: wrap; align-items: center; gap: .4rem; min-width: 0; }
  .collection-actions > :global(button), .collection-actions > :global(summary) { min-height: 44px; min-width: 44px; }
  .collection-play { display: grid; place-items: center; width: 48px; height: 48px; min-width: 48px; padding: 0; border-radius: 50%; }
  .collection-save, .collection-more, .collection-actions :global(.collection-download), .collection-actions :global(.collection-more) { display: grid; place-items: center; width: 44px; height: 44px; padding: 0; border-radius: 50%; }
  .collection-save { font-size: 20px; }
  .collection-save[aria-pressed="true"] { border-color: var(--accent); background: var(--accent); color: var(--accent-ink); }
  .collection-shuffle { display: grid; place-items: center; width: 44px; height: 44px; padding: 0; border-radius: 50%; }
</style>
