<script module lang="ts">
  import MenuIcon from "./MenuIcon.svelte";
  import PageError from "./PageError.svelte";
  import type { SortDirection, TrackSortField } from "./lib/track-sort";
  import { grantAndroidMusicFolder, androidFolderPickerAvailable } from "./lib/android-folder";
  export type DirectoryBrowserLocation = { rootId: string; relativePath: string };
  export type DirectoryBrowserSnapshot = { location: DirectoryBrowserLocation | null; query: string; sortField: "filename" | TrackSortField; sortDirection: SortDirection; durationMinimum: string; durationMaximum: string; releaseFrom?: string; releaseTo?: string; loadedCount: number; scrollTop: number };
</script>

<script lang="ts">
  import { getScrollTop, setScrollTop } from "./lib/page-scroll";
  import { durationRange } from "./lib/list-filters";
  import { releaseArguments, type ReleaseBounds } from "./lib/release-window";
  import CollectionActions from "./CollectionActions.svelte";
  import ListStatusLine from "./ListStatusLine.svelte";
  import { fromLegacy, toLegacy, trackListSpec } from "./lib/list-filter-bridge";
  import type { ListFilterState } from "./lib/list-filters";
  import PhoneSheet from "./PhoneSheet.svelte";
  import { supports } from "./lib/api";
  import { isPhone } from "./lib/phone.svelte";
  import ListHeader from "./ListHeader.svelte";
  import ListRow from "./ListRow.svelte";
  import { matchesListFilter } from "./lib/list-filter";
  let downloadAvailability = $state<"all"|"downloaded"|"not-downloaded">("all");
  import { onDestroy, tick, untrack } from "svelte";
  import TrackList from "./TrackList.svelte";
  import type { DirectoryAudioFile, DirectoryBrowsePage, DirectoryBrowserRoot, DirectoryScanJob, DirectorySortAvailabilityFields, DirectorySortAvailabilityJob } from "./lib/directory-browser";
  import type { Track } from "./lib/types";

  type Call = <T = unknown>(command: string, args?: Record<string, unknown>) => Promise<T>;
  const PAGE_SIZE = 200;
  type Location = DirectoryBrowserLocation;
  type LocationChangeMeta = { reason: "user" | "registry"; previousSnapshot: DirectoryBrowserSnapshot };
  let { call, location = null, rootRegistryRevision = 0, onLocationChange = (_location: Location | null, _meta: LocationChangeMeta) => {}, onRootsChanged = () => {}, onPlayFile = (_file: DirectoryAudioFile, _track: Track) => {}, onDownload, onFavorite, onQueue, onNext, onPlaylist, onArtist, onTrackAlbum, onInfo, onContext, onAddSelectedToPlaylist, onPlayAll, onQueueAll, playingTrack = null, bufferingTrack = null, playingTrackId = "", bufferingTrackId = "", paused = false }: {
    location?: Location | null;
    rootRegistryRevision?: number;
    onLocationChange?: (location: Location | null, meta: LocationChangeMeta) => void;
    onRootsChanged?: () => void;
    call: Call;
    onPlayFile?: (file: DirectoryAudioFile, track: Track) => void;
    onDownload?: (track: Track) => void | Promise<void>; onFavorite?: (track: Track) => void | Promise<void>;
    onQueue?: (track: Track) => void | Promise<void>; onNext?: (track: Track) => void | Promise<void>;
    onPlaylist?: (track: Track) => void | Promise<void>; onArtist?: (track: Track) => void | Promise<void>; onTrackAlbum?: (track: Track) => void | Promise<void>;
    onInfo?: (track: Track) => void | Promise<void>; onContext?: (track: Track, event: MouseEvent) => void;
    onAddSelectedToPlaylist?: (tracks: Track[]) => void | Promise<void>;
    /** Phone folder menu: play every audio file in the open folder, optionally shuffled. */
    onPlayAll?: (tracks: Track[], shuffle: boolean, view?: PlayFolderView) => void;
    onQueueAll?: (tracks: Track[]) => void;
    playingTrack?: Track | null; bufferingTrack?: Track | null; playingTrackId?: string; bufferingTrackId?: string; paused?: boolean;
  } = $props();

  let roots = $state<DirectoryBrowserRoot[]>([]);
  const phone = $derived(isPhone());
  /** Phone only: the first screen lists the music roots as folders when there are several. */
  let rootsLevel = $state(false);
  let folderMenuOpen = $state(false);
  let phoneToolsOpen = $state(false);
  let selectedRootId = $state("");
  let selectedRelativePath = $state("");
  let page = $state<DirectoryBrowsePage | null>(null);
  // These rows enumerate existing files, including files not indexed yet.
  const displayedFiles = $derived(downloadAvailability === "not-downloaded" ? [] : page?.files ?? []);

  let loadingRoots = $state(false);
  let loadingPage = $state(false);
  let loadingMore = $state(false);
  let rootBusy = $state(false);
  let error = $state("");
  // Loading the folder list failed. Kept apart from a failed add, whose form must stay for a corrected path.
  let loadError = $state("");
  let query = $state("");
  let rootNameQuery = $state("");
  let subfolderNameQuery = $state("");
  // A phone has one filter field: where the folder has files, it narrows the subfolders by name too.
  let visibleSubfolders = $derived((page?.directories ?? []).filter(dir => matchesListFilter(phone && !folderHasNoFiles ? query : subfolderNameQuery, dir.name)));
  const visibleRoots = $derived(roots.map((root, index) => ({
    root,
    label: roots.some(other => other.id !== root.id && other.name === root.name)
      ? root.displayPath || root.path || `${root.name} (${index + 1})`
      : root.name,
  })).filter(({ root, label }) => matchesListFilter(rootNameQuery, root.name, label)));
  let sortField = $state<"filename" | TrackSortField>("filename");
  let sortDirection = $state<SortDirection>("asc");
  let durationMinimum = $state("");
  let durationMaximum = $state("");
  let releaseFrom = $state(""), releaseTo = $state("");
  const hasSongFilter = $derived(Boolean(query.trim() || durationMinimum || durationMaximum || releaseFrom || releaseTo));
  let queryTimer: ReturnType<typeof setTimeout> | null = null;
  let scan = $state<DirectoryScanJob | null>(null);
  let scanError = $state("");
  let sortAvailability = $state<DirectorySortAvailabilityFields | null>(null);
  let availabilityState = $state<"idle" | "pending" | "ready" | "failed">("idle");
  let availabilityError = $state("");
  let availabilityJobId = "";
  let availabilityRevision = 0;
  let availabilityTimer: ReturnType<typeof setTimeout> | null = null;
  let availabilityStartedAt = 0;
  let scanTimer: ReturnType<typeof setTimeout> | null = null;
  let browseRevision = 0;
  let snapshotRestoreRevision = 0;
  let scanRevision = 0;
  let rootsRequestRevision = 0;
  let locationRevision = 0;
  let destroyed = false;
  const selectedRoot = $derived(roots.find(root => root.id === selectedRootId) ?? null);
  const indexedOccurrences = $derived(displayedFiles.flatMap(file => file.track ? [{ file, track: file.track }] : []));
  const orderedRows = $derived.by(() => {
    let trackIndex = 0;
    return displayedFiles.map(file => file.track
      ? { kind: "track" as const, key: occurrenceKey(file), trackIndex: trackIndex++ }
      : { kind: "status" as const, key: occurrenceKey(file), title: file.name, detail: "Metadata unavailable · Scan this folder to read them" });
  });

  function directoryFileDetail(track: Track, index: number) {
    const name = indexedOccurrences[index]?.file.name ?? "";
    const stem = name.replace(/\.[^.]+$/, "").replace(/^unknown\s+-\s+/i, "");
    return [track.title, `${track.artist} - ${track.title}`].some(label => label.toLowerCase() === stem.toLowerCase()) ? "" : name;
  }
  // Typed bounds that do not make sense are marked in the panel and not applied.
  function songFilterArgs(): { durationMin?: number; durationMax?: number } & ReleaseBounds {
    const { minDurationSeconds: min, maxDurationSeconds: max } = durationRange(durationMinimum, durationMaximum);
    return { ...(min === undefined ? {} : { durationMin: min }), ...(max === undefined ? {} : { durationMax: max }), ...releaseArguments({ releaseFrom, releaseTo }) };
  }
  function cancelSnapshotRestore() {
    snapshotRestoreRevision++;
    browseRevision++;
    loadingPage = false;
    loadingMore = false;
  }
  function refreshResults() {
    if (queryTimer !== null) clearTimeout(queryTimer);
    queryTimer = null;
    cancelSnapshotRestore();
    void browseDirectory(selectedRelativePath, false);
  }
  function boundedQueryText() {
    let output = "";
    let bytes = 0;
    for (const character of query.trim()) {
      const size = new TextEncoder().encode(character).length;
      if (bytes + size > 512) break;
      output += character;
      bytes += size;
    }
    return output;
  }
  function filterChanged() {
    cancelSnapshotRestore();
    invalidateSortAvailability();
    if (queryTimer !== null) clearTimeout(queryTimer);
    queryTimer = setTimeout(() => { queryTimer = null; refreshResults(); }, 250);
  }

  export function getSnapshot(): DirectoryBrowserSnapshot {
    const pendingFilter = queryTimer !== null;
    return {
      location: selectedRootId ? { rootId: selectedRootId, relativePath: selectedRelativePath } : null,
      query, sortField, sortDirection, durationMinimum, durationMaximum, ...releaseArguments({ releaseFrom, releaseTo }),
      loadedCount: pendingFilter ? 0 : page?.files.length ?? 0,
      scrollTop: pendingFilter ? 0 : currentScrollTop(),
    };
  }

  function currentScrollTop() {
    const viewport = document.querySelector<HTMLElement>(".directory-browser .phone-folder-scroll, .directory-browser .track-list-viewport");
    return viewport ? getScrollTop(viewport) : 0;
  }

  export async function restoreSnapshot(snapshot: DirectoryBrowserSnapshot) {
    const restoreRevision = ++snapshotRestoreRevision;
    const isCurrent = () => !destroyed && restoreRevision === snapshotRestoreRevision;
    if (queryTimer !== null) clearTimeout(queryTimer);
    queryTimer = null;
    if (!isCurrent()) return;
    query = snapshot.query; sortField = snapshot.sortField; sortDirection = snapshot.sortDirection;
    durationMinimum = snapshot.durationMinimum; durationMaximum = snapshot.durationMaximum;
    ({ releaseFrom = "", releaseTo = "" } = releaseArguments(snapshot));
    if (!snapshot.location) return;
    const target = snapshot.location;
    if (target.rootId !== selectedRootId || target.relativePath !== selectedRelativePath) {
      selectedRootId = target.rootId; selectedRelativePath = target.relativePath; page = null;
    }
    await browseDirectory(target.relativePath, false, restoreRevision);
    if (!isCurrent()) return;
    const controlsMatch = () => query === snapshot.query && sortField === snapshot.sortField && sortDirection === snapshot.sortDirection && durationMinimum === snapshot.durationMinimum && durationMaximum === snapshot.durationMaximum
      && releaseFrom === (snapshot.releaseFrom ?? "") && releaseTo === (snapshot.releaseTo ?? "");
    while (isCurrent() && controlsMatch() && selectedRootId === target.rootId && selectedRelativePath === target.relativePath && page && page.files.length < snapshot.loadedCount && page.files.length < page.total) {
      const before = page.files.length;
      await browseDirectory(target.relativePath, true, restoreRevision);
      if (!isCurrent()) return;
      if (!page || page.files.length <= before) break;
    }
    if (!isCurrent() || !controlsMatch() || selectedRootId !== target.rootId || selectedRelativePath !== target.relativePath) return;
    await tick();
    requestAnimationFrame(() => {
      if (!isCurrent()) return;
      const viewport = document.querySelector<HTMLElement>(".directory-browser .phone-folder-scroll, .directory-browser .track-list-viewport");
      if (viewport) setScrollTop(viewport, snapshot.scrollTop);
    });
  }

  function clearScanTimer() {
    if (scanTimer !== null) clearTimeout(scanTimer);
    scanTimer = null;
    if (queryTimer !== null) clearTimeout(queryTimer);
    queryTimer = null;
  }

  async function loadRoots(preferredId = selectedRootId, preferredPath = selectedRelativePath) {
    const revision = ++rootsRequestRevision;
    loadingRoots = true;
    error = loadError = "";
    try {
      const next = await call<DirectoryBrowserRoot[]>("list_directory_browser_roots");
      if (destroyed || revision !== rootsRequestRevision) return;
      roots = next;
      if (phone && next.length > 1 && !selectedRootId && location === null) rootsLevel = true;
      const nextId = next.some(root => root.id === preferredId) ? preferredId : next[0]?.id ?? "";
      if (nextId) await selectLocation({rootId:nextId,relativePath:nextId === preferredId ? preferredPath : ""}, nextId !== preferredId || location === null, "registry");
      else {
        if (scan?.state === "running") void call("cancel_directory_browser_scan", {jobId:scan.jobId}).catch(()=>{});
        const hadLocation = Boolean(selectedRootId);
        const previousSnapshot = getSnapshot();
        snapshotRestoreRevision++; browseRevision++; scanRevision++; clearScanTimer(); selectedRootId="";selectedRelativePath="";page=null;scan=null;
        if (hadLocation) onLocationChange(null, { reason: "registry", previousSnapshot });
      }
    } catch (cause) {
      if (!destroyed && revision === rootsRequestRevision) loadError = String(cause);
    } finally {
      if (!destroyed && revision === rootsRequestRevision) loadingRoots = false;
    }
  }

  async function registerRoot(path: string) {
    const root = await call<DirectoryBrowserRoot>("add_directory_browser_root", { path });
    if (destroyed) return;
    loadError = "";
    roots = [...roots.filter(item => item.id !== root.id), root];
    onRootsChanged();
    await selectLocation({rootId:root.id,relativePath:""}, true, "user");
  }
  async function chooseRoot() {
    if (rootBusy) return;
    rootBusy = true;
    error = "";
    try {
      if (!supports("choose_directory_browser_root")) {
        // Phone: the system picker grants the folder; it becomes a root of this list and is indexed in the background.
        const granted = await grantAndroidMusicFolder(call as never);
        if (!granted || destroyed) return;
        androidImportNote = `Added ${granted.label}`;
        onRootsChanged?.();
        await loadRoots(granted.rootId, "");
        void startScan();
        return;
      }
      const choice = await call<{ path: string } | null>("choose_directory_browser_root");
      if (destroyed || !choice?.path) return;
      await registerRoot(choice.path);
    } catch (cause) {
      error = String(cause);
    } finally {
      rootBusy = false;
    }
  }
  let typedPath = $state("");
  let pathFormOpen = $state(false);
  async function addTypedRoot() {
    const path = typedPath.trim();
    if (rootBusy || !path) return;
    rootBusy = true; error = "";
    try { await registerRoot(path); typedPath = ""; } catch (cause) { error = String(cause); } finally { rootBusy = false; }
  }
  const canPickFolder = $derived(supports("choose_directory_browser_root") || androidFolderPickerAvailable());
  let androidImportNote = $state("");
  const canAddByPath = $derived(!canPickFolder && supports("add_directory_browser_root"));

  // Folders index themselves into the library: a pass starts when a folder is added and when it is opened
  // (a cheap diff), and this line only reports it. There is no import step and no button.
  type FolderIndexStatus = { rootId: string; state: string; total: number; done: number; added: number; failed: number; missing: number };
  let indexStatus = $state<FolderIndexStatus | null>(null);
  let indexRoot = "";
  let indexTimer: ReturnType<typeof setTimeout> | null = null;
  async function pollIndex(rootId: string) {
    if (destroyed || indexRoot !== rootId) return;
    try {
      const result = await call<{ items: FolderIndexStatus[] }>("get_folder_index_status", { rootId });
      if (destroyed || indexRoot !== rootId) return;
      indexStatus = result.items?.[0] ?? null;
      if (indexStatus?.state === "indexing") { indexTimer = setTimeout(() => void pollIndex(rootId), 1500); return; }
      // Rows shown before the pass read their files still say so: load them again, once, now that it ended.
      if (rootId === selectedRootId && scan?.state !== "running" && !loadingPage && page?.files.some((file) => !file.track)) void browseDirectory(selectedRelativePath, false);
    } catch { indexStatus = null; }
  }
  function followIndex(rootId: string) {
    if (indexTimer !== null) clearTimeout(indexTimer);
    indexTimer = null;
    indexRoot = rootId; indexStatus = null;
    if (!rootId || !supports("index_folder")) return;
    void (async () => {
      try { await call("index_folder", { rootId }); } catch { /* a host without the index just shows nothing */ }
      void pollIndex(rootId);
    })();
  }
  $effect(() => { const rootId = selectedRootId; untrack(() => followIndex(rootId)); });
  onDestroy(() => { if (indexTimer !== null) clearTimeout(indexTimer); });

  function clearAvailabilityTimer() { if (availabilityTimer !== null) clearTimeout(availabilityTimer); availabilityTimer = null; }
  function invalidateSortAvailability() {
    availabilityRevision++;
    clearAvailabilityTimer();
    const previous = availabilityJobId; availabilityJobId = "";
    if (previous) void call("cancel_directory_browser_sort_availability", {jobId:previous}).catch(()=>{});
    sortAvailability = null; availabilityState = "idle"; availabilityError = "";
  }
  async function requestSortAvailability(rootId: string, relativePath: string) {
    invalidateSortAvailability();
    const revision = availabilityRevision;
    availabilityState = "pending"; availabilityStartedAt = Date.now();
    try {
      const started = await call<DirectorySortAvailabilityJob>("start_directory_browser_sort_availability", {
        rootId, relativePath, query: boundedQueryText(),
        ...songFilterArgs(),
      });
      if (destroyed || revision !== availabilityRevision || rootId !== selectedRootId || relativePath !== selectedRelativePath) {
        void call("cancel_directory_browser_sort_availability", {jobId:started.jobId}).catch(()=>{}); return;
      }
      availabilityJobId = started.jobId;
      if (started.state === "completed" && started.fields) { sortAvailability=started.fields; availabilityState="ready"; availabilityJobId=""; return; }
      if (started.state === "failed" || started.state === "cancelled") { availabilityState="failed"; availabilityError=started.error || "Sort availability could not be checked. Options remain enabled."; availabilityJobId=""; return; }
      const poll = async () => {
        if (destroyed || revision !== availabilityRevision) return;
        if (Date.now() - availabilityStartedAt > 120_000) {
          availabilityState = "failed"; availabilityError = "Sort availability is taking too long. Options remain enabled.";
          const jobId = availabilityJobId; availabilityJobId = "";
          if (jobId) void call("cancel_directory_browser_sort_availability", {jobId}).catch(()=>{});
          return;
        }
        try {
          const status = await call<DirectorySortAvailabilityJob>("get_directory_browser_sort_availability", {jobId:availabilityJobId});
          if (destroyed || revision !== availabilityRevision) return;
          if (status.state === "completed" && status.fields) { sortAvailability=status.fields; availabilityState="ready"; availabilityJobId=""; return; }
          if (status.state === "failed" || status.state === "cancelled") { availabilityState="failed"; availabilityError=status.error || "Sort availability could not be checked. Options remain enabled."; availabilityJobId=""; return; }
          availabilityTimer=setTimeout(()=>void poll(),150);
        } catch (cause) {
          if (destroyed || revision !== availabilityRevision) return;
          availabilityState="failed"; availabilityError="Sort availability could not be checked. Options remain enabled."; availabilityJobId="";
        }
      };
      availabilityTimer=setTimeout(()=>void poll(),0);
    } catch (cause) {
      if (!destroyed && revision === availabilityRevision) { availabilityState="failed"; availabilityError="Sort availability could not be checked. Options remain enabled."; }
    }
  }
  function isSortFieldAvailable(field: string): boolean {
    if (!sortAvailability || availabilityState !== "ready") return true;
    if (field === "filename" || field === "sourceOrder") return true;
    const index = ["title","artist","album","duration","releaseDate","dateAdded","bpm","key","plays","views"].indexOf(field);
    return index < 0 || sortAvailability[index];
  }
  function sortFieldLabel(field: string, label: string) { return isSortFieldAvailable(field) ? label : `${label} (unavailable)`; }
  const DIRECTORY_SORTS: [string, string][] = [["filename", "Filename"], ["sourceOrder", "Original order"], ["title", "Title"], ["artist", "Artist"], ["album", "Album"], ["duration", "Duration"], ["releaseDate", "Release date"], ["dateAdded", "Date added"], ["bpm", "BPM"], ["key", "Key"], ["plays", "Plays on service"], ["views", "Views"]];
  const filterSpec = $derived(trackListSpec({ id: "directory-tracks", defaultSort: "filename", downloads: true, length: true, release: true,
    sorts: DIRECTORY_SORTS.map(([id, label]) => ({ id, label: id === "filename" || id === "sourceOrder" ? label : sortFieldLabel(id, label), disabled: id !== "filename" && id !== "sourceOrder" && !isSortFieldAvailable(id) })) }));
  const filterView = $derived(fromLegacy(filterSpec, { sort: sortField, dir: sortDirection, availability: downloadAvailability, minDuration: durationMinimum, maxDuration: durationMaximum, releaseFrom, releaseTo }));
  function setFilterView(next: ListFilterState) {
    const vars = toLegacy(next);
    const sorted = vars.sort !== sortField || vars.dir !== sortDirection;
    const lengthChanged = vars.minDuration !== durationMinimum || vars.maxDuration !== durationMaximum;
    const releaseChanged = vars.releaseFrom !== releaseFrom || vars.releaseTo !== releaseTo;
    sortField = vars.sort as typeof sortField; sortDirection = vars.dir; downloadAvailability = vars.availability; durationMinimum = vars.minDuration; durationMaximum = vars.maxDuration;
    releaseFrom = vars.releaseFrom; releaseTo = vars.releaseTo;
    if (releaseChanged) refreshResults();
    else if (lengthChanged) filterChanged();
    else if (sorted) refreshResults();
  }

  /** The folder has no audio files at all, so there is nothing its track filter could find. Known only from an unfiltered page. */
  let folderHasNoFiles = $state(false);

  async function browseDirectory(relativePath: string, append = false, restoreRevision?: number) {
    if (restoreRevision === undefined) snapshotRestoreRevision++;
    else if (restoreRevision !== snapshotRestoreRevision) return;
    const rootId = selectedRootId;
    if (!rootId || (append && loadingMore)) return;
    if (!append) invalidateSortAvailability();
    const revision = ++browseRevision;
    if (append) loadingMore = true;
    else {
      loadingMore = false;
      loadingPage = true;
      error = "";
      page = null;
    }
    const offset = append ? (page?.files.length ?? 0) : 0;
    const filtered = hasSongFilter;
    try {
      const next = await call<DirectoryBrowsePage>("browse_directory_browser", {
        rootId, relativePath, offset, limit: PAGE_SIZE,
        query: boundedQueryText(), sortField, sortDirection,
        ...songFilterArgs(),
      });
      if (destroyed || revision !== browseRevision || rootId !== selectedRootId || relativePath !== selectedRelativePath) return;
      if (next.rootId !== rootId || next.relativePath !== relativePath || next.offset !== offset) {
        throw new Error("The directory response did not match the current location.");
      }
      page = append && page
        ? { ...next, files: [...page.files, ...next.files], sortAvailability: page.sortAvailability ?? next.sortAvailability }
        : next;
      if (!append) {
        folderHasNoFiles = !filtered && next.total === 0;
        if (next.sortAvailability) { sortAvailability=next.sortAvailability; availabilityState="ready"; }
        else if (supports("start_directory_browser_sort_availability")) void requestSortAvailability(rootId, relativePath);
      }
    } catch (cause) {
      if (!destroyed && revision === browseRevision) error = String(cause);
    } finally {
      if (!destroyed && revision === browseRevision) {
        loadingPage = false;
        loadingMore = false;
      }
    }
  }

  async function startScan() {
    if (!selectedRootId || scan?.state === "running") return;
    const revision = ++scanRevision;
    scanError = "";
    try {
      const job = await call<DirectoryScanJob>("start_directory_browser_scan", { rootId: selectedRootId });
      if (destroyed || revision !== scanRevision) return;
      scan = job;
      if (job.state === "running") void pollScan(job.jobId, revision);
      else await finishScan(job);
    } catch (cause) {
      if (!destroyed && revision === scanRevision) scanError = String(cause);
    }
  }

  async function pollScan(jobId: string, revision: number) {
    while (!destroyed && revision === scanRevision) {
      try {
        const next = await call<DirectoryScanJob>("get_directory_browser_scan", { jobId });
        if (destroyed || revision !== scanRevision || next.jobId !== jobId) return;
        scan = next;
        if (next.state !== "running") {
          await finishScan(next);
          return;
        }
      } catch (cause) {
        if (revision === scanRevision) scanError = String(cause);
        return;
      }
      await new Promise<void>(resolve => { scanTimer = setTimeout(resolve, 500); });
      scanTimer = null;
    }
  }

  async function finishScan(status: DirectoryScanJob) {
    clearScanTimer();
    if (status.state === "completed") {
      scanError = status.failed > 0
        ? `Scan completed with errors: ${status.indexed.toLocaleString()} indexed, ${status.failed.toLocaleString()} failed.`
        : "";
      await browseDirectory(selectedRelativePath, false);
    } else if (status.state === "failed") {
      scanError = status.error || `Scan failed: ${status.indexed.toLocaleString()} indexed, ${status.failed.toLocaleString()} failed.`;
    } else if (status.state === "cancelled") {
      scanError = "Directory scan canceled. Any files already indexed remain available.";
      await browseDirectory(selectedRelativePath, false);
    }
  }

  async function cancelScan() {
    const jobId = scan?.jobId;
    if (!jobId || scan?.state !== "running") return;
    try {
      // Cancellation is cooperative. Keep polling until the worker reports a terminal state.
      const status = await call<DirectoryScanJob>("cancel_directory_browser_scan", { jobId });
      if (status.jobId !== jobId || scan?.jobId !== jobId) return;
      scan = status;
      if (status.state !== "running") {
        scanRevision++;
        await finishScan(status);
      }
    } catch (cause) {
      scanError = String(cause);
    }
  }

  async function selectLocation(next: Location, emit = false, reason: "user" | "registry" = "user") {
    if (next.rootId !== selectedRootId || next.relativePath !== selectedRelativePath) subfolderNameQuery = "";
    if (next.rootId === selectedRootId && next.relativePath === selectedRelativePath && (page || loadingPage)) return;
    const revision = ++locationRevision;
    const changingRoot = next.rootId !== selectedRootId;
    const previousJob = changingRoot && scan?.state === "running" ? scan.jobId : null;
    snapshotRestoreRevision++; browseRevision++; loadingPage = false; loadingMore = false;
    if (changingRoot) {
      scanRevision++; clearScanTimer(); scan=null;
      scanError=previousJob ? "Scan cancellation requested because you changed folders. Indexed files remain available." : "";
    }
    if (emit) onLocationChange({...next}, { reason, previousSnapshot: getSnapshot() });
    selectedRootId=next.rootId;selectedRelativePath=next.relativePath;page=null;
    if (previousJob) try { await call("cancel_directory_browser_scan", {jobId:previousJob}); } catch { /* the new folder remains usable */ }
    if (destroyed || revision !== locationRevision) return;
    await browseDirectory(next.relativePath, false);
  }

  function formatScanProgress(job: DirectoryScanJob) {
    const done = job.completed.toLocaleString();
    const total = job.total == null ? "" : ` of ${job.total.toLocaleString()}`;
    return `Scanning files: ${done}${total} checked · ${job.indexed.toLocaleString()} indexed · ${job.failed.toLocaleString()} failed`;
  }

  type PlayFolderView = { view: "folder"; startTrackId: string; [key: string]: unknown };
  /** The folder as the host lists it (same arguments as the page request), so Play all queues every file, not just the loaded pages. */
  function folderPlayView(): PlayFolderView {
    return {
      view: "folder", startTrackId: "", rootId: selectedRootId, relativePath: selectedRelativePath,
      query: boundedQueryText(), sortField, sortDirection,
      ...songFilterArgs(),
    };
  }
  function playOccurrence(track: Track, _list: Track[], index: number) {
    const occurrence = indexedOccurrences[index];
    if (occurrence) onPlayFile(occurrence.file, occurrence.track);
  }
  /** A granted Android folder has no host path (`path` is ""): its files are told apart by their relative path. */
  function occurrenceKey(file: DirectoryAudioFile) { return file.path || file.relativePath || file.name; }
  const folderTracks = $derived(indexedOccurrences.map(row => row.track));
  function menuAction(run: () => void) { folderMenuOpen = false; run(); }
  /** Up one folder; from a root's top level go to the roots list when there are several. */
  async function goUp() {
    folderMenuOpen = false;
    const crumbs = page?.breadcrumbs ?? [];
    if (selectedRelativePath !== "") await selectLocation({ rootId: selectedRootId, relativePath: crumbs.length > 1 ? crumbs[crumbs.length - 2].relativePath : "" }, true);
    else if (roots.length > 1) rootsLevel = true;
  }
  function scrollEnd(node: HTMLElement, _key: unknown) {
    const toEnd = () => { node.scrollLeft = node.scrollWidth; };
    toEnd();
    return { update() { void tick().then(toEnd); } };
  }

  $effect(() => {
    void rootRegistryRevision;
    const target = location ? {rootId:location.rootId,relativePath:location.relativePath} : null;
    untrack(() => { void loadRoots(target?.rootId ?? selectedRootId, target?.relativePath ?? selectedRelativePath); });
  });
  onDestroy(() => {
    destroyed = true;
    browseRevision++;
    scanRevision++;
    clearScanTimer();
    const summaryJob = availabilityJobId; availabilityJobId = ""; availabilityRevision++; clearAvailabilityTimer();
    if (summaryJob) void call("cancel_directory_browser_sort_availability", {jobId:summaryJob}).catch(()=>{});
    if (scan?.state === "running") void call("cancel_directory_browser_scan", { jobId: scan.jobId }).catch(() => {});
  });
