<script lang="ts">
  type MoveStatus = "ready" | "alreadyOrganized" | "missingOrUnsafeSource" | "fileSizeChanged" | "unsupportedAudio" | "unsafeDestination" | "destinationOccupied" | "destinationRegistered" | "downloadActive";
  type MovePreview = { assetId: string; sourcePath: string; destinationPath: string | null; status: MoveStatus };
  type MoveRequest = { assetId: string; sourcePath: string; destinationPath: string };
  let { preview, apply }: {
    preview: () => Promise<MovePreview[]>;
    apply: (request: MoveRequest) => Promise<void>;
  } = $props();

  const labels: Record<MoveStatus, string> = {
    ready: "Ready",
    alreadyOrganized: "Already organized",
    missingOrUnsafeSource: "Missing or unsafe source",
    fileSizeChanged: "File size changed since registration",
    unsupportedAudio: "Unsupported audio",
    unsafeDestination: "Unsafe destination",
    destinationOccupied: "Destination occupied",
    destinationRegistered: "Destination belongs to another library asset",
    downloadActive: "Download job still active",
  };
  const pageSize = 25;
  let rows = $state<MovePreview[] | null>(null);
  let busy = $state(false);
  let error = $state("");
  let notice = $state("");
  let confirming = $state<string | null>(null);
  let page = $state(0);
  const pending = $derived(rows?.filter(row => row.status !== "alreadyOrganized") ?? []);
  const ready = $derived(pending.filter(row => row.status === "ready").length);

  async function load() {
    if (busy) return;
    busy = true;
    error = "";
    rows = null;
    page = 0;
    confirming = null;
    notice = "";
    try {
      rows = await preview();
    } catch (cause) {
      error = cause instanceof Error ? cause.message : String(cause);
    } finally {
      busy = false;
    }
  }

  async function move(row: MovePreview) {
    if (busy || confirming !== row.assetId || row.status !== "ready" || !row.destinationPath) return;
    busy = true;
    confirming = null;
    error = "";
    notice = "";
    try {
      await apply({ assetId: row.assetId, sourcePath: row.sourcePath, destinationPath: row.destinationPath });
      rows = await preview();
      page = Math.min(page, Math.max(0, Math.ceil(pending.length / pageSize) - 1));
      notice = "Download moved. Refresh any playlist exports or external library indexes that refer to the old path.";
    } catch (cause) {
      error = cause instanceof Error ? cause.message : String(cause);
    } finally {
      busy = false;
    }
  }
</script>

<details class="download-preview">
  <summary>Move existing downloads to the Artist / Album (Year) / Track layout</summary>
  <p>Preview paths for registered downloads. To use the same layout for new downloads, choose Artist / Album (Year) / Track under Folder layout.</p>
  <button type="button" onclick={() => void load()} disabled={busy}>{busy ? "Preparing preview…" : rows ? "Refresh preview" : "Preview paths"}</button>
  {#if error}<p role="alert">{error}</p>{/if}
  {#if notice}<p role="status">{notice}</p>{/if}
  {#if rows}
    <p role="status">{ready} ready, {pending.length - ready} need review, {rows.length - pending.length} already organized.</p>
    {#if pending.length}
      <ul>
        {#each pending.slice(page * pageSize, (page + 1) * pageSize) as row (row.assetId)}
          <li>
            <strong>{labels[row.status]}</strong>
            <span>{row.sourcePath}</span>
            {#if row.destinationPath}<span>→ {row.destinationPath}</span>{/if}
            {#if row.status === "ready"}
              <div class="download-preview-actions">
                {#if confirming === row.assetId}
                  <button type="button" disabled={busy} onclick={() => void move(row)}>Confirm move</button>
                  <button type="button" onclick={() => confirming = null}>Cancel</button>
                {:else}
                  <button type="button" disabled={busy} onclick={() => confirming = row.assetId}>Move download…</button>
                {/if}
              </div>
            {/if}
          </li>
        {/each}
      </ul>
      {#if pending.length > pageSize}
        <div class="download-preview-pages">
          <button type="button" onclick={() => page--} disabled={page === 0}>Previous</button>
          <span>Page {page + 1} of {Math.ceil(pending.length / pageSize)}</span>
          <button type="button" onclick={() => page++} disabled={(page + 1) * pageSize >= pending.length}>Next</button>
        </div>
      {/if}
    {/if}
  {/if}
</details>

<style>
  .download-preview { min-width: 0; }
  summary { cursor: pointer; }
  ul { max-height: 22rem; overflow: auto; padding: 0; list-style: none; }
  li { display: grid; gap: .25rem; padding: .45rem 0; border-bottom: 1px solid var(--line); overflow-wrap: anywhere; }
  li span { color: var(--muted); }
  .download-preview-pages { display: flex; align-items: center; flex-wrap: wrap; gap: .5rem; }
  .download-preview-actions { display: flex; gap: .5rem; }
</style>
