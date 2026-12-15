<script lang="ts">
  import { modalDialog } from "./lib/modal-dialog";
  let selecting = $state(false);
  let queueToolsOpen = $state(false);
  import { dragToDismiss, touchGestures } from "./lib/touch-gestures";
  import HeartIcon from "./HeartIcon.svelte";
  import TrackDownloadFilter from "./TrackDownloadFilter.svelte";
  import ListHeader from "./ListHeader.svelte";
  import SelectionBar from "./SelectionBar.svelte";
  import type { TrackActionId } from "./lib/track-actions";
  import { searchFold } from "./lib/search-fold";
  let downloadAvailability = $state<"all"|"downloaded"|"not-downloaded">("all");
  $effect(()=>{downloadAvailability;selectedRows=[];selectionAnchor=-1;});
  import { planQueueSelectionMove, queueRemovalIndexes } from "./lib/playback-queue";
  import { invertSelection } from "./lib/selection";
  import { trackSortAvailability, trackSortOptionLabel } from "./lib/track-sort-availability";
  import ActionMenu from "./ActionMenu.svelte";
  import type { MenuAnchorRect } from "./lib/menu-geometry";
  import MenuIcon from "./MenuIcon.svelte";
  import { tick, untrack, onDestroy } from "svelte";
  import type { Chapter, Track } from "./lib/types";
  import { activeChapter, chapterRelativePosition } from "./lib/chapters";
  import type { PlaybackRange, RangedTrack } from "./lib/chapters";
  import type { DetectedTrackObservation } from "./lib/playing-track-detection";
  import { approximateDetectionTime } from "./lib/playing-track-detection";
  import { detectedObservationTrack } from "./lib/detected-track";
  import { isTrackDownloaded, playableDuration, type SortDirection, type TrackSortField } from "./lib/track-sort";
  import QueueRow from "./QueueRow.svelte";

  let {
    phone = false, inline = false,
    tracks,
    queueOffset = 0,
    queueTotal = tracks.length,
    queueLimit = 50,
    onPageChange,
    entryIds = undefined,
    partyItems = {},
    onPartyBlock,
    userQueuedEntryIds = [],
    contextName = null,
    undoNotice = null,
    onUndoReplacement,
    onDismissUndoNotice,
    onHoldUndoNotice,
    favoriteTrackIds,
    onVisibleTrack,
    currentIndex,
    paused = false,
    buffering = false,
    activePlaybackTrack = null,
    chapterRangesByTrack = {},
    chapters = [],
    position,
    chapterPosition,
    onClose,
    onPlay,
    onMove,
    onSelectionAction,
    interactionSignal,
    queueRevision,
    onInteractionMove,
    onSortUpcoming,
    onRemove,
    onRemoveMany,
    onClearQueue,
    onClearBelow,
    onSeek,
    onInspectChapters,
    chaptersByTrack = {},
    detectionsByTrack = {},
    onPlayChapter,
    onQueueChapter,
    onAppendChapters,
    onDownloadChapter,
    onAddChapterToPlaylist,
    onInfoChapter,
    onQueueAllChapters,
    onSeekDetection,
    onInfoDetection,
    onAddDetectionToPlaylist,
    onAddDetectionsToPlaylist,
    radioNowPlaying = null,
    radioStationName = "",
    radioQueueHistory = [],
    radioRecognizing = false,
    radioIdentifyProgress = 0,
    onIdentifyCurrent,
    onCancelIdentifyCurrent,
    identifyingCurrentAudio = false,
    onIdentifyRadio,
    onCancelIdentifyRadio,
    onPlayRadioTrack,
    onContextRadioTrack,
    onInfoTrack,
    onAddToPlaylist,
  }: {
    phone?: boolean;
    inline?: boolean;
    tracks: Track[];
    /** Global offset and total for this bounded queue page. */
    queueOffset?: number;
    queueTotal?: number;
    queueLimit?: number;
    onPageChange?: (offset: number) => void;
    /** Occurrence IDs aligned with `tracks`. */
    entryIds?: string[];
    /** During a party: who added each queued entry (by entry id), shown on the row. */
    partyItems?: Record<string, { addedBy: string | null; addedById?: string | null }>;
    /** Block the guest who added a row (and drop what they queued). */
    onPartyBlock?: (guestId: string, name: string) => void;
    /** Occurrences added with Play next / Add to queue. */
    userQueuedEntryIds?: string[];
    /** The list that started playback, when known. */
    contextName?: string | null;
    /** Queue-replacement notice shown inside the panel instead of as a floating toast. */
    undoNotice?: { message: string; canUndo: boolean } | null;
    onUndoReplacement?: () => void;
    onDismissUndoNotice?: () => void;
    onHoldUndoNotice?: (held: boolean) => void;
    favoriteTrackIds?: string[];
    currentIndex: number;
    paused?: boolean;
    buffering?: boolean;
    activePlaybackTrack?: Track | null;
    chapterRangesByTrack?: Record<string, Record<string, PlaybackRange>>;
    chapters?: Chapter[];
    position: number;
    chapterPosition?: number;
    repeatMode: "off" | "all" | "one";
    shuffleEnabled: boolean;
    onClose: () => void;
    onPlay: (index: number) => void;
    interactionSignal?: AbortSignal;
    queueRevision?: number;
    onInteractionMove?: (from:number,to:number)=>Promise<void>;
    /** Batch actions on the selected rows (phone selection bar). */
    onSelectionAction?: (action: "playlist" | "download" | "like", tracks: Track[]) => void | Promise<void>;
    onMove: (from: number, to: number, expectedQueueRevision?:number) => void | {queueRevision?:number} | Promise<void|{queueRevision?:number}>;
    onSortUpcoming?: (field: TrackSortField, direction: SortDirection) => void;
    onRemove: (index: number) => void;
    onRemoveMany?: (indices: number[]) => void | Promise<void>;
    onClearQueue?: () => void | Promise<void>;
    onClearBelow?: (index: number) => void | Promise<void>;
    onSeek: (seconds: number) => void;
    onToggleShuffle: () => void;
    onCycleRepeat: () => void;
    onInspectChapters?: (track: Track) => void;
    chaptersByTrack?: Record<string, Chapter[]>;
    detectionsByTrack?: Record<string, DetectedTrackObservation[]>;
    onSeekDetection?: (parent: Track, observation: DetectedTrackObservation, parentIndex: number) => void;
    onInfoDetection?: (track: Track) => void;
    onAddDetectionToPlaylist?: (track: Track) => void;
    onAddDetectionsToPlaylist?: (tracks: Track[]) => void;
    onPlayChapter?: (parent: Track, chapter: Chapter, parentIndex: number) => void;
    onQueueChapter?: (parent: Track, chapter: Chapter, parentIndex: number) => void;
    onAppendChapters?: (parent: Track, chapters: Chapter[]) => void;
    onDownloadChapter?: (parent: Track, chapter: Chapter, parentIndex: number) => void;
    onAddChapterToPlaylist?: (parent: Track, chapter: Chapter, parentIndex: number) => void;
    onInfoChapter?: (parent: Track, chapter: Chapter, parentIndex: number) => void;
    onQueueAllChapters?: (parent: Track, chapters: Chapter[]) => void;
    radioNowPlaying?: Track | null;
    radioStationName?: string;
    radioQueueHistory?: { id: string; track: Track; playedAt: string; stationName: string }[];
    radioRecognizing?: boolean;
    radioIdentifyProgress?: number;
    onIdentifyCurrent?: () => void;
    onCancelIdentifyCurrent?: () => void;
    identifyingCurrentAudio?: boolean;
    onIdentifyRadio?: () => void;
    onCancelIdentifyRadio?: () => void;
    onPlayRadioTrack?: (track: Track) => void;
    onDownloadRadioTrack?: (track: Track) => void;
    onFavoriteRadioTrack?: (track: Track) => void;
    onArtistRadioTrack?: (track: Track) => void;
    onInfoRadioTrack?: (track: Track) => void;
    onContextRadioTrack?: (track: Track) => void;
    onVisibleTrack?: (track: Track) => void;
    onInfoTrack?: (track: Track) => void;
    onAddToPlaylist?: (track: Track, index: number) => void;
  } = $props();

  let panel: HTMLElement;
  const favoriteIds = $derived(favoriteTrackIds ? new Set(favoriteTrackIds) : null);
  let queueFilter = $state("");
  const queueNeedle = $derived(searchFold(queueFilter.trim()));
  const visibleQueueRows = $derived(tracks.map((track,index)=>({track,index})).filter(({track})=>!queueNeedle || searchFold(`${track.title} ${track.artist} ${track.album ?? ""}`).includes(queueNeedle)).filter(({track})=>downloadAvailability === "all" || (downloadAvailability === "downloaded" ? isTrackDownloaded(track) : !isTrackDownloaded(track))));
  let selectedRows = $state<number[]>([]);
  let selectionAnchor = -1;
  let draggedRows: number[] = [];
  let draggedRevision:number|undefined;
  let movingRows = $state(false);
  let moveError = $state("");
  let moveFailureSerial = $state(0);
  $effect(() => { const rows=tracks;const revision=queueRevision; untrack(()=>{if(!movingRows){selectedRows=[];selectionAnchor=-1;draggedRows=[];}}); });
  function selectQueueRow(index: number, event: MouseEvent) {
    if (movingRows) return;
    if (phone) selecting = true;
    if (event.shiftKey && selectionAnchor >= 0) {
      const low=Math.min(index,selectionAnchor),high=Math.max(index,selectionAnchor);
      selectedRows=visibleQueueRows.filter(row=>row.index>=low && row.index<=high).map(row=>row.index);
    } else if (phone || event.ctrlKey || event.metaKey) {
      selectedRows=selectedRows.includes(index)?selectedRows.filter(at=>at!==index):[...selectedRows,index].sort((a,b)=>a-b);
      selectionAnchor=index;
    } else { selectedRows=[index]; selectionAnchor=index; }
  }
  function removeQueueRows(indices: number[]) {
    const ordered = queueRemovalIndexes(tracks.length, indices).filter(index => index !== currentIndex);
    if (!ordered.length || movingRows) return;
    selectedRows = [];
    selectionAnchor = -1;
    if (onRemoveMany) void onRemoveMany(ordered);
    else for (const index of ordered) onRemove(index);
  }
  function invertQueueRows() {
    const scope = visibleQueueRows.map(row => String(row.index));
    selectedRows = invertSelection(scope, selectedRows.map(String)).map(Number);
    selectionAnchor = selectedRows[0] ?? -1;
  }
  async function moveSelection(indices: number[], target: number, focusOrigin?: HTMLElement, synthetic=false,baseRevision=queueRevision) {
    if(movingRows)return;
    const plan=planQueueSelectionMove(tracks.length,indices,target);
    const offset = queueOffset;
    const signal=synthetic?interactionSignal:undefined;
    if(signal?.aborted)return;
    let expectedRevision=baseRevision;
    movingRows=true;moveError="";
    try { for(const [from,to] of plan.moves) { if(signal?.aborted)throw new Error("Queue interaction cancelled");if(signal&&onInteractionMove)await onInteractionMove(from,to);else {
      const acknowledgement=await (expectedRevision===undefined?onMove(from + offset,to + offset):onMove(from + offset,to + offset,expectedRevision));
      if(expectedRevision!==undefined){if(acknowledgement?.queueRevision!==expectedRevision+1)throw new Error("Queue revision acknowledgement changed");expectedRevision=acknowledgement.queueRevision;}
    } } if(signal?.aborted)throw new Error("Queue interaction cancelled"); selectedRows=queueOffset===offset?plan.selected:[];selectionAnchor=selectedRows[0]??-1;
      if (focusOrigin) {
        await tick();
        // Keep repeated arrow presses on the moved occurrence, without stealing focus.
        if (document.activeElement === focusOrigin || document.activeElement === document.body) {
          const selector = focusOrigin.classList.contains("track-select") ? ".track-select" : ".queue-drag-select";
          const firstSelected = plan.selected[0];
          if (firstSelected !== undefined) panel?.querySelectorAll<HTMLElement>(`.queue-list article ${selector}`)[visibleQueueRows.findIndex(row => row.index === firstSelected)]?.focus();
        }
      }
    }
    catch { moveFailureSerial++;selectedRows=[];selectionAnchor=-1;moveError="Could not finish moving queue tracks."; }
    finally { movingRows=false; }
  }
  /** The shared selection bar's actions for the queue: only what a queue can do. */
  const queueSelectionActions = $derived.by(() => {
    const actions: Partial<Record<TrackActionId, () => void | Promise<void>>> = {};
    const picked = () => selectedRows.map(index => tracks[index]!).filter(Boolean);
    const movable = () => selectedRows.filter(index => index !== currentIndex);
    if (!movingRows && currentIndex >= -1 && currentIndex < tracks.length && movable().length) actions.next = () => moveSelection(movable(), currentIndex + 1 - selectedRows.filter(index => index < currentIndex).length);
    if (onSelectionAction) {
      actions.playlist = () => onSelectionAction("playlist", picked());
      actions.like = () => onSelectionAction("like", picked());
      actions.download = () => onSelectionAction("download", picked());
    }
    actions.invert = () => invertQueueRows();
    actions.remove = () => removeQueueRows(selectedRows);
    return actions;
  });
  function clearSelection() {
    selecting = false;
    const position = visibleQueueRows.findIndex(row => row.index === selectionAnchor);
    const rowButtons = panel?.querySelectorAll<HTMLButtonElement>(".queue-list .queue-drag-select");
    (rowButtons?.[position] ?? rowButtons?.[0] ?? panel?.querySelector<HTMLButtonElement>(".close"))?.focus();
    selectedRows = [];
    selectionAnchor = -1;
  }
  function selectionKey(event: KeyboardEvent) {
    if (!["Delete", "Escape"].includes(event.key) || (!selectedRows.length && !selecting) || movingRows || event.altKey || event.ctrlKey || event.metaKey || event.defaultPrevented) return;
    const target = event.target;
    if (!(target instanceof HTMLElement) || !panel?.contains(target) || target.closest('input,textarea,select,[contenteditable="true"],[role="dialog"]')) return;
    event.preventDefault();
    event.stopPropagation();
    if (event.key === "Escape") clearSelection();
    else removeQueueRows(selectedRows);
  }
  function moveSelectionKey(event: KeyboardEvent, index: number) {
    if(!["ArrowUp","ArrowDown"].includes(event.key)||event.altKey||event.ctrlKey||event.metaKey||event.shiftKey)return;
    if((event.target as HTMLElement).closest("select,input,details"))return;
    event.preventDefault();event.stopPropagation();
    const rows=selectedRows.includes(index)?selectedRows:[index];
    const first=Math.min(...rows),last=Math.max(...rows);
    if(event.key==="ArrowUp"&&first>0)void moveSelection(rows,first-1,event.currentTarget as HTMLElement,!event.isTrusted);
    if(event.key==="ArrowDown"&&last<tracks.length-1)void moveSelection(rows,first+1,event.currentTarget as HTMLElement,!event.isTrusted);
  }
  /** Phone: swipe left removes a queued row (never the current one); long press selects an occurrence. */
  function rowGestures(index: number) {
    return {
      onLongPress: phone && !movingRows ? () => {
        selecting = true;
        if (!selectedRows.includes(index)) selectedRows = [...selectedRows, index];
        selectionAnchor = index;
      } : undefined,
      onSwipeLeft: (phone && selecting) || index === currentIndex || movingRows ? undefined : () => removeQueueRows([index]),
      accepts: (target: EventTarget | null) => !(target instanceof Element && target.closest(".queue-drag-select, details, input, select")),
    };
  }
  /** Phone: drag the handle to reorder. Drops use the same move path as keyboard and mouse reordering. */
  function touchReorder(node: HTMLElement, index: number) {
    let at = index, pointer = -1, startY = 0, row: HTMLElement | null = null;
    const down = (event: PointerEvent) => {
      if (event.pointerType !== "touch" || movingRows) return;
      pointer = event.pointerId; startY = event.clientY; row = node.closest("article");
      node.setPointerCapture(pointer); row?.classList.add("touch-dragging"); if (row) row.style.pointerEvents = "none";
    };
    const move = (event: PointerEvent) => { if (event.pointerId === pointer) row?.style.setProperty("--drag-y", `${event.clientY - startY}px`); };
    const finish = (event: PointerEvent, drop: boolean) => {
      if (event.pointerId !== pointer) return;
      pointer = -1; row?.classList.remove("touch-dragging"); row?.style.removeProperty("--drag-y"); row?.style.removeProperty("pointer-events");
      if (!drop || !panel) return;
      const hit = document.elementsFromPoint(event.clientX, event.clientY).find(el => el instanceof HTMLElement && el.matches("article[data-queue-index]") && panel.contains(el)) as HTMLElement | undefined;
      const target = hit ? Number(hit.dataset.queueIndex) : -1;
      if (target >= 0 && target !== at) void moveSelection(selecting && selectedRows.includes(at) ? [...selectedRows].sort((a, b) => a - b) : [at], target);
    };
    const up = (event: PointerEvent) => finish(event, true), cancel = (event: PointerEvent) => finish(event, false);
    node.addEventListener("pointerdown", down); node.addEventListener("pointermove", move);
    node.addEventListener("pointerup", up); node.addEventListener("pointercancel", cancel);
    return { update(next: number) { at = next; }, destroy() { node.removeEventListener("pointerdown", down); node.removeEventListener("pointermove", move); node.removeEventListener("pointerup", up); node.removeEventListener("pointercancel", cancel); } };
  }
  const observedQueueRows = new WeakMap<Element, Track>();
  let visibilityObserver: IntersectionObserver | undefined;
  function observeQueueTrack(node: HTMLElement, track: Track) {
    if (!onVisibleTrack) return;
    const observe = (current: Track) => {
      observedQueueRows.set(node,current);
      if (typeof IntersectionObserver !== "function") { untrack(() => onVisibleTrack?.(current)); return; }
      visibilityObserver ??= new IntersectionObserver(entries => {
        for (const entry of entries) {
          const visibleTrack = observedQueueRows.get(entry.target);
          if (entry.isIntersecting && visibleTrack) untrack(() => onVisibleTrack?.(visibleTrack));
        }
      }, { rootMargin: "160px" });
      visibilityObserver.unobserve(node);
      visibilityObserver.observe(node);
    };
    observe(track);
    return { update: observe, destroy: () => { visibilityObserver?.unobserve(node); observedQueueRows.delete(node); } };
  }
  onDestroy(() => visibilityObserver?.disconnect());

  // "Next up" holds unplayed user-queued occurrences; the context follows
  // under "Next from: <list>". Headings mark where each group starts.
  const userQueuedRows = $derived.by(() => {
    const ids = entryIds && entryIds.length === tracks.length ? entryIds : null;
    const queued = new Set(userQueuedEntryIds ?? []);
    return new Set(ids ? ids.flatMap((id, index) => queued.has(id) ? [index] : []) : []);
  });
  const queueSectionHeadings = $derived.by(() => {
    const headings = new Map<number, { kind: "next-up" | "context"; label: string }>();
    const upcoming = visibleQueueRows.filter(row => row.index > currentIndex);
    const firstQueued = upcoming.find(row => userQueuedRows.has(row.index));
    if (!firstQueued) return headings;
    headings.set(firstQueued.index, { kind: "next-up", label: "Next up" });
    const firstContext = upcoming.find(row => row.index > firstQueued.index && !userQueuedRows.has(row.index));
    if (firstContext) headings.set(firstContext.index, { kind: "context", label: contextName ? `Next from: ${contextName}` : "Next from your list" });
    return headings;
  });

  let expanded: Record<string, boolean> = $state({});
  let sortField = $state<TrackSortField>("title");
  let sortDirection = $state<SortDirection>("asc");
  const upcomingTracks = $derived(tracks.slice(Math.max(0, currentIndex + 1)));
  const sortAvailability = $derived(trackSortAvailability(upcomingTracks));
  const currentChapterTrack = $derived((tracks[currentIndex] ?? activePlaybackTrack) as RangedTrack | undefined);
  const currentChapter = $derived.by(() => {
    const track = currentChapterTrack;
    const absolutePosition = chapterPosition ?? (track?.playbackRange
      ? track.playbackRange.startTime + chapterRelativePosition(track, position)
      : position);
    return activeChapter(chapters, absolutePosition);
  });
  function samePlaybackRange(left: PlaybackRange | undefined, right: PlaybackRange | undefined): boolean {
    return Boolean(left && right && left.parentTrackId === right.parentTrackId && left.chapterId === right.chapterId
      && left.sourceUrl === right.sourceUrl && left.startTime === right.startTime && left.endTime === right.endTime);
  }
  let openMoreMenu: HTMLDetailsElement | null = null;
  let activeMenuKey = $state<string | null>(null);
  let menuAnchor = $state<MenuAnchorRect | null>(null);
  let menuPlayerHeight = $state(90);
  function closeOpenMenu() {
    if (openMoreMenu) openMoreMenu.open = false;
    openMoreMenu = null;
    activeMenuKey = null;
  }
  function openMenu(summary: HTMLElement, key: string, trigger = summary) {
    const details = summary.closest("details");
    if (!details) return;
    closeOpenMenu();
    trigger.focus({ preventScroll: true });
    const computedPlayerHeight = Number.parseFloat(getComputedStyle(summary).getPropertyValue("--player-height"));
    menuPlayerHeight = Number.isFinite(computedPlayerHeight) ? computedPlayerHeight : 90;
    const rect = summary.getBoundingClientRect();
    menuAnchor = { left: rect.left, right: rect.right, top: rect.top, bottom: rect.bottom };
    details.open = true;
    openMoreMenu = details;
    activeMenuKey = key;
  }
  function toggleMoreMenu(event: MouseEvent, key: string) {
    event.preventDefault();
    if (activeMenuKey === key) closeOpenMenu();
    else openMenu(event.currentTarget as HTMLElement, key);
  }
  function openRowMenu(event: MouseEvent | KeyboardEvent, key: string) {
    if (event.defaultPrevented) return;
    if (phone && event instanceof MouseEvent && "pointerType" in event && event.pointerType === "touch") {
      event.preventDefault();
      return;
    }
    if (event instanceof KeyboardEvent && event.key !== "ContextMenu" && !(event.shiftKey && event.key === "F10")) return;
    if (!(event.target instanceof Element) || event.target.closest("dialog")) return;
    const row = event.currentTarget as HTMLElement;
    const summary = row.querySelector<HTMLElement>(":scope > details.queue-more > summary");
    if (!summary) return;
    event.preventDefault();
    event.stopPropagation();
    if (activeMenuKey !== key) openMenu(summary, key, event.target.closest<HTMLElement>("button, summary") ?? summary);
  }
  function runMenuAction(_event: MouseEvent, action: () => unknown) {
    void action();
    closeOpenMenu();
  }
  let menuRows: Track[] | null = null;
  let menuEntryIds: string[] = [];
  let menuRevision: number | undefined;
  let menuCurrentIndex: number | undefined;
  $effect(() => {
    const rows = tracks;
    const entries = entryIds?.slice() ?? [];
    const revision = queueRevision;
    const index = currentIndex;
    const entriesChanged = entries.length !== menuEntryIds.length || entries.some((id, at) => id !== menuEntryIds[at]);
    if (menuRows !== null && (rows !== menuRows || revision !== menuRevision || index !== menuCurrentIndex || entriesChanged)) {
      untrack(closeOpenMenu);
    }
    menuRows = rows;
    menuEntryIds = entries;
    menuRevision = revision;
    menuCurrentIndex = index;
  });
  function toggleChapters(track: Track) {
    expanded = { ...expanded, [track.id]: !expanded[track.id] };
  }
  const time = (seconds: number) => {
    const value = Math.max(0, Math.floor(seconds));
    return Math.floor(value / 60) + ":" + String(value % 60).padStart(2, "0");
  };
