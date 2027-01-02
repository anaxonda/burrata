<script lang="ts">
  import { autoPage } from "./lib/auto-page";
  import ChapterLink from "./ChapterLink.svelte";
  import { chapterOrigin } from "./lib/chapter-origin";
  import PageError from "./PageError.svelte";
  import EmptyState from "./EmptyState.svelte";
  import MenuIcon from "./MenuIcon.svelte";
  // The Downloads page: a normal track list. Every row is a track with its download status. Search, filters and
  // sort live in the shared ListHeader; multi-select uses the shared SelectionBar. The list reads `download_jobs`
  // (the same tool the web and phone clients use), so what it shows is what the host recorded.
  import { onDestroy, untrack } from "svelte";
  import { call } from "./lib/api";
  import ListCount from "./ListCount.svelte";
  import { confirmDialog } from "./lib/confirm.svelte";
  import ListStatusLine from "./ListStatusLine.svelte";
  import { countLabel, loadState, type ListFilterSpec } from "./lib/list-filters";
  import ListHeader from "./ListHeader.svelte";
  import ListRow, { type RowMenuPoint } from "./ListRow.svelte";
  import SelectionBar from "./SelectionBar.svelte";
  import ActionSheet from "./ActionSheet.svelte";
  import { buildActionGroups } from "./lib/track-actions";
  import type { MenuAnchorRect } from "./lib/menu-geometry";
  import { isPhone } from "./lib/phone.svelte";
  import type { MenuIconName } from "./lib/menu-icon";
  import type { ActionGroup } from "./lib/track-actions";
  import { downloadSourceLabel, downloadTitle, providerLabel } from "./lib/download-display";
  import { DATE_MS, STATUS_FILTERS, canCancel, canRetry, importFailed, jobAlbum, removable, rowStatus, serverNote, type StatusFilter } from "./lib/download-list";
  import type { DownloadJob } from "./lib/types";

  let { refreshKey = 0, canShowFile = false, onShowFile, onFindSource, onSavedSearches, onDownloadedTracks, playlistTracks }: {
    /** Changes whenever the host reports download progress; the list reloads (debounced). */
    refreshKey?: unknown;
    canShowFile?: boolean;
    onShowFile?: (jobId: string) => void;
    onFindSource?: (job: DownloadJob) => void;
    /** Opens the saved Soulseek searches; offered only when Soulseek is set up. */
    onSavedSearches?: () => void;
    /** Phone: opens the saved-tracks playlist from this page's ⋯ menu. */
    onDownloadedTracks?: () => void;
    /** Tracks in the Downloads playlist. The sidebar shows it, while this page lists download records, so say both. */
    playlistTracks?: number;
  } = $props();

  const PAGE = 100;
  let items = $state.raw<DownloadJob[]>([]);
  let total = $state(0);
  let query = $state("");
  let filterState = $state(loadState({ id: "downloads", sorts: [{ id: "recent" }, { id: "title" }, { id: "artist" }], defaultSort: "recent", defaultDir: "desc" }));
  const status = $derived((filterState.extras.status || "all") as StatusFilter);
  const filters = $derived({ query, source: filterState.extras.source ?? "", artist: filterState.extras.artist ?? "", album: filterState.extras.album ?? "", format: filterState.extras.format ?? "", date: (filterState.extras.date || "any") as "any" | "day" | "week" | "month" });
  let selected = $state.raw(new Set<string>());
  let selecting = $state(false);
  let message = $state(""), failure = $state(""), loading = $state(false), loadedOnce = $state(false);
  let timer: ReturnType<typeof setTimeout> | undefined;

  interface Operation { operationId: string; kind: string; name: string; state: string; counts: { requested?: number; completed?: number; jobFailed?: number; failed?: number } }
  interface Facets { sources: string[]; artists: string[]; albums: string[]; formats: string[] }
  let facets = $state<Facets>({ sources: [], artists: [], albums: [], formats: [] });
  let operations = $state.raw<Map<string, Operation>>(new Map());
  let open = $state.raw(new Set<string>());
  let members = $state.raw(new Map<string, DownloadJob[]>());

  /** Everything the host filters on: all downloads, not the loaded page. */
  function hostArgs(): Record<string, unknown> {
    const args: Record<string, unknown> = {};
    if (status !== "all") args.status = status;
    if (filters.source) args.source = filters.source;
    if (filters.artist) args.artist = filters.artist;
    if (filters.album) args.album = filters.album;
    if (filters.format) args.format = filters.format;
    if (filters.query.trim()) args.query = filters.query.trim();
    if (filters.date !== "any") args.since = new Date(Date.now() - DATE_MS[filters.date]).toISOString();
    return args;
  }

  async function load(more = false) {
    loading = true;
    try {
      const args = { ...hostArgs(), limit: PAGE, offset: more ? items.length : 0 };
      const page = await call<{ items: DownloadJob[]; total: number; facets?: Facets }>("download_jobs", args);
      items = more ? [...items, ...page.items] : page.items;
      total = page.total;
      if (page.facets) facets = page.facets;
      failure = "";
      loadedOnce = true;
      void loadOperations();
    } catch (error) {
      failure = error instanceof Error ? error.message : String(error);
    } finally {
      loading = false;
    }
  }
  async function loadOperations() {
    try {
      const list = await call<{ items: Operation[] }>("list_download_operations", {});
      operations = new Map(list.items.filter(op => op.kind !== "track").map(op => [op.operationId, op]));
    } catch { /* the rows still show without their groups */ }
  }
  const operationOf = (job: DownloadJob) => {
    const id = (job.track.provenance as Record<string, unknown> | undefined)?.downloadOperationId;
    return typeof id === "string" && operations.has(id) ? id : "";
  };
  async function expand(id: string) {
    const next = new Set(open);
    if (next.has(id)) { next.delete(id); open = next; return; }
    next.add(id); open = next;
    try {
      const page = await call<{ items: DownloadJob[] }>("download_jobs", { operationId: id, limit: 100 });
      members = new Map(members).set(id, page.items);
    } catch (error) { failure = error instanceof Error ? error.message : String(error); }
  }
  // A change to status or to any filter asks the host again (the text query is debounced).
  let askKey = "";
  $effect(() => {
    const key = JSON.stringify(hostArgs());
    if (key === askKey) return;
    const first = askKey === "";
    askKey = key;
    clearTimeout(askTimer);
    if (first) { untrack(() => void load()); return; }
    askTimer = setTimeout(() => void untrack(() => load()), 250);
  });
  let askTimer: ReturnType<typeof setTimeout> | undefined;
  $effect(() => {
    refreshKey;
    clearTimeout(timer);
    timer = setTimeout(() => void untrack(() => { void load(); for (const id of open) void call<{ items: DownloadJob[] }>("download_jobs", { operationId: id, limit: 100 }).then(page => { members = new Map(members).set(id, page.items); }).catch(() => {}); }), 300);
  });
  onDestroy(() => { clearTimeout(timer); clearTimeout(askTimer); });

  const SORTS: Record<string, (a: DownloadJob, b: DownloadJob) => number> = { recent: (a, b) => a.createdAt.localeCompare(b.createdAt), title: (a, b) => downloadTitle(a).localeCompare(downloadTitle(b)), artist: (a, b) => a.track.artist.localeCompare(b.track.artist) };
  type Entry = { kind: "job"; job: DownloadJob } | { kind: "group"; id: string; op: Operation; jobs: DownloadJob[] };
  const sorted = $derived([...items].sort((a, b) => (filterState.dir === "desc" ? -1 : 1) * (SORTS[filterState.sort] ?? SORTS.recent)(a, b)));
  const rows = $derived(sorted);
  /** One entry per job, except an album or playlist operation, which is one group at its first job's place. */
  const entries = $derived.by(() => {
    const out: Entry[] = [];
    const seen = new Map<string, Extract<Entry, { kind: "group" }>>();
    for (const job of sorted) {
      const id = operationOf(job);
      if (!id) { out.push({ kind: "job", job }); continue; }
      let group = seen.get(id);
      if (!group) { group = { kind: "group", id, op: operations.get(id)!, jobs: [] }; seen.set(id, group); out.push(group); }
      group.jobs.push(job);
    }
    return out;
  });
  const artists = $derived(facets.artists), albums = $derived(facets.albums), formats = $derived(facets.formats);
  const chosen = $derived(rows.filter(job => selected.has(job.id)));
  const pick = (list: readonly string[], none: string) => [{ id: "", label: none }, ...list.map(value => ({ id: value, label: value }))];
  const filterSpec: ListFilterSpec = $derived({
    id: "downloads", sorts: [{ id: "recent", label: "Recently added" }, { id: "title" }, { id: "artist" }], defaultSort: "recent", defaultDir: "desc",
    extras: [
      { id: "status", label: "Status", section: "show", none: "all", choices: STATUS_FILTERS.map(option => ({ id: option.id, label: option.label })) },
      { id: "date", label: "Date", section: "show", none: "any", choices: [{ id: "any", label: "Any time" }, { id: "day", label: "Last day" }, { id: "week", label: "Last 7 days" }, { id: "month", label: "Last 30 days" }] },
      { id: "source", label: "Source", section: "source", none: "", choices: [{ id: "", label: "Any" }, ...facets.sources.map(value => ({ id: value, label: providerLabel(value) }))] },
      { id: "format", label: "Format", section: "source", none: "", choices: pick(formats, "Any") },
      { id: "artist", label: "Artist", section: "type", none: "", choices: pick(artists, "Any") },
      { id: "album", label: "Album", section: "type", none: "", choices: pick(albums, "Any") },
    ],
  });
  const groupLabel = (op: Operation) => {
    const done = op.counts.completed ?? 0, total = op.counts.requested ?? 0, bad = (op.counts.jobFailed ?? 0) + (op.counts.failed ?? 0);
    return `${op.kind === "playlist" ? "Playlist" : "Album"} · ${done}/${total} tracks${bad ? ` · ${bad} failed` : ""}`;
  };

  function toggle(id: string, on: boolean) {
    const next = new Set(selected);
    if (on) next.add(id); else next.delete(id);
    selected = next;
  }
  async function act(task: () => Promise<unknown>) {
    failure = ""; message = "";
    try { await task(); } catch (error) { failure = error instanceof Error ? error.message : String(error); }
    await load();
  }
  async function each(jobs: DownloadJob[], tool: string) {
    await act(async () => { for (const job of jobs) await call(tool, { jobId: job.id }); selected = new Set(); });
  }
  async function retryImport(args: { jobId?: string; operationId?: string }) {
    await act(async () => {
      const plan = await call<{ planned?: { plan?: { rerun?: string[] } } }>("retry_download_import", { ...args, dryRun: true });
      if (!(plan.planned?.plan?.rerun?.length ?? 1)) { message = "Nothing to import again."; return; }
      const done = await call<{ retried?: boolean; result?: { status?: string; message?: string | null } }>("retry_download_import", args);
      message = done.retried ? `Import ${done.result?.status === "failed" ? "failed again" : "finished"}${done.result?.message ? `: ${done.result.message}` : ""}` : "Already imported.";
    });
  }
  const retryable = $derived(chosen.filter(canRetry)), cancellable = $derived(chosen.filter(canCancel));

  // A phone has no room for a button bar: the page's actions live in the ⋯ beside the filter.
  const phone = $derived(isPhone());
  let pageMenu = $state<MenuAnchorRect | null>(null);
  function toggleSelecting() { selecting = !selecting; if (!selecting) selected = new Set(); }
  const pageGroups = $derived.by(() => {
    const entry = (id: string, label: string, icon: MenuIconName, run: () => void, extra: { destructive?: boolean; detail?: string } = {}) =>
      ({ id, label, icon, run, destructive: false, primary: false, disabled: false, ...extra });
    const groups: ActionGroup[] = [{ id: "library", title: "Downloads", entries: [
      entry("refresh", "Refresh", "refresh", () => void load()),
      entry("select", selecting ? "Done selecting" : "Select", "select", toggleSelecting),
      ...(onDownloadedTracks ? [entry("downloaded-tracks", "Downloaded tracks", "download", onDownloadedTracks, { detail: playlistTracks === undefined ? undefined : countLabel(playlistTracks, "track") })] : []),
      ...(onSavedSearches ? [entry("saved-searches", "Saved Soulseek searches…", "search", onSavedSearches)] : []),
    ] }, { id: "remove", title: "Remove", entries: [entry("clean", "Remove deleted or unavailable", "trash", () => void cleanUnavailable(), { destructive: true })] }];
    return groups;
  });

  // The row's ⋯ menu: the download action table (find a source, show the file, remove the record).
  let menu = $state<{ job: DownloadJob; rect: MenuAnchorRect } | null>(null);
  function rowGroups(job: DownloadJob) {
    const state = rowStatus(job);
    return buildActionGroups("download", {
      findSource: (job.fileMissing || state.kind === "failed") && onFindSource ? () => onFindSource(job) : undefined,
      reveal: canShowFile && state.kind === "done" && onShowFile ? () => onShowFile(job.id) : undefined,
      removeRecord: removable(job) ? () => void each([job], "remove_download_job") : undefined,
    });
  }
  function openMenu(job: DownloadJob, point: RowMenuPoint) {
    const r = point.rect;
    menu = { job, rect: r ? { left: r.left, right: r.right, top: r.top, bottom: r.bottom } : { left: point.x, right: point.x, top: point.y, bottom: point.y } };
  }

  async function cleanUnavailable() {
    await act(async () => {
      const plan = await call<{ planned?: { removed?: number }; removed?: number }>("remove_unavailable_downloads", { dryRun: true });
      const count = plan.planned?.removed ?? plan.removed ?? 0;
      if (!count) { message = "Nothing to remove: no failed, cancelled or missing downloads."; return; }
      if (!await confirmDialog(`Remove ${count} download record${count === 1 ? "" : "s"} (failed, cancelled, or with the file gone)? Files are never deleted.`, { title: "Remove download records", confirmLabel: "Remove" })) return;
      const done = await call<{ removed: number }>("remove_unavailable_downloads", {});
      message = `Removed ${done.removed} download record${done.removed === 1 ? "" : "s"}.`;
    });
  }