</script>

{#snippet folderArt()}<span class="folder-glyph"><MenuIcon name="folder" /></span>{/snippet}
{#snippet rootList()}
  <div class="phone-folder-scroll" aria-label="Music folders">
    <ListHeader bind:value={rootNameQuery} ariaLabel="Filter music folders" listName="music folders" resultCount={visibleRoots.length} totalCount={roots.length} noun="folder" />
    {#each visibleRoots as { root, label } (root.id)}
      <ListRow class="phone-folder-row" art={folderArt} title={label} meta="›" onclick={() => { rootsLevel = false; void selectLocation({ rootId: root.id, relativePath: "" }, true); }} />
    {/each}
    {#if !visibleRoots.length}<p class="directory-empty">No music folders match this search.</p>{/if}
  </div>
{/snippet}
{#snippet phoneBar()}
  {#if rootsLevel || selectedRoot}
    {@const crumbs = rootsLevel ? [] : (page?.breadcrumbs ?? [{ name: selectedRoot?.name ?? "", relativePath: "" }])}
    <div class="phone-folder-bar">
      <button type="button" class="phone-folder-up" aria-label="Up one folder" disabled={rootsLevel || (selectedRelativePath === "" && roots.length < 2)} onclick={() => void goUp()}>↑</button>
      <nav class="phone-folder-path" aria-label="Folder path" use:scrollEnd={crumbs.length}>
        {#if roots.length > 1}{#if rootsLevel}<span aria-current="location" class="sr-only">Folders</span>{:else}<button type="button" onclick={() => { rootsLevel = true; folderMenuOpen = false; }}>Folders</button><span aria-hidden="true">/</span>{/if}{/if}
        {#each crumbs as crumb, index (crumb.relativePath)}
          {#if index === crumbs.length - 1}<span aria-current="location">{crumb.name}</span>
          {:else}<button type="button" onclick={() => void selectLocation({ rootId: selectedRootId, relativePath: crumb.relativePath }, true)}>{crumb.name}</button><span aria-hidden="true">/</span>{/if}
        {/each}
      </nav>
      <div class="phone-folder-menu-wrap">
        <button type="button" class="phone-folder-more" aria-label="Folder actions" aria-haspopup="menu" aria-expanded={folderMenuOpen} onclick={() => folderMenuOpen = !folderMenuOpen}><MenuIcon name="more" /></button>
        {#if folderMenuOpen}
          <PhoneSheet label="Folder actions" title="Folder actions" onClose={() => folderMenuOpen = false}>
            <div class="sheet-group">
            <button type="button" class="sheet-row" disabled={!folderTracks.length || rootsLevel} onclick={() => menuAction(() => onPlayAll?.(folderTracks, false, folderPlayView()))}>Play all</button>
            <button type="button" class="sheet-row" disabled={!folderTracks.length || rootsLevel} onclick={() => menuAction(() => onPlayAll?.(folderTracks, true, folderPlayView()))}>Shuffle</button>
            <button type="button" class="sheet-row" disabled={!folderTracks.length || rootsLevel} onclick={() => menuAction(() => onQueueAll?.(folderTracks))}>Add to queue</button>
            {#if supports("start_directory_browser_scan")}<button type="button" class="sheet-row" disabled={rootsLevel || scan?.state === "running" || loadingPage} onclick={() => menuAction(() => void startScan())}>{scan?.state === "running" ? "Scanning…" : "Scan folder"}</button>{/if}
            <button type="button" class="sheet-row" disabled={rootsLevel} onclick={() => menuAction(() => { phoneToolsOpen = !phoneToolsOpen; })}>{phoneToolsOpen ? "Hide filter and sort" : "Filter and sort…"}</button>
            {#if canPickFolder}<button type="button" class="sheet-row" disabled={rootBusy} onclick={() => menuAction(() => void chooseRoot())}>Add folder…</button>{/if}
            {#if canAddByPath}<button type="button" class="sheet-row" onclick={() => menuAction(() => { pathFormOpen = !pathFormOpen; })}>Add folder by path…</button>{/if}
          </div>
          </PhoneSheet>
        {/if}
      </div>
    </div>
  {/if}
{/snippet}
{#snippet phoneBody()}
  <div class="phone-folder-scroll">
    {#if page?.directories.length && folderHasNoFiles}{@render subfolderSearch()}{/if}
    {#each visibleSubfolders as dir (dir.relativePath)}
      <ListRow class="phone-folder-row" art={folderArt} title={dir.name} meta="›" onclick={() => void selectLocation({ rootId: selectedRootId, relativePath: dir.relativePath }, true)} />
    {/each}
    {#if orderedRows.length}<div class="directory-list-scroll"><TrackList presentation="playlist" virtualizationThreshold={100000} tracks={indexedOccurrences.map(row => row.track)} {orderedRows} selectionContext={`directory:${selectedRootId}:${selectedRelativePath}`} selectionKeys={indexedOccurrences.map(row => occurrenceKey(row.file))} selectionTracks={indexedOccurrences.map(row => row.track)} selectionTrackKeys={indexedOccurrences.map(row => occurrenceKey(row.file))} listLabel="Audio files" onPlay={playOccurrence} {onDownload} {onFavorite} {onQueue} {onNext} {onPlaylist} {onArtist} onAlbum={onTrackAlbum} {onInfo} {onContext} onAddSelectedToPlaylist={indexedOccurrences.length ? onAddSelectedToPlaylist : undefined} {playingTrack} {bufferingTrack} {playingTrackId} {bufferingTrackId} {paused} trackTitle={(track, index) => indexedOccurrences[index]?.file.name ?? track.title} meta={directoryFileDetail} /></div>{/if}
    {#if !displayedFiles.length && (hasSongFilter || !page?.directories.length)}<p class="directory-empty">{hasSongFilter ? "No audio files match these filters." : "This folder is empty."}</p>{/if}
    {#if page && page.files.length < page.total}<div class="directory-load-more"><button type="button" disabled={loadingMore} onclick={() => void browseDirectory(page!.relativePath, true)}>{loadingMore ? "Loading…" : `Load more files (${page.total - page.files.length})`}</button></div>{/if}
  </div>
{/snippet}
{#snippet subfolderSearch()}
  <ListHeader bind:value={subfolderNameQuery} ariaLabel="Filter subfolders" listName="subfolders" />
  {#if !visibleSubfolders.length}<p class="directory-empty">No subfolders match this search.</p>{/if}
{/snippet}
<svelte:window onpointerdown={event => { if (folderMenuOpen && !(event.target as Element | null)?.closest?.(".phone-folder-menu")) folderMenuOpen = false; }} />
<section class="directory-browser" class:phone aria-label="Music folders">
  {#if phone}{@render phoneBar()}{/if}
  {#if phone && pathFormOpen && canAddByPath}<form class="directory-add-path phone-add-path" onsubmit={(event) => { event.preventDefault(); void addTypedRoot().then(() => { if (!error) pathFormOpen = false; }); }}>
    <input aria-label="Folder path on this device" placeholder="/storage/emulated/0/Music" bind:value={typedPath} />
    <button type="submit" class="primary" disabled={rootBusy || !typedPath.trim()}>Add</button>
  </form>{/if}
  {#if selectedRoot && !phone}<div class="directory-toolbar">
    {#if isPhone() && roots.length > 1}
      <select aria-label="Folder root" value={selectedRootId} onchange={event => void selectLocation({ rootId: event.currentTarget.value, relativePath: "" }, true)}>
        {#each roots as root, index (root.id)}
          {@const duplicate = roots.some(other => other.id !== root.id && other.name === root.name)}
          <option value={root.id}>{duplicate ? root.displayPath || root.path || `${root.name} (${index + 1})` : root.name}</option>
        {/each}
      </select>
    {/if}
    <nav class="directory-breadcrumbs" aria-label="Folder path">
      <span class="directory-path-label">Folder</span>
      {#each page?.breadcrumbs ?? [{ name: selectedRoot.name, relativePath: "" }] as crumb, index (crumb.relativePath)}
        {#if index === (page?.breadcrumbs.length ?? 1) - 1}<span aria-current="location">{crumb.name}</span>
        {:else}<button type="button" onclick={() => void selectLocation({rootId:selectedRootId,relativePath:crumb.relativePath},true)}>{crumb.name}</button><span aria-hidden="true">/</span>{/if}
      {/each}
    </nav>
    {#if canPickFolder}<button type="button" disabled={rootBusy} onclick={() => void chooseRoot()}>Add folder…</button>{/if}
    {#if canAddByPath}<details class="directory-add-path-details"><summary>Add by path</summary><form class="directory-add-path" onsubmit={(event) => { event.preventDefault(); void addTypedRoot(); }}>
      <input aria-label="Folder path on this device" placeholder="/path/to/music" bind:value={typedPath} />
      <button type="submit" class="primary" disabled={rootBusy || !typedPath.trim()}>Add</button>
    </form></details>{/if}
    {#if supports("start_directory_browser_scan")}
      <button type="button" disabled={scan?.state === "running" || loadingPage} onclick={() => void startScan()}>{scan?.state === "running" ? "Scanning…" : "Scan folder"}</button>
    {/if}
  </div>{/if}
  {#if indexStatus?.state === "indexing" && indexStatus.total > 0}<p class="directory-scan-note directory-index-status" role="status">Indexing {indexStatus.done} of {indexStatus.total}…</p>{:else if indexStatus && indexStatus.state !== "indexing" && indexStatus.failed > 0}<p class="directory-scan-note directory-index-status" role="status">{indexStatus.failed} {indexStatus.failed === 1 ? "file" : "files"} in this folder could not be read.</p>{/if}

  {#if error || loadError}<PageError message={error || loadError} onRetry={() => void loadRoots()} />{/if}
  {#if scan?.state === "running"}<div class="directory-scan-status" role="status"><span>{formatScanProgress(scan)}</span><button type="button" onclick={() => void cancelScan()}>Cancel scan</button></div>{/if}
  {#if scanError}<p class="directory-scan-note" role={scan?.state === "failed" ? "alert" : "status"}>{scanError}</p>{/if}

  {#if phone && rootsLevel}{@render rootList()}
  {:else if selectedRoot}
    <!-- A phone has Play all and Shuffle in the folder's ••• menu. -->
    {#if !phone && page && !loadingPage && folderTracks.length && onPlayAll}<CollectionActions class="directory-collection-actions" name={page.breadcrumbs?.[page.breadcrumbs.length - 1]?.name ?? selectedRoot.name} playTitle="Play all files in this folder" onPlay={() => onPlayAll?.(folderTracks, false, folderPlayView())} onShuffle={() => onPlayAll?.(folderTracks, true, folderPlayView())} />{/if}
    <!-- The file and subfolder panes scroll separately below this row. Docking it on either scroll shifts both panes. -->
    {#if !folderHasNoFiles}<ListHeader bind:value={query} ariaLabel="Filter directory tracks" listName="this folder" resultCount={displayedFiles.length} totalCount={page ? Math.max(page.total, displayedFiles.length) : undefined} noun="track" oninput={filterChanged} spec={filterSpec} bind:filter={() => filterView, setFilterView} />{/if}
    <ListStatusLine spec={filterSpec} filter={filterView} shown={0} onReset={setFilterView} hideCount />
    {#if availabilityState === "pending"}<p class="directory-sort-availability" role="status">Checking sort fields across this folder…</p>{:else if availabilityError}<p class="directory-sort-availability" role="status">{availabilityError}</p>{/if}
    {#if loadingPage}<p class="directory-loading" role="status">Loading folder…</p>
    {:else if page}
      {#if phone}{@render phoneBody()}{:else}
      {#if page.directories.length}<nav class="directory-subfolders" class:alone={!orderedRows.length} aria-label="Folders">
        {@render subfolderSearch()}
        {#each visibleSubfolders as dir (dir.relativePath)}
          <ListRow class="directory-subfolder-row" art={folderArt} title={dir.name} meta="›" onclick={() => void selectLocation({ rootId: selectedRootId, relativePath: dir.relativePath }, true)} />
        {/each}
      </nav>{/if}
      {#if orderedRows.length}<div class="directory-list-scroll" class:virtualized={orderedRows.length > 40} style:flex="1 1 0" style:min-height="0" style:overflow-y={orderedRows.length > 40 ? "hidden" : "auto"}><TrackList presentation="playlist" virtualizationThreshold={40} tracks={indexedOccurrences.map(row => row.track)} {orderedRows} selectionContext={`directory:${selectedRootId}:${selectedRelativePath}`} selectionKeys={indexedOccurrences.map(row => occurrenceKey(row.file))} selectionTracks={indexedOccurrences.map(row => row.track)} selectionTrackKeys={indexedOccurrences.map(row => occurrenceKey(row.file))} listLabel="Audio files" onPlay={playOccurrence} {onDownload} {onFavorite} {onQueue} {onNext} {onPlaylist} {onArtist} onAlbum={onTrackAlbum} {onInfo} {onContext} onAddSelectedToPlaylist={indexedOccurrences.length ? onAddSelectedToPlaylist : undefined} {playingTrack} {bufferingTrack} {playingTrackId} {bufferingTrackId} {paused} trackTitle={(track, index) => indexedOccurrences[index]?.file.name ?? track.title} meta={directoryFileDetail} /></div>{/if}
      {#if !displayedFiles.length && !page.directories.length}<p class="directory-empty">{hasSongFilter ? "No audio files match these filters." : "This folder is empty."}</p>{:else if !displayedFiles.length}<p class="directory-empty">{hasSongFilter ? "No audio files here match these filters." : "No audio files directly in this folder."}</p>{/if}
      {#if page.files.length < page.total}<div class="directory-load-more"><button type="button" disabled={loadingMore} onclick={() => void browseDirectory(page!.relativePath, true)}>{loadingMore ? "Loading…" : `Load more files (${page.total - page.files.length} remaining)`}</button></div>{/if}
      {/if}
    {:else if !error}<p class="directory-empty">Choose a folder to browse.</p>{/if}
  {:else if loadingRoots}<p class="directory-loading" role="status">Loading folders…</p>
  {:else if !loadError}<div class="directory-empty-state"><p>No folders registered yet.</p>
    {#if canPickFolder}
      <button type="button" disabled={rootBusy} onclick={() => void chooseRoot()}>Add a folder to browse</button>
    {/if}
    {#if androidImportNote}<p role="status">{androidImportNote}</p>{/if}
    {#if canAddByPath}
      <form class="directory-add-path" onsubmit={(event) => { event.preventDefault(); void addTypedRoot(); }}>
        <input aria-label="Folder path on this device" placeholder="/path/to/music" bind:value={typedPath} />
        <button type="submit" class="primary" disabled={rootBusy || !typedPath.trim()}>Add folder</button>
      </form>
    {/if}
    {#if !canPickFolder && !canAddByPath}
      <p>Register a folder in the Burrata desktop app on the host to browse it here.</p>
    {/if}
  </div>{/if}
</section>

<style>
  :global(.app-shell > main > div[aria-hidden="false"]:has(> .directory-browser)) { flex:1 1 0; min-height:0; display:flex; overflow:hidden; }
  .directory-browser { container:folder-pane / inline-size; min-width:0; min-height:0; flex:1 1 auto; display:flex; flex-direction:column; gap:6px; padding:8px 10px; }
  /* The same side inset as other phone lists, so the filter pills do not run into the screen edges or each other. */
  .directory-browser.phone { padding:0 8px; gap:4px; }
  .phone-folder-bar { display:flex; align-items:center; gap:2px; padding:2px 4px; border-bottom:1px solid var(--border, rgba(255,255,255,.08)); flex:none; }
  .phone-folder-bar button { min-width:44px; min-height:44px; }
  .phone-folder-path { flex:1 1 0; min-width:0; display:flex; align-items:center; gap:6px; overflow-x:auto; white-space:nowrap; scrollbar-width:none; font-size:.92rem; }
  .phone-folder-path::-webkit-scrollbar { display:none; }
  .phone-folder-path button { flex:none; border:0; background:transparent; color:var(--accent); min-width:0; padding:0 4px; }
  .phone-folder-path [aria-current] { flex:none; font-weight:650; }
  .phone-folder-menu-wrap { position:relative; flex:none; }
  .phone-folder-scroll { flex:1 1 0; min-height:0; overflow-y:auto; overscroll-behavior:contain; }
  .phone-folder-name { flex:1 1 0; min-width:0; overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }
  .phone-folder-chevron { color:var(--muted); font-size:1.4rem; }
  .directory-browser.phone :global(.playlist-selection-actions:has(> .start-selection)) { display:none; }
  .directory-browser.phone .directory-view-tools { padding:6px 8px; }
  .directory-list-scroll { display:flex; flex-direction:column; min-width:0; overscroll-behavior:contain; }
  .directory-list-scroll :global(.track-list-viewport) { flex:1 1 0; min-height:0; max-height:none; overflow:visible; }
  /* A phone scrolls the whole folder, so the list keeps its own height and "Load more" stays below it. */
  .phone-folder-scroll .directory-list-scroll :global(.track-list-viewport) { flex:none; }
  .directory-list-scroll.virtualized :global(.track-list-viewport.virtualized) { overflow:auto; }
  .directory-toolbar { display:flex; align-items:center; gap:6px; flex-wrap:wrap; }
  .directory-toolbar select { max-width:100%; min-height:44px; }
  .directory-toolbar button,.directory-load-more button,.directory-empty-state button { min-height:34px; }
  .directory-breadcrumbs { flex:1;min-width:0;display:flex; align-items:center; gap:7px; flex-wrap:wrap; min-height:34px; font-size:.9rem; }
  .directory-path-label { color:var(--muted);font-size:12px; }
  .directory-breadcrumbs button { border:0; background:transparent; padding:2px; color:var(--accent); cursor:pointer; }
  .directory-breadcrumbs [aria-current] { font-weight:650; }
  .directory-view-tools { display:flex; align-items:center; gap:6px; flex-wrap:wrap; min-width:0; }
  .directory-view-tools > input { flex:1 1 220px; min-width:160px; max-width:340px; width:auto; }
  .directory-view-tools > input,.directory-view-tools select,.directory-sort-controls > button { box-sizing:border-box; height:34px; min-height:34px; padding:6px 8px; font-size:12px; }
  .directory-sort-controls > label { display:flex; flex-direction:row; align-items:center; gap:5px; margin:0; color:var(--muted); font-size:.8rem; white-space:nowrap; }
  .directory-sort-controls > label select { min-width:132px; padding:0 8px; line-height:normal; overflow:visible; }
  .directory-sort-controls > button { white-space:nowrap; }
  .directory-sort-controls { display:flex; align-items:center; gap:6px; flex-wrap:wrap; max-width:100%; }
  .directory-browser :global(.playlist-selection-actions) { box-sizing:border-box; min-height:34px; padding:0 0 6px; margin:0; border-bottom:0; }
  .directory-browser :global(.playlist-selection-actions button) { box-sizing:border-box; height:34px; min-height:34px; padding:6px 8px; font-size:12px; }
  .directory-load-more { display:flex; justify-content:center; padding:8px; }
  .directory-subfolders { display:flex; flex-direction:column; flex:0 0 auto; max-height:40%; overflow-y:auto; border-bottom:1px solid var(--line, rgba(255,255,255,.1)); }
  /* No file list below: the folders use the free height. */
  .directory-subfolders.alone { flex:0 1 auto; min-height:0; max-height:none; }
  .directory-empty,.directory-empty-state,.directory-loading,.directory-error,.directory-scan-note { margin:4px 0; color:var(--muted); }
  .directory-empty-state { display:flex; flex-direction:column; align-items:center; justify-content:center; gap:12px; padding:28px 12px; text-align:center; }
  .directory-add-path { display:flex; flex-wrap:wrap; align-items:center; justify-content:center; gap:8px; max-width:100%; }
  .phone-add-path { padding:8px 12px; justify-content:flex-start; }
  .directory-add-path-details summary { cursor:pointer; min-height:34px; display:inline-flex; align-items:center; }
  .directory-add-path input { flex:1 1 200px; min-width:0; min-height:34px; }
  .phone .directory-scan-note,.phone .directory-error,.phone .directory-scan-status { padding:4px 12px; }
  .directory-error { color:var(--danger); }.directory-scan-note { color:var(--muted); }
  .directory-scan-status { display:flex; justify-content:space-between; align-items:center; gap:10px; padding:8px 10px; background:var(--raised); border-radius:var(--preset-corner, 6px); font-size:.85rem; }
  @container folder-pane (max-width:600px) {
  }
  @media(max-width:600px) { .directory-browser { padding:8px; }.directory-toolbar { align-items:center; }.directory-view-tools > input { flex:1 1 100%; min-width:0; max-width:none; } }
  .folder-glyph { display: grid; place-items: center; color: var(--muted); }
</style>
