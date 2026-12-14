<script lang="ts">
  import { isPhone } from "./lib/phone.svelte";
  const phone = $derived(isPhone());
  let toolsOpen = $state(false);
  /** Phone: one bottom sheet at a time. "download" is the second step of "actions". */
  let sheet = $state<null | "actions" | "download" | "tools">(null);
  let filterOpen = $state(false);
  let selectRequest = $state(0);
  async function sheetRun(action: () => unknown) { sheet = null; await action(); }
  function toggleTools(event: MouseEvent) {
    toolsOpen = !toolsOpen;
    if (!toolsOpen) return;
    const album = (event.currentTarget as HTMLElement).closest(".album-detail");
    if (album?.classList.contains("owns-scroll")) album.scrollTop = 0;
    else album?.scrollIntoView({ block: "start" });
  }
  import type { ArtistReleaseRef } from "./lib/artist-types";
  import { albumOwnershipCounts } from "./lib/album-ownership.svelte";
  import ArtistBanner from "./ArtistBanner.svelte";
  import CollectionActions from "./CollectionActions.svelte";
  import { dismissDetails } from "./lib/dismiss";
  import { musicBrainzCover } from "./lib/catalog-artwork";
  import type { ComponentProps, Snippet } from "svelte";
  import { onDestroy } from "svelte";
  import { call } from "./lib/api";
  import { transport } from "./lib/transport";
  import { albumLidarrStanding, destinationAvailability, downloadAlbumOnServer, serverLabel, lidarrBadgeLabel, type LidarrStanding } from "./lib/server-downloads";
  import { serverDownloads } from "./lib/server-downloads.svelte";
  import { webDevice } from "./lib/web-device.svelte";
  import { currentAlbumIndex } from "./lib/album-playback-edition";
  import TrackList from "./TrackList.svelte";
  import NoteCard from "./NoteCard.svelte";
  import ListFilter from "./ListFilter.svelte";
  import TrackDurationFilter from "./TrackDurationFilter.svelte";
  import MenuIcon from "./MenuIcon.svelte";
  import PhoneSheet from "./PhoneSheet.svelte";
  import { classicalTrackListRows, type WorkProgramme } from "./lib/classical-works";
  import type { AlbumDetailMetadata, AlbumDetailSelectOption, AlbumLoudnessAnalysisStart, AlbumLoudnessAnalysisStatus } from "./lib/album-detail-view";
  import type { LoudnessResourceIdentity } from "./lib/loudness-normalization";
  import type { Track } from "./lib/types";
  import { NOTES_CHANGED_EVENT, notedTrackIds } from "./lib/notes";
  import type { ArtworkLookup } from "./lib/visible-artwork";

  type SharedTrackListProps = Omit<ComponentProps<typeof TrackList>, "presentation">;
  let {
    metadata, artworkLookup, albumTracks, resolveAlbumTracks, actionTrackCount = albumTracks.length, ownershipTotal = actionTrackCount, ownershipRelease, analysisScopeComplete = true, analysisUnavailableReason = "Album analysis requires the complete album track list.", analysisIdentity, loading = false, ownsScroll = true, onArtistClick,
    onPlayAlbum, onQueueAlbum, playAlbumLabel = "▶ Play album", queueAlbumLabel = "＋ Queue album", onDownloadAlbum, downloadAlbumLabel = "Download album", onSearchAlbumSoulseek, onSearchAlbumYouTube, soulseekSearchAvailable = false,
    onAddAlbumToPlaylist, onSaveAlbum, saveAlbumLabel = "Save album", onSaveLoadedTracks, saveLoadedTracksLabel = "Save loaded tracks", saving = false,
    onAnalyzeLoudness, analysisTargetLabel = "this album", trackListProps,
    filterValue = "", onFilterChange, sortValue = "sourceOrder", sortOptions = [], onSortChange,
    sortDirection = "asc", onDirectionChange, availabilityValue = "all", availabilityOptions = [], onAvailabilityChange,
    minDuration = "", maxDuration = "", onDurationChange,
    headerActions, moreActions, scopeHelp, notices, actionStatus = "", visibleTrackCount = 0, loadingMessage = "Loading tracks…", emptyMessage = "No tracks are available.",
  }: {
    metadata: AlbumDetailMetadata; albumTracks: Track[]; resolveAlbumTracks?: () => Promise<Track[]>; actionTrackCount?: number; ownershipTotal?: number | null; ownershipRelease?: ArtistReleaseRef["release"]; analysisScopeComplete?: boolean; analysisUnavailableReason?: string; analysisIdentity: string; loading?: boolean; ownsScroll?: boolean;
    artworkLookup?: ArtworkLookup;
    onArtistClick?: (artist: string) => void;
    onPlayAlbum: (tracks: Track[], resource: LoudnessResourceIdentity | null) => void | Promise<void>;
    onQueueAlbum: (tracks: Track[], resource: LoudnessResourceIdentity | null) => void | Promise<void>;
    playAlbumLabel?: string; queueAlbumLabel?: string; onDownloadAlbum?: (tracks: Track[]) => unknown | Promise<unknown>; downloadAlbumLabel?: string;
    onSearchAlbumSoulseek?: () => unknown | Promise<unknown>; onSearchAlbumYouTube?: () => void; soulseekSearchAvailable?: boolean;
    onAddAlbumToPlaylist?: (tracks: Track[], title: string) => void | Promise<void>;
    onSaveAlbum?: (tracks: Track[]) => void | Promise<void>; saveAlbumLabel?: string;
    onSaveLoadedTracks?: (tracks: Track[]) => void | Promise<void>; saveLoadedTracksLabel?: string; saving?: boolean;
    onAnalyzeLoudness?: (tracks: Track[], gapSeconds: number) => Promise<AlbumLoudnessAnalysisStart>;
    analysisTargetLabel?: string;
    trackListProps: SharedTrackListProps;
    filterValue?: string; onFilterChange?: (value: string) => void;
    sortValue?: string; sortOptions?: AlbumDetailSelectOption[]; onSortChange?: (value: string) => void;
    sortDirection?: "asc" | "desc"; onDirectionChange?: (value: "asc" | "desc") => void;
    availabilityValue?: string; availabilityOptions?: AlbumDetailSelectOption[]; onAvailabilityChange?: (value: string) => void;
    minDuration?: string; maxDuration?: string; onDurationChange?: (minimum: string, maximum: string) => void;
    headerActions?: Snippet; moreActions?: Snippet; scopeHelp?: Snippet; notices?: Snippet; actionStatus?: string;
    visibleTrackCount?: number; loadingMessage?: string; emptyMessage?: string;
  } = $props();
  const saveAllLabel = $derived(saveLoadedTracksLabel === "Save loaded tracks" ? "Save all tracks" : saveLoadedTracksLabel);

  const ownership = albumOwnershipCounts(() => loading ? [] : [{
    key: analysisIdentity, tracks: albumTracks, total: ownershipTotal, release: ownershipRelease,
  }]);
  // Connected to a server (web UI or remote mode) an album downloads on the server; the desktop app in
  // local mode downloads to this device. A guest session cannot download.
  const serverAlbum = destinationAvailability().server;
  const deviceAlbum = !transport().capabilities().web && !webDevice.active;
  const downloadAllowed = $derived(Boolean(onDownloadAlbum) && (serverAlbum || deviceAlbum));
  let lidarrStanding = $state<LidarrStanding>("absent");
  let downloadActions = $state<HTMLDetailsElement | null>(null);
  let moreMenu = $state<HTMLDetailsElement | null>(null);
  let loudnessAnalysisJobId = $state("");
  let loudnessAnalysisState = $state<"idle" | "running" | "completed" | "failed" | "cancelled">("idle");
  let loudnessAnalysisProgress = $state("");
  let loudnessAnalysisError = $state("");
  let loudnessAlbumResource = $state<LoudnessResourceIdentity | null>(null);
  let loudnessPlaybackTracks = $state<Track[]>([]);
  let loudnessAnalysisGeneration = 0;
  let activeAnalysisIdentity = "";
  let localActionStatus = $state("");
  let actionOwnerGeneration = 0;
  let destroyed = false;
  // "Has note": keep the album's tracks that carry their own note (the album
  // note itself applies to every track, so it does not narrow anything).
  let notedOnly = $state(false);
  let notedIds = $state<Set<string> | null>(null);
  let notedRevision = $state(0);
  $effect(() => {
    const refresh = () => notedRevision++;
    window.addEventListener(NOTES_CHANGED_EVENT, refresh);
    return () => window.removeEventListener(NOTES_CHANGED_EVENT, refresh);
  });
  $effect(() => {
    void notedRevision;
    if (!notedOnly) { notedIds = null; return; }
    let current = true;
    void notedTrackIds(trackListProps.tracks).then(ids => { if (current) notedIds = ids; }).catch(() => { if (current) notedIds = new Set(); });
    return () => { current = false; };
  });
  const noteFiltered = $derived(notedOnly && notedIds !== null);
  const listProps = $derived.by(() => {
    if (!noteFiltered) return trackListProps;
    const keep = trackListProps.tracks.map(track => notedIds!.has(track.id));
    const pick = <T,>(items: T[] | undefined) => items?.filter((_, index) => keep[index]);
    return { ...trackListProps, tracks: pick(trackListProps.tracks)!, rowKeys: pick(trackListProps.rowKeys), orderedRows: undefined };
  });
  // Filtering and sorting retain the original track references. Resolve ties
  // before filtering so hiding one duplicate cannot manufacture a match.
  const currentTrack = $derived(albumTracks[currentAlbumIndex(trackListProps.playingTrack, albumTracks)]);
  const visibleCount = $derived(noteFiltered ? listProps.tracks.length : visibleTrackCount || trackListProps.tracks.length);
  const workRows = $derived(
    !noteFiltered && !loading && !trackListProps.orderedRows && !filterValue.trim() && sortValue === "sourceOrder" && sortDirection === "asc"
      && availabilityValue === "all" && !minDuration && !maxDuration && trackListProps.tracks.length === actionTrackCount
      ? classicalTrackListRows(trackListProps.tracks, trackListProps.rowKeys)
      : undefined,
  );

  async function resolveActionTracks(): Promise<Track[]> {
    const owner = actionOwnerGeneration;
    const identity = analysisIdentity;
    const tracks = resolveAlbumTracks ? await resolveAlbumTracks() : albumTracks;
    if (owner !== actionOwnerGeneration || identity !== analysisIdentity) throw new Error("This album changed while loading its tracks. Try again.");
    return tracks;
  }

  function resetAnalysis(identity: string) {
    if (identity === activeAnalysisIdentity) return;
    activeAnalysisIdentity = identity;
    toolsOpen = false;
    actionOwnerGeneration++;
    localActionStatus = "";
    if (loudnessAnalysisJobId) void call("cancel_loudness_analysis", { jobId: loudnessAnalysisJobId }).catch(() => {});
    loudnessAnalysisGeneration++;
    loudnessAnalysisJobId = ""; loudnessAnalysisState = "idle"; loudnessAnalysisProgress = "";
    loudnessAnalysisError = ""; loudnessAlbumResource = null; loudnessPlaybackTracks = [];
  }
  $effect(() => resetAnalysis(analysisIdentity));
  // "In Lidarr" / "Wanted in Lidarr", when the server has Lidarr set up.
  $effect(() => {
    if (!serverAlbum || loading || !albumTracks.length) { lidarrStanding = "absent"; return; }
    const tracks = albumTracks, title = metadata.title, artist = metadata.artist;
    let current = true;
    void albumLidarrStanding(artist, title, tracks).then((standing) => { if (current) lidarrStanding = standing; });
    return () => { current = false; };
  });
  onDestroy(() => {
    destroyed = true;
    const jobId = loudnessAnalysisJobId;
    actionOwnerGeneration++;
    loudnessAnalysisGeneration++;
    if (jobId) void call("cancel_loudness_analysis", { jobId }).catch(() => {});
  });

  function closeMenus(event: KeyboardEvent) {
    if (event.key !== "Escape") return;
    const activeMenu = [downloadActions, moreMenu].find(menu => menu?.open && menu.contains(event.target as Node));
    if (!activeMenu) return;
    event.preventDefault();
    activeMenu.open = false;
    activeMenu.querySelector<HTMLElement>("summary")?.focus();
  }
  function openMenu(which: "download" | "more") {
    if (which === "download" && moreMenu) moreMenu.open = false;
    if (which === "more" && downloadActions) downloadActions.open = false;
    const active = which === "download" ? downloadActions : moreMenu;
    requestAnimationFrame(() => fitMenuToDetail(active));
  }
  function openAlbumContextMenu(event: MouseEvent) {
    if (event.defaultPrevented) return;
    if (phone) {
      event.preventDefault();
      sheet = "actions";
      return;
    }
    if (!moreMenu) return;
    event.preventDefault();
    moreMenu.open = true;
    openMenu("more");
    moreMenu.querySelector<HTMLElement>("summary")?.focus();
  }
  function fitMenuToDetail(menu: HTMLDetailsElement | null) {
    if (!menu?.open) return;
    const panel = menu.querySelector<HTMLElement>(".menu-content");
    const detail = menu.closest<HTMLElement>(".album-detail");
    if (!panel || !detail) return;
    panel.style.left = "auto";
    panel.style.right = "0px";
    const panelRect = panel.getBoundingClientRect();
    const menuRect = menu.getBoundingClientRect();
    const detailRect = detail.getBoundingClientRect();
    const leftEdge = detailRect.left + 8;
    const rightEdge = detailRect.left + detail.clientWidth - 8;
    if (panelRect.left < leftEdge) {
      panel.style.left = `${leftEdge - menuRect.left}px`;
      panel.style.right = "auto";
    } else if (panelRect.right > rightEdge) {
      panel.style.right = `${menuRect.right - rightEdge}px`;
    }
  }
  function refitOpenMenus() {
    fitMenuToDetail(downloadActions);
    fitMenuToDetail(moreMenu);
  }

  async function analyzeAlbumLoudness() {
    if (!onAnalyzeLoudness || !analysisScopeComplete || loading || actionTrackCount < 2 || loudnessAnalysisState === "running") return;
    const generation = ++loudnessAnalysisGeneration;
    loudnessAnalysisState = "running"; loudnessAnalysisError = "";
    loudnessAnalysisProgress = "Preparing selected local tracks…";
    loudnessAlbumResource = null; loudnessPlaybackTracks = [];
    try {
      const actionTracks = await resolveActionTracks();
      if (generation !== loudnessAnalysisGeneration) return;
      if (!analysisScopeComplete) throw new Error(analysisUnavailableReason);
      if (actionTracks.length < 2) throw new Error("At least two complete album tracks are required for analysis.");
      const started = await onAnalyzeLoudness(actionTracks, 0);
      if (generation !== loudnessAnalysisGeneration) {
        void call("cancel_loudness_analysis", { jobId: started.jobId }).catch(() => {});
        return;
      }
      loudnessAnalysisJobId = started.jobId;
      loudnessPlaybackTracks = started.playbackTracks;
      while (generation === loudnessAnalysisGeneration) {
        const status = await call<AlbumLoudnessAnalysisStatus>("get_loudness_analysis_status", { jobId: started.jobId });
        if (generation !== loudnessAnalysisGeneration) return;
        loudnessAnalysisProgress = `${status.completed} of ${status.total} tracks analyzed`;
        if (status.status === "completed") {
          if (!status.resource || status.resource.scope !== "album") throw new Error("Album analysis completed without its exact programme identity.");
          loudnessAlbumResource = status.resource;
          loudnessAnalysisState = "completed";
          loudnessAnalysisProgress = `Album programme analyzed with no added inter-track silence. Play or queue ${analysisTargetLabel} to use its measured album gain.`;
          loudnessAnalysisJobId = "";
          return;
        }
        if (status.status === "failed") throw new Error(status.error || "Album loudness analysis failed.");
        if (status.status === "cancelled") {
          loudnessAnalysisState = "cancelled"; loudnessAnalysisProgress = "Album analysis cancelled."; loudnessAnalysisJobId = ""; return;
        }
        await new Promise(resolve => setTimeout(resolve, 700));
      }
    } catch (failure) {
      if (generation === loudnessAnalysisGeneration) {
        loudnessAnalysisState = "failed";
        loudnessAnalysisError = failure instanceof Error ? failure.message : String(failure);
        loudnessAnalysisProgress = ""; loudnessAnalysisJobId = "";
      }
    }
  }
  async function cancelAlbumLoudnessAnalysis() {
    const jobId = loudnessAnalysisJobId;
    loudnessAnalysisGeneration++;
    loudnessAnalysisJobId = ""; loudnessAnalysisState = "cancelled";
    loudnessAnalysisProgress = "Album analysis cancelled.";
    if (jobId) await call("cancel_loudness_analysis", { jobId }).catch(() => {});
  }
  async function playAlbum() {
    localActionStatus = "";
    try {
      const actionTracks = await resolveActionTracks();
      const selectedTracks = loudnessAlbumResource ? loudnessPlaybackTracks : actionTracks;
      await onPlayAlbum(selectedTracks, loudnessAlbumResource);
    } catch (failure) { if (!destroyed) localActionStatus = `Could not play album: ${failure instanceof Error ? failure.message : String(failure)}`; }
  }
  async function playWork(programme: WorkProgramme) {
    const owner = actionOwnerGeneration;
    localActionStatus = "";
    try {
      await onPlayAlbum(programme.tracks, null);
    } catch (failure) {
      if (!destroyed && owner === actionOwnerGeneration) {
        localActionStatus = `Could not play work: ${failure instanceof Error ? failure.message : String(failure)}`;
      }
    }
  }
  /** Shuffle in the compact header action row. */
  async function shuffleAlbum() {
    localActionStatus = "";
    try {
      const actionTracks = [...(loudnessAlbumResource ? loudnessPlaybackTracks : await resolveActionTracks())];
      for (let i = actionTracks.length - 1; i > 0; i--) { const j = Math.floor(Math.random() * (i + 1)); [actionTracks[i], actionTracks[j]] = [actionTracks[j]!, actionTracks[i]!]; }
      await onPlayAlbum(actionTracks, loudnessAlbumResource);
    } catch (failure) { if (!destroyed) localActionStatus = `Could not shuffle album: ${failure instanceof Error ? failure.message : String(failure)}`; }
  }
  async function queueAlbum() {
    localActionStatus = "";
    try {
      const actionTracks = await resolveActionTracks();
      const selectedTracks = loudnessAlbumResource ? loudnessPlaybackTracks : actionTracks;
      await onQueueAlbum(selectedTracks, loudnessAlbumResource);
    } catch (failure) { if (!destroyed) localActionStatus = `Could not queue album: ${failure instanceof Error ? failure.message : String(failure)}`; }
  }
  function closeDownloadMenu() { if (downloadActions) downloadActions.open = false; }
  async function downloadAlbum() {
    if (!onDownloadAlbum || loading || actionTrackCount < 1) return;
    localActionStatus = "";
    try {
      const actionTracks = await resolveActionTracks();
      if (serverAlbum) {
        const started = await downloadAlbumOnServer(actionTracks, { name: metadata.title });
        localActionStatus = `Downloading ${metadata.title} on the server (${started.state}).`;
        void serverDownloads.refresh();
        closeDownloadMenu();
        return;
      }
      const receipt = await onDownloadAlbum(actionTracks);
      const result = receipt && typeof receipt === "object" ? receipt as { status?: string; queuedJobs?: unknown[]; failed?: Array<{reason?:string}>; skipped?: unknown[] } : null;
      if (result?.status === "failed" || result?.status === "busy" || result?.status === "empty") throw new Error(result.failed?.[0]?.reason || "No album tracks could be prepared.");
      localActionStatus = result ? `Album request finished: ${result.queuedJobs?.length ?? 0} queued${result.skipped?.length ? `, ${result.skipped.length} need review` : ""}.` : "Album download request sent.";
      closeDownloadMenu();
    } catch (failure) { if (!destroyed) localActionStatus = `Album download failed: ${failure instanceof Error ? failure.message : String(failure)}`; }
  }
  async function searchSoulseek() {
    if (!onSearchAlbumSoulseek || !soulseekSearchAvailable) return;
    try { await onSearchAlbumSoulseek(); localActionStatus = "Opened Soulseek album search."; if (moreMenu) moreMenu.open = false; }
    catch { if (!destroyed) localActionStatus = "Could not open Soulseek album search."; }
  }
  async function runAlbumCallback(label: string, callback: (tracks: Track[]) => unknown | Promise<unknown>) {
    localActionStatus = "";
    try { await callback(await resolveActionTracks()); }
    catch (failure) { if (!destroyed) localActionStatus = `${label}: ${failure instanceof Error ? failure.message : String(failure)}`; }
  }
