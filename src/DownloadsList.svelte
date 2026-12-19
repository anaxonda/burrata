<script lang="ts">
  // The Downloads page: a normal track list. Every row is a track with its download status. Search, filters and
  // sort live in the shared ListHeader; multi-select uses the shared SelectionBar. The list reads `download_jobs`
  // (the same tool the web and phone clients use), so what it shows is what the host recorded.
  import { onDestroy, untrack } from "svelte";
  import { call } from "./lib/api";
  import ListHeader from "./ListHeader.svelte";
  import SelectionBar from "./SelectionBar.svelte";
  import ActionSheet from "./ActionSheet.svelte";
  import { buildActionGroups } from "./lib/track-actions";
  import type { MenuAnchorRect } from "./lib/menu-geometry";
  import { downloadSourceLabel, downloadTitle, providerLabel } from "./lib/download-display";
  import { DATE_MS, NO_FILTERS, STATUS_FILTERS, activeFilterCount, canCancel, canRetry, importFailed, jobAlbum, removable, rowStatus, serverNote, type StatusFilter } from "./lib/download-list";
  import type { DownloadJob } from "./lib/types";

  let { refreshKey = 0, canShowFile = false, onShowFile, onFindSource, onSavedSearches }: {
    /** Changes whenever the host reports download progress; the list reloads (debounced). */
    refreshKey?: unknown;
    canShowFile?: boolean;
    onShowFile?: (jobId: string) => void;
    onFindSource?: (job: DownloadJob) => void;
    /** Opens the saved Soulseek searches; offered only when Soulseek is set up. */
    onSavedSearches?: () => void;
  } = $props();

  const PAGE = 100;
  let items = $state.raw<DownloadJob[]>([]);
  let total = $state(0);
  let status = $state<StatusFilter>("all");
  let filters = $state({ ...NO_FILTERS });
  let sort = $state<"newest" | "oldest" | "title" | "artist">("newest");
  let selected = $state.raw(new Set<string>());
  let selecting = $state(false);
  let message = $state(""), failure = $state(""), loading = $state(false);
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

  const SORTS = { newest: (a: DownloadJob, b: DownloadJob) => b.createdAt.localeCompare(a.createdAt), oldest: (a: DownloadJob, b: DownloadJob) => a.createdAt.localeCompare(b.createdAt), title: (a: DownloadJob, b: DownloadJob) => downloadTitle(a).localeCompare(downloadTitle(b)), artist: (a: DownloadJob, b: DownloadJob) => a.track.artist.localeCompare(b.track.artist) };
  type Entry = { kind: "job"; job: DownloadJob } | { kind: "group"; id: string; op: Operation; jobs: DownloadJob[] };
  const sorted = $derived([...items].sort(SORTS[sort]));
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
  const badge = $derived(activeFilterCount(status, { ...filters, query: "" }));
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
  function openMenu(job: DownloadJob, event: MouseEvent) {
    const r = (event.currentTarget as HTMLElement).getBoundingClientRect();
    menu = { job, rect: { left: r.left, right: r.right, top: r.top, bottom: r.bottom } };
  }

  async function cleanUnavailable() {
    await act(async () => {
      const plan = await call<{ planned?: { removed?: number }; removed?: number }>("remove_unavailable_downloads", { dryRun: true });
      const count = plan.planned?.removed ?? plan.removed ?? 0;
      if (!count) { message = "Nothing to remove: no failed, cancelled or missing downloads."; return; }
      if (!window.confirm(`Remove ${count} download record${count === 1 ? "" : "s"} (failed, cancelled, or with the file gone)? Files are never deleted.`)) return;
      const done = await call<{ removed: number }>("remove_unavailable_downloads", {});
      message = `Removed ${done.removed} download record${done.removed === 1 ? "" : "s"}.`;
    });
  }
</script>

