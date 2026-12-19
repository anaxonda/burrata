<script lang="ts">
  import type { Snippet } from "svelte";
  import ArtworkImage from "./ArtworkImage.svelte";
  import { observeOwnershipCard, type OwnershipVisibilityTarget } from "./lib/ownership-visibility.svelte";
  import { dismissDetails } from "./lib/dismiss";
  import type { ArtworkLookup } from "./lib/visible-artwork";

  let {
    title, artist, artwork, artworkLookup, layout, expanded, loading = false, playDisabled = false, playLabel = "Play album", playAccessibleName,
    class: className = "", ownershipVisibility, metadata, menu, tracks, status, onPlay, onTracks, onTitle, onArtist,
  }: {
    title: string;
    artist: string;
    artwork: Array<string | null | undefined>;
    artworkLookup?: ArtworkLookup;
    layout: "list" | "grid";
    expanded: boolean;
    loading?: boolean;
    playDisabled?: boolean;
    playLabel?: string;
    playAccessibleName?: string;
    class?: string;
    ownershipVisibility?: OwnershipVisibilityTarget;
    metadata?: Snippet;
    menu: Snippet;
    tracks: Snippet;
    status?: Snippet;
    onPlay: () => void;
    onTracks: () => void;
    onTitle?: () => void;
    onArtist?: () => void;
  } = $props();

  const trackRegion = $props.id();
  let details = $state<HTMLDetailsElement>();
  let menuOpen = $state(false);

  $effect(() => {
    if (menuOpen && details) return dismissDetails(details).destroy;
  });

  function openMenu(event: MouseEvent | KeyboardEvent) {
    if (event.defaultPrevented || !details || (event.target instanceof Element && event.target.closest(".expanded-tracks"))) return;
    event.preventDefault();
    details.open = true;
    details.querySelector("summary")?.focus();
  }

  function handleShortcut(event: KeyboardEvent) {
    if (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) openMenu(event);
    else if (event.key === "Escape" && details?.open && details.contains(event.target as Node)) {
      event.preventDefault();
      event.stopPropagation();
      details.open = false;
      details.querySelector("summary")?.focus();
    }
  }

  function closeAfterAction(event: MouseEvent) {
    if (!details || !(event.target instanceof Element) || !event.target.closest("button, a")) return;
    const restoreFocus = details.contains(document.activeElement);
    details.open = false;
    if (restoreFocus) details.querySelector("summary")?.focus();
  }
</script>

<article class={`compact-album-card ${className}`} class:grid={layout === "grid"} class:expanded
  aria-busy={loading} use:observeOwnershipCard={ownershipVisibility} oncontextmenu={openMenu}>
  <div class="album-head">
    <div class="card-art" aria-hidden="true"><ArtworkImage urls={artwork} {artworkLookup} /></div>
    <div class="album-copy release-info">
      <button class="album-title" type="button" aria-expanded={onTitle ? undefined : expanded} aria-controls={onTitle ? undefined : trackRegion} onclick={onTitle ?? onTracks} onkeydown={handleShortcut}><strong title={title}>{title}</strong></button>
      {#if artist}
        {#if onArtist}<button type="button" class="album-artist" onclick={onArtist}>{artist}</button>
        {:else}<span class="album-artist">{artist}</span>{/if}
      {/if}
      {@render metadata?.()}
    </div>
    <div class="album-actions release-actions">
      <button class="primary" type="button" aria-label={playAccessibleName ?? `Play album ${title}`} disabled={playDisabled || loading} onclick={onPlay} onkeydown={handleShortcut}>{loading ? "Loading tracks…" : playLabel}</button>
      <button class="secondary" type="button" aria-expanded={expanded} aria-controls={trackRegion} onclick={onTracks} onkeydown={handleShortcut}>Tracks</button>
      <!-- svelte-ignore a11y_no_noninteractive_element_interactions (Escape and the context-menu shortcut are delegated from the native controls.) -->
      <details class="release-menu" bind:this={details} bind:open={menuOpen} onkeydown={handleShortcut}>
        <summary aria-label={`More actions for ${title}`} title="More album actions">⋯</summary>
        <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions (Delegates clicks from native links and buttons, including keyboard activation.) -->
        <div class="release-menu-content" role="group" aria-label={`Album actions for ${title}`} onclick={closeAfterAction}>
          {@render menu()}
        </div>
      </details>
    </div>
  </div>
  {@render status?.()}
  <div class:expanded-tracks={expanded} id={trackRegion} hidden={!expanded}>
    {#if expanded}{@render tracks()}{/if}
  </div>
</article>

<style>
  .compact-album-card { display:grid; box-sizing:border-box; gap:.6rem; min-width:0; padding:.65rem; border:1px solid var(--border,var(--line)); border-radius:8px; background:var(--surface); }
  .grid.expanded { grid-column:1 / -1; }
  .album-head { position:relative; display:flex; flex-wrap:wrap; align-items:center; min-width:0; gap:.65rem; }
  .card-art { width:3.25rem; aspect-ratio:1; overflow:hidden; border-radius:6px; background:var(--raised); }
  .grid:not(.expanded) .card-art { flex:1 0 100%; width:100%; }
  .grid:not(.expanded) .album-copy { flex-basis:100%; }
  .album-copy { display:grid; flex:1 1 8rem; gap:.15rem; min-width:0; overflow-wrap:anywhere; }
  .album-title { width:fit-content; max-width:100%; padding:0; border:0; background:transparent; color:inherit; text-align:left; white-space:normal; overflow-wrap:anywhere; }
  .album-artist { color:var(--muted); font-size:.82rem; }
  button.album-artist { justify-self:start; padding:0; border:0; background:none; text-align:left; text-decoration:underline; }
  .album-actions { display:flex; align-items:center; flex-wrap:wrap; gap:.3rem; min-width:0; }
  .album-actions > button { min-height:34px; padding-inline:.5rem; font-size:.78rem; }
  .release-menu summary { display:grid; place-items:center; box-sizing:border-box; min-width:34px; min-height:34px; padding-inline:.35rem; border:1px solid var(--border,var(--line)); border-radius:6px; background:var(--surface); cursor:pointer; list-style:none; }
  .release-menu summary::-webkit-details-marker { display:none; }
  .release-menu-content { position:absolute; z-index:5; top:100%; right:0; display:grid; box-sizing:border-box; gap:.3rem; width:min(19rem,100%); max-height:50dvh; overflow:auto; padding:.45rem; border:1px solid var(--border,var(--line)); border-radius:6px; background:var(--surface); box-shadow:0 4px 12px #0008; }
  .release-menu-content :global(button),.release-menu-content :global(a) { min-width:0; text-align:left; white-space:normal; overflow-wrap:anywhere; }
  .release-menu-content :global(a) { padding:.45rem; color:inherit; }
  .release-menu summary:focus-visible,.album-title:focus-visible { outline:2px solid var(--accent); outline-offset:2px; }
  .expanded-tracks { min-width:0; }
  @media (max-width: PHONE_MAX_WIDTH) { .release-menu summary { min-width:44px; min-height:44px; } }
</style>
