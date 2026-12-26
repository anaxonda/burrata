<script lang="ts">
  /**
   * The one album header: cover, title, artist, "year · N tracks", and a single action row
   * (Play, Shuffle, Save, more). Used by the Library album page and the catalog/remote album page,
   * on desktop (larger cover) and phone (72px cover, see phone-layout.css).
   */
  import type { Snippet } from "svelte";
  import ArtistBanner from "./ArtistBanner.svelte";
  import CollectionActions from "./CollectionActions.svelte";
  import MenuIcon from "./MenuIcon.svelte";
  import { isPhoneLandscape, isSmallPhone } from "./lib/phone.svelte";
  import type { ArtworkLookup } from "./lib/visible-artwork";

  let {
    title, artists = [], meta = [], artworkUrl, artworkFallback, artworkLookup, ariaLabel, oncontextmenu, class: className = "",
    disabled = false, busy = false, playTitle, onPlay, onShuffle, onArtist,
    back, onSave, saveLabel = "Save album to library", saveTitle, saved = false, saving = false,
    moreLabel = "More album actions", moreExpanded, onMore, extra, children,
  }: {
    title: string; artists?: string[]; meta?: Array<string | number | null | undefined | false>;
    artworkUrl?: string | null; artworkFallback?: string | null; artworkLookup?: ArtworkLookup;
    ariaLabel?: string; oncontextmenu?: (event: MouseEvent) => void; class?: string;
    disabled?: boolean; busy?: boolean; playTitle?: string; onPlay: () => void; onShuffle: () => void; onArtist?: (artist: string) => void;
    onSave?: () => void; saveLabel?: string; saveTitle?: string; saved?: boolean; saving?: boolean;
    moreLabel?: string; moreExpanded?: boolean; onMore: (button: HTMLElement) => void;
    back?: Snippet;
    /** Extra lines under the meta line (ownership, badges). */ extra?: Snippet;
    /** Content after the action row (status messages, scope). */ children?: Snippet;
  } = $props();
  // Small phone, like the artist page: one row with Play and more; Shuffle and Save are in the menu.
  const oneRow = $derived(Boolean(back) && isSmallPhone() && !isPhoneLandscape());
  const metaLine = $derived(meta.filter(Boolean).join(" · "));
</script>

<ArtistBanner class={`album-hero ${oneRow ? "one-row" : ""} ${className}`} heading="h1" name={title} {artworkUrl} {artworkFallback} {artworkLookup} {ariaLabel} {oncontextmenu} {back}>
  {#snippet details()}
    {#if artists.length}<p class="artists">{#each artists as artist, index}<span>{#if index > 0}<span aria-hidden="true">{", "}</span>{/if}{#if onArtist}<button type="button" class="artist-credit album-artist-link" onclick={() => onArtist?.(artist)}>{artist}</button>{:else}{artist}{/if}</span>{/each}</p>{/if}
    {#if metaLine}<p class="album-meta release-meta">{metaLine}</p>{/if}
    {@render extra?.()}
  {/snippet}
  {#snippet actions()}
    <CollectionActions class="album-header-actions" name={title} {disabled} {busy} {playTitle} {onPlay} onShuffle={oneRow ? undefined : onShuffle}>
      {#if onSave && !oneRow}<button type="button" class="collection-save" aria-label={saved ? "Saved to library" : saveLabel} aria-pressed={saved} title={saved ? "Saved to library" : (saveTitle ?? saveLabel)} disabled={disabled || saving} onclick={onSave}><MenuIcon name="heart" /></button>{/if}
      <button type="button" class="collection-more more-trigger" aria-label={moreLabel} aria-haspopup="dialog" aria-expanded={moreExpanded} onclick={event => onMore(event.currentTarget)}><MenuIcon name="more" /></button>
    </CollectionActions>
    {@render children?.()}
  {/snippet}
</ArtistBanner>

<style>
  .artists, .album-meta { margin: 0; min-width: 0; max-width: 100%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .album-meta { color: var(--muted); font-size: .85rem; }
  .artists :global(.artist-credit) { max-width: 100%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; text-decoration: none; color: inherit; padding: 0; border: 0; background: none; min-height: 0; text-align: start; }
  .artists :global(.artist-credit:hover) { text-decoration: underline; }
  :global(.album-hero .collection-save) { display: grid; place-items: center; width: 44px; height: 44px; padding: 0; border-radius: 50%; }
  :global(.album-hero .collection-save[aria-pressed="true"]) { color: var(--accent); }
</style>