<section class="downloads-list" aria-label="Downloads">
  <ListHeader dock bind:value={filters.query} listName="Downloads" activeCount={badge}
    onClear={() => { status = "all"; Object.assign(filters, { ...NO_FILTERS, query: filters.query }); }}>
    {#snippet options()}
      <label>Status<select aria-label="Filter by status" bind:value={status}>{#each STATUS_FILTERS as option (option.id)}<option value={option.id}>{option.label}</option>{/each}</select></label>
      <label>Source<select aria-label="Filter by source" bind:value={filters.source}><option value="">Any</option>{#each facets.sources as value (value)}<option {value}>{providerLabel(value)}</option>{/each}</select></label>
      <label>Artist<select aria-label="Filter by artist" bind:value={filters.artist}><option value="">Any</option>{#each artists as value (value)}<option>{value}</option>{/each}</select></label>
      <label>Album<select aria-label="Filter by album" bind:value={filters.album}><option value="">Any</option>{#each albums as value (value)}<option>{value}</option>{/each}</select></label>
      <label>Format<select aria-label="Filter by format" bind:value={filters.format}><option value="">Any</option>{#each formats as value (value)}<option>{value}</option>{/each}</select></label>
      <label>Date<select aria-label="Filter by date" bind:value={filters.date}><option value="any">Any time</option><option value="day">Last day</option><option value="week">Last 7 days</option><option value="month">Last 30 days</option></select></label>
      <label>Sort<select aria-label="Sort downloads" bind:value={sort}><option value="newest">Newest first</option><option value="oldest">Oldest first</option><option value="title">Title</option><option value="artist">Artist</option></select></label>
      {#if onSavedSearches}<button type="button" onclick={onSavedSearches}>Saved Soulseek searches…</button>{/if}
      <button type="button" class="clean-unavailable" onclick={() => void cleanUnavailable()}>Remove deleted or unavailable</button>
    {/snippet}
  </ListHeader>

  {#if failure}<p class="download-list-error" role="alert">{failure}</p>{/if}
  {#if message}<p class="download-list-note" role="status">{message}</p>{/if}

  <div class="download-list-bar">
    <span class="download-list-count">{rows.length}{total > items.length ? ` of ${total}` : ""} downloads</span>
    <button type="button" onclick={() => { selecting = !selecting; if (!selecting) selected = new Set(); }}>{selecting ? "Done selecting" : "Select"}</button>
    <button type="button" onclick={() => void load()} disabled={loading}>Refresh</button>
  </div>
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
    <li class="download-row" data-status={state.kind}>
      {#if selecting}<input type="checkbox" aria-label={`Select ${downloadTitle(job)}`} checked={selected.has(job.id)} onchange={event => toggle(job.id, event.currentTarget.checked)} />{/if}
      <div class="download-row-main">
        <strong class="download-row-title">{downloadTitle(job)}</strong>
        <span class="download-row-sub">{[job.track.artist || "Artist not identified", jobAlbum(job), downloadSourceLabel(job)].filter(Boolean).join(" · ")}</span>
        <span class="download-row-status" data-status={state.kind}>{state.label}{#if serverNote(job)}{" · " + serverNote(job)}{/if}</span>
        {#if state.kind === "downloading"}<progress max="100" value={job.progress} aria-label={`${downloadTitle(job)} download progress`}></progress>{/if}
      </div>
      <div class="download-row-actions">
        {#if canRetry(job)}<button type="button" onclick={() => void each([job], "retry_download")}>Retry</button>{:else if canCancel(job)}<button type="button" onclick={() => void each([job], "cancel_download")}>Cancel</button>{/if}
        {#if importFailed(job)}<button type="button" onclick={() => void retryImport({ jobId: job.id })}>Retry import</button>{/if}
        {#if rowGroups(job).length}<button type="button" class="download-row-more" aria-haspopup="dialog" aria-label={`Actions for ${downloadTitle(job)}`} title="More actions" onclick={event => openMenu(job, event)}>⋯</button>{/if}
      </div>
    </li>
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
  {#if !rows.length && !loading}<div class="empty"><span>↓</span><h2>{status === "all" && !filters.query ? "Your queue is clear" : "No downloads match"}</h2><p>Choose a recording, compare its sources, then start a download.</p></div>{/if}
  {#if total > items.length}<button type="button" class="download-list-more" onclick={() => void load(true)} disabled={loading}>Load more</button>{/if}
  {#if menu}<ActionSheet class="download-menu" label={`Actions for ${downloadTitle(menu.job)}`} title={downloadTitle(menu.job)} closeLabel="Close download actions" anchorRect={menu.rect} groups={rowGroups(menu.job)} onClose={() => menu = null} />{/if}
</section>

<style>
  .downloads-list { width: 100%; box-sizing: border-box; display: grid; gap: 8px; padding: 8px 12px; align-content: start; }
  .download-list-bar { display: flex; align-items: center; gap: 8px; }
  .download-list-count { flex: 1; color: var(--muted); font-size: 12px; }
  .download-list-error { color: #d14; font-size: 12px; margin: 0; }
  .download-list-note { color: var(--muted); font-size: 12px; margin: 0; }
  .download-rows { display: grid; gap: 2px; margin: 0; padding: 0; list-style: none; }
  .download-row { display: flex; align-items: center; gap: 10px; padding: 8px 6px; border-bottom: 1px solid var(--line); min-width: 0; }
  .download-row-main { display: grid; gap: 2px; flex: 1; min-width: 0; }
  .download-row-title, .download-row-sub, .download-row-status { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .download-row-sub { color: var(--muted); font-size: 12px; }
  .download-row-status { font-size: 12px; font-weight: 600; }
  [data-status="failed"] .download-row-status, .download-row-status[data-status="missing"] { color: #d14; }
  .download-row-status[data-status="done"] { color: #2e9e5b; }
  progress { width: 100%; height: 5px; }
  .download-row-actions { display: flex; gap: 6px; flex: none; align-items: center; }
  .download-row-more { min-width: 34px; min-height: 34px; padding: 0 .4rem; font-size: 1.2rem; line-height: 1; }
  .download-group-head { display: flex; align-items: center; gap: 10px; width: 100%; text-align: left; background: none; border: 0; padding: 8px 6px; border-bottom: 1px solid var(--line); }
  .download-group-name { display: grid; min-width: 0; }
  .download-group-rows { margin: 0; padding: 0 0 0 16px; list-style: none; }
  .download-selection-extra { display: flex; gap: 6px; }
  .download-list-more { justify-self: center; }
</style>
