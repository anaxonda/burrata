<script lang="ts">
  import { CHAPTER_ORIGIN, chapterOrigin, type ChapterOpener } from "./lib/chapter-origin";
  import { inAndroidApp } from "./lib/android-app";
  import { getContext, onMount } from "svelte";
  import { TRACK_BOOKMARKS, type TrackBookmarksContext } from "./lib/track-bookmark-context";
  import { FAVORITE_MEMBERSHIP, type FavoriteMembership } from "./lib/favorite-membership";
  import { TRACK_MENU_DEFAULTS, type TrackMenuDefaults } from "./lib/track-menu-defaults";
  import { SOURCE_OPENER, type SourceOpener } from "./lib/source-opening";
  import { call } from "./lib/api";
  import ActionSheet from "./ActionSheet.svelte";
  import MenuIcon from "./MenuIcon.svelte";
  import VideoDescriptionDialog from "./VideoDescriptionDialog.svelte";
  import { existingYoutubeDescription, validYoutubeDescriptionId } from "./lib/youtube-description";
  import { trackSource } from "./lib/source-link";
  import type { Track } from "./lib/types";
  import { buildActionGroups, type ActionHandlers } from "./lib/track-actions";
  import { webDevice } from "./lib/web-device.svelte";
  import { PARTY_ADD } from "./lib/party-player";
  import { limitToGuest } from "./lib/guest-track-actions";
  import type { MenuIconName } from "./lib/menu-icon";
  import type { MenuAnchorRect } from "./lib/menu-geometry";
  let { group = false, track, onClose, onShare, shareLabel = "Share on Soulseek", onPlay, onNext, onQueue, onPlaylist, onFavorite, onDownload, onLocate, onRemoveFileRecord, onUpgrade: _onUpgrade, onDetails, onCheckChapters, onShowRecordingCredits, onAddNote, catalogAlternatives = [], onSelect, onRemove, onRemoveFromPlaylist, onRemoveFromQueue, onRemoveFromHistory, contexts = [], onRadio, onMoreInfo, onOpenMpv, queueOnly = false, onGoToAlbum, onArtist, onSearchYouTube, onOpenSource, albumActionLabel = "Go to album", onGoToAlbumUnavailable = false, radioBusy = false, downloadedList = false, anchor = null, anchorRect = null, playerHeight = 90, videoDescription, moreActions = [], menuClass = "track-menu" }: {
    /** Description text a search result carries; otherwise the track's own saved YouTube description is used. */
    videoDescription?: string;
    /** Context-specific rows after the canonical groups (queue: move up/down, clear below, chapters...). Same sheet rows in both layouts. */
    /** CSS class on the menu frame (stable hook for the host list). */
    menuClass?: string;
    moreActions?: readonly { id: string; label: string; icon: MenuIconName; run: () => void; disabled?: boolean; reason?: string; destructive?: boolean; className?: string }[];
    anchorRect?: MenuAnchorRect | null;
    /** Party guests: only the queue actions, no source links, device download or album hints. */
    queueOnly?: boolean;
    /** The menu stands for a group of tracks (a recording or a work): per-file details are hidden and each action applies to the whole group. */
    group?: boolean;
    track: Track; onClose: () => void; onPlay?: () => void; onNext?: () => void; onQueue?: () => void;
    catalogAlternatives?: readonly { label: string; title: string; subtitle?: string | null; play: () => void }[];
    albumActionLabel?: "Go to album" | "Find album";
    onPlaylist?: () => void; onFavorite?: () => void; onDownload?: () => void; onLocate?: () => void; onRemoveFileRecord?: () => void; onUpgrade?: () => void;
    onDetails?: () => void; onCheckChapters?: () => void; onShowRecordingCredits?: () => void; onAddNote?: () => void; onSelect?: () => void; onShare?: () => void; shareLabel?: string; onArtist?: () => void; onSearchYouTube?: () => void; onOpenSource?: () => void;
    /** "Remove all occurrences of this recording" (collections). */
    onRemove?: () => void;
    /** Context-only removals: the per-context override slot of the track table. */
    downloadedList?: boolean;
    onRemoveFromPlaylist?: () => void; onRemoveFromQueue?: () => void; onRemoveFromHistory?: () => void;
    /** Which context-only entries apply; inferred from the remove handlers when empty. */
    contexts?: readonly string[];
    onRadio?: () => void; onMoreInfo?: () => void; onOpenMpv?: () => void; onGoToAlbum?: () => void; onGoToAlbumUnavailable?: boolean; radioBusy?: boolean; anchor?: { x: number; y: number } | null; playerHeight?: number;
  } = $props();
  // Liked Songs live on the host, which refuses guests: no heart for them.
  let showCatalogAlternatives = $state(false);
  let showDescription = $state(false);
  let sourceFailure = $state("");
  const openerForChapter = getContext<ChapterOpener | undefined>(CHAPTER_ORIGIN);
  const origin = $derived(chapterOrigin(track));
  const defaults = getContext<TrackMenuDefaults | undefined>(TRACK_MENU_DEFAULTS);
  const opener = getContext<SourceOpener | undefined>(SOURCE_OPENER);
  // Only for a YouTube video that actually has a description.
  const description = $derived(!queueOnly && !group && track.provider === "youtube" && validYoutubeDescriptionId(track.providerId)
    ? videoDescription ?? existingYoutubeDescription(track.provenance) : null);
  const source = $derived(!queueOnly && !group ? trackSource(track) : null);
  const favoriteMembership = getContext<FavoriteMembership | undefined>(FAVORITE_MEMBERSHIP);
  const favorite = $derived(favoriteMembership?.(track) ?? track.favorite);
  const bookmarksContext = getContext<TrackBookmarksContext | undefined>(TRACK_BOOKMARKS);
  let bookmarkCount = $state<number | null>(null);
  onMount(() => {
    if (!bookmarksContext || queueOnly || group || track.provider === "radio") return;
    void bookmarksContext.count(track).then(count => { bookmarkCount = count; }).catch(() => {});
  });
  async function openSource() {
    if (!source) return;
    sourceFailure = "";
    try { if (opener) await opener(track, source.url); else await call("open_external_url", { url: source.url }); onClose(); }
    catch (error) { sourceFailure = String(error); }
  }
  const full = $derived(!queueOnly);
  /** A browser guest sees only what the host's permissions (`get_my_permissions`) allow; the server still enforces every switch. */
  const guest = $derived(Boolean(webDevice.active?.guest));
  /** Every context gets the full canonical set: a call site's prop wins, the app-wide default fills the rest. */
  const handlers = $derived.by<ActionHandlers>(() => {
    const h: ActionHandlers = {};
    const dflt = <K extends keyof TrackMenuDefaults>(key: K) => full && !group ? defaults?.[key] : undefined;
    // The queue-only (guest) menu has no defaults: it offers exactly what the caller passes.
    const bind = (own: (() => void) | undefined, fallback: ((t: Track) => void) | undefined) => own ?? (fallback ? () => fallback(track) : undefined);
    h.play = bind(onPlay, dflt("play"));
    h.radio = full ? onRadio ? { run: onRadio, disabled: radioBusy, label: radioBusy ? "Finding radio…" : undefined } : (dflt("radio") ? { run: () => dflt("radio")!(track), disabled: radioBusy, label: radioBusy ? "Finding radio…" : undefined } : undefined) : undefined;
    h.next = bind(onNext, dflt("next"));
    h.queue = bind(onQueue, dflt("queue"));
    if (full) {
      h.like = bind(onFavorite, dflt("favorite")) ? { run: bind(onFavorite, dflt("favorite")), label: favorite ? "Remove from Liked Songs" : "Add to Liked Songs", filled: favorite } : undefined;
      h.playlist = bind(onPlaylist, dflt("playlist"));
      h.artist = bind(onArtist, dflt("artist"));
      const goAlbum = onGoToAlbum ?? (dflt("album") ? dflt("album")!(track) : undefined);
      h.album = goAlbum ? { run: goAlbum, label: albumActionLabel } : onGoToAlbumUnavailable ? { disabled: true, reason: "Album link unavailable for this track." } : undefined;
      h.searchYouTube = bind(onSearchYouTube, dflt("searchYouTube"));
      h.details = bind(onDetails, dflt("details"));
      h.note = bind(onAddNote, dflt("note"));
      h.download = bind(onDownload, dflt("download")) ? { run: bind(onDownload, dflt("download")), label: track.localAvailability === "missing" ? "Re-download…" : "Download…" } : undefined;
      if (bookmarksContext && bookmarkCount) h.bookmarks = { run: () => bookmarksContext.open(track), label: `Bookmarks (${bookmarkCount})` };
      if (description) h.description = { run: () => { showDescription = true; }, keepOpen: true };
      h.credits = onShowRecordingCredits;
      h.chapters = onCheckChapters;
      h.moreInfo = onMoreInfo;
      h.locate = onLocate;
      h.removeRecord = onRemoveFileRecord;
      h.mpv = onOpenMpv;
      if (!group) {
        if (webDevice.active && webDevice.allowed.saveToDevice && !inAndroidApp()) h.deviceDownload = () => void webDevice.downloadTrack(track.id, track.title);
        h.copyYouTube = bind(undefined, dflt("copyYouTube"));
        h.share = onShare ? { run: onShare, label: shareLabel } : undefined;
        h.source = onOpenSource ? { run: onOpenSource, className: "source-action" } : source ? { run: openSource, keepOpen: true, label: `Open on ${source.label}`, ariaLabel: `Open ${track.title} on ${source.label}`, className: "source-action" } : undefined;
      }
      h.select = onSelect;
    }
    h.removeFromPlaylist = onRemoveFromPlaylist;
    h.removeFromQueue = onRemoveFromQueue;
    h.removeFromHistory = onRemoveFromHistory;
    h.removeRecordings = onRemove;
    const party = webDevice.partyPage;
    if (party) {
      const queue = bind(onQueue, dflt("queue")) ?? bind(onPlay, dflt("play"));
      const catalog = party.catalogPages || party.library;
      return {
        queue: queue && !group ? { run: queue, label: PARTY_ADD } : undefined,
        next: party.playNext && !group ? h.next : undefined,
        artist: catalog ? h.artist : undefined, album: catalog ? h.album : undefined,
        like: party.personal ? h.like : undefined, playlist: party.browserPlaylists ? h.playlist : undefined,
        details: h.details, removeFromHistory: h.removeFromHistory, removeFromPlaylist: h.removeFromPlaylist,
      };
    }
    return guest ? limitToGuest(h, webDevice.allowed) : h;
  });
  const activeContexts = $derived([...contexts, ...(onRemoveFromPlaylist ? ["playlist"] : []), ...(onRemoveFromQueue ? ["queue"] : []), ...(onRemoveFromHistory ? ["history"] : []), ...(onRemove ? ["collection"] : [])]);
  // In the Downloaded tracks list, a file that is there has nothing left to download.
  const omit = $derived(downloadedList && track.localAvailability === "available" ? ["download"] : []);
  const groups = $derived(buildActionGroups("track", handlers, { contexts: activeContexts, hideDisabled: queueOnly || guest, omit }));
