<script lang="ts">
  import { autoPage } from "./lib/auto-page";
  // "Server downloads": every download the server runs, with the paired device that asked for it. Shown only to the
  // owner of the server (manage permission) when this app runs as the server's own web client; the host refuses
  // everyone else. The host sends the data, so what shows here is what the server recorded.
  import { onDestroy, untrack } from "svelte";
  import { call } from "./lib/api";
  import ListRow from "./ListRow.svelte";
  import { hostIsThisPhone } from "./lib/server-downloads";
  import { downloadSourceLabel, downloadTitle } from "./lib/download-display";
  import { jobAlbum, rowStatus } from "./lib/download-list";
  import type { DownloadJob } from "./lib/types";

  let { refreshKey = 0 }: { refreshKey?: unknown } = $props();

  interface Page { items: DownloadJob[]; total: number; devices: { requestedBy: string; count: number }[] }
  const PAGE = 50;
  let items = $state.raw<DownloadJob[]>([]);
  let total = $state(0);
  let devices = $state.raw<Page["devices"]>([]);
  let device = $state("");
  let error = $state("");
  /** The host refused (not the owner): show nothing rather than an error. */
  let refused = $state(false);
  let loading = $state(false);
  let timer: ReturnType<typeof setTimeout> | undefined;

  async function load(more = false) {
    loading = true;
    try {
      const args: Record<string, unknown> = { limit: PAGE, offset: more ? items.length : 0 };
      if (device) args.requestedBy = device;
      const page = await call<Page>("list_server_downloads", args);
      items = more ? [...items, ...page.items] : page.items;
      total = page.total;
      devices = page.devices;
      error = "";
    } catch (failure) {
      error = failure instanceof Error ? failure.message : String(failure);
      refused = /owner|scope|permission|denied|forbidden/i.test(error);
    } finally {
      loading = false;
    }
  }
  $effect(() => { device; untrack(() => void load()); });
  $effect(() => {
    refreshKey;
    clearTimeout(timer);
    timer = setTimeout(() => void untrack(() => load()), 1500);
  });
  onDestroy(() => clearTimeout(timer));
  const askedBy = (name: string) => name || (hostIsThisPhone() ? "this phone" : "this server");
  const heading = hostIsThisPhone() ? "Downloads on this phone" : "Server downloads";
</script>

{#if !refused}
<details class="server-downloads" aria-label={heading}>
  <summary class="server-downloads-head"><strong>{heading}{total ? ` (${total})` : ""}</strong></summary>
  <div class="server-downloads-filter">
    {#if devices.length > 1 || device}
      <select aria-label="Requested by" bind:value={device}>
        <option value="">All devices</option>
        {#each devices as entry (entry.requestedBy)}<option value={entry.requestedBy}>{askedBy(entry.requestedBy)} ({entry.count})</option>{/each}
      </select>
    {/if}
  </div>
  {#if error}<p class="server-downloads-note" role="alert">{error}</p>{/if}
  <ul class="server-download-rows" aria-label="Server download rows">
    {#each items as job (job.id)}
      {@const state = rowStatus(job)}
      <ListRow as="li" class="download-row" icon="↓" title={downloadTitle(job)}
        subtitle={[job.track.artist || "Artist not identified", jobAlbum(job), downloadSourceLabel(job)].filter(Boolean).join(" · ")}>
        {#snippet below()}
          <span class="server-download-status" data-status={state.kind}>{state.label} · Requested by {askedBy(job.requestedBy ?? "")}</span>
          {#if state.kind === "downloading"}<progress max="100" value={job.progress} aria-label={`${downloadTitle(job)} download progress`}></progress>{/if}
        {/snippet}
      </ListRow>
    {/each}
  </ul>
  {#if !items.length && !loading && !error}<p class="server-downloads-note">{hostIsThisPhone() ? "This phone" : "The server"} has no downloads.</p>{/if}
  {#if total > items.length}<button type="button" use:autoPage={{ key: items.length, enabled: !loading && !error, onMore: () => load(true) }} onclick={() => void load(true)} disabled={loading}>Load more</button>{/if}
</details>
{/if}

<style>
  .server-downloads { display: grid; gap: 6px; padding: 8px 12px; }
  .server-downloads-head { cursor: pointer; }
  .server-downloads-filter { display: flex; align-items: center; gap: 10px; padding: 6px 0; }
  .server-download-rows { display: grid; gap: 2px; margin: 0; padding: 0; list-style: none; }
  .server-download-status { display: block; font-size: 12px; font-weight: 600; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .server-download-status[data-status="failed"], .server-download-status[data-status="missing"] { color: var(--danger); }
  .server-download-status[data-status="failed"]::before, .server-download-status[data-status="missing"]::before { content: "✕ "; }
  .server-download-status[data-status="done"] { color: var(--success); }
  .server-download-status[data-status="done"]::before { content: "✓ "; }
  .server-downloads-note { color: var(--muted); font-size: 12px; margin: 0; }
  progress { width: 100%; height: 5px; }
</style>