</script>

<svelte:window onkeydown={closeMenus} onresize={refitOpenMenus} />

{#snippet albumActions()}
      <CollectionActions class="hero-actions" name={metadata.title} disabled={actionTrackCount < 1 || loading} playTitle={playAlbumLabel.replace(/^▶\s*/, "")} onPlay={() => void playAlbum()} onShuffle={() => void shuffleAlbum()}>
        <button disabled={actionTrackCount < 1 || loading} onclick={() => void queueAlbum()}>{queueAlbumLabel}</button>
        {#if downloadAllowed}<details use:dismissDetails class="album-menu album-actions-menu download-menu" bind:this={downloadActions} ontoggle={() => { if (downloadActions?.open) openMenu("download"); }}>
          <summary class="dropdown-trigger" aria-label={`Download album options for ${metadata.title}`}>{downloadAlbumLabel}<MenuIcon name="arrow-down" /></summary>
          <div class="menu-content dropdown-menu" role="group" aria-label={`Download options for ${metadata.title}`}>
            <button class="download-album-action dropdown-option" type="button" disabled={actionTrackCount < 1 || loading} onclick={() => void downloadAlbum()}>{serverAlbum ? `Download ${serverLabel().replace(/^On/, "on")}` : downloadAlbumLabel}</button>
          </div>
        </details>{/if}
        {#if onAddAlbumToPlaylist}<button class="add-album-playlist" disabled={actionTrackCount < 1 || loading} onclick={() => void runAlbumCallback("Could not add album to playlist", items => onAddAlbumToPlaylist?.(items, metadata.title))}>Add to playlist</button>{/if}
        {#if onSaveAlbum}<button disabled={actionTrackCount < 1 || loading || saving} onclick={() => void runAlbumCallback("Could not save album", items => onSaveAlbum?.(items))}>{saveAlbumLabel}</button>{/if}
        {#if onSaveLoadedTracks}<button class="save-album" disabled={actionTrackCount < 1 || loading || saving} onclick={() => void runAlbumCallback("Could not save tracks", items => onSaveLoadedTracks?.(items))}>{saving ? "Saving to Library…" : saveLoadedTracksLabel}</button>{/if}
        {#if metadata.sourceUrl || onAnalyzeLoudness || moreActions || onSearchAlbumYouTube || (onSearchAlbumSoulseek && soulseekSearchAvailable)}<details use:dismissDetails class="album-menu album-actions-menu more-menu" bind:this={moreMenu} ontoggle={() => { if (moreMenu?.open) openMenu("more"); }}>
          <summary class="dropdown-trigger" aria-label={`More album actions for ${metadata.title}`} title="More album actions">⋯</summary>
          <div class="menu-content more-content dropdown-menu" role="group" aria-label={`More album actions for ${metadata.title}`}>
            {#if onSearchAlbumYouTube}<button class="dropdown-option" type="button" onclick={() => { if (moreMenu) moreMenu.open = false; onSearchAlbumYouTube?.(); }}>Search YouTube</button>{/if}
            {#if onSearchAlbumSoulseek && soulseekSearchAvailable}<button class="dropdown-option" type="button" aria-label={`Search album ${metadata.title} on Soulseek`} onclick={() => void searchSoulseek()}>Search album on Soulseek</button>{/if}
            {#if metadata.sourceUrl}
              <a class="album-source dropdown-option" href={metadata.sourceUrl} target="_blank" rel="noreferrer" onclick={() => { if (moreMenu) moreMenu.open = false; }}>{metadata.sourceLabel ? `Open ${metadata.sourceLabel} source ↗` : "Open album source ↗"}</a>
            {/if}
            {#if onAnalyzeLoudness}<section class="album-loudness-analysis" aria-label="Album loudness analysis"><strong>Album loudness</strong>
              <p>Requires local files for every track. Download or import the tracks first. Analysis measures the release without added inter-track silence.</p>
              {#if !analysisScopeComplete}<p role="note">{analysisUnavailableReason}</p>{/if}
              <button class="dropdown-option" disabled={!analysisScopeComplete || actionTrackCount < 2 || loading || loudnessAnalysisState === "running"} title={!analysisScopeComplete ? analysisUnavailableReason : undefined} onclick={() => void analyzeAlbumLoudness()}>{loudnessAnalysisState === "running" ? "Analyzing album…" : loudnessAlbumResource ? "Reanalyze album loudness" : "Analyze album loudness"}</button>
              {#if loudnessAnalysisState === "running"}<button class="dropdown-option" onclick={() => void cancelAlbumLoudnessAnalysis()}>Cancel analysis</button>{/if}
              {#if loudnessAnalysisProgress}<p role="status">{loudnessAnalysisProgress}</p>{/if}
              {#if loudnessAnalysisError}<p role="alert">{loudnessAnalysisError}</p>{/if}
            </section>
            {/if}
            {@render moreActions?.()}
          </div>
        </details>{/if}
      </CollectionActions>
{/snippet}
{#snippet phoneActions()}
      <CollectionActions name={metadata.title} disabled={actionTrackCount < 1 || loading} playTitle={playAlbumLabel.replace(/^▶\s*/, "")} onPlay={() => void playAlbum()} onShuffle={() => void shuffleAlbum()}>
      {#if downloadAllowed}<button type="button" class="collection-download" aria-label={`${downloadAlbumLabel} ${metadata.title}`} title={downloadAlbumLabel} disabled={actionTrackCount < 1 || loading} onclick={() => sheet = "download"}><MenuIcon name="download" /></button>{/if}
      <button type="button" class="collection-more" aria-label="Album actions" aria-haspopup="dialog" onclick={() => sheet = "actions"}>⋯</button>
    </CollectionActions>
{/snippet}
<section class="album-detail" class:tools-open={toolsOpen} class:owns-scroll={ownsScroll} aria-label={`${metadata.title} album`}>
  <ArtistBanner class="album-hero" heading="h1" name={metadata.title} label={metadata.sourceLabel || "Album"}
    artworkUrl={metadata.artworkUrl} artworkFallback={musicBrainzCover(metadata.sourceUrl)} {artworkLookup} ariaLabel="Album overview" actions={phone ? phoneActions : undefined} oncontextmenu={openAlbumContextMenu}>
    {#snippet details()}
      {#if metadata.artistNames?.length}<p class="artists">{#each metadata.artistNames as artist, index}<span>{#if index > 0}<span aria-hidden="true"> · </span>{/if}{#if onArtistClick}<button class="artist-credit" onclick={() => onArtistClick?.(artist)}>{artist}</button>{:else}{artist}{/if}</span>{/each}</p>{:else if metadata.artist}<p class="artists">{#if onArtistClick}<button class="artist-credit" onclick={() => onArtistClick?.(metadata.artist!)}>{metadata.artist}</button>{:else}{metadata.artist}{/if}</p>{/if}
      {#if metadata.year || metadata.scopeLabel}<p class="album-meta release-meta">{metadata.year ?? ""}{#if metadata.scopeLabel}<span>{metadata.year ? " · " : ""}{metadata.scopeLabel}</span>{/if}</p>{/if}
      {#if ownership.label(analysisIdentity)}<p class="album-meta">{ownership.label(analysisIdentity)}</p>{/if}
      {#if lidarrStanding !== "absent"}<p class="album-meta"><span class="lidarr-badge" data-standing={lidarrStanding}>{lidarrBadgeLabel(lidarrStanding)}</span></p>{/if}
      {@render headerActions?.()}
      {#if !phone}{@render albumActions()}{/if}
      {#if actionStatus || localActionStatus}<p class="album-action-status" role="status">{localActionStatus || actionStatus}</p>{/if}
      {#if metadata.trackCountLabel}
        <div class="album-track-scope"><span>{metadata.trackCountLabel}</span>{@render scopeHelp?.()}</div>
      {/if}
    {/snippet}
  </ArtistBanner>
  {#if phone && sheet === "actions"}
    <PhoneSheet label={`Actions for ${metadata.title}`} title="Album actions" onClose={() => sheet = null}>
      <div class="sheet-group">
        <button type="button" class="sheet-row" disabled={actionTrackCount < 1 || loading} onclick={() => void sheetRun(queueAlbum)}><MenuIcon name="queue" /><span>{queueAlbumLabel.replace(/^＋\s*/, "")}</span></button>
        {#if onAddAlbumToPlaylist}<button type="button" class="sheet-row" disabled={actionTrackCount < 1 || loading} onclick={() => void sheetRun(() => runAlbumCallback("Could not add album to playlist", items => onAddAlbumToPlaylist?.(items, metadata.title)))}><MenuIcon name="plus" /><span>Add to playlist</span></button>{/if}
        {#if onSaveAlbum}<button type="button" class="sheet-row" disabled={actionTrackCount < 1 || loading || saving} onclick={() => void sheetRun(() => runAlbumCallback("Could not save album", items => onSaveAlbum?.(items)))}><MenuIcon name="heart" /><span>{saveAlbumLabel}</span></button>{/if}
        {#if onSaveLoadedTracks}<button type="button" class="sheet-row" disabled={actionTrackCount < 1 || loading || saving} onclick={() => void sheetRun(() => runAlbumCallback("Could not save tracks", items => onSaveLoadedTracks?.(items)))}><MenuIcon name="heart" /><span>{saving ? "Saving to Library…" : saveAllLabel}</span></button>{/if}
        {#if downloadAllowed}<button type="button" class="sheet-row" disabled={actionTrackCount < 1 || loading} onclick={() => sheet = "download"}><MenuIcon name="download" /><span>{downloadAlbumLabel}</span><span class="sheet-chevron" aria-hidden="true">›</span></button>{/if}
      </div>
      <div class="sheet-group">
        {#if listProps.tracks.length}<button type="button" class="sheet-row" onclick={() => { sheet = null; selectRequest++; }}><MenuIcon name="select" /><span>Select tracks</span></button>{/if}
        {#if onSearchAlbumYouTube}<button type="button" class="sheet-row" onclick={() => { sheet = null; onSearchAlbumYouTube?.(); }}><MenuIcon name="search" /><span>Search YouTube</span></button>{/if}
        {#if onSearchAlbumSoulseek && soulseekSearchAvailable}<button type="button" class="sheet-row" onclick={() => void sheetRun(searchSoulseek)}><MenuIcon name="search" /><span>Search album on Soulseek</span></button>{/if}
        {#if metadata.sourceUrl}<a class="sheet-row" href={metadata.sourceUrl} target="_blank" rel="noreferrer" onclick={() => sheet = null}><MenuIcon name="external" /><span>{metadata.sourceLabel ? `Open ${metadata.sourceLabel} source` : "Open album source"}</span></a>{/if}
      </div>
      {#if onAnalyzeLoudness || moreActions}
        <div class="sheet-group">
          {#if onAnalyzeLoudness}
            <button type="button" class="sheet-row" disabled={!analysisScopeComplete || actionTrackCount < 2 || loading || loudnessAnalysisState === "running"} onclick={() => void sheetRun(analyzeAlbumLoudness)}><MenuIcon name="info" /><span>{loudnessAnalysisState === "running" ? "Analyzing album…" : "Analyze album loudness"}</span></button>
            {#if !analysisScopeComplete}<p class="sheet-note" role="note">{analysisUnavailableReason}</p>{/if}
          {/if}
          {@render moreActions?.()}
        </div>
      {/if}
    </PhoneSheet>
  {:else if phone && sheet === "download"}
    <PhoneSheet label={`Download options for ${metadata.title}`} title={downloadAlbumLabel} onClose={() => sheet = null} onBack={() => sheet = "actions"}>
      <div class="sheet-group">
        <button type="button" class="sheet-row download-album-action" disabled={actionTrackCount < 1 || loading} onclick={() => void sheetRun(downloadAlbum)}><MenuIcon name="download" /><span>{serverAlbum ? `Download ${serverLabel().replace(/^On/, "on")}` : "Download to this device"}</span></button>
        <p class="sheet-note">{serverAlbum ? "The server downloads the album into its library." : "You can pick the source for each track in the download chooser."}</p>
      </div>
    </PhoneSheet>
  {:else if phone && sheet === "tools"}
    <PhoneSheet label="Sort and filter tracks" title="Sort & filter" onClose={() => sheet = null}>
      <div class="sheet-group">
        {#if sortOptions.length}<label class="sheet-row"><span>Sort by</span><select aria-label="Sort tracks" value={sortValue} onchange={event => onSortChange?.(event.currentTarget.value)}>{#each sortOptions as option (option.value)}<option value={option.value} disabled={option.disabled}>{option.label}</option>{/each}</select></label>{/if}
        <label class="sheet-row"><span>Has note</span><input type="checkbox" aria-label="Has note" bind:checked={notedOnly} /></label>
        {#if onDirectionChange}<label class="sheet-row"><span>Direction</span><select aria-label="Sort direction" value={sortDirection} onchange={event => onDirectionChange?.(event.currentTarget.value as "asc" | "desc")}><option value="asc">Ascending</option><option value="desc">Descending</option></select></label>{/if}
        {#if availabilityOptions.length}<label class="sheet-row"><span>Availability</span><select aria-label="Track availability" value={availabilityValue} onchange={event => onAvailabilityChange?.(event.currentTarget.value)}>{#each availabilityOptions as option (option.value)}<option value={option.value} disabled={option.disabled}>{option.label}</option>{/each}</select></label>{/if}
      </div>
      {#if onDurationChange}<div class="sheet-group"><TrackDurationFilter inline {minDuration} {maxDuration} includeDuration onchange={onDurationChange} /></div>{/if}
    </PhoneSheet>
  {/if}
  {#if albumTracks[0]?.album}<NoteCard kind="album" label={metadata.title} args={{ trackId: albumTracks[0].id }} heading="Album note" addLabel="Add album note" />{/if}
  {#if phone}
    <div class="phone-list-tools" role="group" aria-label="Track list tools">
      <span class="phone-list-count">{visibleCount} {visibleCount === 1 ? "track" : "tracks"}</span>
      <button type="button" aria-label="Filter tracks" aria-expanded={filterOpen || Boolean(filterValue)} onclick={() => filterOpen = !filterOpen}><MenuIcon name="search" /></button>
      <button type="button" aria-label="Sort and filter" aria-haspopup="dialog" onclick={() => sheet = "tools"}><svg aria-hidden="true" width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"><path d="M4 7h16M7 12h10M10 17h4" /></svg></button>
    </div>
    {#if filterOpen || filterValue}<input class="phone-filter-input" aria-label="Filter tracks field" placeholder="Filter tracks" value={filterValue} oninput={event => onFilterChange?.(event.currentTarget.value)} />{/if}
  {:else}
  <h2 class="album-tracks-title">Tracks <span>{visibleCount}</span></h2>
  <div class="track-controls sticky-toolbar compact-track-filter-bar">
    <ListFilter bind:value={() => filterValue, value => onFilterChange?.(value)} label="Filter tracks" placeholder="Filter tracks" />
    <label class="notes-filter"><input type="checkbox" aria-label="Has note" bind:checked={notedOnly} /> Has note</label>
    {#if sortOptions.length}<select aria-label="Sort tracks" value={sortValue} onchange={event => onSortChange?.(event.currentTarget.value)}>{#each sortOptions as option (option.value)}<option value={option.value} disabled={option.disabled}>{option.label}</option>{/each}</select>{/if}
    {#if onDirectionChange || availabilityOptions.length || onDurationChange}
      <TrackDurationFilter {minDuration} {maxDuration} includeDuration={Boolean(onDurationChange)} onchange={onDurationChange}
        extraFiltersActive={sortDirection !== "asc" || (availabilityOptions.length > 0 && availabilityValue !== availabilityOptions[0]?.value)}>
        {#snippet extraFilters()}
          {#if onDirectionChange}<label>Direction<select aria-label="Sort direction" value={sortDirection} onchange={event => onDirectionChange?.(event.currentTarget.value as "asc" | "desc")}><option value="asc">Ascending</option><option value="desc">Descending</option></select></label>{/if}
          {#if availabilityOptions.length}<label>Availability<select aria-label="Track availability" value={availabilityValue} onchange={event => onAvailabilityChange?.(event.currentTarget.value)}>{#each availabilityOptions as option (option.value)}<option value={option.value} disabled={option.disabled}>{option.label}</option>{/each}</select></label>{/if}
        {/snippet}
      </TrackDurationFilter>
    {/if}
  </div>
  {/if}
  {@render notices?.()}
  {#if listProps.tracks.length}<TrackList {...listProps} isCurrentRow={listProps.isCurrentRow ?? (listProps.playingTrack ? track => track === currentTrack : undefined)} showLibraryStatus libraryMembership={ownership.ids(analysisIdentity)} orderedRows={workRows ?? listProps.orderedRows} onPlayWork={playWork} presentation="playlist" hideSelectStart={phone} {selectRequest} />{:else}<p class="empty-message" role={loading || (notedOnly && notedIds === null) ? "status" : undefined}>{loading ? loadingMessage : noteFiltered ? "No tracks on this album have a note." : emptyMessage}</p>{/if}
</section>

<style>
  .compact-track-filter-bar .notes-filter{display:inline-flex;flex-direction:row;align-self:center;align-items:center;gap:.3rem;font-size:.82rem;color:var(--muted,#a3a8ae);white-space:nowrap}.notes-filter input[type=checkbox]{flex:0 0 auto;width:16px;height:16px;min-width:0;padding:0;margin:0}
  .lidarr-badge{display:inline-block;padding:1px 9px;border:1px solid var(--line);border-radius:999px;font-size:11px;font-weight:650;color:var(--text,#eee)}.lidarr-badge[data-standing="wanted"]{border-color:color-mix(in srgb,#d9a21b 70%,var(--line));color:#d9a21b}.lidarr-badge[data-standing="inLidarr"]{border-color:color-mix(in srgb,#2e9e5b 70%,var(--line));color:#2e9e5b}
  .album-tracks-title { margin: 0; }
  .album-track-scope { display:flex; flex-wrap:wrap; align-items:center; gap:6px; }
  .album-detail{display:flex;flex-direction:column;gap:1rem;min-width:0;min-height:0;padding:1rem;color:var(--text,#eee);background:var(--panel,#17191c);border-radius:12px;box-sizing:border-box}.album-detail.owns-scroll{height:100%;overflow:auto;flex:1}.album-detail:not(.owns-scroll){height:auto;overflow:visible;flex-shrink:0}.album-detail input,.album-detail select{font:inherit;color:inherit;background:var(--surface);border:1px solid var(--line);border-radius:var(--button-radius,7px);padding:.5rem .65rem}.artists{overflow-wrap:anywhere}.artists,.album-meta{margin:.35rem 0;color:var(--muted,#a3a8ae)}.artist-credit{max-width:100%;border:0!important;background:transparent!important;padding:0!important;text-align:left;white-space:normal;overflow-wrap:anywhere;text-decoration:underline}
  .album-menu{position:relative}
  .album-menu summary{display:flex;align-items:center;justify-content:space-between;gap:8px;padding:5px 8px;cursor:pointer;list-style:none;white-space:nowrap}
  .album-menu summary::-webkit-details-marker{display:none}
  .album-menu summary :global(svg){width:14px;height:14px;flex:none;color:var(--muted)}
  .album-menu[open] summary :global(svg){transform:rotate(180deg)}
  .menu-content{position:absolute;z-index:5;top:calc(100% + 4px);right:0;display:grid;gap:2px;min-width:210px;max-width:min(330px,calc(100vw - 2rem))}
  .more-content strong{font-size:.85rem}
  .more-content p{margin:0;color:var(--muted);font-size:.78rem;line-height:1.4}
  .album-loudness-analysis{display:grid;gap:.4rem;padding:6px 8px}
  .more-menu{margin-inline-start:auto}
  .more-menu summary{min-width:34px;justify-content:center;font-size:1.2rem}
  .album-track-scope,.album-action-status{margin:.35rem 0 0;color:var(--muted,#a3a8ae);font-size:.82rem}.album-tracks-title{margin:0;font-size:1.1rem}.album-tracks-title span{color:var(--muted,#a3a8ae);font-size:.8rem;font-weight:400}.track-controls{display:flex;flex-wrap:wrap;align-items:center;gap:.4rem;min-width:0}.track-controls input,.track-controls select{height:34px;min-height:34px;box-sizing:border-box;padding:.3rem .5rem;font-size:.8rem}.track-controls input{min-width:6.75rem}.track-controls label{display:flex;align-items:center;gap:.25rem;color:var(--muted,#a3a8ae);font-size:.8rem}.album-detail button:focus-visible,.album-detail input:focus-visible,.album-detail select:focus-visible,.album-menu summary:focus-visible{outline:2px solid var(--accent,#b8ec8c);outline-offset:2px}.track-controls input{color:var(--text,#eee)}
  @media(max-width:620px){.album-detail{padding:.7rem}.track-controls{width:100%}.track-controls input{flex:1;min-width:0}.menu-content{max-width:calc(100vw - 1.4rem)}}
  .album-detail{container-name:album-detail;container-type:inline-size}
  .album-detail > :global(.album-hero:has(.album-menu[open])) { z-index: 5; }
  .phone-list-tools { display: flex; align-items: center; gap: 4px; min-height: 44px; }
  .phone-list-count { flex: 1; color: var(--muted); font-size: .9rem; }
  .phone-list-tools button { display: grid; place-items: center; width: 44px; height: 44px; padding: 0; background: transparent; border: 0; border-radius: var(--button-radius); color: var(--text); }
  .phone-filter-input { width: 100%; min-height: 44px; box-sizing: border-box; }
  .album-detail.owns-scroll { --album-top-inset: 1rem; --sticky-bleed: 0px; padding-block-start: 0; }
  .album-detail.owns-scroll > :global(.album-hero) { margin-block-start: var(--album-top-inset); }
  @media(max-width:620px) { .album-detail.owns-scroll { --album-top-inset: .7rem; } }
</style>
