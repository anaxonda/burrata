<script lang="ts">
  // The Downloads page: a normal track list. Every row is a track with its download status. Search, filters and
  // sort live in the shared ListHeader; multi-select uses the shared SelectionBar. The list reads `download_jobs`
  // (the same tool the web and phone clients use), so what it shows is what the host recorded.
  import { onDestroy, untrack } from "svelte";
  import { call } from "./lib/api";
  import ListHeader from "./ListHeader.svelte";
  import SelectionBar from "./SelectionBar.svelte";
  import { downloadSourceLabel, downloadTitle } from "./lib/download-display";
  import { NO_FILTERS, STATUS_FILTERS, activeFilterCount, canCancel, canRetry, facet, filterJobs, jobAlbum, jobFormat, removable, rowStatus, serverNote, type DateFilter, type StatusFilter } from "./lib/download-list";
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

  async function load(more = false) {
    loading = true;
    try {
      const args: Record<string, unknown> = { limit: PAGE, offset: more ? items.length : 0 };
      if (status !== "all") args.status = status;
      const page = await call<{ items: DownloadJob[]; total: number }>("download_jobs", args);
      items = more ? [...items, ...page.items] : page.items;
      total = page.total;
      failure = "";
    } catch (error) {
      failure = error instanceof Error ? error.message : String(error);
    } finally {
      loading = false;
    }
  }
  $effect(() => { status; untrack(() => void load()); });
  $effect(() => {
    refreshKey;
    clearTimeout(timer);
    timer = setTimeout(() => void untrack(() => load()), 300);
  });
  onDestroy(() => clearTimeout(timer));

  const SORTS = { newest: (a: DownloadJob, b: DownloadJob) => b.createdAt.localeCompare(a.createdAt), oldest: (a: DownloadJob, b: DownloadJob) => a.createdAt.localeCompare(b.createdAt), title: (a: DownloadJob, b: DownloadJob) => downloadTitle(a).localeCompare(downloadTitle(b)), artist: (a: DownloadJob, b: DownloadJob) => a.track.artist.localeCompare(b.track.artist) };
  const rows = $derived(filterJobs(items, filters).sort(SORTS[sort]));
  const sources = $derived(facet(items, downloadSourceLabel)), artists = $derived(facet(items, job => job.track.artist)), albums = $derived(facet(items, jobAlbum)), formats = $derived(facet(items, jobFormat));
  const chosen = $derived(rows.filter(job => selected.has(job.id)));
  const badge = $derived(activeFilterCount(status, filters) + (sort !== "newest" ? 1 : 0));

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
  const retryable = $derived(chosen.filter(canRetry)), cancellable = $derived(chosen.filter(canCancel));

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
  <ListHeader bind:value={filters.query} listName="Downloads" activeCount={badge}>
    {#snippet options()}
      <label>Status<select aria-label="Filter by status" bind:value={status}>{#each STATUS_FILTERS as option (option.id)}<option value={option.id}>{option.label}</option>{/each}</select></label>
      <label>Source<select aria-label="Filter by source" bind:value={filters.source}><option value="">Any</option>{#each sources as value (value)}<option>{value}</option>{/each}</select></label>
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

  <ul class="download-rows" aria-label="Download rows">
    {#each rows as job (job.id)}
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
          {#if (job.fileMissing || state.kind === "failed") && onFindSource}<button type="button" onclick={() => onFindSource(job)}>Find source</button>{/if}
          {#if canShowFile && state.kind === "done" && onShowFile}<button type="button" onclick={() => onShowFile(job.id)}>Show file</button>{/if}
        </div>
      </li>
    {/each}
  </ul>
  {#if !rows.length && !loading}<div class="empty"><span>↓</span><h2>{status === "all" && !filters.query ? "Your queue is clear" : "No downloads match"}</h2><p>Choose a recording, compare its sources, then start a download.</p></div>{/if}
  {#if total > items.length}<button type="button" class="download-list-more" onclick={() => void load(true)} disabled={loading}>Load more</button>{/if}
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
  .download-row-actions { display: flex; gap: 6px; flex: none; }
  .download-selection-extra { display: flex; gap: 6px; }
  .download-list-more { justify-self: center; }
</style>
