<script lang="ts">
  import { setScrollTop } from "./lib/page-scroll";
  import { isPhone, isPhoneLandscape, isSmallPhone } from "./lib/phone.svelte";
  const phone = $derived(isPhone());
  let toolsOpen = $state(false);
  /** Phone: one bottom sheet at a time ("tools" = sort and filter). The album actions are the shared ActionSheet. */
  let sheet = $state<null | "tools">(null);
  let albumMenuOpen = $state(false);
  let albumMenuAnchor = $state<{ left: number; top: number; right: number; bottom: number } | null>(null);
  function openAlbumMenu(trigger?: Element | null) {
    const box = trigger?.getBoundingClientRect();
    albumMenuAnchor = box ? { left: box.left, top: box.top, right: box.right, bottom: box.bottom } : null;
    albumMenuOpen = true;
  }
  let selectRequest = $state(0);
  function toggleTools(event: MouseEvent) {
    toolsOpen = !toolsOpen;
    if (!toolsOpen) return;
    const album = (event.currentTarget as HTMLElement).closest(".album-detail");
    if (album?.classList.contains("owns-scroll")) setScrollTop(album as HTMLElement, 0);
    else album?.scrollIntoView({ block: "start" });
  }
  import type { ArtistReleaseRef } from "./lib/artist-types";
  import { albumOwnershipCounts } from "./lib/album-ownership.svelte";
  import AlbumHeader from "./AlbumHeader.svelte";
  import { musicBrainzCover, trackArtworkSources, trackArtworkLookup } from "./lib/catalog-artwork";
  import type { ComponentProps, Snippet } from "svelte";
  import { onDestroy } from "svelte";
  import { call } from "./lib/api";
  import { transport } from "./lib/transport";
  import { albumLidarrStanding, destinationAvailability, downloadAlbumOnServer, hostName, serverLabel, lidarrBadgeLabel, type LidarrStanding } from "./lib/server-downloads";
  import { serverDownloads } from "./lib/server-downloads.svelte";
  import { webDevice } from "./lib/web-device.svelte";
  import { currentAlbumIndex } from "./lib/album-playback-edition";
  import TrackList from "./TrackList.svelte";
  import NoteCard from "./NoteCard.svelte";
  import ListHeader from "./ListHeader.svelte";
  import ListCount from "./ListCount.svelte";
  import StickyBar from "./StickyBar.svelte";
  import ListStatusLine from "./ListStatusLine.svelte";
  import { defaultState, type ListFilterSpec, type ListFilterState, lengthState, lengthValues } from "./lib/list-filters";
  import MenuIcon from "./MenuIcon.svelte";
  import { pageOptionsAvailable, requestPageOptions } from "./lib/page-options";
  const hasPageOptions = pageOptionsAvailable();
  import PhoneSheet from "./PhoneSheet.svelte";
  import ActionSheet from "./ActionSheet.svelte";
  import { buildActionGroups } from "./lib/track-actions";
  import { classicalTrackListRows, type WorkProgramme } from "./lib/classical-works";
  import type { AlbumDetailMetadata, AlbumDetailSelectOption } from "./lib/album-detail-view";
  import { albumTrackContext, type AlbumMeasureJob, type LoudnessResourceIdentity } from "./lib/loudness-normalization";
  import type { Track } from "./lib/types";
  import { NOTES_CHANGED_EVENT, notedTrackIds, noteFor } from "./lib/notes";
  import { openNoteEditor } from "./lib/note-editor";
  import type { ArtworkLookup } from "./lib/visible-artwork";

  type SharedTrackListProps = Omit<ComponentProps<typeof TrackList>, "presentation">;
  let {
    metadata, artworkLookup, albumTracks, resolveAlbumTracks, actionTrackCount = albumTracks.length, ownershipTotal = actionTrackCount, ownershipRelease, analysisScopeComplete = true, analysisUnavailableReason = "Album loudness needs the complete album track list.", analysisIdentity, loading = false, ownsScroll = true, onArtistClick,
    onPlayAlbum, onQueueAlbum, playAlbumLabel = "▶︎ Play album", queueAlbumLabel = "＋ Queue album", onDownloadAlbum, downloadAlbumLabel = "Download album", onSearchAlbumSoulseek, onSearchAlbumYouTube, soulseekSearchAvailable = false,
    onAddAlbumToPlaylist, onSaveAlbum, saveAlbumLabel = "Save album", saving = false,
    trackListProps,
    filterValue = "", onFilterChange, sortValue = "sourceOrder", sortOptions = [], onSortChange, mobileListActions, mobileBack,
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
    saving?: boolean;
    trackListProps: SharedTrackListProps;
    filterValue?: string; onFilterChange?: (value: string) => void; mobileListActions?: Snippet; mobileBack?: Snippet;
    sortValue?: string; sortOptions?: AlbumDetailSelectOption[]; onSortChange?: (value: string) => void;
    sortDirection?: "asc" | "desc"; onDirectionChange?: (value: "asc" | "desc") => void;
    availabilityValue?: string; availabilityOptions?: AlbumDetailSelectOption[]; onAvailabilityChange?: (value: string) => void;
    minDuration?: string; maxDuration?: string; onDurationChange?: (minimum: string, maximum: string) => void;
    headerActions?: Snippet; /** Extra rows of the ••• menu; `close` shuts it. */ moreActions?: Snippet<[close: () => void]>; scopeHelp?: Snippet; notices?: Snippet; actionStatus?: string;
    visibleTrackCount?: number; loadingMessage?: string; emptyMessage?: string;
  } = $props();

  const ownership = albumOwnershipCounts(() => loading ? [] : [{
    key: analysisIdentity, tracks: albumTracks, total: ownershipTotal, release: ownershipRelease,
  }]);
  // Connected to a server (web UI or remote mode) an album downloads on the server; the desktop app in
  // local mode downloads to this device. A guest session cannot download.
  // A guest listens: saving, notes, measuring and Soulseek act on the host, so its album page has none of them.
  const hostTools = $derived(!webDevice.active?.guest);
  const saveAlbum = $derived(hostTools ? onSaveAlbum : undefined);
  const soulseekSearch = $derived(hostTools && soulseekSearchAvailable ? onSearchAlbumSoulseek : undefined);
  const youtubeSearch = $derived(webDevice.allowed.search ? onSearchAlbumYouTube : undefined);
  const serverAlbum = destinationAvailability().server;
  const deviceAlbum = !transport().capabilities().web && !webDevice.active;
  const downloadAllowed = $derived(Boolean(onDownloadAlbum) && (serverAlbum || deviceAlbum));
  let lidarrStanding = $state<LidarrStanding>("absent");
  let loudnessAnalysisJobId = $state("");
  let loudnessAnalysisState = $state<"idle" | "running" | "completed" | "failed" | "cancelled">("idle");
  let loudnessAnalysisProgress = $state("");
  let loudnessAnalysisError = $state("");
  let loudnessAnalysisGeneration = 0;
  let activeAnalysisIdentity = "";
  let localActionStatus = $state("");
  let actionOwnerGeneration = 0;
  let destroyed = false;
  // "Has note": keep the album's tracks that carry their own note (the album
  // note itself applies to every track, so it does not narrow anything).
  let notedOnly = $state(false);
  // The shared Sort & filter panel, driven by this view's controlled props: changes are forwarded to the parent's callbacks.
  const albumSpec: ListFilterSpec = $derived({
    id: "album-tracks", sorts: sortOptions.map(option => ({ id: option.value, label: option.label, disabled: option.disabled })), defaultSort: "sourceOrder", defaultDir: "asc",
    show: ["notes"], length: Boolean(onDurationChange),
    extras: availabilityOptions.length ? [{ id: "availability", label: "Availability", section: "show", none: "all", choices: availabilityOptions.filter(option => !option.disabled || option.value === availabilityValue).map(option => ({ id: option.value, label: option.label })) }] : [],
  });
  const albumFilter: ListFilterState = $derived({ ...defaultState(albumSpec), sort: sortValue, dir: sortDirection, show: notedOnly ? ["notes"] : [], ...lengthState(minDuration, maxDuration), extras: { availability: availabilityValue || "all" } });
  function setAlbumFilter(next: ListFilterState) {
    if (next.sort !== sortValue) onSortChange?.(next.sort);
    if (next.dir !== sortDirection) onDirectionChange?.(next.dir);
    notedOnly = next.show.includes("notes");
    if ((next.extras.availability ?? "all") !== (availabilityValue || "all")) onAvailabilityChange?.(next.extras.availability ?? "all");
    const bounds = lengthValues(next), before = lengthValues(albumFilter);
    if (bounds.min !== before.min || bounds.max !== before.max) onDurationChange?.(bounds.min, bounds.max);
  }
  // The album note lives in the ⋯ menu; a card shows only when a note exists.
  let albumHasNote = $state(false);
  let albumNoteRevision = $state(0);
  $effect(() => {
    const refresh = () => albumNoteRevision++;
    window.addEventListener(NOTES_CHANGED_EVENT, refresh);
    return () => window.removeEventListener(NOTES_CHANGED_EVENT, refresh);
  });
  $effect(() => {
    void albumNoteRevision;
    const id = albumTracks[0]?.id;
    if (!id || !albumTracks[0]?.album) { albumHasNote = false; return; }
    let current = true;
    void noteFor({ kind: "album", trackId: id }).then(result => { if (current) albumHasNote = Boolean(result?.note); }).catch(() => { if (current) albumHasNote = false; });
    return () => { current = false; };
  });
  const editAlbumNote = () => { const id = albumTracks[0]?.id; if (id) openNoteEditor({ target: { kind: "album", label: metadata.title, args: { trackId: id } } }); };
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
    loudnessAnalysisError = "";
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

  function openAlbumContextMenu(event: MouseEvent) {
    if (event.defaultPrevented || !hasMoreActions) return;
    event.preventDefault();
    openAlbumMenu(document.querySelector(".album-detail .collection-more, .album-detail .more-trigger"));
  }

  /** "Measure the whole album now": the host fetches the tracks that have no measurement yet, quietly and at low priority. */
  async function measureAlbumLoudness() {
    if (!analysisScopeComplete || loading || actionTrackCount < 2 || loudnessAnalysisState === "running") return;
    const generation = ++loudnessAnalysisGeneration;
    loudnessAnalysisState = "running"; loudnessAnalysisError = "";
    loudnessAnalysisProgress = "Measuring the album quietly in the background…";
    try {
      const actionTracks = await resolveActionTracks();
      if (generation !== loudnessAnalysisGeneration) return;
      if (!analysisScopeComplete) throw new Error(analysisUnavailableReason);
      if (actionTracks.length < 2) throw new Error("At least two complete album tracks are required.");
      if (ownershipTotal != null && actionTracks.length !== ownershipTotal) throw new Error("The complete album track list is not available yet. Refresh the album and try again.");
      const started = await call<AlbumMeasureJob>("measure_album_loudness", { tracks: actionTracks.map(track => albumTrackContext(track, ownershipTotal)) });
      if (generation !== loudnessAnalysisGeneration) {
        void call("cancel_loudness_analysis", { jobId: started.jobId }).catch(() => {});
        return;
      }
      loudnessAnalysisJobId = started.jobId;
      while (generation === loudnessAnalysisGeneration) {
        const status = await call<AlbumMeasureJob>("get_loudness_analysis_status", { jobId: started.jobId });
        if (generation !== loudnessAnalysisGeneration) return;
        const measured = status.summary?.measured ?? status.completed;
        const total = status.summary?.total ?? status.total;
        loudnessAnalysisProgress = `Album loudness: ${measured} of ${total} tracks measured`;
        if (status.state === "completed") {
          loudnessAnalysisState = "completed"; loudnessAnalysisJobId = "";
          const failed = status.results.filter(item => item.status === "failed").length;
          loudnessAnalysisProgress = status.summary?.complete
            ? "Album loudness measured. Album mode now uses it."
            : `Album loudness: ${measured} of ${total} tracks measured${failed ? `. ${failed} could not be measured; try again later.` : ""}`;
          return;
        }
        if (status.state === "failed") throw new Error("Album loudness measurement failed.");
        if (status.state === "cancelled") {
          loudnessAnalysisState = "cancelled"; loudnessAnalysisProgress = "Measuring cancelled."; loudnessAnalysisJobId = ""; return;
        }
        await new Promise(resolve => setTimeout(resolve, 1500));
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
    loudnessAnalysisProgress = "Measuring cancelled.";
    if (jobId) await call("cancel_loudness_analysis", { jobId }).catch(() => {});
  }
  async function playAlbum() {
    localActionStatus = "";
    try {
      const actionTracks = await resolveActionTracks();
      await onPlayAlbum(actionTracks, null);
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
      const actionTracks = [...await resolveActionTracks()];
      for (let i = actionTracks.length - 1; i > 0; i--) { const j = Math.floor(Math.random() * (i + 1)); [actionTracks[i], actionTracks[j]] = [actionTracks[j]!, actionTracks[i]!]; }
      await onPlayAlbum(actionTracks, null);
    } catch (failure) { if (!destroyed) localActionStatus = `Could not shuffle album: ${failure instanceof Error ? failure.message : String(failure)}`; }
  }
  async function queueAlbum() {
    localActionStatus = "";
    try {
      const actionTracks = await resolveActionTracks();
      const selectedTracks = actionTracks;
      await onQueueAlbum(selectedTracks, null);
    } catch (failure) { if (!destroyed) localActionStatus = `Could not queue album: ${failure instanceof Error ? failure.message : String(failure)}`; }
  }
  async function downloadAlbum() {
    if (!onDownloadAlbum || loading || actionTrackCount < 1) return;
    localActionStatus = "";
    try {
      const actionTracks = await resolveActionTracks();
      if (serverAlbum) {
        const started = await downloadAlbumOnServer(actionTracks, { name: metadata.title });
        localActionStatus = `Downloading ${metadata.title} on ${hostName()} (${started.state}).`;
        void serverDownloads.refresh();
        return;
      }
      const receipt = await onDownloadAlbum(actionTracks);
      const result = receipt && typeof receipt === "object" ? receipt as { status?: string; queuedJobs?: unknown[]; failed?: Array<{reason?:string}>; skipped?: unknown[] } : null;
      if (result?.status === "failed" || result?.status === "busy" || result?.status === "empty") throw new Error(result.failed?.[0]?.reason || "No album tracks could be prepared.");
      localActionStatus = result ? `Album request finished: ${result.queuedJobs?.length ?? 0} queued${result.skipped?.length ? `, ${result.skipped.length} need review` : ""}.` : "Album download request sent.";
    } catch (failure) { if (!destroyed) localActionStatus = `Album download failed: ${failure instanceof Error ? failure.message : String(failure)}`; }
  }
  async function searchSoulseek() {
    if (!onSearchAlbumSoulseek || !soulseekSearchAvailable) return;
    try { await onSearchAlbumSoulseek(); localActionStatus = "Opened Soulseek album search."; }
    catch { if (!destroyed) localActionStatus = "Could not open Soulseek album search."; }
  }
  async function runAlbumCallback(label: string, callback: (tracks: Track[]) => unknown | Promise<unknown>) {
    localActionStatus = "";
    try { await callback(await resolveActionTracks()); }
    catch (failure) { if (!destroyed) localActionStatus = `${label}: ${failure instanceof Error ? failure.message : String(failure)}`; }
  }

  async function zipAlbum() {
    localActionStatus = "";
    try { await webDevice.downloadZipOf({ kind: "album", name: metadata.title }, resolveActionTracks); }
    catch (failure) { if (!destroyed) localActionStatus = `Could not download album: ${failure instanceof Error ? failure.message : String(failure)}`; }
  }

  const hasMoreActions = $derived(Boolean(metadata.sourceUrl || moreActions || onSearchAlbumYouTube || (onSearchAlbumSoulseek && soulseekSearchAvailable) || true));
  const compactHeader = $derived(Boolean(mobileBack) && isSmallPhone() && !isPhoneLandscape());
  const albumGroups = $derived(buildActionGroups("album", {
    // The one-row header of a small phone has no room for it.
    shuffle: compactHeader ? { run: () => void shuffleAlbum(), disabled: actionTrackCount < 1 || loading } : undefined,
    queue: { run: () => void queueAlbum(), label: queueAlbumLabel.replace(/^＋\s*/, "").replace("Queue album", "Add to queue"), disabled: actionTrackCount < 1 || loading },
    playlist: onAddAlbumToPlaylist ? { run: () => void runAlbumCallback("Could not add album to playlist", items => onAddAlbumToPlaylist?.(items, metadata.title)), disabled: actionTrackCount < 1 || loading } : undefined,
    save: saveAlbum ? { run: () => void runAlbumCallback("Could not save album", items => onSaveAlbum?.(items)), label: saveAlbumLabel === "Save album" ? "Save to Library" : saveAlbumLabel, disabled: actionTrackCount < 1 || loading || saving } : undefined,
    download: downloadAllowed ? { run: () => void downloadAlbum(), label: serverAlbum ? `Download ${serverLabel().replace(/^On/, "on")}` : downloadAlbumLabel, disabled: actionTrackCount < 1 || loading, className: "download-album-action" } : undefined,
    zip: webDevice.canZip ? { run: () => void zipAlbum(), disabled: actionTrackCount < 1 || loading } : undefined,
    select: listProps.tracks.length ? () => { selectRequest++; } : undefined,
    searchYouTube: youtubeSearch ? () => youtubeSearch?.() : undefined,
    soulseek: soulseekSearch ? { run: () => void searchSoulseek(), ariaLabel: `Search album ${metadata.title} on Soulseek` } : undefined,
    source: metadata.sourceUrl ? { run: () => { window.open(metadata.sourceUrl!, "_blank", "noopener,noreferrer"); }, label: metadata.sourceLabel ? `Open ${metadata.sourceLabel} source` : "Open album source" } : undefined,
    analyze: !hostTools ? undefined : { run: () => void measureAlbumLoudness(), label: loudnessAnalysisState === "running" ? "Measuring album…" : "Measure the whole album now", disabled: !analysisScopeComplete || actionTrackCount < 2 || loading || loudnessAnalysisState === "running", reason: !analysisScopeComplete ? analysisUnavailableReason : undefined },
  }, { hideDisabled: true, contexts: [] }));
  // The header resolves artwork exactly as the track rows below it do, so it never shows a placeholder over covered rows.
  const headerArtwork = $derived(metadata.artworkUrl || albumTracks.flatMap(trackArtworkSources).find(Boolean) || null);
  const headerLookup = $derived(artworkLookup ?? albumTracks.map(trackArtworkLookup).find(Boolean));
</script>

<section class="album-detail" class:tools-open={toolsOpen} class:owns-scroll={ownsScroll} aria-label={`${metadata.title} album`}>
  <AlbumHeader compact={compactHeader} back={mobileBack} title={metadata.title} artists={metadata.artistNames?.length ? metadata.artistNames : metadata.artist ? [metadata.artist] : []} onArtist={onArtistClick}
    meta={[metadata.year, compactHeader && metadata.trackCountLabel, metadata.scopeLabel, ownership.label(analysisIdentity)]}
    artworkUrl={headerArtwork} artworkFallback={musicBrainzCover(metadata.sourceUrl)} artworkLookup={headerLookup} ariaLabel="Album overview" oncontextmenu={openAlbumContextMenu}
    disabled={actionTrackCount < 1 || loading} playTitle={playAlbumLabel.replace(/^▶︎\s*/, "")} onPlay={() => void playAlbum()} onShuffle={() => void shuffleAlbum()}
    onSave={saveAlbum ? () => void runAlbumCallback("Could not save album", items => onSaveAlbum?.(items)) : undefined} saveLabel={saveAlbumLabel === "Save album" ? "Save album to library" : saveAlbumLabel} saving={saving}
    moreLabel={`More album actions for ${metadata.title}`} moreExpanded={albumMenuOpen} onMore={openAlbumMenu}>
    {#snippet extra()}
      {#if lidarrStanding !== "absent"}<p class="album-meta"><span class="lidarr-badge" data-standing={lidarrStanding}>{lidarrBadgeLabel(lidarrStanding)}</span></p>{/if}
      {@render headerActions?.()}
    {/snippet}
    {#if actionStatus || localActionStatus}<p class="album-action-status" role="status">{localActionStatus || actionStatus}</p>{/if}{#if loudnessAnalysisProgress}<p class="album-action-status" role="status">{loudnessAnalysisProgress}</p>{/if}{#if loudnessAnalysisError}<p class="album-action-status" role="alert">{loudnessAnalysisError}</p>{/if}
    {#if compactHeader && metadata.trackCountLabel}
      {@render scopeHelp?.()}
    {:else if metadata.trackCountLabel}
      <div class="album-track-scope"><span>{metadata.trackCountLabel}</span>{@render scopeHelp?.()}</div>
    {/if}
  </AlbumHeader>
  {#if albumMenuOpen}
    <ActionSheet class="album-menu" label={`Actions for ${metadata.title}`} title={metadata.title} subtitle={metadata.artist || undefined} closeLabel="Close album actions" anchorRect={albumMenuAnchor} groups={albumGroups} onClose={() => albumMenuOpen = false}>
      {#snippet extra()}
        {#if hostTools && albumTracks[0]?.album}<button type="button" class="sheet-row" data-testid="album-note-action" onclick={() => { albumMenuOpen = false; editAlbumNote(); }}><MenuIcon name="note" /><span>{albumHasNote ? "Edit album note" : "Add album note"}</span></button>{/if}
        {#if mobileListActions && hasPageOptions()}<button type="button" class="sheet-row" data-testid="album-page-options" onclick={() => { albumMenuOpen = false; requestPageOptions(); }}><MenuIcon name="more" /><span>Page options…</span></button>{/if}
        {#if hostTools && !analysisScopeComplete}<p class="sheet-note" role="note">{analysisUnavailableReason}</p>{/if}
        {#if loudnessAnalysisState === "running"}<button type="button" class="sheet-row" onclick={() => void cancelAlbumLoudnessAnalysis()}><MenuIcon name="close" /><span>Cancel measuring</span></button>{/if}
        {@render moreActions?.(() => albumMenuOpen = false)}
      {/snippet}
    </ActionSheet>
  {/if}
  <StickyBar class="album-filter-bar" heroRow={Boolean(mobileBack)}>
    <ListHeader dock bind:value={() => filterValue, value => onFilterChange?.(value)} ariaLabel="Filter tracks" listName={metadata.title || "this album"} spec={albumSpec} bind:filter={() => albumFilter, setAlbumFilter} resultCount={visibleCount} totalCount={albumTracks.length} trailing={mobileListActions ?? mobileBack} />
  </StickyBar>
  <ListStatusLine spec={albumSpec} filter={albumFilter} shown={visibleCount} onReset={setAlbumFilter} />
  {#if !metadata.trackCountLabel}<ListCount shown={visibleCount} spec={albumSpec} filter={albumFilter} />{/if}
  {#if hostTools && albumTracks[0]?.album}<NoteCard kind="album" label={metadata.title} args={{ trackId: albumTracks[0].id }} heading="Album note" showWhenEmpty={false} showEdit={false} />{/if}
  {@render notices?.()}
  {#if listProps.tracks.length}<TrackList {...listProps} isCurrentRow={listProps.isCurrentRow ?? (listProps.playingTrack ? track => track === currentTrack : undefined)} showLibraryStatus libraryMembership={ownership.ids(analysisIdentity)} orderedRows={workRows ?? listProps.orderedRows} onPlayWork={playWork} presentation="playlist" hideSelectStart={phone} {selectRequest} />{:else}<p class="empty-message" role={loading || (notedOnly && notedIds === null) ? "status" : undefined}>{loading ? loadingMessage : noteFiltered ? "No tracks on this album have a note." : emptyMessage}</p>{/if}
</section>

<style>
  .empty-message { margin: 0; padding: 6px 8px; }
  .compact-track-filter-bar .notes-filter{display:inline-flex;flex-direction:row;align-self:center;align-items:center;gap:.3rem;font-size:.82rem;color:var(--muted,#a3a8ae);white-space:nowrap}.notes-filter input[type=checkbox]{flex:0 0 auto;width:16px;height:16px;min-width:0;padding:0;margin:0}
  .lidarr-badge{display:inline-block;padding:1px 9px;border:1px solid var(--line);border-radius:999px;font-size:11px;font-weight:650;color:var(--text,#eee)}.lidarr-badge[data-standing="wanted"]{border-color:color-mix(in srgb,#d9a21b 70%,var(--line));color:#d9a21b}.lidarr-badge[data-standing="inLidarr"]{border-color:color-mix(in srgb,#2e9e5b 70%,var(--line));color:#2e9e5b}
  .album-tracks-title { margin: 0; }
  .album-track-scope { display:flex; flex-wrap:wrap; align-items:center; gap:6px; }
  .album-detail{display:flex;flex-direction:column;gap:1rem;min-width:0;min-height:0;padding:1rem;color:var(--text,#eee);background:var(--panel,#17191c);border-radius:12px;box-sizing:border-box}.album-detail.owns-scroll{height:100%;overflow:auto;flex:1}.album-detail:not(.owns-scroll){height:auto;overflow:visible;flex-shrink:0}.album-detail input,.album-detail select{font:inherit;color:inherit;background:var(--surface);border:1px solid var(--line);border-radius:var(--button-radius,7px);padding:.5rem .65rem}.artists{overflow-wrap:anywhere}.artists,.album-meta{margin:.35rem 0;color:var(--muted,#a3a8ae)}.artist-credit{max-width:100%;border:0!important;background:transparent!important;padding:0!important;text-align:left;white-space:normal;overflow-wrap:anywhere;text-decoration:underline}
  .album-track-scope,.album-action-status{margin:.35rem 0 0;color:var(--muted,#a3a8ae);font-size:.82rem}.album-tracks-title{margin:0;font-size:1.1rem}.album-tracks-title span{color:var(--muted,#a3a8ae);font-size:.8rem;font-weight:400}.track-controls{display:flex;flex-wrap:wrap;align-items:center;gap:.4rem;min-width:0}.track-controls input,.track-controls select{height:34px;min-height:34px;box-sizing:border-box;padding:.3rem .5rem;font-size:.8rem}.track-controls input{min-width:6.75rem}.track-controls label{display:flex;align-items:center;gap:.25rem;color:var(--muted,#a3a8ae);font-size:.8rem}.album-detail button:focus-visible,.album-detail input:focus-visible,.album-detail select:focus-visible,.album-menu summary:focus-visible{outline:2px solid var(--accent,#b8ec8c);outline-offset:2px}.track-controls input{color:var(--text,#eee)}
  @media(max-width:620px){.album-detail{padding:.7rem}.track-controls{width:100%}.track-controls input{flex:1;min-width:0}.menu-content{max-width:calc(100vw - 1.4rem)}}
  .album-detail{container-name:album-detail;container-type:inline-size}
  .album-detail > :global(.album-hero:has(.album-menu[open])) { z-index: 6; }
  .phone-list-tools { display: flex; align-items: center; gap: 4px; min-height: 44px; }
  .phone-list-tools button { display: grid; place-items: center; width: 44px; height: 44px; padding: 0; background: transparent; border: 0; border-radius: var(--button-radius); color: var(--text); }
  .phone-filter-input { width: 100%; min-height: 44px; box-sizing: border-box; }
  .album-detail { --album-padding-inline: 1rem; }
  .album-detail.owns-scroll { --album-top-inset: 1rem; --album-filter-inset: var(--album-padding-inline); padding-block-start: 0; }
  .album-detail:not(.owns-scroll) { --album-filter-inset: var(--library-inline-inset, var(--album-padding-inline)); padding: 0; background: transparent; }
  .album-detail { --sticky-inset: var(--album-filter-inset); }
  :global(.app-shell.phone) .album-detail { --album-padding-inline: 8px; }
  :global(.app-shell.phone) .album-detail:not(.owns-scroll) { padding-inline: 0; }
  @media(max-width:620px) { .album-detail { --album-padding-inline: .7rem; } }
  .album-detail.owns-scroll > :global(.album-hero) { margin-block-start: var(--album-top-inset); }
  @media(max-width:620px) { .album-detail.owns-scroll { --album-top-inset: .7rem; } }
</style>
