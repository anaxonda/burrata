<script lang="ts">
  import ChapterLink from "./ChapterLink.svelte";
  import { chapterOrigin } from "./lib/chapter-origin";
  import { topModal } from "./lib/modal-stack";
  import { fitSubtitle } from "./lib/fit-subtitle";
  import { flowsInPage, getScrollTop, offsetWithin, setOffsetWithin, setScrollTop, shown, viewportHeightOf, viewportTopOf } from "./lib/page-scroll";
  import { PARTY_ADD } from "./lib/party-player";
  import { webDevice } from "./lib/web-device.svelte";
  import { readableTitle } from "./lib/track-title-display";
  import MenuIcon from "./MenuIcon.svelte";
  import { downloadLink } from "./lib/download-link.svelte";
  import { isPhone } from "./lib/phone.svelte";
  import { confirmDialog } from "./lib/confirm.svelte";
  import { radioSongNeedsSource } from "./lib/radio-song";
  import { radioMarking } from "./lib/radio-marking.svelte";
  import { MARK_MISSING_DOWNLOADS, trackAvailabilityLabel } from "./lib/library-availability";
  import { ALBUM_LOOKUP_PENDING } from "./lib/album-navigation";
  import HeartIcon from "./HeartIcon.svelte";
  import { DISPLAY_LINKED_ARTIST_CREDIT } from "./lib/artist-display-name";
  import { getContext, onMount, untrack } from "svelte";
  import { FAVORITE_MEMBERSHIP, type FavoriteMembership } from "./lib/favorite-membership";
  import { createOwnershipCache, ownedTrackIds } from "./lib/local-ownership";
  import { SOURCE_OPENER, type SourceOpener } from "./lib/source-opening";
  import { call } from "./lib/api";
  import NoteMark from "./NoteMark.svelte";
  import { NO_MARKERS, NOTES_CHANGED_EVENT, noteMarkers, noteRowRef, type NoteMarkerSet } from "./lib/notes";
  import { openNoteEditor } from "./lib/note-editor";
  import type { ArtistRef } from "./lib/artist-types";
  import type { Track } from "./lib/types";
  import TrackMenu from "./TrackMenu.svelte";
  import { stepMotion } from "./lib/step-motion";
  const underNowPlaying = (node: HTMLElement) => Boolean(node.closest(".app-shell.np-open #main-content"));
  import BufferingSpinner from "./BufferingSpinner.svelte";
  import { PLAYING_ARTWORK, type PlayingArtwork } from "./lib/playing-cover";
  import ArtworkImage from "./ArtworkImage.svelte";
  import { trackArtworkSources, trackArtworkLookup } from "./lib/catalog-artwork";
  import { trackSource } from "./lib/source-link";
  import { performerNameTrack, trackCreditArtistRef } from "./lib/artist-navigation";
  import { sameTrackIdentity } from "./lib/track-identity";
  import { formatPlayCount, playableDuration, trackPlayCount } from "./lib/track-sort";
  import { classicalRowDisplay, classicalTrackDisplay, concertAlbumName, displayAlbum, isUpcomingYouTubeUpload, OPEN_CREDIT_ARTIST, artistCreditNames, shortArtistCredit, trackDisplayVersion, youtubeFeaturedArtist } from "./lib/track-display";
  import type { ClassicalTrackListRow, WorkProgramme } from "./lib/classical-works";
  import { trackProviderCount } from "./lib/provider-counts";
  import { rowWindow } from "./lib/table";
  import { invertSelection } from "./lib/selection";
  import SelectionBar from "./SelectionBar.svelte";
  import ActionSheet from "./ActionSheet.svelte";
  import SetTracks from "./SetTracks.svelte";
  import { rowGesturePrefs, longPressTarget, type SwipeAction } from "./lib/row-gesture-prefs.svelte";
  import ActionMenu from "./ActionMenu.svelte";
  import { OVERFLOW_ACTIONS, PRIMARY_ACTIONS, TRACK_ACTIONS, selectionActionGroups, type TrackActionId } from "./lib/track-actions";
  import { sharable, soulseekShare } from "./lib/soulseek-share.svelte";
  import { playlistPosition } from "./lib/source-position";
  import { playlistDropIndex } from "./lib/playlist-reorder";
  import { touchGestures } from "./lib/touch-gestures";
  import { pushLayer } from "./lib/back-stack";

  import { subsonicArtworkDataUrl, subsonicTrackArtworkKey } from "./lib/subsonic";
  import type { ArtworkLookup } from "./lib/visible-artwork";


  type ClassicalCredit = NonNullable<ReturnType<typeof classicalTrackDisplay>>["credits"][number];
  let {
    tracks, orderedRows, videoDescription, classicalHeading = "work", onPlay, playDescriptionId, onPlayWork, onDownload: downloadAction, onFavorite, onNext: nextAction, onQueue, onSwipeRemove, removeContext, onRemoveRow, onPlaylist, onArtist: artistAction, onAlbum: albumAction, onInfo, queueOnly = false, showLibraryStatus = false, libraryMembership, showProviderCounts = false, showPlayCounts = false, showUpcomingAvailability = false,
    forceMissingLabels = false, hideSelectStart = false, hideNeedsSource = false, selectRequest = 0, onContext, onContextRow, onSelect, onRowSelect, onAddSelectedToPlaylist, onQueueSelected, onRemoveSelected, onSelectionAction, onCancelSelection, onSelectAllSelection, selectionPicked, selectionRemoveLabel, canMerge = false, onInvertSelection, selectionContext, selectionKeys, rowKeys, selectionTracks, selectionTrackKeys, selectedTrackIds = [], selectedTrackId, focusedRowKey, selectionLabel, trackTitle, selectionMode: controlledSelectionMode, position, meta, metaTail, timestamp, playingTrack, bufferingTrack, isCurrentRow, playingTrackId = "", bufferingTrackId = "", playingFromStream, paused = false, playbackFailed = false, listLabel = "Tracks", logicalRowCount, initialScroll, onScroll, scrollContainer, virtualizationThreshold = 200, fixedRowHeight, presentation = "default", reorderable = false, reorderHandles = false, reorderCount, onReorder, notesPlaylistId = null, showNotes = true,
  }: {
    tracks: Track[];
    showLibraryStatus?: boolean;
    /** Parent-batched membership; supplying a set suppresses per-list reads. */
    libraryMembership?: ReadonlySet<string>;
    showProviderCounts?: boolean;
    /** Show the provider-reported play count ("1.2M plays") on rows that have one. */
    showPlayCounts?: boolean;
    showUpcomingAvailability?: boolean;
    orderedRows?: Array<ClassicalTrackListRow | { kind: "status"; key: string; title: string; detail: string }>;
    /** "work": recognised classical movements outside a work group show the work on line 1 and the movement on line 2. "movement": always lead with the movement (a list of one work's movements). */
    classicalHeading?: "work" | "movement";
    /** Party guests: the row menu offers the queue actions only. */
    queueOnly?: boolean;
    onPlay?: (track: Track, tracks: Track[], index: number) => void | Promise<void>;
    /** Description shared by the row play controls when their playback scope needs explaining. */
    playDescriptionId?: string;
    onPlayWork?: (programme: WorkProgramme) => void | Promise<void>;
    onDownload?: (track: Track) => void | Promise<void>;
    onFavorite?: (track: Track) => void | Promise<void>;
    onNext?: (track: Track) => void | Promise<void>;
    /** Phone swipe-left action in queue/playlist lists; without it, swipe left adds to the queue. */
    onSwipeRemove?: (track: Track, index: number) => void | Promise<void>;
    /** Context-only row removal offered in the row menu: playlist, queue or history ("Remove from ..."). */
    removeContext?: "playlist" | "queue" | "history" | "collection";
    onRemoveRow?: (track: Track, index: number) => void | Promise<void>;
    onQueue?: (track: Track) => void | Promise<void>;
    onPlaylist?: (track: Track) => void | Promise<void>;
    onArtist?: (track: Track) => void | Promise<void>;
    onAlbum?: (track: Track) => void | Promise<void>;
    videoDescription?: string | null;
    onInfo?: (track: Track) => void | Promise<void>;
    onContext?: (track: Track, event: MouseEvent) => void;
    /** Called just before `onContext` with the row index in `tracks`, so the parent knows which occurrence the menu belongs to. */
    onContextRow?: (track: Track, index: number) => void;
    onSelect?: (track: Track, event: MouseEvent, index: number) => void;
    onRowSelect?: (track: Track, event: MouseEvent, index: number) => void;
    onAddSelectedToPlaylist?: (tracks: Track[]) => void | Promise<void>;
    onQueueSelected?: (tracks: Track[]) => void | Promise<void>;
    /** Playlists and the queue only: remove the selected rows from this list. */
    onRemoveSelected?: (tracks: Track[]) => void | Promise<void>;
    /** Phone multi-select: batch actions the list cannot do itself with the per-row callbacks. */
    onSelectionAction?: (action: "playlist" | "download" | "like" | "remove" | "play" | "next" | "queue" | "merge", tracks: Track[]) => void | Promise<void>;
    /** Controlled selection: leave selection mode (the Cancel button of the one selection bar). */
    onCancelSelection?: () => void;
    /** Controlled selection: select every listed row. */
    onSelectAllSelection?: (keys: string[], tracks: Track[]) => void;
    /** Wording of the context remove action ("Remove from playlist"). */
    selectionRemoveLabel?: string;
    /** Controlled selection: offer "Merge recordings…" (two or more selected). */
    canMerge?: boolean;
    /** Invert parent-controlled selection within the currently listed track occurrences. */
    onInvertSelection?: (keys: string[], tracks: Track[]) => void;
    selectionContext?: string;
    selectionKeys?: string[];
    /** Stable keys for the displayed track slice; independent of selection occurrence keys. */
    rowKeys?: string[];
    selectionTracks?: Track[];
    selectionTrackKeys?: string[];
    selectedTrackIds?: string[];
    /** Controlled selection: the parent-resolved selected tracks across the whole list (not only the rendered window). Drives the count and every batch action. */
    selectionPicked?: Track[];
    selectedTrackId?: string;
    /** Stable display-row key to highlight and focus after navigation. */
    focusedRowKey?: string | null;
    selectionLabel?: (track: Track, index: number) => string;
    trackTitle?: (track: Track, index: number) => string;
    selectionMode?: boolean;
    /** Phone: the page's ⋯ sheet owns "Select". Hide the inline button and start selecting when this number changes. */
    hideNeedsSource?: boolean; hideSelectStart?: boolean;
    selectRequest?: number;
    position?: (track: Track, index: number) => string | number | null | undefined;
    meta?: (track: Track, index: number) => string | null | undefined;
    /** The end of the row text (a duration) that stays whole when a narrow row shortens `meta`. */
    metaTail?: (track: Track, index: number) => string | null | undefined;
    timestamp?: (track: Track, index: number) => { label: string; full?: string; /** For the second line of a narrow list. */ short?: string } | null | undefined;
    playingTrack?: Track | null;
    bufferingTrack?: Track | null;
    /** Parent-supplied current-row predicate for lists whose ids differ from the playing track's (e.g. another edition). */
    isCurrentRow?: (track: Track, index: number) => boolean;
    playingTrackId?: string;
    bufferingTrackId?: string;
    forceMissingLabels?: boolean;
    playingFromStream?: boolean;
    paused?: boolean;
    playbackFailed?: boolean;
    listLabel?: string;
    /** Logical size of the full list when the parent passes only a rendered window. */
    logicalRowCount?: number;
    presentation?: "default" | "playlist";
    /** Enable local playlist drag reorder only when the parent is showing source order without filters. */
    reorderable?: boolean;
    /** A list without selection mode: always show the reorder handle, and offer Move up / Move down in the row menu. */
    reorderHandles?: boolean;
    /** Total persisted playlist occurrence count when tracks contains only a virtual window. */
    reorderCount?: number;
    /** Called with zero-based persisted occurrence indices (not track IDs). */
    onReorder?: (from: number, to: number) => void | Promise<void>;
    /** Local playlist the rows belong to; enables playlist-entry notes. */
    notesPlaylistId?: string | null;
    /** Show note markers and offer "Add note…". */
    showNotes?: boolean;
    virtualizationThreshold?: number;
    fixedRowHeight?: number;
    initialScroll?: number;
    onScroll?: (scrollTop: number) => void;
    /** Optional outer scroll owner. When set, the list stays in flow and virtualizes against that container instead of scrolling itself. */
    scrollContainer?: HTMLElement | null;
  } = $props();
  // A guest's download arrow saves to its device or asks the host; with neither allowed there is none.
  const party = $derived(webDevice.partyPage);
  const onArtist = $derived(party && !party.catalogPages && !party.library ? undefined : artistAction);
  const onAlbum = $derived(party && !party.catalogPages && !party.library ? undefined : albumAction);
  const onNext = $derived(party && !party.playNext ? undefined : nextAction);
  const onDownload = $derived(webDevice.active?.guest && !webDevice.allowed.downloadOnServer && !webDevice.allowed.saveToDevice ? undefined : downloadAction);
  const ownership = createOwnershipCache(call);
  let ownedIds = $state(new Set<string>());
  let libraryStatusRevision = $state(0);
  $effect(() => {
    const source = selectionTracks ?? tracks;
    void libraryStatusRevision;
    if (!showLibraryStatus || libraryMembership !== undefined || !source.length) return;
    let current = true;
    void ownership.read(source).then(decisions => {
      if (current) ownedIds = ownedTrackIds(source, decisions);
    });
    return () => { current = false; };
  });
  onMount(() => {
    const refresh = () => { ownership.clear(); libraryStatusRevision++; };
    window.addEventListener("library-changed", refresh);
    window.addEventListener("ownership-changed", refresh);
    return () => {
      window.removeEventListener("library-changed", refresh);
      window.removeEventListener("ownership-changed", refresh);
    };
  });
  let noteSets = $state(new Map<string, NoteMarkerSet>());
  let notesRevision = $state(0);
  const noteKey = (track: Track, position: number | null) => `${track.id}@${position ?? ""}`;
  const notePosition = (track: Track) => {
    const position = notesPlaylistId ? playlistPosition(track) : null;
    return position === null ? null : position - 1;
  };
  onMount(() => {
    const refresh = () => notesRevision++;
    window.addEventListener(NOTES_CHANGED_EVENT, refresh);
    return () => window.removeEventListener(NOTES_CHANGED_EVENT, refresh);
  });
  $effect(() => {
    void notesRevision;
    if (!showNotes || party) return;
    const indexes: number[] = [];
    for (const row of visibleRows) {
      if (row.kind === "track") indexes.push(row.trackIndex);
      else if (row.kind === "work") row.programme.tracks.forEach((_, offset) => indexes.push(row.programme.startIndex + offset));
    }
    const rows = indexes.flatMap(index => { const track = tracks[index]; return track ? [{ track, position: notePosition(track) }] : []; });
    if (!rows.length) return;
    let current = true;
    void noteMarkers(rows.map(({ track, position }) => noteRowRef(track, position ?? undefined)), notesPlaylistId)
      .then(sets => {
        if (!current || !Array.isArray(sets)) return;
        noteSets = new Map(rows.map(({ track, position }, i) => [noteKey(track, position), sets[i] ?? NO_MARKERS]));
      })
      .catch(() => {});
    return () => { current = false; };
  });
  let menu = $state<{track: Track; index: number; event: MouseEvent; anchor: {x: number; y: number}} | null>(null);
  let scrollTop = $state(0);
  let viewportHeight = $state(560);
  let scrollElement: HTMLDivElement;
  let selectionToolbar = $state<HTMLDivElement>();
  let draggedPlaylistPosition = $state<number | null>(null);
  let reorderingPlaylist = $state(false);
  let reorderAnnouncement = $state("");
  const canReorderPlaylist = $derived.by(() => {
    if (!reorderable || !onReorder) return false;
    const positions = tracks.map(track => playlistPosition(track));
    if (!positions.length || !positions.every((value): value is number => value !== null)) return false;
    if (new Set(positions).size !== positions.length) return false;
    const first = positions[0]!;
    const count = reorderCount ?? tracks.length;
    return Number.isInteger(count) && count > 0 && first >= 1 && positions.every((value, index) =>
      value === first + index && value <= count,
    );
  });
  const rowHeight = $derived(fixedRowHeight ?? (presentation === "playlist" ? (isPhone() ? 56 : 60) : 88));
  /** Rows with no duration keep an empty slot (when other rows have one) so the right-hand columns line up. */
  const listHasDuration = $derived(tracks.some(track => playableDuration(track) !== null));
  const displayRows = $derived(orderedRows ?? tracks.map((track, trackIndex) => ({ kind: "track" as const, key: rowKeys?.[trackIndex] ?? `${track.id}:${trackIndex}`, trackIndex })));
  // Movements under a work heading row already have their work shown.
  const groupedTrackIndexes = $derived(new Set(displayRows.flatMap(row => row.kind === "work"
    ? row.programme.tracks.map((_, offset) => row.programme.startIndex + offset) : [])));
  // A phone renders a long fixed-height list in a window: 200 full rows took about half a second to draw on return to the page.
  const effectiveThreshold = $derived(isPhone() && presentation === "playlist" && virtualizationThreshold < 100000 ? Math.min(virtualizationThreshold, 80) : virtualizationThreshold);
  const virtualized = $derived(displayRows.length > effectiveThreshold);
  const visibleRange = $derived(virtualized
    ? rowWindow(displayRows.length, scrollTop, viewportHeight, rowHeight, 6, effectiveThreshold)
    : { start: 0, end: displayRows.length });
  // Phone: draw the first rows at once and the rest over the next frames, so opening a long list does not stall (the whole
  // list is the same either way; a spacer keeps the scroll height).
  const PROGRESSIVE_FIRST = 48, PROGRESSIVE_STEP = 48;
  let drawn = $state(PROGRESSIVE_FIRST);
  const progressive = $derived(isPhone() && !virtualized && displayRows.length > PROGRESSIVE_FIRST);
  $effect(() => { tracks; untrack(() => { drawn = PROGRESSIVE_FIRST; }); });
  $effect(() => {
    if (!progressive || drawn >= displayRows.length) return;
    const handle = requestAnimationFrame(() => { drawn += PROGRESSIVE_STEP; });
    return () => cancelAnimationFrame(handle);
  });
  const progressiveEnd = $derived(progressive ? Math.min(visibleRange.end, drawn) : visibleRange.end);
  const visibleRows = $derived(displayRows.slice(visibleRange.start, progressiveEnd));
  const loadedLogicalRows = $derived(Math.min(10_000, Math.max(
    tracks.length,
    Number.isFinite(logicalRowCount) ? Math.trunc(logicalRowCount!) : tracks.length,
  )));
  function occurrenceKeys(sourceTracks: Track[]) {
    const counts = new Map<string, number>();
    return sourceTracks.map(track => { const count = counts.get(track.id) ?? 0; counts.set(track.id, count + 1); return `${track.id}:${count}`; });
  }
  const defaultVisibleKeys = $derived(occurrenceKeys(tracks));
  const defaultSelectionSourceKeys = $derived(occurrenceKeys(selectionTracks ?? tracks));
  let selectedForPlaylist = $state<string[]>([]);
  let selectionMode = $state(false);
  $effect(() => { if (selectRequest > 0) untrack(() => { selectionMode = true; }); });
  let queueSelectedError = $state("");
  let queueSelectedRequest = 0;
  const showSelection = $derived(controlledSelectionMode ?? selectionMode);
  let currentSelectionContext = $state<string | undefined>(undefined);
  $effect(() => {
    const context = selectionContext;
    if (context !== currentSelectionContext) { currentSelectionContext = context; selectedForPlaylist = []; selectionMode = false; queueSelectedError = ""; queueSelectedRequest++; }
  });
  const selectedPlaylistTracks = $derived.by(() => {
    return selectedForPlaylist.flatMap(key => selectedPlaylistTrackByKey.has(key) ? [selectedPlaylistTrackByKey.get(key)!] : []);
  });
  const selectedPlaylistTrackByKey = $derived.by(() => {
    const sourceTracks = selectionTracks ?? tracks;
    const keys = selectionTrackKeys ?? defaultSelectionSourceKeys;
    const byKey = new Map<string, Track>();
    keys.forEach((key, index) => { const track = sourceTracks[index]; if (track) byKey.set(key, track); });
    return byKey;
  });
  const visibleSelectionPositionByKey = $derived.by(() => {
    const keys = selectionKeys ?? defaultVisibleKeys;
    const positions = new Map<string, number>();
    displayRows.forEach((row, rowIndex) => { if (row.kind === "track" && keys[row.trackIndex] !== undefined) positions.set(keys[row.trackIndex]!, rowIndex); });
    return positions;
  });
  const selectionScopeKeys = $derived(displayRows.flatMap(row => row.kind === "track" && selectionKeys?.[row.trackIndex] !== undefined
    ? [selectionKeys[row.trackIndex]!]
    : row.kind === "track" ? [defaultVisibleKeys[row.trackIndex]!] : []));
  const selectionScopeTracks = $derived(displayRows.flatMap(row => row.kind === "track" && tracks[row.trackIndex] ? [tracks[row.trackIndex]!] : []));
  function selectionKey(track: Track, index: number) {
    if (selectionKeys?.[index] !== undefined) return selectionKeys[index]!;
    return defaultVisibleKeys[index] ?? track.id;
  }
  function togglePlaylistSelection(key: string) {
    if (selectedForPlaylist.includes(key)) { selectedForPlaylist = selectedForPlaylist.filter(item => item !== key); return; }
    const newIndex = visibleSelectionPositionByKey.get(key) ?? -1;
    const insertBefore = selectedForPlaylist.findIndex(item => {
      const position = visibleSelectionPositionByKey.get(item);
      return newIndex >= 0 && position !== undefined && position > newIndex;
    });
    const next = [...selectedForPlaylist];
    next.splice(insertBefore < 0 ? next.length : insertBefore, 0, key);
    selectedForPlaylist = next;
  }
  // Anchor for Shift+click range selection: the last row clicked in selection mode.
  let selectionAnchorKey: string | null = null;
  /** Shift = range from the anchor (added to the selection), Ctrl/Cmd = toggle. Returns true when it handled the click. */
  function selectWithModifiers(key: string, event: MouseEvent): boolean {
    const target = event.target as HTMLElement | null;
    // With the mouse, Shift/Ctrl/Cmd+click enters selection mode directly and selects that row (it is also the anchor).
    if (!showSelection && onAddSelectedToPlaylist && !onSelect && controlledSelectionMode === undefined && (event.shiftKey || event.ctrlKey || event.metaKey)) {
      selectionMode = true; selectedForPlaylist = [key]; selectionAnchorKey = key; return true;
    }
    if (!showSelection || !onAddSelectedToPlaylist || onSelect) { selectionAnchorKey = key; return false; }
    const at = visibleSelectionPositionByKey.get(key);
    const from = selectionAnchorKey === null ? undefined : visibleSelectionPositionByKey.get(selectionAnchorKey);
    if (event.shiftKey && at !== undefined && from !== undefined) {
      const keys = selectionKeys ?? defaultVisibleKeys;
      const range = displayRows.slice(Math.min(at, from), Math.max(at, from) + 1)
        .flatMap(row => row.kind === "track" && keys[row.trackIndex] !== undefined ? [keys[row.trackIndex]!] : []);
      const merged = new Set([...selectedForPlaylist, ...range]);
      selectedForPlaylist = displayRows.flatMap(row => row.kind === "track" && keys[row.trackIndex] !== undefined && merged.has(keys[row.trackIndex]!) ? [keys[row.trackIndex]!] : []);
      return true;
    }
    selectionAnchorKey = key;
    if ((event.ctrlKey || event.metaKey) && target && !target.closest("input")) { togglePlaylistSelection(key); return true; }
    return false;
  }
  function selectAllPlaylistRows() {
    const keys = selectionKeys ?? defaultVisibleKeys;
    selectedForPlaylist = displayRows.flatMap(row => row.kind === "track" && keys[row.trackIndex] !== undefined ? [keys[row.trackIndex]!] : []);
  }
  function orderedSelectedTracks(): Track[] {
    const keys = [...selectedForPlaylist].sort((a, b) =>
      (visibleSelectionPositionByKey.get(a) ?? Number.MAX_SAFE_INTEGER) - (visibleSelectionPositionByKey.get(b) ?? Number.MAX_SAFE_INTEGER));
    return keys.flatMap(key => selectedPlaylistTrackByKey.has(key) ? [selectedPlaylistTrackByKey.get(key)!] : []);
  }
  async function eachSelected(callback: ((track: Track) => void | Promise<void>) | undefined, tracksInOrder = orderedSelectedTracks()) {
    if (!callback) return;
    try { for (const track of tracksInOrder) await callback(track); }
    catch (failure) { queueSelectedError = failure instanceof Error ? failure.message : String(failure); }
  }
  /** The selection as one file. For a guest that is what "Download" means. */
  function addZip(actions: Partial<Record<TrackActionId, () => void | Promise<void>>>, picked: () => Track[], done = (run: () => void): (() => void | Promise<void>) => run) {
    if (!webDevice.canZip) return;
    const run = done(() => { const tracks = picked(); if (tracks.length) void webDevice.downloadSelection(tracks); });
    if (webDevice.active?.guest) actions.download = run;
    else actions.zip = run;
  }
  /** The shared "Share on Soulseek" action: offered when sharing is available and some selected tracks are sharable. */
  function shareAction(picked: Track[]): (() => void | Promise<void>) | undefined {
    return soulseekShare.available && picked.some(sharable) ? () => runShare(picked) : undefined;
  }
  const shareLabels = (picked: Track[]) => ({ share: soulseekShare.label(picked.filter(sharable)) });
  /** Handlers for the shared selection action list: the bar and the multi-selection menu both use this. */
  const selectionActions = $derived.by(() => {
    const actions: Partial<Record<TrackActionId, () => void | Promise<void>>> = {};
    if (!onAddSelectedToPlaylist && !selectable) return actions;
    const picked = () => orderedSelectedTracks();
    // A phone leaves selection mode once an action has run; a wide list keeps the selection for the next action.
    const done = (run: () => void | Promise<void>) => async () => { await run(); if (isPhone()) cancelPlaylistSelection(); };
    if (onPlay) actions.play = done(() => { const sel = picked(); if (sel.length) return onPlay(sel[0]!, sel, 0); });
    if (onNext) actions.next = done(() => eachSelected(onNext, picked().reverse()));
    if (onQueueSelected) actions.queue = done(() => queueSelectedTracks());
    else if (onQueue) actions.queue = done(() => eachSelected(onQueue));
    if (onAddSelectedToPlaylist) actions.playlist = done(() => { const sel = picked(); if (sel.length) return onAddSelectedToPlaylist(sel); });
    else if (onSelectionAction) actions.playlist = done(() => onSelectionAction("playlist", picked()));
    if (onSelectionAction) actions.like = done(() => onSelectionAction("like", picked()));
    else if (onFavorite) actions.like = done(() => eachSelected(onFavorite, picked().filter(track => !(favoriteMembership?.(track) ?? track.favorite))));
    if (onSelectionAction && onDownload) actions.download = done(() => onSelectionAction("download", picked()));
    else if (onDownload) actions.download = done(() => eachSelected(onDownload));
    addZip(actions, picked, done);
    actions.selectAll = () => selectAllPlaylistRows();
    actions.invert = () => { if (onInvertSelection) onInvertSelection(selectionScopeKeys, selectionScopeTracks); else selectedForPlaylist = invertSelection(selectionScopeKeys, selectedForPlaylist); };
    if (onRemoveSelected) actions.remove = done(() => { const sel = picked(); if (sel.length) return onRemoveSelected(sel); });
    else if (onSelectionAction && onSwipeRemove) actions.remove = done(() => onSelectionAction("remove", picked()));
    const share = shareAction(picked()); if (share) actions.share = () => runShare(picked());
    if (party) { delete actions.play; delete actions.next; delete actions.queue; }
    return actions;
  });
  let multiMenu = $state<{ anchor: { x: number; y: number } } | null>(null);
  async function queueSelectedTracks() {
    if (!onQueueSelected || !selectedPlaylistTracks.length) return;
    const request = ++queueSelectedRequest;
    queueSelectedError = "";
    const orderedKeys = [...selectedForPlaylist].sort((first, second) =>
      (visibleSelectionPositionByKey.get(first) ?? Number.MAX_SAFE_INTEGER) - (visibleSelectionPositionByKey.get(second) ?? Number.MAX_SAFE_INTEGER));
    const selected = orderedKeys.flatMap(key => selectedPlaylistTrackByKey.has(key) ? [selectedPlaylistTrackByKey.get(key)!] : []);
    try { await onQueueSelected(selected); }
    catch (failure) { if (request === queueSelectedRequest) queueSelectedError = failure instanceof Error ? failure.message : String(failure); }
  }
  $effect(() => {
    if (!showSelection) return;
    const leave = (event: KeyboardEvent) => { if (event.key === "Escape" && !event.defaultPrevented && !topModal()) { if (controlledSelectionMode === undefined) cancelPlaylistSelection(); else onCancelSelection?.(); } };
    window.addEventListener("keydown", leave);
    return () => window.removeEventListener("keydown", leave);
  });
  function cancelPlaylistSelection() {
    selectedForPlaylist = [];
    selectionMode = false;
    queueSelectedError = "";
    queueSelectedRequest++;
  }
  function listContentTop(container: HTMLElement) {
    if (!scrollElement) return 0;
    const listRect = scrollElement.getBoundingClientRect();
    return listRect.top - viewportTopOf(container) + getScrollTop(container);
  }
  function updateViewport(event: Event) {
    updateViewportDimensions();
    if (scrollContainer) return;
    const viewport = event.currentTarget as HTMLDivElement;
    onScroll?.(getScrollTop(viewport));
  }
  function updateViewportDimensions() {
    if (!scrollElement) return;
    const toolbarHeight = 0; // the selection bar floats at the bottom of the list, below the rows
    if (scrollContainer) {
      const listScrollTop = Math.max(0, getScrollTop(scrollContainer) - listContentTop(scrollContainer));
      scrollTop = Math.max(0, listScrollTop - toolbarHeight);
      viewportHeight = Math.max(1, (viewportHeightOf(scrollContainer) || 560) - toolbarHeight);
      return;
    }
    scrollTop = Math.max(0, offsetWithin(scrollElement) - toolbarHeight);
    viewportHeight = Math.max(1, (viewportHeightOf(scrollElement) || 560) - toolbarHeight);
  }
  // On a phone the whole row is one play target: the artist and album names are plain text (Open artist and
  // Go to album live in the row's actions menu), so a tap beside the title can never open another page.
  const phoneLayout = $derived(isPhone());
  const clock = (seconds: number) => `${Math.floor(seconds / 60)}:${String(Math.floor(seconds % 60)).padStart(2, "0")}`;
  const phoneRows = $derived(phoneLayout && Boolean(onPlay));
  function handleRowClick(node: HTMLOListElement) {
    const onClick = (event: MouseEvent) => {
      const target = event.target as Element;
      if (target.closest("button, input, a")) return;
      const row = target.closest<HTMLLIElement>("[data-track-index]");
      if (!row || !node.contains(row)) return;
      const index = Number(row.dataset.trackIndex);
      const track = tracks[index];
      if (!track || !Number.isInteger(index)) return;
      // Shift/Ctrl/Cmd+click is a mouse gesture at any width: it starts selecting (in selectWithModifiers) instead of playing.
      if (phoneRows && !showSelection && onAddSelectedToPlaylist && (event.shiftKey || event.ctrlKey || event.metaKey)) {
        return; // the row's own click handler (selectWithModifiers) starts the selection; do not play or toggle it twice
      }
      if (phoneRows && !showSelection && !(showUpcomingAvailability && isUpcomingYouTubeUpload(track))) { onPlay?.(track, tracks, index); return; }
      onRowSelect?.(track, event, index);
    };
    // While rows are being selected on a phone every tap on a row (title, art or blank) toggles it instead of playing or navigating.
    const onCapture = (event: MouseEvent) => {
      if (!(isPhone() && showSelection && (selectable || controlledLongSelect))) return;
      // A mouse Shift/Ctrl/Cmd+click keeps range/toggle semantics (selectWithModifiers) even at phone width.
      if (event.shiftKey || event.ctrlKey || event.metaKey) return;
      const row = (event.target as Element).closest<HTMLLIElement>("[data-track-index]");
      if (!row || !node.contains(row)) return;
      const index = Number(row.dataset.trackIndex);
      const track = tracks[index];
      if (!track || !Number.isInteger(index)) return;
      event.preventDefault(); event.stopPropagation();
      // A parent-controlled list toggles through the parent's own row selection (occurrence-aware).
      if (controlledSelectionMode !== undefined) onRowSelect?.(track, event, index);
      else toggleRowSelection(track, index);
    };
    node.addEventListener("click", onCapture, true);
    node.addEventListener("click", onClick);
    return { destroy: () => { node.removeEventListener("click", onCapture, true); node.removeEventListener("click", onClick); } };
  }
  $effect(() => {
    const container = scrollContainer;
    if (!container) return;
    const onExternalScroll = () => {
      updateViewportDimensions();
      onScroll?.(getScrollTop(container));
    };
    container.addEventListener("scroll", onExternalScroll, { passive: true });
    window.addEventListener("scroll", onExternalScroll, { passive: true });
    updateViewportDimensions();
    return () => { container.removeEventListener("scroll", onExternalScroll); window.removeEventListener("scroll", onExternalScroll); };
  });
  $effect(() => {
    if (!scrollElement) return;
    updateViewportDimensions();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(() => updateViewportDimensions());
    observer.observe(scrollElement);
    if (selectionToolbar) observer.observe(selectionToolbar);
    if (scrollContainer) observer.observe(scrollContainer);
    return () => observer.disconnect();
  });
  // In page-scroll mode a list without an outer scroller is moved by the document: follow it.
  $effect(() => {
    const list = scrollElement;
    if (!list || scrollContainer) return;
    const follow = () => { if (flowsInPage(list) && shown(list)) { updateViewportDimensions(); onScroll?.(getScrollTop(list)); } };
    window.addEventListener("scroll", follow, { passive: true });
    return () => window.removeEventListener("scroll", follow);
  });
  $effect(() => {
    if (initialScroll === undefined) return;
    const target = initialScroll;
    if (scrollContainer) {
      if (getScrollTop(scrollContainer) !== target) {
        setScrollTop(scrollContainer, target);
        updateViewportDimensions();
      }
      return;
    }
    if (scrollElement && getScrollTop(scrollElement) !== target) {
      setScrollTop(scrollElement, target);
      updateViewportDimensions();
    }
  });
  $effect(() => {
    const key = focusedRowKey;
    if (!key || !scrollElement) return;
    const index = displayRows.findIndex(row => row.key === key);
    if (index < 0) return;
    if (virtualized) {
      const target = Math.max(0, (selectionToolbar?.offsetHeight ?? 0) + index * rowHeight - rowHeight * 2);
      if (scrollContainer) {
        const next = listContentTop(scrollContainer) + target;
        if (getScrollTop(scrollContainer) !== next) setScrollTop(scrollContainer, next);
      } else if (offsetWithin(scrollElement) !== target) setOffsetWithin(scrollElement, target);
      updateViewportDimensions();
    }
    requestAnimationFrame(() => {
      const row = [...scrollElement.querySelectorAll<HTMLLIElement>("li[data-row-key]")]
        .find(item => item.dataset.rowKey === key);
      if (scrollContainer && !virtualized) row?.scrollIntoView({ block: "center" });
      row?.querySelector<HTMLButtonElement>("button.track-title")?.focus({ preventScroll: true });
    });
  });

  // One selection model for wide and phone: long press (phone) and Shift/Ctrl+click (desktop) both enter selection mode.
  const selectable = $derived(!party && !queueOnly && controlledSelectionMode === undefined && Boolean(onAddSelectedToPlaylist || (isPhone() && (onPlay || onQueue))));
  // Long-press selects wherever selection exists: the list's own mode, or a parent-controlled mode that handles Ctrl-click row selection.
  const controlledLongSelect = $derived(!party && !queueOnly && controlledSelectionMode !== undefined && Boolean(onRowSelect));
  const longSelectable = $derived(selectable || controlledLongSelect);
  function startSelection(track: Track, index: number) { selectionMode = true; selectedForPlaylist = [selectionKey(track, index)]; selectionAnchorKey = selectionKey(track, index); }
  function toggleRowSelection(track: Track, index: number) {
    togglePlaylistSelection(selectionKey(track, index));
    // On a phone, deselecting the last row leaves selection mode.
    if (isPhone() && selectedForPlaylist.length === 0) cancelPlaylistSelection();
  }
  let shareBusy = $state(false), shareError = $state("");
  /** Share (or stop sharing) tracks on Soulseek; switching from off asks first. */
  async function runShare(picked: Track[]) {
    const own = picked.filter(sharable);
    if (!own.length || shareBusy) return;
    if (soulseekShare.mode === "off" && soulseekShare.actionFor(own) === "share"
      && !await confirmDialog(`Share ${own.length === 1 ? "this track" : `these ${own.length} tracks`} on Soulseek? Other Soulseek users will be able to download ${own.length === 1 ? "it" : "them"}. The rest of your library stays unshared.`, { title: "Share on Soulseek", confirmLabel: "Share" })) return;
    shareBusy = true; shareError = "";
    try { await soulseekShare.run(own); } catch (error) { shareError = `Could not change sharing: ${String(error)}`; } finally { shareBusy = false; }
  }
  $effect(() => { if (menu || selectedPlaylistTracks.length) void soulseekShare.load(); });
  const controlledPicked = $derived(selectionPicked ?? tracks.filter((track, index) => selectedTrackIds.includes(track.id) || selectedTrackIds.includes(selectionKey(track, index))));
  /** Controlled lists (the parent owns the selection): the same bar, acting on the tracks whose ids are selected. */
  const controlledActions = $derived.by(() => {
    const actions: Partial<Record<TrackActionId, () => void | Promise<void>>> = {};
    const picked = () => [...controlledPicked];
    if (onSelectionAction) {
      const run = (action: Parameters<NonNullable<typeof onSelectionAction>>[0]) => () => { const sel = picked(); if (sel.length) return onSelectionAction(action, sel); };
      if (onPlay) actions.play = run("play");
      if (onNext) actions.next = run("next");
      if (onQueue || onQueueSelected) actions.queue = onQueueSelected ? () => { const sel = picked(); if (sel.length) return onQueueSelected(sel); } : run("queue");
      actions.playlist = run("playlist");
      actions.like = run("like");
      if (onDownload) actions.download = run("download");
      addZip(actions, picked);
      if (onSwipeRemove || onRemoveSelected) actions.remove = onRemoveSelected ? () => { const sel = picked(); if (sel.length) return onRemoveSelected(sel); } : run("remove");
      if (canMerge && picked().length > 1) actions.merge = run("merge");
    } else {
      if (onPlay) actions.play = () => { const sel = picked(); if (sel.length) return onPlay(sel[0]!, sel, 0); };
      if (onNext) actions.next = () => eachSelected(onNext, picked().reverse());
      if (onQueueSelected) actions.queue = () => { const sel = picked(); if (sel.length) return onQueueSelected(sel); };
      else if (onQueue) actions.queue = () => eachSelected(onQueue, picked());
      if (onFavorite) actions.like = () => eachSelected(onFavorite, picked());
      addZip(actions, picked);
    }
    if (onSelectAllSelection) actions.selectAll = () => onSelectAllSelection(selectionScopeKeys, selectionScopeTracks);
    if (onInvertSelection) actions.invert = () => onInvertSelection(selectionScopeKeys, selectionScopeTracks);
    if (shareAction(picked())) actions.share = () => runShare(picked());
    if (party) { delete actions.play; delete actions.next; delete actions.queue; }
    return actions;
  });
  // Back (gesture or Android button) leaves selection mode before it leaves the page.
  $effect(() => {
    if (!(isPhone() && showSelection)) return;
    // Controlled mode (the page owns the selection): ask the page to clear it, same as the bar's Cancel.
    return pushLayer(() => { if (controlledSelectionMode === undefined) cancelPlaylistSelection(); else onCancelSelection?.(); });
  });

  // Install the gesture recognizer during capture so it receives even the
  // first touch in the bubble phase. Mouse-only rows need just this listener.
  function rowTouch(node: HTMLElement, options: ReturnType<typeof rowGestures>) {
    let gestures: ReturnType<typeof touchGestures> | undefined;
    function start(event: PointerEvent) {
      if (event.pointerType !== "touch") return;
      node.removeEventListener("pointerdown", start, true);
      gestures = touchGestures(node, options);
    }
    node.addEventListener("pointerdown", start, true);
    return {
      update(next: typeof options) { options = next; gestures?.update(next); },
      destroy() {
        node.removeEventListener("pointerdown", start, true);
        gestures?.destroy();
      },
    };
  }

  let splitHint = $state("");
  /** Phone touch gestures: long press selects (or, with split long-press on, the right third opens the menu); swipes follow Settings -> Rows. */
  function rowGestures(track: Track, index: number) {
    const swipe = (action: SwipeAction): (() => void) | undefined =>
      action === "next" && onNext ? () => void onNext(track)
        : action === "queue" && onQueue ? () => void onQueue(track)
        : action === "like" && onFavorite ? () => void onFavorite(track) : undefined;
    const left = onSwipeRemove ? () => void onSwipeRemove(track, index) : swipe(rowGesturePrefs.swipeLeft);
    return {
      onLongPress: ({ x, y, rect: rowBox }: { x: number; y: number; rect: DOMRect }) => {
        const split = rowGesturePrefs.splitLongPress && longSelectable && !showSelection;
        const target = rowBox ? longPressTarget(x, rowBox, split) : "select";
        if (split) {
          navigator.vibrate?.(12);
          if (!rowGesturePrefs.splitHintSeen) { splitHint = "Long press the left of a row to select it, the right third for its menu."; rowGesturePrefs.set({ splitHintSeen: true }); setTimeout(() => splitHint = "", 4000); }
        }
        if (controlledLongSelect && target === "select") { onRowSelect?.(track, new MouseEvent("click", { ctrlKey: true }), index); return; }
        if (selectable && target === "select") { if (showSelection) toggleRowSelection(track, index); else startSelection(track, index); return; }
        openActions(track, index, new MouseEvent("contextmenu", { clientX: x, clientY: y, cancelable: true }));
      },
      onSwipeRight: swipe(rowGesturePrefs.swipeRight),
      onSwipeLeft: left,
      accepts: (target: EventTarget | null) => !(selectable && showSelection) && !(target instanceof Element && target.closest("input, a, .playlist-reorder-handle")),
    };
  }
  function openActions(track: Track, index: number, event: MouseEvent) {
    event.preventDefault(); event.stopPropagation();
    // A row inside a multi-selection opens the menu for the whole selection; a row outside it acts on itself only.
    if (showSelection && onAddSelectedToPlaylist && selectedForPlaylist.length > 1 && selectedForPlaylist.includes(selectionKey(track, index))) {
      const box = event.type === "contextmenu" ? null : (event.currentTarget as HTMLElement).getBoundingClientRect();
      multiMenu = { anchor: box ? { x: box.right, y: box.bottom } : { x: event.clientX, y: event.clientY } };
      return;
    }
    if (onContext) { onContextRow?.(track, index); onContext(track, event); return; }
    const bounds = event.type === "contextmenu" ? null : (event.currentTarget as HTMLElement).getBoundingClientRect();
    menu = {track, index, event, anchor: bounds ? {x: bounds.right, y: bounds.bottom} : {x: event.clientX, y: event.clientY}};
  }
  async function movePlaylistOccurrence(track: Track, fromPosition: number, destination: number) {
    const count = reorderCount ?? tracks.length;
    if (!canReorderPlaylist || reorderingPlaylist) return;
    if (destination < 0 || destination >= count || destination === fromPosition - 1) return;
    reorderingPlaylist = true;
    reorderAnnouncement = "";
    try {
      await onReorder?.(fromPosition - 1, destination);
      reorderAnnouncement = `Moved ${track.title} to position ${destination + 1}.`;
    } catch {
      reorderAnnouncement = `Could not move ${track.title}. The playlist order was not changed.`;
    } finally {
      reorderingPlaylist = false;
    }
  }
  // A function, so each action keeps its own row: the menu has closed by the time one runs.
  function moveActions(track: Track, at: number) {
    return [
      { id: "move-up", label: "Move up", icon: "arrow-up" as const, disabled: at <= 1, run: () => void movePlaylistOccurrence(track, at, at - 2) },
      { id: "move-down", label: "Move down", icon: "arrow-down" as const, disabled: at >= (reorderCount ?? tracks.length), run: () => void movePlaylistOccurrence(track, at, at) },
    ];
  }
  /** A finger starts no HTML5 drag in most browsers: the handle follows the pointer itself, as the queue's does. */
  function touchReorder(node: HTMLButtonElement, at: { track: Track; from: number | null }) {
    let current = at, pointer = -1, startY = 0, row: HTMLElement | null = null;
    const down = (event: PointerEvent) => {
      if (event.pointerType !== "touch" || pointer !== -1 || reorderingPlaylist || current.from === null) return;
      pointer = event.pointerId; startY = event.clientY; row = node.closest("li");
      node.draggable = false;
      try { node.setPointerCapture(pointer); } catch { /* synthetic pointers */ }
      row?.classList.add("touch-dragging");
      if (row) Object.assign(row.style, { position: "relative", zIndex: "2", pointerEvents: "none" });
    };
    const move = (event: PointerEvent) => { if (event.pointerId === pointer && row) row.style.transform = `translateY(${event.clientY - startY}px)`; };
    const finish = (event: PointerEvent, drop: boolean) => {
      if (event.pointerId !== pointer) return;
      pointer = -1; node.draggable = true;
      const hit = drop ? document.elementsFromPoint(event.clientX, event.clientY)
        .find((element): element is HTMLElement => element instanceof HTMLElement && element.dataset.playlistPosition !== undefined && element.parentElement === row?.parentElement) : undefined;
      row?.classList.remove("touch-dragging");
      if (row) for (const property of ["position", "z-index", "pointer-events", "transform"]) row.style.removeProperty(property);
      if (!hit || current.from === null) return;
      const bounds = hit.getBoundingClientRect();
      const destination = playlistDropIndex(current.from, Number(hit.dataset.playlistPosition), event.clientY >= bounds.top + bounds.height / 2);
      if (destination !== null) void movePlaylistOccurrence(current.track, current.from, destination);
    };
    const up = (event: PointerEvent) => finish(event, true), cancel = (event: PointerEvent) => finish(event, false);
    node.addEventListener("pointerdown", down); node.addEventListener("pointermove", move);
    node.addEventListener("pointerup", up); node.addEventListener("pointercancel", cancel);
    return { update(next: typeof at) { current = next; }, destroy() { node.removeEventListener("pointerdown", down); node.removeEventListener("pointermove", move); node.removeEventListener("pointerup", up); node.removeEventListener("pointercancel", cancel); } };
  }
  function reorderPlaylistFromHandle(event: KeyboardEvent, track: Track, fromPosition: number) {
    if (!(showSelection || reorderHandles) || (event.key !== "ArrowUp" && event.key !== "ArrowDown")) return;
    event.preventDefault();
    event.stopPropagation();
    const destination = fromPosition - 1 + (event.key === "ArrowUp" ? -1 : 1);
    void movePlaylistOccurrence(track, fromPosition, destination);
  }
  const markMissing = getContext<(() => boolean) | undefined>(MARK_MISSING_DOWNLOADS);
  const playingArtwork = getContext<PlayingArtwork | undefined>(PLAYING_ARTWORK);
  const displayLinkedCredit = getContext<((name: string, artist?: ArtistRef | null) => string) | undefined>(DISPLAY_LINKED_ARTIST_CREDIT);
  const canOpenCredit = $derived(party ? party.catalogPages : !webDevice.active?.guest || webDevice.allowed.search);
  const creditOpener = getContext<((artist: ArtistRef) => void) | undefined>(OPEN_CREDIT_ARTIST);
  const openCreditArtist = $derived(canOpenCredit ? creditOpener : undefined);
  function openPerformer(track: Track, name: string) {
    const ref = trackCreditArtistRef(track, name);
    if (ref && openCreditArtist) openCreditArtist(ref);
    else void onArtist?.(performerNameTrack(track, name));
  }
  const albumLookupPending = getContext<((id: string) => boolean) | undefined>(ALBUM_LOOKUP_PENDING);
  const sourceOpener = getContext<SourceOpener | undefined>(SOURCE_OPENER);
  const favoriteMembership = getContext<FavoriteMembership | undefined>(FAVORITE_MEMBERSHIP);
  let sourceOpenFailure = $state("");
  async function openTrackSource(track: Track) {
    const source = trackSource(track);
    if (!source) return;
    sourceOpenFailure = "";
    try { if (sourceOpener) await sourceOpener(track, source.url); else await call("open_external_url", {url:source.url}); }
    catch { sourceOpenFailure = "Could not open the recording source."; }
  }
  function selectMenuTrack(track: Track, index: number, event: MouseEvent) {
    selectionMode = true;
    // A menu "Select" is a Ctrl-click: the owner's one selection model toggles the row and enters selection mode.
    if (onRowSelect) onRowSelect(track, new MouseEvent("click", { ctrlKey: true }), index);
    else if (onSelect) onSelect(track, event, index);
    else if (onAddSelectedToPlaylist || selectable) togglePlaylistSelection(selectionKey(track, index));
  }

