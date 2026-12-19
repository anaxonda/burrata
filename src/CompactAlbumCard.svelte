<script lang="ts">
  import type { Snippet } from "svelte";
  import ArtworkImage from "./ArtworkImage.svelte";
  import MenuIcon from "./MenuIcon.svelte";
  import { observeOwnershipCard, type OwnershipVisibilityTarget } from "./lib/ownership-visibility.svelte";
  import ActionSheet from "./ActionSheet.svelte";
  import { buildActionGroups, type ActionHandlers } from "./lib/track-actions";
  import type { ArtworkLookup } from "./lib/visible-artwork";

  let {
    title, artist, artwork, artworkLookup, layout, expanded, loading = false, playDisabled = false, playLabel = "Play album", playAccessibleName,
    class: className = "", ownershipVisibility, metadata, actions, menuExtra, tracks, status, onPlay, onTracks, onTitle, onArtist,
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
    /** Handlers by canonical album action id (lib/track-actions.ts); absent = not offered. */
    actions: ActionHandlers;
    /** Rows the table has no entry for (for example an edition chooser), shown after the actions. */
    menuExtra?: Snippet;
    tracks: Snippet;
    status?: Snippet;
    onPlay: () => void;
    onTracks: () => void;
    onTitle?: () => void;
    onArtist?: () => void;
  } = $props();

  const trackRegion = $props.id();
  let menuOpen = $state(false);
  let moreButton = $state<HTMLButtonElement>();
  let anchorRect = $state<{ left: number; top: number; right: number; bottom: number } | null>(null);
  const groups = $derived(buildActionGroups("album", actions, { hideDisabled: true }));
  function openMenu(event?: Event) {
    if (event?.defaultPrevented || (event?.target instanceof Element && event.target.closest(".expanded-tracks"))) return;
    event?.preventDefault();
    const box = moreButton?.getBoundingClientRect();
    anchorRect = box ? { left: box.left, top: box.top, right: box.right, bottom: box.bottom } : null;
    menuOpen = true;
  }
  function handleShortcut(event: KeyboardEvent) {
    if (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) openMenu(event);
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
      <button class="release-more" type="button" bind:this={moreButton} aria-haspopup="dialog" aria-expanded={menuOpen} aria-label={`More actions for ${title}`} title="More album actions" onclick={openMenu} onkeydown={handleShortcut}><MenuIcon name="more" /></button>
    </div>
  </div>
  {#if menuOpen}<ActionSheet class="album-menu" label={`Album actions for ${title}`} {title} subtitle={artist || undefined} closeLabel="Close album actions" {anchorRect} {groups} extra={menuExtra} onClose={() => menuOpen = false} />{/if}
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
  .album-copy { display:grid; grid-template-columns:minmax(0,1fr); flex:1 1 8rem; gap:.15rem; min-width:0; overflow-wrap:anywhere; }
  .album-title { width:fit-content; max-width:100%; min-width:0; padding:0; border:0; background:transparent; color:inherit; text-align:left; white-space:normal; overflow-wrap:anywhere; }
  .album-title > strong { display:-webkit-box; -webkit-box-orient:vertical; -webkit-line-clamp:2; line-clamp:2; overflow:hidden; min-width:0; max-width:100%; }
  .album-artist { display:block; max-width:100%; min-width:0; overflow:hidden; text-overflow:ellipsis; white-space:nowrap; color:var(--muted); font-size:.82rem; }
  button.album-artist { justify-self:start; padding:0; border:0; background:none; text-align:left; text-decoration:underline; }
  .grid .album-copy > :global(*) { min-width:0; max-width:100%; }
  .grid:not(.expanded) .album-head { overflow:hidden; }
  .album-actions { display:flex; align-items:center; flex-wrap:wrap; gap:.3rem; min-width:0; }
  .album-actions > button { min-height:34px; padding-inline:.5rem; font-size:.78rem; }
  .release-more { display:grid; place-items:center; box-sizing:border-box; min-width:34px; min-height:34px; padding-inline:.35rem; border:1px solid var(--border,var(--line)); border-radius:6px; background:var(--surface); cursor:pointer; }
  .release-more:focus-visible,.album-title:focus-visible { outline:2px solid var(--accent); outline-offset:2px; }
  .expanded-tracks { min-width:0; }
  @media (max-width: PHONE_MAX_WIDTH) { .release-more { min-width:44px; min-height:44px; } }
</style>