</script>

<svelte:window onkeydown={selectionKey} />

<aside bind:this={panel} aria-busy={movingRows} data-queue-move-failures={moveFailureSerial} class="playback-queue-panel" class:has-selection={selecting} aria-label="Playback queue">
  <div class="phone-sheet-handle" use:dragToDismiss={{ onDismiss: onClose, sheetSelector: ".playback-queue-panel" }}><span aria-hidden="true"></span></div>
  <header class="queue-header">
    {#if phone}
      <strong>{inline ? "" : "Queue · "}{downloadAvailability === "all" ? queueTotal : visibleQueueRows.length + " of " + queueTotal} {queueTotal === 1 ? "track" : "tracks"}</strong>
      <button class="queue-tools-toggle" aria-label="Queue actions and filters" aria-haspopup="dialog" onclick={() => queueToolsOpen = true}>⋯</button>
    {:else}
      <div><p class="eyebrow">PLAYER</p><h2>Queue <span>{queueTotal}</span></h2></div>
      {@render identifyControl()}
      {#if selectedRows.length}
        <button type="button" class="clear-queue" disabled={movingRows} onclick={clearSelection}>Clear selection</button>
      {:else if tracks.length}
        <button type="button" class="clear-queue" title="Keeps the currently playing track" disabled={movingRows || queueTotal <= 1} onclick={() => onClearQueue ? void onClearQueue() : removeQueueRows(tracks.map((_, index) => index))}>Clear queue</button>
      {/if}
    {/if}
    {#if !inline}<button class="close" aria-label="Close playback queue" onclick={onClose}>✕</button>{/if}
  </header>

  {#snippet identifyControl()}
    {#if onIdentifyCurrent}<button class="identify" aria-label={identifyingCurrentAudio ? "Cancel current audio capture" : "Identify currently playing audio"} disabled={identifyingCurrentAudio && !onCancelIdentifyCurrent} onclick={identifyingCurrentAudio ? onCancelIdentifyCurrent ?? onIdentifyCurrent : onIdentifyCurrent}>{identifyingCurrentAudio ? onCancelIdentifyCurrent ? `Cancel capture · ${Math.floor(radioIdentifyProgress)} / 8 s` : "Identifying…" : "Identify audio"}</button>{/if}
  {/snippet}
  {#snippet sortControls()}
    {#if onSortUpcoming && upcomingTracks.length > 1}
      <div class="queue-sort-upcoming" role="group" aria-label="Sort upcoming tracks">
        <span class="queue-sort-label" aria-hidden="true">Sort upcoming</span>
          <select aria-label="Sort upcoming by" title="Sort upcoming by" bind:value={sortField}>
            <option value="title" disabled={!sortAvailability.title}>{trackSortOptionLabel(sortAvailability, "title", "Title")}</option>
            <option value="artist" disabled={!sortAvailability.artist}>{trackSortOptionLabel(sortAvailability, "artist", "Artist")}</option>
            <option value="album" disabled={!sortAvailability.album}>{trackSortOptionLabel(sortAvailability, "album", "Album")}</option>
            <option value="duration" disabled={!sortAvailability.duration}>{trackSortOptionLabel(sortAvailability, "duration", "Duration")}</option>
            <option value="releaseDate" disabled={!sortAvailability.releaseDate}>{trackSortOptionLabel(sortAvailability, "releaseDate", "Release date")}</option>
            <option value="dateAdded" disabled={!sortAvailability.dateAdded}>{trackSortOptionLabel(sortAvailability, "dateAdded", "Date added")}</option>
            <option value="bpm" disabled={!sortAvailability.bpm}>{trackSortOptionLabel(sortAvailability, "bpm", "BPM")}</option>
            <option value="key" disabled={!sortAvailability.key}>{trackSortOptionLabel(sortAvailability, "key", "Key")}</option>
            <option value="plays" disabled={!sortAvailability.plays}>{trackSortOptionLabel(sortAvailability, "plays", "Plays")}</option>
            <option value="views" disabled={!sortAvailability.views}>{trackSortOptionLabel(sortAvailability, "views", "Views")}</option>
          </select>
        <select class="queue-sort-direction" aria-label="Sort direction" title="Sort direction" bind:value={sortDirection}>
          <option value="asc">↑ Asc</option>
          <option value="desc">↓ Desc</option>
        </select>
        <button type="button" onclick={() => onSortUpcoming?.(sortField, sortDirection)}>Sort</button>
      </div>
    {/if}
  {/snippet}
  {#if phone && queueToolsOpen}
    <dialog class="phone-actions" aria-label="Queue actions and filters" use:modalDialog={{ onCancel: () => queueToolsOpen = false, outside: true }}>
      <h2>Queue</h2>
      <TrackDownloadFilter bind:value={downloadAvailability} />
      <button disabled={!tracks.length || movingRows} onclick={() => { selecting = true; queueToolsOpen = false; }}>Select</button>
      {@render sortControls()}
      {@render identifyControl()}
      <button class="clear-queue" disabled={movingRows || queueTotal <= 1}
        onclick={() => { queueToolsOpen = false; selecting = false; if(onClearQueue)void onClearQueue();else removeQueueRows(tracks.map((_, index) => index)); }}>Clear queue</button>
      <button onclick={() => queueToolsOpen = false}>Done</button>
    </dialog>
  {/if}
  {#if undoNotice}
    <div class="queue-undo-notice" role="status" onmouseenter={() => onHoldUndoNotice?.(true)} onmouseleave={() => onHoldUndoNotice?.(false)} onfocusin={() => onHoldUndoNotice?.(true)} onfocusout={() => onHoldUndoNotice?.(false)}>
      <span>{undoNotice.message}</span>
      {#if undoNotice.canUndo}<button type="button" onclick={() => onUndoReplacement?.()}>Undo</button>{/if}
      <button type="button" class="queue-undo-dismiss" aria-label="Dismiss notice" onclick={() => onDismissUndoNotice?.()}>×</button>
    </div>
  {/if}
  {#snippet queueOptions()}<TrackDownloadFilter bind:value={downloadAvailability} />{/snippet}
  <ListHeader bind:value={queueFilter} ariaLabel="Filter queue" listName="queue" options={queueOptions} activeCount={Number(downloadAvailability !== "all")} onClear={() => downloadAvailability = "all"} />
  <div class="queue-content">
    {#if queueTotal > tracks.length && onPageChange}
      <nav class="queue-page-controls" aria-label="Queue pages">
        <button type="button" disabled={movingRows || queueOffset <= 0} onclick={() => onPageChange?.(Math.max(0, queueOffset - queueLimit))}>Previous</button>
        <span>Tracks {queueTotal ? queueOffset + 1 : 0}–{Math.min(queueTotal, queueOffset + tracks.length)} of {queueTotal}</span>
        {#if queueOffset + currentIndex >= 0 && (currentIndex < 0 || currentIndex >= tracks.length)}
          <button type="button" disabled={movingRows} onclick={() => onPageChange?.(queueOffset + currentIndex)}>Show current track</button>
        {/if}
        <button type="button" disabled={movingRows || queueOffset + tracks.length >= queueTotal} onclick={() => onPageChange?.(queueOffset + queueLimit)}>Next</button>
      </nav>
    {/if}
    {#if tracks.length}
      <section class="queue-list" aria-label="Queued tracks">
        {#if moveError}<p role="alert">{moveError}</p>{/if}
        {#if !phone || selecting}
          <div class="queue-selection" aria-label="Queue selection actions"><SelectionBar compact={phone} count={selectedRows.length} hint="Select tracks" actions={queueSelectionActions} removeLabel="Remove from queue" onCancel={clearSelection} /></div>
        {/if}
        {#if !phone}{@render sortControls()}{/if}
        {#each visibleQueueRows as {track,index} (track.id + ":" + index)}
          {@const heading = queueSectionHeadings.get(index)}
          {@const trackChapters = chaptersByTrack[track.id] ?? []}
          {@const trackDetections = detectionsByTrack[track.id] ?? []}
          {@const duration=playableDuration(track)}
          {@const partyAdd = entryIds && entryIds.length === tracks.length ? partyItems[entryIds[index]!] : undefined}
          {#if heading}<h3 class="queue-section-heading" class:next-up={heading.kind === "next-up"} data-queue-section={heading.kind}>{heading.label}</h3>{/if}
          <!-- svelte-ignore a11y_no_noninteractive_element_interactions (Keyboard menu shortcuts delegate from the focused row controls.) -->
          <article data-queue-index={index} use:touchGestures={rowGestures(index)} oncontextmenu={event => openRowMenu(event, `queue:${index}`)} onkeydown={event => openRowMenu(event, `queue:${index}`)} use:observeQueueTrack={track} class:user-queued={userQueuedRows.has(index) && index > currentIndex} class:party-added={Boolean(partyAdd?.addedBy)} data-queue-origin={userQueuedRows.has(index) ? "userQueued" : "context"} class:queue-selected={selectedRows.includes(index)} ondragover={event=>{if(draggedRows.length&&!movingRows)event.preventDefault();}} ondrop={event=>{event.preventDefault();if(draggedRows.length){const rows=draggedRows;draggedRows=[];void moveSelection(rows,index-rows.filter(at=>at<index).length,undefined,!event.isTrusted,draggedRevision);}}} class:current={index === currentIndex} class:paused={index === currentIndex && paused} class:buffering={index === currentIndex && buffering} aria-current={index === currentIndex ? "true" : undefined} aria-busy={index === currentIndex && buffering ? "true" : undefined}>
            <button onkeydown={event=>moveSelectionKey(event,index)} use:touchReorder={index} class="queue-drag-select" draggable={!movingRows} aria-label={`Select queue occurrence ${queueOffset + index + 1}: ${track.title}`} aria-pressed={selectedRows.includes(index)} title="Drag to reorder; Ctrl or Shift click to select; arrow keys move selection" onclick={event=>selectQueueRow(index,event)} ondragstart={event=>{if(movingRows){event.preventDefault();return;}draggedRevision=queueRevision;draggedRows=selectedRows.includes(index)?[...selectedRows]:[index];selectedRows=draggedRows;event.dataTransfer?.setData("text/plain","burrata-queue-row");if(event.dataTransfer)event.dataTransfer.effectAllowed="move";}} ondragend={()=>draggedRows=[]}>{phone ? "≡" : "⠿"}</button>
            <QueueRow {track} phoneRow={phone} current={index === currentIndex} addedBy={partyAdd?.addedBy}
              playback={{ index: index + queueOffset, paused, buffering, onKey: event => moveSelectionKey(event, index),
                onClick: event => (phone && selecting) || event.ctrlKey || event.metaKey || event.shiftKey ? selectQueueRow(index, event) : onPlay(index) }}>
              {#snippet actions()}
                {#if favoriteIds ? favoriteIds.has(track.id) : track.favorite}<span class="queue-favorite" role="img" aria-label="Favorited" title="In Liked Songs"><HeartIcon filled /></span>{/if}
                {#if duration!==null}<span class="track-duration">{time(duration)}</span>{/if}
              {/snippet}
            </QueueRow>
            <details class="queue-more"><summary onclick={event => toggleMoreMenu(event, `queue:${index}`)} aria-label={"More actions for " + track.title} aria-haspopup="menu" aria-expanded={activeMenuKey === `queue:${index}`} title="More actions">⋯</summary>{#if activeMenuKey === `queue:${index}`}<ActionMenu anchorRect={menuAnchor} playerHeight={menuPlayerHeight} label={"Actions for " + track.title} title={track.title} role="menu" class="queue-more-menu" onClose={closeOpenMenu}>
              {#if onAddToPlaylist}<button class="primary-action" onclick={(event) => runMenuAction(event, () => onAddToPlaylist?.(track, index))}><MenuIcon name="plus"/><span>Add to playlist</span></button>{/if}
              <button class="menu-section" disabled={index === 0} onclick={(event) => runMenuAction(event, () => moveSelection([index], index - 1))}><MenuIcon name="arrow-up"/><span>Move up</span></button>
              <button disabled={index === tracks.length - 1} onclick={(event) => runMenuAction(event, () => moveSelection([index], index + 1))}><MenuIcon name="arrow-down"/><span>Move down</span></button>
              {#if onInfoTrack}<button class="menu-section" onclick={(event) => runMenuAction(event, () => onInfoTrack?.(track))}><MenuIcon name="info"/><span>Track information</span></button>{/if}
              {#if trackChapters.length}<button class="menu-section" aria-expanded={!!expanded[track.id]} onclick={(event) => runMenuAction(event, () => toggleChapters(track))}><MenuIcon name="queue"/><span>{expanded[track.id] ? "Hide chapters" : "Show chapters"}</span></button>
                {#if onAppendChapters}<button onclick={(event) => runMenuAction(event, () => onAppendChapters?.(track, trackChapters))}><MenuIcon name="queue"/><span>Append chapters</span></button>{/if}
                {#if onQueueAllChapters}<button onclick={(event) => runMenuAction(event, () => onQueueAllChapters?.(track, trackChapters))}><MenuIcon name="queue"/><span>Queue all chapters</span></button>{/if}
              {:else if onInspectChapters && !track.playbackRange && ["youtube","soundcloud"].includes(track.provider)}<button class="menu-section" onclick={(event) => runMenuAction(event, () => onInspectChapters?.(track))}><MenuIcon name="search"/><span>Check for chapters</span></button>{/if}
              {#if partyAdd?.addedById && onPartyBlock}<button class="menu-section destructive party-block" onclick={(event) => runMenuAction(event, () => onPartyBlock?.(partyAdd.addedById!, partyAdd.addedBy ?? "guest"))}><MenuIcon name="remove"/><span>Block guest {partyAdd.addedBy ?? ""}</span></button>{/if}
              <button class="menu-section destructive" disabled={index === currentIndex} title={index === currentIndex ? "Current track" : "Remove from queue"} onclick={(event) => runMenuAction(event, () => onRemove(index))}><MenuIcon name="remove"/><span>Remove from queue</span></button>
              <button class="destructive" disabled={queueOffset + index >= queueTotal - 1} title={queueOffset + index >= queueTotal - 1 ? "No tracks below" : "Clear tracks below this one"} onclick={(event) => runMenuAction(event, () => onClearBelow ? onClearBelow(index) : removeQueueRows(Array.from({ length: tracks.length - index - 1 }, (_, offset) => index + offset + 1)))}><MenuIcon name="remove"/><span>Clear below</span></button>
            </ActionMenu>{/if}</details>
          </article>
          {#if trackDetections.length}
            <div class="chapter-children detection-children" aria-label={"Detected tracks for " + track.title}>
              <div class="detection-child-heading"><span><span aria-hidden="true">♫</span> Detected tracks <small>{trackDetections.length}</small></span>{#if onAddDetectionsToPlaylist}<button type="button" onclick={() => onAddDetectionsToPlaylist?.(trackDetections.map(detectedObservationTrack))}>Add all to playlist…</button>{/if}</div>
              {#each trackDetections as observation (`${observation.detectedAtSeconds}:${observation.observedAt}`)}
                {@const detectedTrack = detectedObservationTrack(observation)}
                <div class="chapter-child detection-child">
                  <button class="chapter-child-play detection-seek" aria-label={`Seek to ${approximateDetectionTime(observation.detectedAtSeconds)} in ${track.title}`} onclick={() => onSeekDetection?.(track, observation, index)}><span>{approximateDetectionTime(observation.detectedAtSeconds)}</span></button>
                  <button class="detection-track-info" onclick={() => onInfoDetection?.(detectedTrack)}><strong>{observation.title}</strong><span>{observation.artist}</span></button>
                  {#if favoriteIds?.has(detectedTrack.id)}<span class="queue-favorite" role="img" aria-label="Favorited" title="In Liked Songs"><HeartIcon filled /></span>{/if}
                  {#if onAddDetectionToPlaylist}<button class="detection-add" aria-label={`Add ${observation.title} by ${observation.artist} to playlist`} title="Add to playlist" onclick={() => onAddDetectionToPlaylist?.(detectedTrack)}>＋</button>{/if}
                </div>
              {/each}
            </div>
          {/if}
          {#if trackChapters.length && expanded[track.id]}
            <div class="chapter-children" aria-label={"Chapters for " + track.title}>
              {#each trackChapters as chapter (chapter.id)}
                {@const range = chapterRangesByTrack[track.id]?.[chapter.id]}
                {@const chapterCurrent = index === currentIndex && samePlaybackRange(activePlaybackTrack?.playbackRange, range)}
                {@const chapterBuffering = chapterCurrent && buffering}
                <!-- svelte-ignore a11y_no_noninteractive_element_interactions (Keyboard menu shortcuts delegate from the focused row controls.) -->
                <div role="group" class="chapter-child" oncontextmenu={event => openRowMenu(event, `child:${index}:${chapter.id}`)} onkeydown={event => openRowMenu(event, `child:${index}:${chapter.id}`)} class:current={chapterCurrent} class:paused={chapterCurrent && paused} class:buffering={chapterBuffering} aria-current={chapterCurrent ? "true" : undefined} aria-busy={chapterBuffering ? "true" : undefined}>
                  <button class="chapter-child-play" class:active={chapterCurrent} aria-label={"Play chapter " + chapter.title} onclick={() => onPlayChapter?.(track, chapter, index)}>
                    <span>{time(chapter.startTime)}</span><strong>{chapter.title}</strong><span>{time(chapter.endTime - chapter.startTime)}</span>
                  </button>
                  <details class="queue-more chapter-more"><summary onclick={event => toggleMoreMenu(event, `child:${index}:${chapter.id}`)} aria-label={"More actions for chapter " + chapter.title} aria-haspopup="menu" aria-expanded={activeMenuKey === `child:${index}:${chapter.id}`} title="Chapter actions">⋯</summary>{#if activeMenuKey === `child:${index}:${chapter.id}`}<ActionMenu anchorRect={menuAnchor} playerHeight={menuPlayerHeight} label={"Actions for chapter " + chapter.title} title={chapter.title} role="menu" class="queue-more-menu" onClose={closeOpenMenu}>
                    {#if onAddChapterToPlaylist}<button class="primary-action" onclick={(event) => runMenuAction(event, () => onAddChapterToPlaylist?.(track, chapter, index))}><MenuIcon name="plus"/><span>Add chapter to playlist</span></button>{/if}
                    {#if onQueueChapter}<button class="menu-section" onclick={(event) => runMenuAction(event, () => onQueueChapter?.(track, chapter, index))}><MenuIcon name="queue"/><span>Queue chapter</span></button>{/if}
                    {#if onDownloadChapter}<button class="menu-section" onclick={(event) => runMenuAction(event, () => onDownloadChapter?.(track, chapter, index))}><MenuIcon name="download"/><span>Download chapter</span></button>{/if}
                    {#if onInfoChapter}<button class="menu-section" onclick={(event) => runMenuAction(event, () => onInfoChapter?.(track, chapter, index))}><MenuIcon name="search"/><span>Search for more info</span></button>{/if}
                  </ActionMenu>{/if}</details>
                </div>
              {/each}
            </div>
          {/if}
        {/each}
      </section>
    {:else}
      <div class="queue-empty"><span aria-hidden="true">♫</span><strong>Your queue is empty</strong><p>Choose a track to start listening.</p></div>
    {/if}

    {#if radioQueueHistory.length}
      <section class="radio-history" aria-label="Previously detected on this radio session">
        <header><p class="eyebrow">DETECTED RADIO · {radioStationName || "CURRENT STATION"}</p><h3>Played earlier this session</h3></header>
        <div class="history-list">
          {#each radioQueueHistory.filter(item=>downloadAvailability === "all" || (downloadAvailability === "downloaded" ? isTrackDownloaded(item.track) : !isTrackDownloaded(item.track))) as occurrence (occurrence.id)}
            <article class="history-row">
              <button class="history-play" aria-label={"Play detected radio track " + occurrence.track.title} onclick={() => onPlayRadioTrack?.(occurrence.track)}>
                <strong>{occurrence.track.title}</strong><small>{occurrence.track.artist || "Unknown artist"} · Detected on {occurrence.stationName}</small>
                <time datetime={occurrence.playedAt}>{new Date(occurrence.playedAt).toLocaleString()}</time>
              </button>
              {#if onContextRadioTrack}<button class="radio-more" aria-label={"Actions for " + occurrence.track.title} onclick={() => onContextRadioTrack?.(occurrence.track)}>⋯</button>{/if}
            </article>
          {/each}
        </div>
      </section>
    {/if}

    {#if radioNowPlaying || onIdentifyRadio}
      <section class="radio-current" aria-label="Radio currently playing">
        <header><div><p class="eyebrow">LIVE RADIO</p><h3>{radioStationName || "Current station"}</h3></div>
          {#if onIdentifyRadio}<button class="identify" disabled={radioRecognizing && !onCancelIdentifyRadio} onclick={radioRecognizing ? onCancelIdentifyRadio ?? onIdentifyRadio : onIdentifyRadio}>{radioRecognizing ? onCancelIdentifyRadio ? `Cancel capture · ${Math.floor(radioIdentifyProgress)} / 8 s` : "Identifying…" : "Identify song"}</button>{/if}
        </header>
        {#if radioNowPlaying}<div class="radio-now-row"><div class="radio-track"><strong>{radioNowPlaying.title}</strong><small>{radioNowPlaying.artist || "Unknown artist"}{radioNowPlaying.album ? " · " + radioNowPlaying.album : ""}</small></div>
        {#if onContextRadioTrack}<button class="radio-more" aria-label={"Actions for " + radioNowPlaying.title} onclick={()=>onContextRadioTrack?.(radioNowPlaying)}>⋯</button>{/if}</div>
        {:else}<p class="radio-track">No song identified yet.</p>{/if}
      </section>
    {/if}


    {#if chapters.length}
      <section class="chapter-list" aria-label="Chapters">
        <header><div><p class="eyebrow">CURRENT AUDIO</p><h3>Chapters</h3></div></header>
        {#each chapters as chapter (chapter.id)}
          <!-- svelte-ignore a11y_no_noninteractive_element_interactions (Keyboard menu shortcuts delegate from the focused row controls.) -->
          <div role="group" class="chapter-row" oncontextmenu={event => openRowMenu(event, `current:${chapter.id}`)} onkeydown={event => openRowMenu(event, `current:${chapter.id}`)}><button class="chapter-play" class:active={currentChapter?.id === chapter.id} class:paused={currentChapter?.id === chapter.id && paused} class:buffering={currentChapter?.id === chapter.id && buffering} aria-label={currentChapter?.id === chapter.id ? `${buffering ? "Buffering" : paused ? "Paused" : "Playing"} chapter ${chapter.title}` : "Seek to chapter " + chapter.title} aria-current={currentChapter?.id === chapter.id ? "time" : undefined} aria-busy={currentChapter?.id === chapter.id && buffering ? "true" : undefined} onclick={() => onSeek(chapter.startTime)}>
            <span>{time(chapter.startTime)}</span><strong>{chapter.title}</strong><span class="chapter-play-icon" aria-hidden="true">{currentChapter?.id === chapter.id ? buffering ? "…" : paused ? "Ⅱ" : "♫" : "▶"}</span>
          </button><details class="queue-more chapter-more"><summary onclick={event => toggleMoreMenu(event, `current:${chapter.id}`)} aria-label={"More actions for chapter " + chapter.title} aria-haspopup="menu" aria-expanded={activeMenuKey === `current:${chapter.id}`} title="Chapter actions">⋯</summary>{#if activeMenuKey === `current:${chapter.id}`}<ActionMenu anchorRect={menuAnchor} playerHeight={menuPlayerHeight} label={"Actions for chapter " + chapter.title} title={chapter.title} role="menu" class="queue-more-menu" onClose={closeOpenMenu}>
            {#if currentChapterTrack && onAddChapterToPlaylist}<button class="primary-action" onclick={(event) => runMenuAction(event, () => onAddChapterToPlaylist?.(currentChapterTrack!, chapter, currentIndex))}><MenuIcon name="plus"/><span>Add chapter to playlist</span></button>{/if}
            {#if currentChapterTrack && onQueueChapter}<button class="menu-section" onclick={(event) => runMenuAction(event, () => onQueueChapter?.(currentChapterTrack!, chapter, currentIndex))}><MenuIcon name="queue"/><span>Queue chapter</span></button>{/if}
            {#if currentChapterTrack && onDownloadChapter}<button class="menu-section" onclick={(event) => runMenuAction(event, () => onDownloadChapter?.(currentChapterTrack!, chapter, currentIndex))}><MenuIcon name="download"/><span>Download chapter</span></button>{/if}
            {#if currentChapterTrack && onInfoChapter}<button class="menu-section" onclick={(event) => runMenuAction(event, () => onInfoChapter?.(currentChapterTrack!, chapter, currentIndex))}><MenuIcon name="search"/><span>Search for more info</span></button>{/if}
          </ActionMenu>{/if}</details></div>
        {/each}
      </section>
    {/if}
  </div>
</aside>

<style>

  .playback-queue-panel {
    position: fixed;
    z-index: 40;
    top: 12px;
    right: 12px;
    bottom: calc(var(--player-height, 92px) + 12px + env(safe-area-inset-bottom));
    display: flex;
    flex-direction: column;
    width: min(440px, calc(100vw - 24px));
    min-height: 0;
    overflow: hidden;
    border: 1px solid var(--line);
    border-radius: 15px;
    background: var(--surface);
    color: var(--text);
    box-shadow: 0 18px 60px #0009;
  }

  .playback-queue-panel > :global(.download-filter) { align-self:flex-start; margin:8px 10px; }
  .queue-section-heading { margin: 12px 12px 4px; font-size: 0.72rem; font-weight: 700; letter-spacing: 0.06em; text-transform: uppercase; color: var(--muted, #9a9a9a); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .queue-section-heading.next-up { color: var(--accent, var(--text)); }

  /* One compact row: label, field, direction, apply. */
  .queue-sort-upcoming {
    display: flex;
    flex-wrap: nowrap;
    align-items: center;
    gap: 6px;
    min-width: 0;
    padding: 4px 10px;
    border-bottom: 1px solid var(--line);
  }
  .queue-sort-label { flex: none; color: var(--muted); font-size: 11px; white-space: nowrap; }
  .queue-sort-upcoming select,
  .queue-sort-upcoming button {
    box-sizing: border-box;
    min-width: 0;
    min-height: 28px;
    height: 28px;
    line-height: normal;
    border: 1px solid var(--line);
    border-radius: 7px;
    background: var(--surface-raised, var(--surface));
    color: var(--text);
    padding: 0 6px;
    font: inherit;
    font-size: 12px;
  }
  .queue-sort-upcoming select { flex: 1 1 0; width: auto; }
  .queue-sort-upcoming .queue-sort-direction { flex: 0 1 84px; }
  .queue-sort-upcoming button { flex: none; cursor: pointer; }
  /* The queue-replacement Undo notice sits in the panel's flow, above the
     list, so it never covers queue rows. */
  .queue-undo-notice { display: flex; flex: none; align-items: center; gap: 8px; margin: 6px 10px; padding: 6px 6px 6px 12px; border: 1px solid color-mix(in srgb, var(--accent) 40%, var(--line)); border-radius: 9px; background: color-mix(in srgb, var(--accent) 9%, var(--surface)); color: var(--accent); font-size: 12px; }
  .queue-undo-notice > span { flex: 1; min-width: 0; overflow-wrap: anywhere; }
  .queue-undo-notice button { flex: none; min-height: 28px; padding: 0 10px; border: 1px solid var(--line); border-radius: 7px; background: var(--surface); color: var(--text); font-size: 12px; cursor: pointer; }
  .queue-undo-notice .queue-undo-dismiss { width: 28px; padding: 0; border: 0; background: transparent; color: var(--muted); font-size: 16px; }
  .queue-header { display: flex; flex: 0 0 auto; align-items: center; justify-content: space-between; gap: 14px; padding: 15px 17px 12px; border-bottom: 1px solid var(--line); }
  .eyebrow { margin: 0 0 4px; color: var(--muted); font-size: 9px; font-weight: 650; letter-spacing: .13em; }
  .queue-header h2,.chapter-list h3 { display: flex; align-items: center; gap: 8px; margin: 0; font-size: 16px; letter-spacing: -.02em; }
  .queue-header h2 span { display: grid; place-items: center; min-width: 20px; height: 20px; padding: 0 5px; border-radius: 10px; background: var(--raised); color: var(--muted); font-size: 10px; }
  .clear-queue { min-height: 32px; padding: 5px 9px; border: 1px solid var(--line); border-radius: 7px; background: transparent; color: var(--muted); font-size: 10px; }
  .clear-queue:hover:not(:disabled) { border-color: var(--danger, #d35d5d); color: var(--danger, #d35d5d); }
  .clear-queue:disabled { opacity: .55; }
  .close { display: grid; place-items: center; width: 32px; height: 32px; padding: 0; border-radius: 8px; background: transparent; color: var(--muted); }
  .queue-content { min-height: 0; flex: 1; overflow-y: auto; overscroll-behavior: contain; }
  .queue-list { padding: 5px 9px 8px; }
  .queue-selection { display: flex; align-items: center; gap: 6px; min-height: 34px; padding: 2px 3px 6px; }
  .queue-selection span { flex: 1; color: var(--muted); font-size: 10px; }
  .queue-selection button { min-height: 28px; padding: 4px 7px; border: 1px solid var(--line); border-radius: 6px; background: var(--surface-raised, var(--surface)); color: var(--text); font-size: 10px; }
  .queue-selection button:disabled { opacity: .5; }
  .queue-list article { display: flex; align-items: center; gap: 3px; min-width: 0; padding: 4px 3px; border-bottom: 1px solid color-mix(in srgb, var(--line) 66%, transparent); border-radius: 7px; }
  .queue-list article.current { background: color-mix(in srgb, var(--accent) 10%, transparent); }
  .chapter-child.current { border-radius: 6px; background: color-mix(in srgb, var(--accent) 10%, transparent); }
  .chapter-child.current .chapter-child-play strong { color: var(--accent); }
  .chapter-child.paused .chapter-child-play::after { content: "Ⅱ"; color: var(--accent); }
  .chapter-child.buffering .chapter-child-play::after { content: "…"; color: var(--accent); }
  .track-duration { flex: 0 0 auto; padding-left: 4px; color: var(--muted); font-size: 9px; font-variant-numeric: tabular-nums; }
  .queue-favorite { flex:0 0 auto; color:var(--accent); font-size:14px; line-height:1; }
  .queue-more { position:relative; flex:0 0 auto; }
  .queue-more summary,.radio-more { display:grid;place-items:center;list-style:none;width:40px;height:40px;padding:0;border:1px solid transparent;border-radius:8px;background:transparent;color:var(--muted);font-size:23px;cursor:pointer;touch-action:manipulation; }
  .queue-more summary::-webkit-details-marker { display:none; }
  .queue-more summary:hover,.radio-more:hover { color:var(--accent);background:var(--raised); }
  .queue-more summary:focus-visible,.radio-more:focus-visible { outline:2px solid var(--accent);outline-offset:2px; }
  .chapter-children { margin: -2px 4px 6px 42px; padding: 4px 6px 6px; border-left: 1px solid var(--line); }
  .detection-children { margin:4px 4px 12px 28px; padding:10px; border:1px solid color-mix(in srgb,var(--accent) 30%,var(--line)); border-left:3px solid var(--accent); border-radius:8px; background:color-mix(in srgb,var(--accent) 7%,var(--surface)); }
  .detection-child { margin-top:5px; padding:3px; border-radius:6px; background:var(--surface); }
  .detection-child-heading > span { color:var(--accent); }
  .detection-child-heading small { display:inline-grid; place-items:center; min-width:17px; height:17px; margin-left:3px; padding:0 3px; border-radius:9px; background:var(--raised); font-size:9px; }
  .chapter-child { display: flex; align-items: center; gap: 3px; }
  .chapter-child-play { display: grid; flex: 1; grid-template-columns: 35px minmax(0,1fr) 35px; align-items: center; gap: 7px; padding: 6px 4px; background: transparent; color: var(--muted); text-align: left; }
  .chapter-child-play span { font-size: 9px; font-variant-numeric: tabular-nums; }
  .chapter-child-play strong { overflow: hidden; color: var(--text); font-size: 10px; font-weight: 500; text-overflow: ellipsis; white-space: nowrap; }
  .detection-child-heading { display:flex; justify-content:space-between; align-items:center; gap:8px; margin:0 3px 3px; color:var(--muted); font-size:9px; font-weight:700; text-transform:uppercase; letter-spacing:.05em; }
  .detection-child-heading button { padding:3px 6px; border:1px solid var(--line); border-radius:5px; background:transparent; color:var(--text); font:inherit; text-transform:none; letter-spacing:0; cursor:pointer; }
  .detection-seek { flex:0 0 42px; display:block; padding:6px 3px; border:0; background:transparent; cursor:pointer; }
  .detection-track-info { display:grid; flex:1; min-width:0; gap:2px; padding:6px 4px; border:0; background:transparent; text-align:left; cursor:pointer; }
  .detection-track-info strong,.detection-track-info span { overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }
  .detection-track-info strong { color:var(--text); font-size:10px; font-weight:600; }
  .detection-track-info span { color:var(--muted); font-size:9px; }
  .detection-add { display:grid; flex:0 0 30px; place-items:center; width:30px; height:30px; padding:0; border:1px solid var(--line); border-radius:50%; background:transparent; color:var(--muted); font-size:16px; cursor:pointer; }
  .detection-child button:hover { color:var(--accent); }
  .chapter-more summary { width:36px;height:36px; }
  .queue-empty { display: grid; justify-items: center; align-content: center; min-height: 180px; height: 100%; color: var(--muted); text-align: center; }
  .queue-empty span { display: grid; place-items: center; width: 42px; height: 42px; margin-bottom: 11px; border-radius: 13px; background: var(--raised); color: var(--accent); font-size: 22px; }
  .queue-empty strong { color: var(--text); font-size: 12px; }
  .queue-empty p { margin: 5px 0 0; font-size: 10px; }
  .radio-current,.radio-history { padding: 12px 13px; border-top: 1px solid var(--line); }
  .radio-current > header { display: flex; align-items: center; justify-content: space-between; gap: 8px; }
  .radio-current h3 { margin: 0; font-size: 12px; }
  .identify { min-height: 34px; padding: 6px 10px; border-radius: 7px; background: var(--accent); color: var(--accent-ink); font-size: 10px; font-weight: 650; }
  .identify:disabled { opacity: .6; }
  .radio-track { display: grid; min-width: 0; gap: 3px; margin-top: 8px; }
  .radio-track strong,.radio-track small { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .radio-track strong { font-size: 12px; }
  .radio-track small { color: var(--muted); font-size: 10px; }
  .radio-now-row { display:flex;align-items:center;gap:4px;min-width:0; }
  .radio-now-row .radio-track { flex:1; }
  .radio-more { flex:0 0 40px; }
  .radio-history { padding-top: 7px; }
  .history-list { display: grid; gap: 3px; }
  .history-row { display: flex; align-items: center; min-width: 0; gap: 4px; padding: 4px 0; border-top: 1px solid color-mix(in srgb, var(--line) 66%, transparent); }
  .history-play { display: grid; flex: 1; min-width: 0; gap: 3px; padding: 5px 3px; background: transparent; text-align: left; }
  .history-play strong,.history-play small { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .history-play strong { font-size: 11px; }
  .history-play small,.history-play time { color: var(--muted); font-size: 9px; }
  .history-row .history-play { flex:1; }
  .chapter-list { padding: 12px 13px 15px; border-top: 1px solid var(--line); }
  .chapter-list > header { margin-bottom: 7px; }
  .chapter-list h3 { font-size: 12px; }
  .chapter-row { display:flex;align-items:center;gap:2px;min-width:0; }
  .chapter-list .chapter-play { display: grid; flex:1;grid-template-columns:35px minmax(0,1fr) 16px;align-items:center;gap:8px;min-width:0;padding:8px 6px;border-radius:6px;background:transparent;color:var(--muted);text-align:left; }
  .chapter-list .chapter-play.active { background: color-mix(in srgb, var(--accent) 10%, transparent); color: var(--accent); }
  .chapter-list .chapter-play.active.paused,.chapter-list .chapter-play.active.buffering { outline: 1px solid color-mix(in srgb, var(--accent) 35%, transparent); }
  .chapter-list .chapter-play > span:first-child { font-size:9px;font-variant-numeric:tabular-nums; }
  .chapter-list .chapter-play strong { overflow:hidden;color:var(--text);font-size:10px;font-weight:530;text-overflow:ellipsis;white-space:nowrap; }
  .chapter-list .chapter-play.active strong { color:var(--accent); }
  .chapter-play-icon { visibility:hidden;font-size:9px; }
  .chapter-list .chapter-play:hover .chapter-play-icon,.chapter-list .chapter-play.active .chapter-play-icon { visibility:visible; }
  @media (max-width: 767px) {
    .playback-queue-panel { top: 8px; right: 8px; bottom: calc(var(--player-height, 100px) + 8px + env(safe-area-inset-bottom)); width: calc(100vw - 16px); border-radius: 14px; }
    .queue-header { padding: 12px 14px 10px; flex-wrap: wrap; gap: 6px; }
    .queue-list { padding-right: 6px; padding-left: 6px; }
  }
  @media (max-width: 360px) {
    .track-duration { display: none; }
    .queue-more summary,.chapter-more summary,.radio-more { width:36px;min-width:36px;height:36px; }
  }
  .queue-list article.queue-selected { outline:1px solid var(--accent); outline-offset:-1px; }
  .queue-drag-select { flex:0 0 24px; width:24px; min-width:24px; box-sizing:border-box; cursor:grab; padding:4px 2px; touch-action:none; }


  article.party-added { border-inline-start:3px solid #e879f9; }
</style>
