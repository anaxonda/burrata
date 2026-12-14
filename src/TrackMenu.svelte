<script lang="ts">
  import { inAndroidApp } from "./lib/android-app";
  import HeartIcon from "./HeartIcon.svelte";
  import { getContext, onMount } from "svelte";
  import { TRACK_BOOKMARKS, type TrackBookmarksContext } from "./lib/track-bookmark-context";
  import { FAVORITE_MEMBERSHIP, type FavoriteMembership } from "./lib/favorite-membership";
  import ActionMenu from "./ActionMenu.svelte";
  import SourceLink from "./SourceLink.svelte";
  import MenuIcon from "./MenuIcon.svelte";
  import VideoDescriptionDialog from "./VideoDescriptionDialog.svelte";
  import { existingYoutubeDescription, validYoutubeDescriptionId } from "./lib/youtube-description";
  import { trackSource } from "./lib/source-link";
  import type { Track } from "./lib/types";
  import { trackActionLabel } from "./lib/track-actions";
  import { webDevice } from "./lib/web-device.svelte";
  let { group = false, track, onClose, onShare, shareLabel = "Share on Soulseek", onPlay, onNext, onQueue, onPlaylist, onFavorite, onDownload, onLocate, onUpgrade: _onUpgrade, onDetails, onCheckChapters, onShowRecordingCredits, onAddNote, catalogAlternatives = [], onSelect, onRemove, onRadio, onMoreInfo, onOpenMpv, queueOnly = false, onGoToAlbum, onArtist, onSearchYouTube, onOpenSource, albumActionLabel = "Go to album", onGoToAlbumUnavailable = false, radioBusy = false, anchor = null, playerHeight = 90, videoDescription }: {
    /** Description text a search result carries; otherwise the track's own saved YouTube description is used. */
    videoDescription?: string;
    /** Party guests: only the queue actions, no source links, device download or album hints. */
    queueOnly?: boolean;
    /** The menu stands for a group of tracks (a recording or a work): per-file details are hidden and each action applies to the whole group. */
    group?: boolean;
    track: Track; onClose: () => void; onPlay?: () => void; onNext?: () => void; onQueue?: () => void;
    catalogAlternatives?: readonly { label: string; title: string; subtitle?: string | null; play: () => void }[];
    albumActionLabel?: "Go to album" | "Find album";
    onPlaylist?: () => void; onFavorite?: () => void; onDownload?: () => void; onLocate?: () => void; onUpgrade?: () => void;
    onDetails?: () => void; onCheckChapters?: () => void; onShowRecordingCredits?: () => void; onAddNote?: () => void; onSelect?: () => void; onShare?: () => void; shareLabel?: string; onArtist?: () => void; onSearchYouTube?: () => void; onOpenSource?: () => void; onRemove?: () => void; onRadio?: () => void; onMoreInfo?: () => void; onOpenMpv?: () => void; onGoToAlbum?: () => void; onGoToAlbumUnavailable?: boolean; radioBusy?: boolean; anchor?: { x: number; y: number } | null; playerHeight?: number;
  } = $props();
  let showCatalogAlternatives = $state(false);
  let showDescription = $state(false);
  // Only for a YouTube video that actually has a description.
  const description = $derived(!queueOnly && !group && track.provider === "youtube" && validYoutubeDescriptionId(track.providerId)
    ? videoDescription ?? existingYoutubeDescription(track.provenance) : null);
  let hasSource = $derived(!queueOnly && !group && (Boolean(trackSource(track)) || Boolean(onOpenSource)));
  const favoriteMembership = getContext<FavoriteMembership | undefined>(FAVORITE_MEMBERSHIP);
  const favorite = $derived(favoriteMembership?.(track) ?? track.favorite);
  function action(callback: () => void) { callback(); onClose(); }
  const bookmarksContext = getContext<TrackBookmarksContext | undefined>(TRACK_BOOKMARKS);
  let bookmarkCount = $state<number | null>(null);
  onMount(() => {
    if (!bookmarksContext || queueOnly || group || track.provider === "radio") return;
    void bookmarksContext.count(track).then(count => { bookmarkCount = count; }).catch(() => {});
  });
