<script lang="ts">
  import type { Snippet } from "svelte";
  import ArtworkImage from "./ArtworkImage.svelte";
  import MenuIcon from "./MenuIcon.svelte";
  import { observeOwnershipCard, type OwnershipVisibilityTarget } from "./lib/ownership-visibility.svelte";
  import ActionSheet from "./ActionSheet.svelte";
  import { webDevice } from "./lib/web-device.svelte";
  import { buildActionGroups, type ActionHandlers } from "./lib/track-actions";
  import type { ArtworkLookup } from "./lib/visible-artwork";
  import { gridCardPrefs } from "./lib/grid-card-prefs.svelte";

  let {
    title, artist, artwork, artworkLookup, layout, expanded, openArea = "title", tracksLabel = "Tracks", loading = false, playDisabled = false, playLabel = "Play album", playAccessibleName,
    class: className = "", onMenuOpen, quietMeta = "", sourceBadge = "", ownershipVisibility, metadata, actions, menuExtra, tracks, status, onPlay, onTracks, onTitle, onArtist,
  }: {
    title: string;
    artist: string;
    artwork: Array<string | null | undefined>;
    artworkLookup?: ArtworkLookup;
    layout: "list" | "grid";
    expanded: boolean;
    openArea?: "title" | "cover" | "card";
    /** A named inline preview stays visible on otherwise quiet grid cards. */
    tracksLabel?: string;
    loading?: boolean;
    playDisabled?: boolean;
    playLabel?: string;
    playAccessibleName?: string;
    class?: string;
    /** Grid, quiet mode: the one muted line under the artist (year). Detailed cards show the `metadata` snippet instead. */
    quietMeta?: string;
    /** Small label on the cover, only for items that are not in the user's own library. */
    sourceBadge?: string;
    ownershipVisibility?: OwnershipVisibilityTarget;
    metadata?: Snippet;
    onMenuOpen?: () => void;
  /** Handlers by canonical album action id (lib/track-actions.ts); absent = not offered. */
    actions: ActionHandlers;
    /** Rows the table has no entry for (for example an edition chooser), shown after the actions. */
    menuExtra?: Snippet;
    /** The inline track list and its button; a row that only opens the album page has neither. */
    tracks?: Snippet;
    status?: Snippet;
    onPlay: () => void;
    onTracks?: () => void;
    onTitle?: () => void;
    onArtist?: () => void;
  } = $props();

  const trackRegion = $props.id();
  let menuOpen = $state(false);
  let moreButton = $state<HTMLButtonElement>();
  let anchorRect = $state<{ left: number; top: number; right: number; bottom: number } | null>(null);
  /** A grid card that is not showing its inline track list: the quiet cover-actions layout. */
  const quiet = $derived(layout === "grid" && !expanded);
  const detailed = $derived(gridCardPrefs.detailed);
  const groups = $derived(buildActionGroups("album", webDevice.party ? { ...actions, play: undefined, shuffle: undefined, next: undefined, queue: undefined } : actions, { hideDisabled: true }));
  const hasMenu = $derived(groups.length > 0 || Boolean(menuExtra));
  function openMenu(event?: Event) {
    if (!hasMenu) return;
    if (event?.defaultPrevented || (event?.target instanceof Element && event.target.closest(".expanded-tracks"))) return;
    event?.preventDefault();
    const box = moreButton?.getBoundingClientRect();
    anchorRect = box ? { left: box.left, top: box.top, right: box.right, bottom: box.bottom } : null;
    menuOpen = true;
    onMenuOpen?.();
  }
  // Extend the title button's pointer target without adding a second focus stop.
  function handleCardClick(event: MouseEvent) {
    const target = event.target;
    if (!(target instanceof Element) || target.closest("button, a, input, select, label, textarea, summary, dialog")) return;
    if (target !== event.currentTarget && !target.closest(".album-head")) return;
    if (openArea !== "card" && !target.closest(".card-cover") && !(openArea === "cover" && target.closest(".card-art"))) return;
    (onTitle ?? onTracks)?.();
  }
  function handleShortcut(event: KeyboardEvent) {
    if (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) openMenu(event);
  }
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
<article data-kind="albums" onclick={handleCardClick} class:whole={openArea === "card"} class:with-cover={openArea === "cover"} class={`compact-album-card ${className}`} class:grid={layout === "grid"} class:quiet class:expanded
  aria-busy={loading} use:observeOwnershipCard={ownershipVisibility} oncontextmenu={openMenu}>
  <div class="album-head">
    {#if quiet}
      <div class="card-cover">
        <div class="card-art" aria-hidden="true"><ArtworkImage urls={artwork} {artworkLookup} /></div>
        {#if sourceBadge}<span class="source-badge">{sourceBadge}</span>{/if}
        {#if !webDevice.party}<button class="cover-play" type="button" aria-label={playAccessibleName ?? `Play album ${title}`} title={playAccessibleName ?? `Play album ${title}`} disabled={playDisabled || loading} onclick={onPlay} onkeydown={handleShortcut}><svg viewBox="0 0 24 24" width="22" height="22" aria-hidden="true"><path d="M8 5.5v13l11-6.5z" fill="currentColor" /></svg></button>{/if}
        {#if hasMenu}<button class="cover-more release-more" type="button" bind:this={moreButton} aria-haspopup="dialog" aria-expanded={menuOpen} aria-label={`More actions for ${title}`} title="More album actions" onclick={openMenu} onkeydown={handleShortcut}><MenuIcon name="more" /></button>{/if}
      </div>
    {:else}
    <div class="card-art" aria-hidden="true"><ArtworkImage urls={artwork} {artworkLookup} /></div>
    {/if}
    <div class="album-copy release-info">
      <button class="album-title" type="button" aria-expanded={onTitle ? undefined : expanded} aria-controls={onTitle ? undefined : trackRegion} onclick={onTitle ?? onTracks} onkeydown={handleShortcut}><strong title={title}>{title}</strong></button>
      {#if artist}
        {#if onArtist}<button type="button" class="album-artist" onclick={onArtist}><span class="clamp">{artist}</span></button>
        {:else}<span class="album-artist"><span class="clamp">{artist}</span></span>{/if}
      {/if}
      {#if quiet && !detailed}{#if quietMeta}<small class="album-card-meta quiet-meta">{quietMeta}</small>{/if}{:else}{@render metadata?.()}{/if}
    </div>
    <div class="album-actions release-actions" class:quiet-actions={quiet && tracksLabel === "Tracks"}>
      {#if !quiet && !webDevice.party}<button class="primary" type="button" aria-label={playAccessibleName ?? `Play album ${title}`} disabled={playDisabled || loading} onclick={onPlay} onkeydown={handleShortcut}>{loading ? "Loading tracks…" : playLabel}</button>{/if}
      {#if onTracks}<button class="secondary" type="button" aria-expanded={expanded} aria-controls={trackRegion} onclick={onTracks} onkeydown={handleShortcut}>{expanded && tracksLabel !== "Tracks" ? "Hide preview" : tracksLabel}</button>{/if}
      {#if !quiet && hasMenu}<button class="release-more" type="button" bind:this={moreButton} aria-haspopup="dialog" aria-expanded={menuOpen} aria-label={`More actions for ${title}`} title="More album actions" onclick={openMenu} onkeydown={handleShortcut}><MenuIcon name="more" /></button>{/if}
    </div>
  </div>
  {#if menuOpen && hasMenu}<ActionSheet class="album-menu" label={`Album actions for ${title}`} {title} subtitle={artist || undefined} closeLabel="Close album actions" {anchorRect} {groups} extra={menuExtra} onClose={() => menuOpen = false} />{/if}
  {@render status?.()}
  <div class:expanded-tracks={expanded} id={trackRegion} hidden={!expanded}>
    {#if expanded}{@render tracks?.()}{/if}
  </div>
</article>

<style>
  .compact-album-card { display:grid; box-sizing:border-box; gap:.6rem; min-width:0; padding:.65rem; border:1px solid var(--border,var(--line)); border-radius:var(--preset-corner, 8px); background:var(--surface); }
  .grid.expanded { grid-column:1 / -1; }
  /* Quiet grid card: no frame, no button row. The cover carries hover/focus actions; the title opens. */
  .quiet { padding:0; border-color:transparent; background:transparent; }
  .quiet .album-head { gap:.45rem; }
  .card-cover { position:relative; flex:1 0 100%; min-width:0; cursor:pointer; }
  .quiet .card-art { width:100%; flex:none; }
  .source-badge { position:absolute; left:6px; top:6px; max-width:calc(100% - 12px); padding:1px 6px; overflow:hidden; border-radius:var(--preset-corner, 999px); background:color-mix(in srgb, var(--base) 78%, transparent); color:var(--text); font-size:.68rem; text-overflow:ellipsis; white-space:nowrap; }
  .cover-play, .cover-more { position:absolute; opacity:0; transition:opacity 120ms ease; }
  .cover-play { right:8px; bottom:8px; display:grid; place-items:center; width:44px; height:44px; padding:0; border-radius:50%; background:var(--accent); color:var(--accent-ink); border:0; }
  .cover-more { right:6px; top:6px; min-width:32px; min-height:32px; background:color-mix(in srgb, var(--base) 78%, transparent); }
  .quiet:hover :is(.cover-play, .cover-more), .quiet:focus-within :is(.cover-play, .cover-more), .quiet :is(.cover-play, .cover-more):focus-visible { opacity:1; }
  @media (hover:none) { .quiet .cover-play { display:none; } .quiet .cover-more { opacity:0; pointer-events:none; } .quiet:focus-within .cover-more { pointer-events:auto; } }
  .quiet .album-artist, .quiet button.album-artist { text-decoration:none; }
  .quiet button.album-artist:hover { text-decoration:underline; }
  /* The inline track list stays reachable by keyboard and screen reader; it only shows on focus. */
  .quiet-actions:not(:focus-within) { position:absolute; width:1px; height:1px; margin:-1px; overflow:hidden; clip:rect(0 0 0 0); white-space:nowrap; }
  .quiet .quiet-meta { color:var(--muted); font-size:.78rem; }
  .album-head { position:relative; display:flex; flex-wrap:wrap; align-items:center; min-width:0; gap:.65rem; }
  .whole .album-head, .with-cover .card-art { cursor:pointer; }
  .card-art { width:3.25rem; aspect-ratio:1; overflow:hidden; border-radius:var(--preset-corner, 6px); background:var(--raised); }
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
  .release-more { display:grid; place-items:center; box-sizing:border-box; min-width:34px; min-height:34px; padding-inline:.35rem; border:1px solid var(--border,var(--line)); border-radius:var(--preset-corner, 6px); background:var(--surface); cursor:pointer; }
  .release-more:focus-visible,.album-title:focus-visible { outline:2px solid var(--accent); outline-offset:2px; }
  .expanded-tracks { min-width:0; }
  @media (max-width: PHONE_MAX_WIDTH) {
    .release-more { min-width:44px; min-height:44px; }
    /* Phone grid: titles and artists clamp to two lines; the artist follows the title directly (no reserved empty line). */
    .grid:not(.expanded) .album-title.album-title { min-height:0; display:block; }
    .grid:not(.expanded) .album-title > strong { line-height:1.3; }
    .grid:not(.expanded) .album-artist.album-artist { min-height:0; padding:0; margin-top:2px; white-space:normal; }
    .grid:not(.expanded) .album-artist .clamp { display:-webkit-box; -webkit-box-orient:vertical; -webkit-line-clamp:2; line-clamp:2; overflow:hidden; line-height:1.3; }
  }
</style>
