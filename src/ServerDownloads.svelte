<script lang="ts">
  import { onMount } from "svelte";
  import { PHASE_LABELS, isActivePhase } from "./lib/server-download-phase";
  import { serverDownloads, type ServerDownloadItem } from "./lib/server-downloads.svelte";
  import { serverClient } from "./lib/server-downloads";

  let { heading = "Downloads", limit = 20 }: { heading?: string; limit?: number } = $props();
  let actionError = $state("");

  onMount(() => {
    if (!serverClient()) return;
    const stop = serverDownloads.start();
    void serverDownloads.refresh();
    return stop;
  });

  const retryable = (item: ServerDownloadItem) => item.phase === "failed" || item.phase === "partial" || item.phase === "cancelled";
  async function act(action: () => Promise<void>) {
    actionError = "";
    try {
      await action();
    } catch (failure) {
      actionError = failure instanceof Error ? failure.message : String(failure);
    }
  }
</script>

{#if serverClient()}
  <section class="server-downloads" aria-label="Downloads on the server">
    <h3>{heading} <span>{serverDownloads.items.length}</span></h3>
    {#if serverDownloads.error}<p class="server-download-error" role="alert">{serverDownloads.error}</p>{/if}
    {#if actionError}<p class="server-download-error" role="alert">{actionError}</p>{/if}
    {#if !serverDownloads.items.length && !serverDownloads.error}<p class="server-download-empty">Nothing is downloading on the server.</p>{/if}
    <ul>
      {#each serverDownloads.items.slice(0, limit) as item (item.id)}
        <li class="server-download" data-phase={item.phase} data-kind={item.kind}>
          <div class="server-download-head">
            <strong class="server-download-title">{item.title}</strong>
            <span class="server-download-phase" role="status" aria-label={`${item.title}: ${item.fileMissing ? "File missing" : PHASE_LABELS[item.phase]}`}>{item.fileMissing ? "File missing" : PHASE_LABELS[item.phase]}</span>
          </div>
          <p class="server-download-detail">{item.where} · {item.detail}{#if item.counts && item.counts.total > 1} · {item.counts.done}/{item.counts.total} tracks{/if}</p>
          {#if item.progress !== null}<progress max="100" value={Math.max(0, Math.min(100, item.progress))} aria-label={`${item.title} download progress`}></progress>{/if}
          {#if item.message}<p class="server-download-message">{item.message}</p>{/if}
          <div class="server-download-actions">
            {#if isActivePhase(item.phase) && item.phase !== "importing"}<button type="button" onclick={() => void act(() => serverDownloads.cancel(item))}>Cancel</button>{/if}
            {#if retryable(item)}<button type="button" onclick={() => void act(() => serverDownloads.retry(item))}>Retry</button>{/if}
          </div>
        </li>
      {/each}
    </ul>
  </section>
{/if}

<style>
  .server-downloads { padding: 10px 12px; border-bottom: 1px solid var(--line); }
  h3 { display: flex; gap: 8px; align-items: baseline; margin: 0 0 8px; font-size: 12px; letter-spacing: .04em; }
  h3 span { color: var(--muted); font-weight: 500; }
  ul { display: grid; gap: 8px; margin: 0; padding: 0; list-style: none; }
  .server-download { padding: 8px 10px; border: 1px solid var(--line); border-radius: 8px; }
  .server-download-head { display: flex; justify-content: space-between; gap: 8px; align-items: baseline; }
  .server-download-title { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 13px; }
  .server-download-phase { flex: none; padding: 1px 8px; border-radius: 999px; background: color-mix(in srgb, var(--accent) 16%, transparent); font-size: 11px; font-weight: 650; }
  [data-phase="available"] .server-download-phase, [data-phase="downloaded"] .server-download-phase { background: color-mix(in srgb, #2e9e5b 24%, transparent); }
  [data-phase="failed"] .server-download-phase { background: color-mix(in srgb, #d14 24%, transparent); }
  .server-download-detail, .server-download-message, .server-download-empty { margin: 3px 0 0; color: var(--muted); font-size: 12px; }
  .server-download-error { color: #d14; font-size: 12px; }
  progress { width: 100%; height: 6px; margin-top: 6px; }
  .server-download-actions { display: flex; gap: 6px; margin-top: 6px; }
  .server-download-actions:empty { display: none; }
</style>