</script>

<section class="downloads-list" aria-label="Downloads">
  <ListHeader dock bind:value={query} listName="Downloads" spec={filterSpec} bind:filter={filterState} resultCount={loadedOnce ? rows.length : undefined} totalCount={Math.max(total, rows.length)} noun="download" trailing={phone ? pageMore : undefined} />
  <ListStatusLine spec={filterSpec} bind:filter={filterState} shown={rows.length} total={total > rows.length ? total : undefined} noun="download" />

  {#if failure}<PageError message={failure} onRetry={() => void load()} />{/if}
  {#if message}<p class="download-list-note" role="status">{message}</p>{/if}

  {#if phone}{#if loading && !loadedOnce}<p class="download-list-count" role="status">Loading downloads…</p>{/if}
  {:else}<div class="download-list-bar">
    {#if rows.length || loadedOnce && !failure}<ListCount shown={rows.length} total={total > items.length ? total : undefined} noun="download" spec={filterSpec} filter={filterState} class="download-list-count"
      suffix={playlistTracks !== undefined && playlistTracks !== total ? ` · ${countLabel(playlistTracks, "track")} in the Downloads playlist` : ""} />{:else if loading}<p class="download-list-count" role="status">Loading downloads…</p>{/if}
    <button type="button" onclick={toggleSelecting}>{selecting ? "Done selecting" : "Select"}</button>
    <button type="button" onclick={() => void load()} disabled={loading}>Refresh</button>
    {#if onSavedSearches}<button type="button" onclick={onSavedSearches}>Saved Soulseek searches…</button>{/if}
    <button type="button" class="clean-unavailable" onclick={() => void cleanUnavailable()}>Remove deleted or unavailable</button>
  </div>{/if}
  {#if selecting}
    <SelectionBar count={chosen.length} hint="Select downloads" onCancel={() => { selecting = false; selected = new Set(); }} actions={{
      selectAll: () => { selected = new Set(rows.map(job => job.id)); },
      invert: () => { selected = new Set(rows.filter(job => !selected.has(job.id)).map(job => job.id)); },
      ...(chosen.some(removable) ? { remove: () => each(chosen.filter(removable), "remove_download_job") } : {}),
    }} />
    {#if retryable.length || cancellable.length}<div class="download-selection-extra">
      {#if retryable.length}<button type="button" onclick={() => void each(retryable, "retry_download")}>Retry {retryable.length}</button>{/if}
      {#if cancellable.length}<button type="button" onclick={() => void each(cancellable, "cancel_download")}>Cancel {cancellable.length}</button>{/if}
    </div>{/if}
  {/if}

  {#snippet row(job: DownloadJob)}
    {@const state = rowStatus(job)}
    {@const title = downloadTitle(job)}
    {@const origin = chapterOrigin(job.track)}
    <ListRow as="li" class="download-row" icon="↓" {title} subtitle={origin && !origin.album ? job.track.artist : [job.track.artist || "Artist not identified", jobAlbum(job), downloadSourceLabel(job)].filter(Boolean).join(" · ")}
      selected={selecting && selected.has(job.id)} onmenu={rowGroups(job).length ? point => openMenu(job, point) : undefined} menuLabel={`Actions for ${title}`}>
      {#snippet subtitleEnd()}{#if origin && !origin.album}<ChapterLink {origin} separator={Boolean(job.track.artist)} />{/if}{/snippet}
      {#snippet leading()}{#if selecting}<input type="checkbox" class="download-row-check" aria-label={`Select ${title}`} checked={selected.has(job.id)} onchange={event => toggle(job.id, event.currentTarget.checked)} />{/if}{/snippet}
      {#snippet trailing()}
        {#if canRetry(job) || canCancel(job) || importFailed(job)}<span class="download-row-actions">
          {#if canRetry(job)}<button type="button" onclick={() => void each([job], "retry_download")}>Retry</button>{:else if canCancel(job)}<button type="button" onclick={() => void each([job], "cancel_download")}>Cancel</button>{/if}
          {#if importFailed(job)}<button type="button" onclick={() => void retryImport({ jobId: job.id })}>Retry import</button>{/if}
        </span>{/if}
      {/snippet}
      {#snippet below()}
        <span class="download-row-status" data-status={importFailed(job) ? "failed" : state.kind}>{state.label}{#if serverNote(job)}{" · " + serverNote(job)}{/if}</span>
        {#if state.kind === "downloading"}<progress max="100" value={job.progress} aria-label={`${title} download progress`}></progress>{/if}
      {/snippet}
    </ListRow>
  {/snippet}
  <ul class="download-rows" aria-label="Download rows">
    {#each entries as entry (entry.kind === "job" ? entry.job.id : `group:${entry.id}`)}
      {#if entry.kind === "job"}
        {@render row(entry.job)}
      {:else}
        <li class="download-group" data-state={entry.op.state}>
          <button type="button" class="download-group-head" aria-expanded={open.has(entry.id)} aria-label={`${entry.op.name}, ${groupLabel(entry.op)}`} onclick={() => void expand(entry.id)}>
            <span aria-hidden="true">{open.has(entry.id) ? "▾" : "▸"}</span>
            <span class="download-group-name"><strong>{entry.op.name}</strong><span class="download-row-sub">{groupLabel(entry.op)}</span></span>
          </button>
          {#if entry.jobs.some(importFailed)}<button type="button" class="download-group-retry" onclick={() => void retryImport({ operationId: entry.id })}>Retry import</button>{/if}
          {#if open.has(entry.id)}<ul class="download-group-rows" aria-label={`${entry.op.name} tracks`}>{#each members.get(entry.id) ?? entry.jobs as job (job.id)}{@render row(job)}{/each}</ul>{/if}
        </li>
      {/if}
    {/each}
  </ul>
  {#if !rows.length && !loading && loadedOnce && !failure}<EmptyState title={status === "all" && !filters.query ? "Your queue is clear" : "No downloads match"} hint="Choose a recording, compare its sources, then start a download." />{/if}
  {#if total > items.length}<button type="button" class="download-list-more" use:autoPage={{ key: items.length, enabled: !loading && !failure, onMore: () => load(true) }} onclick={() => void load(true)} disabled={loading}>Load more</button>{/if}
  {#snippet pageMore()}<button type="button" class="icon-button downloads-more" aria-label="Download actions" aria-haspopup="dialog" onclick={event => { const r = event.currentTarget.getBoundingClientRect(); pageMenu = { left: r.left, right: r.right, top: r.top, bottom: r.bottom }; }}><MenuIcon name="more" /></button>{/snippet}
  {#if pageMenu}<ActionSheet label="Download actions" title="Downloads" anchorRect={pageMenu} groups={pageGroups} onClose={() => pageMenu = null} />{/if}
  {#if menu}<ActionSheet class="download-menu" label={`Actions for ${downloadTitle(menu.job)}`} title={downloadTitle(menu.job)} closeLabel="Close download actions" anchorRect={menu.rect} groups={rowGroups(menu.job)} onClose={() => menu = null} />{/if}
</section>

<style>
  .downloads-list { width: 100%; box-sizing: border-box; display: grid; gap: 8px; padding: 8px 12px; align-content: start; flex: none; }
  /* Keep the desktop dock outside the scroller. On phones the header scrolls away with the page. */
  :global(.app-shell:not(.phone)) .downloads-list { flex: 1; min-height: 0; overflow-y: auto; padding-block-start: 0; }
  :global(.app-shell.phone > main:has(> .downloads-list)) { overflow-y: auto; overflow-x: hidden; -webkit-overflow-scrolling: touch; }
  .download-list-bar { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; }
  :global(.download-list-count) { flex: 1; }
  .download-list-note { color: var(--muted); font-size: 12px; margin: 0; }
  /* Phone: the count on its own line, then the actions as equal halves instead of a ragged stack. */
  .downloads-more { flex: none; width: 44px; height: 44px; }
  .download-rows { display: grid; gap: 2px; margin: 0; padding: 0; list-style: none; }
  .download-row-status { font-size: 12px; font-weight: 600; }
  .download-row-status[data-status="failed"], .download-row-status[data-status="missing"] { color: var(--danger); }
  .download-row-status[data-status="failed"]::before, .download-row-status[data-status="missing"]::before { content: "✕ "; }
  .download-row-status[data-status="done"] { color: var(--success); }
  .download-row-status[data-status="done"]::before { content: "✓ "; }
  progress { width: 100%; height: 5px; }
  .download-row-actions { display: flex; flex: none; gap: 4px; align-items: center; }
  .download-row-actions button { min-height: 32px; padding-inline: .6rem; font-size: 12px; }
  :global(.app-shell.phone) .download-row-actions button { min-height: 44px; max-width: 5.5rem; white-space: normal; }
  /* Why a download or import failed is read here, in full: nothing else shows it. */
  .download-row-status { display: block; overflow-wrap: anywhere; }
  .download-row-check { flex: none; margin: 0 4px 0 0; }
  .download-group-head { display: flex; align-items: center; gap: 10px; width: 100%; text-align: left; background: none; border: 0; padding: 8px 6px; border-bottom: 1px solid var(--line); }
  .download-group-name { display: grid; min-width: 0; }
  .download-group-rows { margin: 0; padding: 0 0 0 16px; list-style: none; }
  .download-selection-extra { display: flex; gap: 6px; }
  .download-list-more { justify-self: center; }
</style>
