<script lang="ts" module>
  export type MoveStatus = "ready" | "alreadyOrganized" | "missingSource" | "missingOrUnsafeSource" | "fileSizeChanged" | "unsupportedAudio" | "unsafeDestination" | "destinationOccupied" | "destinationRegistered" | "downloadActive" | "playing";
  export type MovePreview = { assetId: string; sourcePath: string; destinationPath: string | null; status: MoveStatus };
  export type MoveRequest = { assetId: string; sourcePath: string; destinationPath: string };
  export type OrganizePreview = { rows: MovePreview[]; undoRows: MovePreview[] };
  export type OrganizeProgress = { id: string; undo: boolean; running: boolean; cancelled: boolean; total: number; moved: number; skipped: number; issues: string[] };
</script>

<script lang="ts">
  import { onMount } from "svelte";

  let { preview, start, status, cancel, onchange }: {
    preview: () => Promise<OrganizePreview>;
    start: (undo: boolean, selection: MoveRequest[] | null) => Promise<OrganizeProgress>;
    status: () => Promise<OrganizeProgress | null>;
    cancel: (id: string) => Promise<void>;
    onchange: () => Promise<unknown>;
  } = $props();

  const labels: Record<MoveStatus, string> = {
    ready: "Ready",
    alreadyOrganized: "Already organized",
    missingSource: "Missing source",
    missingOrUnsafeSource: "Unsafe source",
    fileSizeChanged: "File size changed since registration",
    unsupportedAudio: "Unsupported audio",
    unsafeDestination: "Unsafe destination",
    destinationOccupied: "Destination occupied",
    destinationRegistered: "Destination belongs to another library asset",
    downloadActive: "Download still active",
    playing: "Playing or paused",
  };
  const pageSize = 25;
  let plan = $state<OrganizePreview | null>(null);
  let progress = $state<OrganizeProgress | null>(null);
  let busy = $state(false);
  let error = $state("");
  let page = $state(0);
  let confirmUndo = $state(false);
  let cancellationRequested = $state(false);
  let closed = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const visibleRows = $derived((confirmUndo ? plan?.undoRows : plan?.rows) ?? []);
  const ready = $derived(visibleRows.filter(row => row.status === "ready").length);
  const waiting = $derived(visibleRows.filter(row => row.status === "downloadActive" || row.status === "playing").length);
  const conflicts = $derived(visibleRows.filter(row => !["ready", "alreadyOrganized", "downloadActive", "playing"].includes(row.status)));
  const skipped = $derived(Object.entries(visibleRows.reduce<Partial<Record<MoveStatus, number>>>((counts, row) => {
    if (row.status !== "ready") counts[row.status] = (counts[row.status] ?? 0) + 1;
    return counts;
  }, {})) as [MoveStatus, number][]);
  const running = $derived(progress?.running === true);

  const message = (cause: unknown) => cause instanceof Error ? cause.message : String(cause);

  async function load() {
    busy = true;
    error = "";
    try {
      plan = await preview();
      page = 0;
    } catch (cause) {
      error = message(cause);
    } finally {
      busy = false;
    }
  }

  function schedulePoll() {
    if (!closed) timer = setTimeout(() => void poll(), 500);
  }

  async function poll() {
    try {
      const next = await status();
      if (closed || !next) return;
      const justFinished = progress?.running && !next.running;
      progress = next;
      if (next.running) {
        schedulePoll();
      } else if (justFinished) {
        await Promise.all([load(), onchange()]);
      }
    } catch (cause) {
      if (closed) return;
      error = message(cause);
      if (running) schedulePoll();
    }
  }

  onMount(() => {
    void poll();
    return () => {
      closed = true;
      clearTimeout(timer);
    };
  });

  async function apply(undo: boolean) {
    busy = true;
    error = "";
    confirmUndo = false;
    cancellationRequested = false;
    try {
      const selection = undo ? null : (plan?.rows ?? []).flatMap(row => (
        (row.status === "ready" || row.status === "downloadActive" || row.status === "playing") && row.destinationPath
          ? [{ assetId: row.assetId, sourcePath: row.sourcePath, destinationPath: row.destinationPath }]
          : []
      ));
      progress = await start(undo, selection);
      clearTimeout(timer);
      schedulePoll();
    } catch (cause) {
      error = message(cause);
    } finally {
      busy = false;
    }
  }

  async function cancelRun() {
    if (!progress || cancellationRequested) return;
    cancellationRequested = true;
    try {
      await cancel(progress.id);
    } catch (cause) {
      cancellationRequested = false;
      error = message(cause);
    }
  }