</script>
{#if showDescription && description}<VideoDescriptionDialog title={track.title} text={description} {onClose} />{:else}
<ActionMenu class="track-menu" label={`Actions for ${track.title}`} title={track.title} subtitle={track.artist || undefined} closeLabel="Close track actions" {anchor} {playerHeight} {onClose}>
  {#snippet badge()}{#if !group && (track.localAvailability === "available" || (!track.localAvailability && track.localPath))}<span class="downloaded"><span aria-hidden="true">✓</span> Downloaded</span>{/if}{/snippet}
  {#if onPlay}<button class="primary-action" onclick={() => action(onPlay!)}><MenuIcon name="play"/><span>{trackActionLabel("play")}</span></button>{/if}
  {#if onNext}<button onclick={() => action(onNext!)}><MenuIcon name="play"/><span>{trackActionLabel("next")}</span></button>{/if}
  {#if onQueue}<button onclick={() => action(onQueue!)}><MenuIcon name="queue"/><span>{trackActionLabel("queue")}</span></button>{/if}
  {#if onPlaylist}<button class="primary-action" onclick={() => action(onPlaylist!)}><MenuIcon name="plus"/><span>{trackActionLabel("playlist")}</span></button>{/if}
  {#if onFavorite}<button onclick={() => action(onFavorite!)}><HeartIcon filled={favorite} /><span>{favorite ? "Remove from Liked Songs" : "Add to Liked Songs"}</span></button>{/if}
  {#if onRadio}<button class="menu-section" disabled={radioBusy} onclick={() => action(onRadio!)}><MenuIcon name="radio"/><span>{radioBusy ? "Finding radio…" : "Start song radio"}</span></button>{/if}
  {#if onArtist}<button class="menu-section" onclick={() => action(onArtist!)}><MenuIcon name="search"/><span>Open artist</span></button>{/if}
  {#if onGoToAlbum}<button class:menu-section={!onArtist} onclick={() => action(onGoToAlbum!)}><MenuIcon name="album"/><span>{albumActionLabel}</span></button>{/if}
  {#if !queueOnly && !onGoToAlbum && onGoToAlbumUnavailable}<button class:menu-section={!onArtist} disabled aria-label="Go to album. Album link unavailable for this track." title="Album link unavailable for this track."><MenuIcon name="album"/><span>Go to album</span></button>{/if}
  {#if queueOnly}{:else if onOpenSource}<button class="source-action" class:menu-section={!onArtist && !onGoToAlbum && !onGoToAlbumUnavailable} onclick={() => action(onOpenSource!)}><MenuIcon name="external"/><span>Open source</span></button>{:else if hasSource}<div class="source-row" class:menu-section={!onArtist && !onGoToAlbum && !onGoToAlbumUnavailable}><SourceLink {track} trailingArrow={false} onOpened={onClose}>{#snippet leadingIcon()}<MenuIcon name="external"/>{/snippet}</SourceLink></div>{/if}
  {#if onSearchYouTube}<button type="button" onclick={() => action(onSearchYouTube!)}><MenuIcon name="search"/><span>Search YouTube</span></button>{/if}
  {#if catalogAlternatives.length}
    <button type="button" aria-expanded={showCatalogAlternatives} onclick={() => showCatalogAlternatives = !showCatalogAlternatives}>
      <MenuIcon name="external"/><span>Sources and editions</span>
    </button>
    {#if showCatalogAlternatives}
      {#each catalogAlternatives as alternative}
        <button type="button" class="catalog-alternative" title={[alternative.title, alternative.subtitle].filter(Boolean).join(" · ")} onclick={() => { onClose(); alternative.play(); }}>
          <MenuIcon name="play"/><span>Play from {alternative.label}<small>{alternative.title}{alternative.subtitle ? ` · ${alternative.subtitle}` : ""}</small></span>
        </button>
      {/each}
    {/if}
  {/if}
  {#if onLocate}<button type="button" onclick={() => action(onLocate!)}><MenuIcon name="search"/><span>Locate file…</span></button>{/if}
  {#if onDownload}<button onclick={() => action(onDownload!)}><MenuIcon name="download"/><span>{track.localAvailability === "missing" ? "Re-download…" : "Download options…"}</span></button>{/if}
  {#if webDevice.active && webDevice.allowed.saveToDevice && !queueOnly && !group && !inAndroidApp()}<button onclick={() => action(() => void webDevice.downloadTrack(track.id))}><MenuIcon name="download"/><span>Download to this device</span></button>{/if}
  {#if webDevice.active?.guest && webDevice.allowed.browserPlaylists && !queueOnly}<button type="button" data-testid="guest-playlist-menu" onclick={() => action(() => window.dispatchEvent(new CustomEvent("burrata:guest-playlists", { detail: { trackId: track.id } })))}><MenuIcon name="plus"/><span>Add to my playlist (this browser)…</span></button>{/if}
  {#if onDetails}<button onclick={() => action(onDetails!)}><MenuIcon name="info"/><span>Track information</span></button>{/if}
  {#if bookmarksContext && bookmarkCount}<button onclick={() => action(() => bookmarksContext.open(track))}><MenuIcon name="bookmark"/><span>Bookmarks ({bookmarkCount})</span></button>{/if}
  {#if description}<button type="button" onclick={() => showDescription = true}><MenuIcon name="info"/><span>Video description</span></button>{/if}
  {#if onShowRecordingCredits}<button onclick={() => action(onShowRecordingCredits!)}><MenuIcon name="info"/><span>Recording credits</span></button>{/if}
  {#if onShare && !group && !queueOnly}<button type="button" onclick={() => action(onShare!)}><MenuIcon name="external"/><span>{shareLabel}</span></button>{/if}
  {#if onAddNote}<button onclick={() => action(onAddNote!)}><MenuIcon name="info"/><span>Add note…</span></button>{/if}
  {#if onCheckChapters}<button onclick={() => action(onCheckChapters!)}><MenuIcon name="search"/><span>Check for chapters</span></button>{/if}
  {#if onOpenMpv}<button onclick={()=>action(onOpenMpv!)}><MenuIcon name="window"/><span>Open in mpv</span></button>{/if}
  {#if onMoreInfo}<button onclick={() => action(onMoreInfo)}><MenuIcon name="search"/><span>Search for more info</span></button>{/if}
  {#if onSelect}<button class="menu-section" onclick={() => action(onSelect!)}><MenuIcon name="select"/><span>Select for batch actions</span></button>{/if}
  {#if onRemove}<button class="menu-section destructive" onclick={() => action(onRemove!)}><MenuIcon name="remove"/><span>Remove all occurrences of this recording</span></button>{/if}
</ActionMenu>
{/if}
<style>
  .catalog-alternative{padding-inline-start:18px}.catalog-alternative small{display:block;color:var(--muted);font-size:.75rem}
  .downloaded{display:flex;align-items:center;gap:5px;width:max-content;margin-top:7px;padding:3px 7px;border:1px solid color-mix(in srgb,var(--accent) 55%,var(--line));border-radius:999px;color:var(--accent);font-size:10px;font-weight:650}.downloaded span{display:grid;place-items:center;width:14px;height:14px;border-radius:50%;background:color-mix(in srgb,var(--accent) 20%,transparent)}
</style>
