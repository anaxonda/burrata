<script lang="ts">
  import { untrack } from "svelte";
  import { call } from "./lib/api";
  import type { Track } from "./lib/types";
  import { enrichmentFieldList, enrichmentLooksLike, enrichmentSourceName, type EnrichmentItem } from "./lib/youtube-enrichment";
  let { track, onChanged = () => {} }: { track: Track; onChanged?: () => void } = $props();
  let item = $state<EnrichmentItem | null>(null);
  let busy = $state(false);
  let status = $state("");
  let epoch = 0;
  const isYoutube = $derived(track.provider === "youtube" && !track.playbackRange);
  const missing = $derived(!track.artist?.trim() || !track.album?.trim());
  async function load(id: string) {
    const mine = ++epoch;
    try {
      const response = await call<{ item?: EnrichmentItem | null }>("list_enrichment_suggestions", { trackId: id });
      if (mine === epoch) item = response?.item ?? null;
    } catch { if (mine === epoch) item = null; }
  }
  $effect(() => {
    const id = track.id; track.artist; track.album;
    untrack(() => { status = ""; if (isYoutube) void load(id); else item = null; });
  });
  async function act(command: string, message: string) {
    if (busy) return;
    busy = true; status = "";
    try {
      const response = await call<EnrichmentItem & { outcome?: string }>(command, { trackId: track.id });
      item = response ?? null;
      status = response?.outcome === "noMatch" ? "No confident match found." : message;
      onChanged();
    } catch (failure) { status = String(failure); } finally { busy = false; }
  }
</script>
{#if isYoutube && (item?.state === "suggested" || item?.state === "applied" || (missing && item?.state !== "dismissed") || status)}
<section class="youtube-enrichment" aria-label="Catalog suggestion">
  {#if item?.state === "suggested"}
    <p>Looks like <strong>{enrichmentLooksLike(item.match)}</strong> <small>({enrichmentSourceName(item.match?.source)})</small> ·
      <button type="button" disabled={busy} onclick={() => void act("accept_enrichment_suggestion", "Suggestion applied.")}>Accept</button>
      <button type="button" disabled={busy} onclick={() => void act("dismiss_enrichment_suggestion", "Suggestion dismissed.")}>Dismiss</button></p>
  {:else if item?.state === "applied"}
    <p>Filled {enrichmentFieldList(item.changes)} from {enrichmentSourceName(item.match?.source)}. <button type="button" disabled={busy} onclick={() => void act("undo_enrichment", "Enrichment undone.")}>Undo</button></p>
  {:else if missing && item?.state !== "dismissed"}
    <p>This video has no {track.artist?.trim() ? "album" : "artist"} yet. <button type="button" disabled={busy} onclick={() => void act("enrich_youtube_track", "Lookup finished.")}>{busy ? "Looking up…" : "Look up in catalogs"}</button></p>
  {/if}
  {#if status}<p role="status">{status}</p>{/if}
</section>
{/if}
<style>
  .youtube-enrichment{margin:.5rem 0;padding:.5rem .65rem;border-left:3px solid var(--accent,#9dbfff);background:#ffffff08;font-size:.88rem}
  .youtube-enrichment p{margin:.15rem 0}.youtube-enrichment small{color:var(--muted,#a3a8ae)}
</style>