</script>
{#if showDescription && description}<VideoDescriptionDialog title={track.title} text={description} {onClose} />{:else}
<ActionSheet class={menuClass} label={`Actions for ${track.title}`} title={track.title} subtitle={track.artist || undefined} closeLabel="Close track actions" {anchor} {anchorRect} {playerHeight} {groups} {onClose}>
  {#snippet badge()}{#if !group && (track.localAvailability === "available" || (!track.localAvailability && track.localPath))}<span class="downloaded"><span aria-hidden="true">✓</span> Downloaded</span>{/if}{/snippet}
  {#snippet extra()}
    {#if !group && !queueOnly && !guest && origin && openerForChapter?.enabled}
      <button type="button" class="sheet-row" onclick={() => { openerForChapter.open(origin); onClose(); }}><MenuIcon name="play"/><span>Go to original video</span></button>
    {/if}
    {#each moreActions as action (action.id)}
      <button type="button" class={["sheet-row more-action", action.className]} class:danger={action.destructive} class:destructive={action.destructive} data-action={action.id} disabled={action.disabled} title={action.reason} onclick={() => { onClose(); action.run(); }}><MenuIcon name={action.icon}/><span>{action.label}</span></button>
    {/each}
    {#if sourceFailure}<p role="alert" class="source-failure">{sourceFailure}</p>{/if}
    {#if catalogAlternatives.length}
      <button type="button" class="menu-section sheet-row" aria-expanded={showCatalogAlternatives} onclick={() => showCatalogAlternatives = !showCatalogAlternatives}>
        <MenuIcon name="swap"/><span>Sources and editions</span>
      </button>
      {#if showCatalogAlternatives}
        {#each catalogAlternatives as alternative}
          <button type="button" class="catalog-alternative sheet-row" title={[alternative.title, alternative.subtitle].filter(Boolean).join(" · ")} onclick={() => { onClose(); alternative.play(); }}>
            <MenuIcon name="play"/><span>Play from {alternative.label}<small>{alternative.title}{alternative.subtitle ? ` · ${alternative.subtitle}` : ""}</small></span>
          </button>
        {/each}
      {/if}
    {/if}
  {/snippet}
</ActionSheet>
{/if}
<style>
  .catalog-alternative{padding-inline-start:18px}.catalog-alternative small{display:block;color:var(--muted);font-size:.75rem}
  .source-failure{margin:4px 8px;color:var(--danger,#e79a93);font-size:12px}
  .downloaded{display:flex;align-items:center;gap:5px;width:max-content;margin-top:7px;padding:3px 7px;border:1px solid color-mix(in srgb,var(--accent) 55%,var(--line));border-radius:var(--preset-corner, 999px);color:var(--accent);font-size:10px;font-weight:650}.downloaded span{display:grid;place-items:center;width:14px;height:14px;border-radius:50%;background:color-mix(in srgb,var(--accent) 20%,transparent)}
</style>
