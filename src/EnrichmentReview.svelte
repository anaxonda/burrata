<script lang="ts">
  import { sheetDialog } from "./lib/sheet-dialog";
  import { untrack } from "svelte";
  import { enrichmentFieldList, enrichmentLooksLike, enrichmentSourceName, type EnrichmentItem } from "./lib/youtube-enrichment";
  type NativeCall = <T = unknown>(command: string, args?: Record<string, unknown>) => Promise<T>;
  type Page = { items: EnrichmentItem[]; total: number };
  let { open = false, call, onClose = () => {}, onChanged = () => {} }: {
    open?: boolean; call: NativeCall; onClose?: () => void; onChanged?: () => void;
  } = $props();
  let suggested = $state<Page>({ items: [], total: 0 });
  let applied = $state<Page>({ items: [], total: 0 });
  let busy = $state(false);
  let error = $state("");
  let epoch = 0;
  async function page(status: string, offset = 0): Promise<Page> {
    const response = await call<Partial<Page>>("list_enrichment_suggestions", { status, limit: 50, offset });
    return { items: Array.isArray(response?.items) ? response.items : [], total: Number(response?.total) || 0 };
  }
  async function load(message = "") {
    const mine = ++epoch;
    busy = true; error = message;
    try {
      const [next, done] = await Promise.all([page("suggested"), page("applied")]);
      if (mine === epoch) { suggested = next; applied = done; }
    } catch (failure) { if (mine === epoch) error = failure instanceof Error ? failure.message : String(failure); }
    finally { if (mine === epoch) busy = false; }
  }
  $effect(() => { if (!open) { epoch++; return; } untrack(() => void load()); });
  async function showMore() {
    if (busy) return;
    const mine = ++epoch;
    busy = true; error = "";
    try {
      const next = await page("applied", applied.items.length);
      if (mine !== epoch) return;
      const seen = new Set(applied.items.map(item => item.trackId));
      const items = next.items.filter(item => !seen.has(item.trackId));
      if (!items.length && applied.items.length < next.total) {
        await load("Applied changes have shifted. The list has been refreshed.");
        return;
      }
      applied = { items: [...applied.items, ...items], total: next.total };
    } catch (failure) { if (mine === epoch) error = failure instanceof Error ? failure.message : String(failure); }
    finally { if (mine === epoch) busy = false; }
  }
  async function act(command: string, item: EnrichmentItem) {
    if (busy) return;
    busy = true; error = "";
    try {
      const args: Record<string, unknown> = { trackId: item.trackId };
      if (command === "accept_enrichment_suggestion" && item.match?.source === "local-retag") {
        args.revision = item.updatedAt;
      }
      await call(command, args);
      onChanged();
    }
    catch (failure) { error = failure instanceof Error ? failure.message : String(failure); }
    busy = false;
    await load(error);
  }
  const retagTarget = (item: EnrichmentItem) => [item.match?.artist, item.match?.title].filter(Boolean).join(" · ");
  const label = (item: EnrichmentItem) => item.track?.title ?? item.trackId;
</script>
{#if open}
  <dialog use:sheetDialog={onClose} class="enrichment-review" aria-modal="true" aria-labelledby="enrichment-review-title">
    <header>
      <div><h2 id="enrichment-review-title">Review catalog suggestions</h2>
        <p>Review missing YouTube metadata and possible retags of local files. Accepting a retag merges the recordings. You can undo the merge here.</p></div>
      <button type="button" aria-label="Close suggestions review" onclick={onClose}>Close</button>
    </header>
    {#if error}<p class="enrichment-error" role="alert">{error}</p>{/if}
    {#if busy && !suggested.items.length && !applied.items.length}<p role="status">Loading suggestions…</p>{/if}
    <h3>Suggestions ({suggested.total})</h3>
    {#if suggested.items.length}
      <ul aria-label="Pending suggestions">{#each suggested.items as item (item.trackId)}
        <li><span><strong>{label(item)}</strong><small>{#if item.match?.source === "local-retag"}Looks like the same recording as {retagTarget(item)} (retagged)
            {:else}Looks like {enrichmentLooksLike(item.match)} · {enrichmentSourceName(item.match?.source)}{/if}</small></span>
          <button type="button" disabled={busy} onclick={() => void act("accept_enrichment_suggestion", item)}>Accept</button>
          <button type="button" disabled={busy} onclick={() => void act("dismiss_enrichment_suggestion", item)}>Dismiss</button></li>
      {/each}</ul>
    {:else if !busy}<p class="enrichment-empty">No suggestions are waiting.</p>{/if}
    <h3>Applied ({applied.total})</h3>
    {#if applied.items.length}
      <ul aria-label="Applied suggestions">{#each applied.items as item (item.trackId)}
        <li><span><strong>{label(item)}</strong><small>{#if item.match?.source === "local-retag"}Merged with {retagTarget(item)}
            {:else}Filled {enrichmentFieldList(item.changes)} · {enrichmentSourceName(item.match?.source)}{/if}</small></span>
          <button type="button" disabled={busy} onclick={() => void act("undo_enrichment", item)}>Undo</button></li>
      {/each}</ul>
      {#if applied.items.length < applied.total}
        <button type="button" disabled={busy} onclick={() => void showMore()}>Show more</button>
      {/if}
    {:else if !busy}<p class="enrichment-empty">No changes to undo.</p>{/if}
  </dialog>
{/if}
<style>
  .enrichment-review::backdrop{background:#0009}
  .enrichment-review{box-sizing:border-box;width:min(720px,calc(100vw - 32px));max-height:min(88vh,900px);overflow:auto;padding:1rem;border:1px solid var(--line,#454a50);border-radius:var(--preset-corner, 12px);background:var(--panel,#1d2024);color:inherit}
  .enrichment-review header{display:flex;justify-content:space-between;gap:1rem;align-items:start}
  .enrichment-review h2{margin:.1rem 0 .35rem;font-size:1.2rem}.enrichment-review h3{font-size:1rem;margin:1rem 0 .3rem}
  .enrichment-review header p,.enrichment-empty{margin:.25rem 0;color:var(--muted,#a3a8ae);font-size:.88rem}
  .enrichment-review ul{list-style:none;margin:.3rem 0;padding:0}
  .enrichment-review li{display:flex;gap:.45rem;align-items:center;padding:.5rem 0;border-bottom:1px solid var(--line,#454a50)}
  .enrichment-review li span{flex:1;display:grid;gap:.1rem}.enrichment-review li small{color:var(--muted,#a3a8ae)}
  .enrichment-error{color:var(--danger,#ff8c8c)}
</style>