</script>

<div class:virtualized class:fixed-rows={fixedRowHeight !== undefined} class:playlist={presentation === "playlist"} class:external-scroll={Boolean(scrollContainer)} style:--track-row-height={`${rowHeight}px`} class="track-list-viewport" bind:this={scrollElement} onscroll={updateViewport}>
{#if sourceOpenFailure}<p role="alert">{sourceOpenFailure}</p>{/if}
{#if reorderable}<div class="sr-only" aria-live="polite" aria-atomic="true">{reorderAnnouncement}</div>{/if}
<ol class="shared-track-list" role="list" aria-label={listLabel} data-loaded-logical-rows={loadedLogicalRows} use:handleRowClick>
  {#if virtualized && visibleRange.start > 0}<li class="virtual-spacer" aria-hidden="true" style={`height:${visibleRange.start * rowHeight}px`}></li>{/if}
  {#each visibleRows as displayRow, visibleIndex (displayRow.key)}
    {@const index = displayRow.kind === "track" ? displayRow.trackIndex : -1}
    {#if displayRow.kind === "status"}
      <li class="track-status-row" role="status" aria-label={displayRow.title}><div class="track-copy"><strong>{displayRow.title}</strong><span class="track-subtitle">{displayRow.detail}</span></div></li>
    {:else if displayRow.kind === "work"}
      {@const programme = displayRow.programme}
      <li class="classical-work-row">
        <div class="track-copy">
          <h3 title={programme.title}>{programme.title}</h3>
          <span class="track-subtitle" title={programme.performanceLabel}>
            {programme.performanceLabel} · {programme.tracks.length} movements{programme.complete ? "" : " available"}
          </span>
        </div>
        {#if !party && onPlayWork}<button type="button" aria-label={`Play work: ${programme.title}`} onclick={() => void onPlayWork?.(programme)}>Play work</button>{/if}
      </li>
    {:else}
    {@const track = tracks[index]}
    {#if track}
    {@const current = isCurrentRow?.(track, index) ?? (playingTrack ? sameTrackIdentity(track, playingTrack) : track.id === playingTrackId)}
    {@const failed = current && playbackFailed}
    {@const buffering = !failed && (bufferingTrack ? sameTrackIdentity(track, bufferingTrack) : track.id === bufferingTrackId)}
    {@const duration = playableDuration(track)}
    {@const displayVersion = trackDisplayVersion(track)}
    {@const classical = classicalTrackDisplay(track)}
    {@const classicalRow = classicalHeading === "work" && !groupedTrackIndexes.has(index) ? classicalRowDisplay(track) : null}
    {@const composerCredit = classicalRow ? classical?.credits.find(credit => credit.role === "Composer") : undefined}
    {@const performerCredits = classicalRow ? classical?.credits.filter(credit => credit.role !== "Composer") ?? [] : []}
    {@const upcomingYoutube = showUpcomingAvailability && isUpcomingYouTubeUpload(track)}
    {@const featuredArtist = youtubeFeaturedArtist(track)}
    {@const artistName = (displayLinkedCredit?.(track.artist) ?? track.artist) || featuredArtist}
    {@const origin = chapterOrigin(track)}
    {@const albumName = origin ? origin.album : phoneLayout && artistName ? "" : concertAlbumName(track) ?? displayAlbum(track.album)}
    {@const providerCount = showProviderCounts ? trackProviderCount(track) : null}
    {@const jellyfinMatch = downloadLink.match(track)}
    <!-- The second line on a phone says who and how long; album and source are in the row's menu. -->
    {@const timed = presentation === "playlist" && Boolean(timestamp?.(track, index))}
    {@const rowTail = origin && !origin.album ? null : metaTail?.(track, index) ?? (phoneLayout && !timed && duration !== null ? clock(duration) : null)}
    <!-- The length also has a column; the second line shows it only where that column is hidden. -->
    {@const tailInColumn = !phoneLayout && duration !== null && rowTail === clock(duration)}
    {@const rowHead = (origin && !origin.album) || (phoneRows && artistName) ? null : meta?.(track, index)}
    {@const rowMeta = [rowHead, rowTail].filter(Boolean).join(" · ")}
    {@const occurrencePosition = playlistPosition(track)}
    {@const favorite = favoriteMembership?.(track) ?? track.favorite}
    {#snippet playbackStatus()}
      {#if current || buffering && (presentation !== "playlist" || phoneLayout)}<span class="playback-state table-playback-state" class:status-buffering={buffering} class:status-buffering-has-play={buffering && presentation !== "playlist" && Boolean(onPlay)} role="status" aria-label={`${failed ? "Unavailable" : buffering ? "Buffering" : paused ? "Paused" : "Playing"} ${track.title}`} title={`${failed ? "Unavailable" : buffering ? "Buffering" : paused ? "Paused" : "Playing"} · ${track.title}`} aria-live="polite">
        {#if failed}!{:else if buffering}{#if presentation !== "playlist" || !onPlay || phoneLayout}<BufferingSpinner />{/if}{:else}<span use:stepMotion={{ moving: !paused, covered: underNowPlaying }} class={["playback-eq", paused ? "playback-paused-icon" : "playback-playing-icon"]} aria-hidden="true"><i class="eq-bar"></i><i class="eq-bar"></i><i class="eq-bar"></i></span>{/if}
      </span>{/if}
    {/snippet}
    {#snippet artwork()}
      {@const cover = playingArtwork?.(track.id)}
      <span class="artwork placeholder" aria-hidden="true"><ArtworkImage urls={cover ? [cover.url] : trackArtworkSources(track)} onArtworkError={cover?.onError} artworkLookup={cover ? undefined : trackArtworkLookup(track)} /></span>
    {/snippet}
    {@const availabilityLabel = trackAvailabilityLabel(track, forceMissingLabels || markMissing?.(), Boolean(jellyfinMatch) || (current && !buffering && !failed && playingFromStream === true))}
    {@const rowSelectionKey = selectionKey(track, index)}
    {@const selectedOccurrence = selectedTrackIds.includes(track.id) || selectedTrackIds.includes(rowSelectionKey) || selectedForPlaylist.includes(rowSelectionKey) || (!showSelection && selectedTrackId === track.id)}
    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
    <li data-track-index={index} data-row-key={displayRow.key} data-playlist-position={canReorderPlaylist ? occurrencePosition : undefined} class:focused-history-occurrence={focusedRowKey === displayRow.key} class:current class:buffering class:failed class:paused={current && paused} class:selected={selectedOccurrence} class:picked={showSelection && selectedOccurrence} class:playlist-drop-target={draggedPlaylistPosition !== null && draggedPlaylistPosition !== occurrencePosition} use:rowTouch={rowGestures(track, index)} title={timestamp?.(track, index)?.full} aria-current={focusedRowKey === displayRow.key ? "location" : current ? "true" : undefined} oncontextmenu={(event) => { if ((event as unknown as PointerEvent).pointerType === "touch") { event.preventDefault(); return; } openActions(track, index, event); }} onmousedown={(event) => { if (showSelection && event.shiftKey) event.preventDefault(); }} onclick={(event) => { const t = event.target as HTMLElement; if ((showSelection || onAddSelectedToPlaylist) && (event.shiftKey || event.ctrlKey || event.metaKey) && !t.closest("input,button,a,select")) selectWithModifiers(rowSelectionKey, event); }} ondragover={(event) => { if (canReorderPlaylist && draggedPlaylistPosition !== null && occurrencePosition !== null && draggedPlaylistPosition !== occurrencePosition) { event.preventDefault(); if (event.dataTransfer) event.dataTransfer.dropEffect = "move"; } }} ondrop={(event) => { event.preventDefault(); if (!canReorderPlaylist || draggedPlaylistPosition === null || occurrencePosition === null) return; const fromPosition = draggedPlaylistPosition; const bounds = (event.currentTarget as HTMLElement).getBoundingClientRect(); const after = event.clientY >= bounds.top + bounds.height / 2; const destination = playlistDropIndex(fromPosition, occurrencePosition, after); draggedPlaylistPosition = null; if (destination !== null) void movePlaylistOccurrence(track, fromPosition, destination); }}>
      {#if showSelection && (onSelect || onAddSelectedToPlaylist)}<input class="select-track" type="checkbox" checked={selectedOccurrence} aria-label={selectionLabel?.(track,index) ?? (onAddSelectedToPlaylist ? `Select ${track.title} for playlist` : `Select ${track.title}`)} onclick={(event) => { event.stopPropagation(); if (onSelect) { onSelect(track, event, index); return; } if (event.shiftKey && selectWithModifiers(rowSelectionKey, event)) { event.preventDefault(); return; } selectionAnchorKey = rowSelectionKey; }} onchange={(event) => { event.stopPropagation(); if (onAddSelectedToPlaylist) togglePlaylistSelection(selectionKey(track,index)); }} />{/if}
      {#if canReorderPlaylist && (showSelection || reorderHandles)}<button type="button" class="playlist-reorder-handle" use:touchReorder={{ track, from: occurrencePosition }} draggable={!reorderingPlaylist} disabled={reorderingPlaylist} aria-label={`Reorder ${track.title} at position ${occurrencePosition}; use Up and Down arrow keys`} aria-keyshortcuts="ArrowUp ArrowDown" title="Drag to reorder, or use the Up and Down arrow keys" onkeydown={(event) => occurrencePosition && reorderPlaylistFromHandle(event, track, occurrencePosition)} ondragstart={(event) => { if (occurrencePosition === null) { event.preventDefault(); return; } draggedPlaylistPosition = occurrencePosition; event.dataTransfer?.setData("text/plain", "burrata-playlist-row"); if (event.dataTransfer) event.dataTransfer.effectAllowed = "move"; }} ondragend={() => draggedPlaylistPosition = null}>⠿</button>{/if}
      {#if position || presentation === "playlist"}<div class="position-slot"><span class="track-position row-number">{position?.(track, index) ?? index + 1}</span>{#if noteSets.get(noteKey(track, notePosition(track)))?.entry}<NoteMark kind="entry" {track} playlistId={notesPlaylistId} position={notePosition(track)} />{/if}{#if presentation === "playlist" && onPlay && !upcomingYoutube && !phoneLayout}<button class="position-play row-play" class:buffering aria-busy={buffering} class:paused={current && paused} aria-label={party ? `${PARTY_ADD} · ${track.title}` : buffering ? `Buffering ${track.title}` : `Play ${track.title}`} aria-describedby={party ? undefined : playDescriptionId} title={party ? PARTY_ADD : buffering ? "Buffering audio" : "Play audio"} onclick={() => onPlay?.(track, tracks, index)}>{#if buffering}<BufferingSpinner />{:else}{party ? "+" : "▶︎"}{/if}</button>{/if}{#if presentation === "playlist" && !phoneLayout}{@render playbackStatus()}{/if}</div>{/if}
      {#if phoneLayout}
        <span class="phone-track-artwork">{@render artwork()}{@render playbackStatus()}</span>
      {:else}
        {@render artwork()}
        {#if presentation !== "playlist"}{@render playbackStatus()}{/if}
      {/if}
      {#snippet playJellyfin(match: Track)}
        <button type="button" class="jellyfin-availability" title="Available in Jellyfin"
          aria-label={`Play ${track.title} from Jellyfin`}
          onclick={() => onPlay?.(match, [match], 0)}>Jellyfin</button>
      {/snippet}
      <div class="track-copy">
        {#snippet creditLinks(credits: ClassicalCredit[])}
          {#each credits as credit, creditIndex (`${credit.artist.id}:${credit.role}`)}
            {@const name = displayLinkedCredit?.(credit.name, credit.artist) ?? credit.name}
            {#if creditIndex > 0}<span aria-hidden="true">{" · "}</span>{/if}
            {#if openCreditArtist}<button class="artist-link" aria-label={`${name}, ${credit.role.toLowerCase()}`} title={credit.role} onclick={() => openCreditArtist(credit.artist)}>{name}</button>{:else}<span title={credit.role}>{name}</span>{/if}
          {/each}
        {/snippet}
        {#snippet titleButton(label: string)}
          <span class="title-line"><button class="track-title" disabled={upcomingYoutube} aria-label={upcomingYoutube ? `Upcoming YouTube video: ${track.title}` : party ? `${PARTY_ADD} · ${track.title}` : onPlay ? `Play ${track.title}` : queueOnly && onQueue ? `Add ${track.title} to queue` : track.title} aria-describedby={!party && onPlay && !upcomingYoutube ? playDescriptionId : undefined} title={party ? PARTY_ADD : trackTitle?.(track, index) ?? track.title} onclick={(event) => { if (event.shiftKey || event.ctrlKey || event.metaKey) onRowSelect?.(track, event, index); else if (onPlay) onPlay(track, tracks, index); else if (queueOnly) void onQueue?.(track); }}>
            <strong class="bidi bidi-line" dir="auto">{readableTitle(label)}{#if displayVersion}<small>{" "}({displayVersion})</small>{/if}</strong>
          </button>
          {#if jellyfinMatch}
            {#if onPlay}
              {#if !phoneLayout}{@render playJellyfin(jellyfinMatch)}{/if}
            {:else}
              <span class="jellyfin-availability" title="Available in Jellyfin">Jellyfin</span>
            {/if}
          {/if}
          {#if noteSets.get(noteKey(track, notePosition(track)))?.version}<NoteMark kind="version" {track} playlistId={notesPlaylistId} position={notePosition(track)} />{/if}{#if noteSets.get(noteKey(track, notePosition(track)))?.track}<NoteMark kind="track" {track} playlistId={notesPlaylistId} position={notePosition(track)} />{/if}{#if radioMarking.on && !hideNeedsSource && radioSongNeedsSource(track)}<small class="needs-source" title="Burrata could not find a playable source for this song. Play it and choose a source.">Needs a source</small>{/if}</span>
        {/snippet}
        {#if classicalRow}
          <div class="classical-heading">
            {@render titleButton(classicalRow.work)}
            {#if phoneLayout}{:else if composerCredit}{@render creditLinks([composerCredit])}{:else if classicalRow.composer}{#if onArtist && artistName?.trim().toLowerCase() === classicalRow.composer.trim().toLowerCase()}<button class="artist-link track-composer" aria-label={`Find recordings by ${classicalRow.composer}`} title="Composer" onclick={() => onArtist?.(track)}>{classicalRow.composer}</button>{:else}<span class="track-composer" title="Composer">{classicalRow.composer}</span>{/if}{/if}
          </div>
          <div class="track-subtitle">
            {#if providerCount}<span class="source-count" title={providerCount.full}>{providerCount.label}</span>{" · "}{/if}
            {#if phoneLayout && (composerCredit || classicalRow.composer)}<span class="track-composer">{composerCredit ? displayLinkedCredit?.(composerCredit.name, composerCredit.artist) ?? composerCredit.name : classicalRow.composer}</span><span aria-hidden="true">{" · "}</span>{/if}
            <span class="classical-movement">{classicalRow.movement}</span>
            {#if phoneLayout}
            {:else if performerCredits.length}<span aria-hidden="true">{" · "}</span><span class="credits">{@render creditLinks(performerCredits)}</span>
            {:else if classicalRow.performers.length}<span aria-hidden="true">{" · "}</span><span class="credits">{#each classicalRow.performers as performer, performerIndex (performer)}{@const name = displayLinkedCredit?.(performer) ?? performer}{#if performerIndex > 0}<span aria-hidden="true">{", "}</span>{/if}{#if canOpenCredit && (onArtist || openCreditArtist)}<button class="artist-link" aria-label={`Find recordings by ${performer}`} title={performer} onclick={() => openPerformer(track, performer)}>{name}</button>{:else}<span title={performer}>{name}</span>{/if}{/each}</span>{/if}
            {#if origin && !origin.album}<ChapterLink {origin} separator={Boolean(artistName || classical?.credits.length)} />{/if}
          {#if albumName}<span class="album">{" · "}{#if onAlbum && !phoneRows}<button class="album-link" aria-label={`Open album ${albumName}`} aria-busy={albumLookupPending?.(track.id) ?? false} onclick={(event) => { if (albumLookupPending?.(track.id)) return; event.currentTarget.focus({ preventScroll: true }); onAlbum?.(track); }}>{#if albumLookupPending?.(track.id)}Finding album…{:else}<bdi>{albumName}</bdi>{/if}</button>{:else}<bdi>{albumName}</bdi>{/if}{#if noteSets.get(noteKey(track, notePosition(track)))?.album}<NoteMark kind="album" {track} playlistId={notesPlaylistId} position={notePosition(track)} />{/if}</span>{/if}
            {#if availabilityLabel}<span class="local-asset-status" class:streamable={availabilityLabel === "File missing · streams"} class:local-asset-missing={availabilityLabel === "File missing"}>{#if availabilityLabel === "File missing"}<MenuIcon name="warning" />{/if}{availabilityLabel}</span>{/if}
            {#if rowHead}<span class="row-meta">{" · "}{rowHead}</span>{/if}{#if rowTail}<span class="row-meta-tail" class:in-column={tailInColumn} class:timed>{" · "}{rowTail}</span>{/if}
            {#if presentation === "playlist" && timestamp?.(track, index)}<span class="row-meta-time">{" · "}{timestamp(track, index)?.short ?? timestamp(track, index)?.label}</span>{/if}
            {#if !queueOnly}<SetTracks {track} />{/if}
          </div>
        {:else}
        {@render titleButton(classical?.movement || (classicalHeading === "movement" ? classicalRowDisplay(track)?.movement : "") || track.title)}
        <div class="track-subtitle" use:fitSubtitle>
          {#if providerCount}<span class="source-count" title={providerCount.full}>{providerCount.label}</span>{#if artistName || albumName || rowMeta}{" · "}{/if}{/if}
          {#if classical?.movement && classical.workTitle}<span>{classical.workTitle} · </span>{/if}
          {#if classical?.credits.length}
            <span class="credits">{@render creditLinks(classical.credits)}</span>
          {:else if artistName}{@const shownArtist = shortArtistCredit(artistName)}{@const creditNames = [...new Map(artistCreditNames(artistName).map(name => [name.toLowerCase(), name])).values()]}{#if onArtist && !phoneRows && creditNames.length > 1 && !shownArtist.truncated}<span class="credits row-artist">{#each creditNames as creditName, creditIndex (creditIndex)}{#if creditIndex > 0}<span aria-hidden="true">{", "}</span>{/if}{#if canOpenCredit}<button class="artist-link" dir="auto" aria-label={`Find recordings by ${creditName}`} onclick={() => openPerformer(track, creditName)}>{creditName}</button>{:else}<span dir="auto">{creditName}</span>{/if}{/each}</span>{:else if onArtist && !phoneRows}<button class="artist-link row-artist" dir="auto" aria-label={`Find recordings by ${artistName}`} title={featuredArtist ? "Featured artist from the video title" : shownArtist.truncated ? shownArtist.full : undefined} onclick={() => onArtist?.(track)}>{shownArtist.text}</button>{:else}<span class="row-artist" dir="auto" title={featuredArtist ? "Featured artist from the video title" : shownArtist.truncated ? shownArtist.full : undefined}>{shownArtist.text}</span>{/if}{#if noteSets.get(noteKey(track, notePosition(track)))?.artist}<NoteMark kind="artist" {track} playlistId={notesPlaylistId} position={notePosition(track)} />{/if}{/if}
          {#if origin && !origin.album}<ChapterLink {origin} separator={Boolean(artistName || classical?.credits.length)} />{/if}
          {#if albumName}<span class="album">{artistName || classical?.credits.length ? " · " : ""}{#if onAlbum && !phoneRows}<button class="album-link" aria-label={`Open album ${albumName}`} aria-busy={albumLookupPending?.(track.id) ?? false} onclick={(event) => { if (albumLookupPending?.(track.id)) return; event.currentTarget.focus({ preventScroll: true }); onAlbum?.(track); }}>{#if albumLookupPending?.(track.id)}Finding album…{:else}<bdi>{albumName}</bdi>{/if}</button>{:else}<bdi>{albumName}</bdi>{/if}{#if noteSets.get(noteKey(track, notePosition(track)))?.album}<NoteMark kind="album" {track} playlistId={notesPlaylistId} position={notePosition(track)} />{/if}</span>{/if}
          {#if availabilityLabel}<span class="local-asset-status" class:streamable={availabilityLabel === "File missing · streams"} class:local-asset-missing={availabilityLabel === "File missing"}>{#if availabilityLabel === "File missing"}<MenuIcon name="warning" />{/if}{availabilityLabel}</span>{/if}
          {#if rowHead}<span class="row-meta">{artistName || albumName ? " · " : ""}{rowHead}</span>{/if}{#if rowTail}<span class="row-meta-tail" class:in-column={tailInColumn} class:timed>{rowHead || artistName || albumName ? " · " : ""}{rowTail}</span>{/if}
          {#if presentation === "playlist" && timestamp?.(track, index)}<span class="row-meta-time">{" · "}{timestamp(track, index)?.short ?? timestamp(track, index)?.label}</span>{/if}
          {#if upcomingYoutube}<span>{artistName || albumName || rowMeta ? " · " : ""}Upcoming on YouTube</span>{/if}
          {#if phoneLayout && showPlayCounts}{@const phonePlays = trackPlayCount(track)}{#if phonePlays !== null}<span class="plays-inline" title={`${phonePlays.toLocaleString("en-US")} plays`}>{artistName || albumName || rowMeta ? " · " : ""}{formatPlayCount(phonePlays)}</span>{/if}{/if}
          {#if !queueOnly}<SetTracks {track} />{/if}
        </div>
        {/if}
        {#if presentation !== "playlist" && timestamp?.(track, index)}<time class="track-time" title={timestamp(track, index)?.full}>{timestamp(track, index)?.label}</time>{/if}
      </div>
      {#if phoneLayout && onPlay && jellyfinMatch}{@render playJellyfin(jellyfinMatch)}{/if}
      {#if showLibraryStatus && (libraryMembership ?? ownedIds).has(track.id)}<span class="library-saved-status" aria-label="In library" title={`${track.title} is in your library`}>In library</span>{/if}
      {#if presentation === "playlist" && timestamp?.(track, index)}<time class="track-time playlist-time" title={timestamp(track, index)?.full}>{timestamp(track, index)?.label}</time>{/if}
      {#if showPlayCounts && !phoneLayout}{@const plays = trackPlayCount(track)}{#if plays !== null}<span class="play-count" title={`${plays.toLocaleString("en-US")} plays`}>{formatPlayCount(plays)}</span>{:else}<span class="play-count play-count-empty" aria-hidden="true"></span>{/if}{/if}
      {#if duration !== null}<span class="duration">{clock(duration)}</span>{:else if listHasDuration && !phoneLayout}<span class="duration-slot" aria-hidden="true">–</span>{/if}
      <div class="row-actions">
        {#if onPlay && !upcomingYoutube}<button class="icon-action play" class:buffering={buffering && presentation !== "playlist"} aria-busy={buffering && presentation !== "playlist"} aria-label={party ? `${PARTY_ADD} · ${track.title}` : buffering && presentation !== "playlist" ? `Buffering ${track.title}` : `Play ${track.title}`} aria-describedby={party ? undefined : playDescriptionId} title={party ? PARTY_ADD : buffering && presentation !== "playlist" ? "Buffering audio" : "Play"} onclick={() => onPlay?.(track, tracks, index)}>{party ? "+" : "▶︎"}</button>{/if}
        {#if onFavorite}<button class="icon-action favorite" class:active={favorite} aria-label={`${favorite ? "Remove" : "Add"} ${track.title} ${favorite ? "from" : "to"} Liked Songs`} aria-pressed={favorite} title={favorite ? "Remove from Liked Songs" : "Add to Liked Songs"} onclick={() => onFavorite?.(track)}><HeartIcon filled={favorite} /></button>{/if}
        {#if onDownload}<button class="icon-action row-download" aria-label={`Download ${track.title}`} title="Download" onclick={() => onDownload?.(track)}>↓</button>{/if}
        {#if onContext || onNext || onQueue || onPlaylist || onArtist || onInfo || onFavorite || onDownload || onSelect || onAddSelectedToPlaylist || trackSource(track)}
          <button class="more-trigger row-more" aria-label={`Actions for ${track.title}`} aria-haspopup="dialog" title="Track actions" onclick={(event) => openActions(track, index, event)}><MenuIcon name="more" /></button>
        {/if}
      </div>
    </li>
    {/if}
    {/if}
  {/each}
  {#if virtualized && visibleRange.end < displayRows.length}<li class="virtual-spacer" aria-hidden="true" style={`height:${(displayRows.length - visibleRange.end) * rowHeight}px`}></li>{/if}
  {#if progressive && progressiveEnd < visibleRange.end}<li class="virtual-spacer" aria-hidden="true" style={`height:${(visibleRange.end - progressiveEnd) * rowHeight}px`}></li>{/if}
</ol>
{#if onAddSelectedToPlaylist || selectable || (onSelect && controlledSelectionMode === undefined) || (onInvertSelection && showSelection)}<div class="playlist-selection-actions" role="group" aria-label="Track selection" bind:this={selectionToolbar}>
  {#if showSelection}
    {#if onAddSelectedToPlaylist || selectable}
      <SelectionBar count={selectedPlaylistTracks.length} hint={`${tracks.length} visible tracks`} actions={selectionActions} labels={shareLabels(selectedPlaylistTracks)} removeLabel={selectionRemoveLabel} compact={phoneRows} onCancel={controlledSelectionMode === undefined ? cancelPlaylistSelection : undefined} />
    {:else}
      <SelectionBar count={controlledPicked.length} hint={`${tracks.length} visible tracks`} actions={controlledActions} labels={shareLabels(controlledPicked)} removeLabel={selectionRemoveLabel} compact={phoneRows} onCancel={controlledSelectionMode === undefined ? cancelPlaylistSelection : onCancelSelection} />
    {/if}
    {#if queueSelectedError}<span role="alert">{queueSelectedError}</span>{/if}
  {:else if !hideSelectStart}
    <button type="button" class="start-selection sr-only" aria-label="Select tracks" onclick={() => selectionMode = true}>Select</button>
  {/if}
</div>{/if}
</div>

{#if multiMenu}
  <ActionSheet class="track-menu" label={`Actions for ${selectedForPlaylist.length} tracks`} title={`${selectedForPlaylist.length} tracks`} closeLabel="Close track actions" anchor={multiMenu.anchor}
    groups={selectionActionGroups([...PRIMARY_ACTIONS, ...OVERFLOW_ACTIONS].filter(id => id !== "selectAll"), selectionActions, { labels: shareLabels(selectedPlaylistTracks) })} onClose={() => multiMenu = null} />
{/if}
{#if splitHint && !showSelection}<p class="split-hint" role="status">{splitHint}</p>{/if}
{#if menu}
  {@const selected = menu}
  {@const movable = reorderHandles && canReorderPlaylist ? playlistPosition(selected.track) : null}
  <TrackMenu {queueOnly} track={selected.track}
    moreActions={movable === null ? [] : moveActions(selected.track, movable)} anchor={selected.anchor} onClose={() => menu = null}
    onPlay={onPlay ? () => void onPlay(selected.track, tracks, selected.index) : undefined}
    onNext={onNext ? () => onNext(selected.track) : undefined} onQueue={onQueue ? () => onQueue(selected.track) : undefined}
    onPlaylist={onPlaylist ? () => onPlaylist(selected.track) : undefined} onFavorite={onFavorite ? () => onFavorite(selected.track) : undefined}
    onDownload={onDownload ? () => onDownload(selected.track) : undefined} onDetails={onInfo ? () => onInfo(selected.track) : undefined}
    onArtist={onArtist ? () => onArtist(selected.track) : undefined} onOpenSource={() => void openTrackSource(selected.track)}
    onSelect={onSelect || onAddSelectedToPlaylist || selectable ? () => selectMenuTrack(selected.track, selected.index, selected.event) : undefined}
    onAddNote={showNotes ? () => openNoteEditor({ track: selected.track, playlistId: notesPlaylistId, position: notePosition(selected.track) }) : undefined}
    onShare={soulseekShare.available && sharable(selected.track) ? () => void runShare([selected.track]) : undefined} shareLabel={soulseekShare.label([selected.track])}
    onRemoveFromPlaylist={removeContext === "playlist" && onRemoveRow ? () => void onRemoveRow(selected.track, selected.index) : undefined}
    onRemoveFromQueue={removeContext === "queue" && onRemoveRow ? () => void onRemoveRow(selected.track, selected.index) : undefined}
    onRemoveFromHistory={removeContext === "history" && onRemoveRow ? () => void onRemoveRow(selected.track, selected.index) : undefined}
    onGoToAlbum={onAlbum ? () => onAlbum(selected.track) : undefined} onGoToAlbumUnavailable={!onAlbum} videoDescription={videoDescription ?? undefined} />
{/if}

<style>
  li.classical-work-row{background:var(--surface);min-width:0}
  .classical-work-row h3{margin:0;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;font-size:.9rem}
  .classical-work-row button{flex:none;white-space:nowrap}
  li.failed .playback-state { color:var(--danger,#f99b82); }
  /* Inline text actions should use their text height inside a track row. */
  .track-copy .track-title, .track-copy .track-subtitle { max-width:100%; }
  .track-title, .artist-link, .album-link { min-height: 0; }
  /* One line across the free width: the names give way with an ellipsis of their own, the short facts after them stay. */
  div.track-subtitle { display:flex; align-items:baseline; gap:4px; }
  div.track-subtitle:has(> :global(.chapter-link)) { overflow:visible; }
  div.track-subtitle:has(> :global(.chapter-link)) > :is(.row-artist, .credits) { flex-shrink:0; max-width:50%; }
  div.track-subtitle > :global(.chapter-link) { flex:0 1 auto; }
  div.track-subtitle > :global(*) { flex:none; white-space:nowrap; }
  div.track-subtitle > :is(.row-artist, .credits, .album, .row-meta, .classical-movement, .track-composer) { flex:0 1 auto; min-width:0; overflow:hidden; text-overflow:ellipsis; }
  /* With an album on the line only the album gives way; who made it and where it comes from stay whole up to their share. */
  div.track-subtitle > :is(.row-artist, .credits):has(+ .album) { flex-shrink:0; max-width:55%; }
  div.track-subtitle > .album ~ .row-meta { flex-shrink:0; max-width:40%; }
  div.track-subtitle > .album:has(> .album-link) { display:flex; align-items:baseline; gap:4px; }
  .album > .album-link { min-width:0; overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }
  .title-line { display:flex; align-items:center; min-width:0; max-width:100%; }
  .needs-source { margin-left:.5em; padding:0 .4em; border:1px solid currentColor; border-radius:var(--preset-corner, .6em); font-size:.7em; opacity:.7; white-space:nowrap; }
  .title-line .track-title { flex:0 1 auto; min-width:0; }
  .jellyfin-availability {
    flex:none;
    padding:0 .4em;
    border:1px solid var(--line);
    border-radius:var(--preset-corner, .6em);
    background:transparent;
    color:var(--muted);
    font-size:10px;
    line-height:1.5;
    white-space:nowrap;
  }
  .title-line .jellyfin-availability { margin-inline-start:.5em; }
  button.jellyfin-availability { min-width:44px; min-height:24px; }
  button.jellyfin-availability:hover, button.jellyfin-availability:focus-visible { color:var(--text); }
  button.jellyfin-availability:focus-visible { outline:2px solid var(--accent); outline-offset:-2px; }
  .track-list-viewport{min-width:0}.track-list-viewport.virtualized{max-height:70vh;overflow:auto;overflow-anchor:none;overscroll-behavior:contain;scrollbar-gutter:stable}.track-list-viewport.virtualized.external-scroll{max-height:none;overflow:visible;overflow-anchor:none;overscroll-behavior:auto;scrollbar-gutter:auto}.track-list-viewport:is(.virtualized,.fixed-rows) .shared-track-list li:not(.virtual-spacer){box-sizing:border-box;height:var(--track-row-height,88px);max-height:var(--track-row-height,88px);overflow:hidden}.track-list-viewport.virtualized .track-time{overflow:hidden;text-overflow:ellipsis;white-space:nowrap}.track-list-viewport .virtual-spacer{display:block;padding:0!important;border:0!important;pointer-events:none}
  .shared-track-list{list-style:none;margin:0;padding:0;min-width:0;container-type:inline-size}.shared-track-list li{display:flex;align-items:center;gap:12px;min-width:0;padding:8px 4px;border-bottom:1px solid var(--line);transition:background 120ms ease}.shared-track-list li:hover{background:color-mix(in srgb,var(--raised) 72%,transparent)}.shared-track-list li.current{background:var(--row-current-bg)}.shared-track-list li.focused-history-occurrence{outline:2px solid var(--accent);outline-offset:-2px;background:color-mix(in srgb,var(--accent) 16%,var(--surface))}.track-position{flex:0 0 24px;text-align:right;color:var(--muted);font-size:12px}.playback-state{display:grid;place-items:center;flex:0 0 22px;color:var(--accent);font-size:15px;font-weight:700}.playback-state.status-buffering-has-play{position:absolute;width:1px;height:1px;padding:0;margin:-1px;overflow:hidden;clip:rect(0,0,0,0);white-space:nowrap;border:0}.artwork{flex:0 0 42px;width:42px;height:42px;margin:0;object-fit:cover;border-radius:var(--preset-corner, 5px);background:var(--raised)}.placeholder{display:grid;place-items:center;color:var(--muted)}.track-copy{display:flex;flex:1;flex-direction:column;gap:3px;min-width:0}.classical-heading{display:flex;align-items:baseline;gap:8px;min-width:0;max-width:100%}.classical-heading .track-title{flex:0 1 auto}.classical-heading>.track-composer,.classical-heading>.artist-link{flex:0 1 auto;min-width:0;max-width:40%;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;color:var(--muted);font-size:11px}.track-title{display:block;max-width:100%;min-width:0;padding:0;border:0;background:transparent;color:var(--text);text-align:left}.track-title strong{display:block;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;font-size:13px;font-weight:600}.track-title small{color:var(--muted);font-weight:400}.track-subtitle{overflow:hidden;text-overflow:ellipsis;white-space:nowrap;color:var(--muted);font-size:11px}.artist-link,.album-link{padding:0;border:0;background:transparent;color:inherit;text-decoration:none;text-underline-offset:2px;font:inherit;cursor:pointer}@media(hover:hover){.artist-link:hover,.album-link:hover{text-decoration:underline}}.artist-link:focus-visible,.album-link:focus-visible{text-decoration:underline}.track-time{color:var(--muted);font-size:10px}.duration{flex:0 0 38px;text-align:right;color:var(--muted);font-size:11px}.row-actions{display:flex;flex:0 0 auto;align-items:center;gap:4px}.icon-action,.more-trigger{display:grid;place-items:center;width:36px;height:36px;padding:0;border:1px solid var(--line);border-radius:50%;background:transparent;color:var(--muted);font-size:18px;cursor:pointer;touch-action:manipulation}.icon-action:hover,.more-trigger:hover{color:var(--accent);border-color:var(--accent)}.icon-action.play{color:var(--accent)}.icon-action.play.buffering{position:relative;color:transparent}.icon-action.play.buffering::before{content:"";position:absolute;width:17px;height:17px;box-sizing:border-box;border:2px solid color-mix(in srgb,var(--accent) 38%,transparent);border-top-color:var(--accent);border-right-color:var(--accent);border-radius:50%;animation:track-row-buffering 850ms linear infinite;pointer-events:none}.row-play.buffering{display:grid;place-items:center;box-sizing:border-box;opacity:1}
  @keyframes track-row-buffering{to{transform:rotate(360deg)}}
  @media(prefers-reduced-motion:reduce){.icon-action.play.buffering::before{animation:none;border-style:dashed;border-color:color-mix(in srgb,var(--accent) 42%,transparent);border-top-color:transparent;border-right-color:var(--accent)}}
  .local-asset-status{display:inline-flex;align-items:center;margin-left:6px;padding:1px 5px;border-radius:var(--preset-corner, 4px);background:color-mix(in srgb,var(--accent) 12%,transparent);color:var(--accent);font-size:9px;font-weight:650;line-height:1.3;white-space:nowrap}.local-asset-status.local-asset-missing{color:var(--warning);background:var(--missing-fill,color-mix(in srgb,var(--warning) 13%,transparent));border:var(--missing-edge,0)}.local-asset-status:not(.streamable):not(.local-asset-missing)::before{content:"";width:1em;height:1em;margin-right:.2em;background:currentColor;-webkit-mask:url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' stroke='black' stroke-width='3' stroke-linecap='round' stroke-linejoin='round'%3E%3Cpath d='m5 12.5 4.5 4.5L19 7.5'/%3E%3C/svg%3E") center/contain no-repeat;mask:url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' stroke='black' stroke-width='3' stroke-linecap='round' stroke-linejoin='round'%3E%3Cpath d='m5 12.5 4.5 4.5L19 7.5'/%3E%3C/svg%3E") center/contain no-repeat}.local-asset-status :global(.menu-icon){width:1em;height:1em;margin-right:.2em}
  .position-slot{position:relative;display:flex;flex:0 0 24px;align-items:center;justify-content:flex-end}.position-play{position:absolute;inset:0;height:32px;min-height:32px;margin-block:auto;display:none;padding:0;border:0;background:var(--surface);color:var(--accent);cursor:pointer}.playlist .position-play.buffering{display:grid;place-items:center;position:absolute;z-index:1;box-sizing:border-box;opacity:1;border:0;border-radius:50%;background:var(--surface);color:var(--accent)}
  .playlist-reorder-handle{display:grid;flex:0 0 28px;place-items:center;width:28px;height:32px;padding:0;border:0;border-radius:var(--preset-corner, 4px);background:transparent;color:var(--muted);font-size:18px;cursor:grab;touch-action:none}.playlist-reorder-handle:active{cursor:grabbing}.playlist-reorder-handle:focus-visible{outline:2px solid var(--accent);outline-offset:2px}.playlist-drop-target{border-top-color:var(--accent)!important}
  @media(min-width:641px){
    .playlist .shared-track-list li:not(.virtual-spacer){position:relative;box-sizing:border-box;height:60px;max-height:60px;gap:12px;padding:7px 10px;overflow:hidden}
    .playlist .artwork{flex-basis:36px;width:36px;height:36px;border-radius:var(--preset-corner, 4px)}
    .playlist .track-copy{gap:0}.playlist .track-title strong{font-size:12px;line-height:1.5}.playlist .track-subtitle{margin-top:3px;font-size:12px;line-height:1.4}
    .playlist .track-position{font-size:11px}.playlist .position-slot{flex-basis:24px}.playlist li:hover .position-play,.playlist .position-play:focus-visible{display:block}.playlist li:hover .position-slot .track-position{visibility:hidden}
    .playlist li.current .position-slot .track-position{visibility:hidden}.playlist .playback-state{position:absolute;left:0;width:24px;background:transparent;font-size:12px;pointer-events:none}.playlist li:hover .playback-state{opacity:0}.playlist .row-actions{gap:4px}.playlist .row-actions>.play{display:none}.playlist .icon-action,.playlist .more-trigger{width:28px;height:28px;border:0;border-radius:var(--preset-corner, 4px);font-size:17px}
    .playlist .playlist-time{flex:0 1 190px;min-width:0;text-align:right;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;font-size:10px}.playlist .duration{font-size:11px}
  }
  .playlist li.buffering .position-play{display:grid}
  .row-meta-tail.in-column,.row-meta-time{display:none}
  /* Narrow lists drop the time column; the second line says it instead, in at most half of that line. */
  @container (max-width: 560px){.row-meta-time{display:inline}.row-meta-tail.in-column.timed{display:none}}
  div.track-subtitle > .row-meta-time{flex:0 1 auto;min-width:0;max-width:50%;overflow:hidden;text-overflow:ellipsis}
  @media(max-width:640px){.shared-track-list li{gap:7px}.track-position{flex-basis:18px;font-size:10px}.artwork{flex-basis:36px;width:36px;height:36px}.duration{display:none}.row-meta-tail.in-column{display:inline}.track-title strong{font-size:12px}.track-subtitle{font-size:10px}.row-actions{gap:2px}.playlist .row-actions>.play{display:none}}
  @media(max-width:450px){.artwork{flex-basis:32px;width:32px;height:32px}.shared-track-list li{gap:5px}.icon-action,.more-trigger{font-size:12px}}
  @container (max-width: 560px){.shared-track-list li{gap:7px}.track-title strong{line-height:1.35}.track-subtitle{line-height:1.35}.duration{display:none}.row-meta-tail.in-column{display:inline}}
  @container (max-width: 560px){.playlist .playlist-time{display:none}.playlist .track-copy{flex:1 1 0;min-width:0}.playlist .track-title strong,.playlist .track-subtitle{line-height:1.5}.playlist .row-actions{flex:0 0 auto}}
  @container (max-width: 430px){.shared-track-list li{gap:5px}.track-position,.artwork{display:none}.playlist .track-position{display:block}.playback-state.status-buffering-has-play{position:relative;width:22px;height:auto;padding:0;margin:0;overflow:visible;clip:auto;white-space:normal;border:0;display:grid}.row-actions>.icon-action{display:none}.more-trigger{width:40px;height:40px}.row-actions{gap:2px}.track-copy{flex-basis:0}}
  @media (pointer: fine), (pointer: none) {
    @container (max-width: 560px) {
      .playlist .row-actions :is(.icon-action, .more-trigger) {
        width: 32px;
        height: 32px;
        border-radius: var(--preset-corner, 6px);
      }
    }
  }
  @container (max-width: 350px){.row-actions{gap:1px}.track-title strong{font-size:12px}}
  .shared-track-list li.selected{background:var(--row-selected-bg);box-shadow:var(--row-selected-bar)}.select-track{flex:0 0 16px;width:16px;height:16px;margin:0;accent-color:var(--accent)}
  .icon-action{font-size:19px}.more-trigger{font-size:23px}
  .playlist-selection-actions{display:flex;align-items:center;gap:.45rem;flex-wrap:wrap;padding:.35rem .4rem;margin-bottom:.35rem;border-bottom:1px solid var(--border,#383d43);font-size:.8rem;color:var(--muted,#a3a8ae)}.playlist-selection-actions span{margin-right:auto}

  .icon-action:focus-visible,.more-trigger:focus-visible{outline:2px solid var(--accent);outline-offset:2px}
  /* HTML bars, not SVG shapes: a transform on an SVG shape re-lays out the page every frame; on a box the compositor does it. */
  .playback-eq{display:block;position:relative;width:16px;height:16px}
  .playback-eq .eq-bar{position:absolute;top:15%;left:15%;width:17%;height:70%;border-radius:35% / 9%;background:currentColor;transform-origin:50% 100%}
  .playback-eq .eq-bar:nth-child(2){left:41.5%}.playback-eq .eq-bar:nth-child(3){left:68%}
  .playback-playing-icon .eq-bar{animation:eq-bounce 900ms ease-in-out infinite alternate}
  .playback-playing-icon .eq-bar:nth-child(2){animation-delay:-300ms;animation-duration:760ms}
  .playback-playing-icon .eq-bar:nth-child(3){animation-delay:-600ms;animation-duration:1040ms}
  /* lib/step-motion moves these on in WebKitGTK. */
  :global(html.stepped-motion) .playback-playing-icon .eq-bar{animation-play-state:paused;animation-delay:calc(0ms - var(--motion-at,0s))}
  :global(html.stepped-motion) .playback-playing-icon .eq-bar:nth-child(2){animation-delay:calc(-300ms - var(--motion-at,0s))}
  :global(html.stepped-motion) .playback-playing-icon .eq-bar:nth-child(3){animation-delay:calc(-600ms - var(--motion-at,0s))}
  .playback-paused-icon .eq-bar:nth-child(1){transform:scaleY(.55)}.playback-paused-icon .eq-bar:nth-child(2){transform:scaleY(.9)}.playback-paused-icon .eq-bar:nth-child(3){transform:scaleY(.4)}
  @keyframes eq-bounce{from{transform:scaleY(.25)}to{transform:scaleY(1)}}
  @media (prefers-reduced-motion: reduce){.playback-playing-icon .eq-bar{animation:none}}
  .library-saved-status{flex:none;color:var(--success);font-size:.75rem;white-space:nowrap}
  .play-count { flex: none; margin-inline: 6px; color: var(--muted, #a3a8ae); font-size: .75rem; white-space: nowrap; font-variant-numeric: tabular-nums; }
  .split-hint{position:fixed;left:12px;right:12px;max-width:420px;margin-inline:auto!important;bottom:calc(var(--player-height,90px) + 12px);z-index:30;margin:0;padding:10px 12px;border-radius:var(--preset-corner, 8px);background:var(--raised);color:var(--text);font-size:13px;box-shadow:0 4px 16px #0006}
  @media (max-height:500px){.split-hint{display:none}}
  /* Rows picked in selection mode: unmistakable accent tint plus a bar on the leading edge (readable in dark and light). */
  .shared-track-list li.picked{background:color-mix(in srgb,var(--accent) 18%,var(--surface));box-shadow:inset 4px 0 0 var(--accent);outline:none}
  .shared-track-list li.picked .track-title strong{font-weight:700}
  /* The one selection bar stays directly above the rows while scrolling. */
  .playlist-selection-actions{position:sticky;bottom:0;z-index:6;background:var(--surface);box-shadow:0 -6px 16px #0004;border-top:1px solid var(--line)}
  /* Outside selection mode the bar only holds the screen-reader "Select tracks" button: it takes no space (it showed as a thin sticky strip above the phone player). */
  .playlist-selection-actions:not(:has(> :not(.sr-only))){position:static;padding:0;margin:0;border:0;background:none;box-shadow:none;min-height:0;height:0;overflow:visible}
  /* Fixed right-hand column slots: plays, duration, then the row actions; an empty slot keeps its width. */
  .play-count{flex:0 0 7em;min-width:0;text-align:right;white-space:nowrap;font-variant-numeric:tabular-nums}
  .duration,.duration-slot{flex:0 0 3.4em;text-align:right;white-space:nowrap;font-variant-numeric:tabular-nums}
  .duration-slot{color:var(--muted);font-size:11px;opacity:.6}
  .row-actions .favorite{overflow:visible;min-width:32px;width:32px;padding:0}
  .row-actions{flex:0 0 auto}.row-actions .favorite{flex:0 0 32px}.shared-track-list li{padding-inline-end:max(4px,var(--sai-right))}
</style>