</script>

<details class="download-preview">
  <summary>Organize existing downloads</summary>
  <p>Preview where your registered downloads will move under the selected folder layout.</p>
  <div class="download-preview-actions">
    <button type="button" onclick={() => void load()} disabled={busy || running}>{plan ? "Refresh preview" : "Preview organization"}</button>
    {#if plan && !confirmUndo && (ready > 0 || waiting > 0)}
      <button type="button" onclick={() => void apply(false)} disabled={busy || running}>Organize downloads</button>
    {/if}
    {#if plan && plan.undoRows.length > 0 && !confirmUndo}
      <button type="button" onclick={() => { confirmUndo = true; page = 0; }} disabled={busy || running}>Undo last organize ({plan.undoRows.length})</button>
    {/if}
    {#if confirmUndo}
      <button type="button" onclick={() => void apply(true)} disabled={busy || running}>Confirm undo</button>
      <button type="button" onclick={() => { confirmUndo = false; page = 0; }}>Keep organized files</button>
    {/if}
  </div>
  {#if error}<p role="alert">{error}</p>{/if}
  {#if progress}
    <p role="status">
      {#if progress.running}
        {progress.undo ? "Undoing" : "Organizing"} downloads… {progress.moved + progress.skipped} of {progress.total} checked.
      {:else}
        {progress.cancelled ? "Cancelled. " : ""}{progress.moved} {progress.undo ? "restored" : "moved"}, {progress.skipped} skipped.
      {/if}
    </p>
    {#if progress.running}
      <button type="button" onclick={() => void cancelRun()} disabled={cancellationRequested}>{cancellationRequested ? "Cancelling…" : "Cancel organization"}</button>
    {/if}
    {#if progress.issues.length}
      <ul>{#each [...new Set(progress.issues)] as issue}<li>{issue}</li>{/each}</ul>
    {/if}
  {/if}
  {#if plan}
    <p role="status">{ready} to {confirmUndo ? "restore" : "move"}, {visibleRows.length - ready} skipped or waiting.</p>
    {#if skipped.length}
      <ul class="download-preview-reasons" aria-label="Skipped or waiting downloads">
        {#each skipped as [kind, count] (kind)}<li>{labels[kind]} ({count})</li>{/each}
      </ul>
    {/if}
    {#if waiting}<p>Active or playing downloads will be retried once at the end.</p>{/if}
    {#if conflicts.length}
      <details>
        <summary>Review conflicts ({conflicts.length})</summary>
        <ul class="download-preview-conflicts">
          {#each conflicts.slice(page * pageSize, (page + 1) * pageSize) as row (row.assetId)}
            <li>
              <strong>{labels[row.status]}</strong>
              <span>{row.sourcePath}</span>
              {#if row.destinationPath}<span>→ {row.destinationPath}</span>{/if}
            </li>
          {/each}
        </ul>
        {#if conflicts.length > pageSize}
          <div class="download-preview-actions">
            <button type="button" onclick={() => page--} disabled={page === 0}>Previous</button>
            <span>Page {page + 1} of {Math.ceil(conflicts.length / pageSize)}</span>
            <button type="button" onclick={() => page++} disabled={(page + 1) * pageSize >= conflicts.length}>Next</button>
          </div>
        {/if}
      </details>
    {/if}
  {/if}
</details>

<style>
  .download-preview { min-width: 0; }
  summary { cursor: pointer; }
  ul { padding-left: 1.25rem; }
  .download-preview-conflicts { max-height: 22rem; overflow: auto; padding: 0; list-style: none; }
  .download-preview-conflicts li { display: grid; gap: .25rem; padding: .45rem 0; border-bottom: 1px solid var(--line); overflow-wrap: anywhere; }
  .download-preview-conflicts span { color: var(--muted); }
  .download-preview-actions { display: flex; align-items: center; flex-wrap: wrap; gap: .5rem; }
</style>
