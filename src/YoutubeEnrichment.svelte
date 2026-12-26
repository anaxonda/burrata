<script lang="ts">
  import { untrack } from "svelte";
  import { call } from "./lib/api";
  import type { Track } from "./lib/types";
  import { artistIsOnlyChannel } from "./lib/channel-artist";
  import { cleanErrorText } from "./lib/not-shared";
  import { webDevice } from "./lib/web-device.svelte";
  import { catalogLookupArguments, enrichmentFieldList, enrichmentLooksLike, enrichmentSourceName, type DisplayLookup, type EnrichmentItem } from "./lib/youtube-enrichment";
  let { track, onChanged = () => {} }: { track: Track; onChanged?: () => void } = $props();
  let item = $state<EnrichmentItem | null>(null);
  let busy = $state(false);
  let status = $state("");
  /** What a guest's lookup found: shown here only, never saved with the host. */
  let found = $state<DisplayLookup | null>(null);
  const guest = $derived(Boolean(webDevice.active?.guest));
  let epoch = 0;
  const isYoutube = $derived(track.provider === "youtube" && !track.playbackRange);
  const named = $derived(Boolean(track.artist?.trim()) && !artistIsOnlyChannel(track));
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
    const saved = isYoutube && !guest;
    untrack(() => { status = ""; found = null; if (saved) void load(id); else { epoch++; item = null; } });
  });
  async function act(command: string, message: string) {
    if (busy) return;
    busy = true; status = "";
    try {
      const response = await call<EnrichmentItem & { outcome?: string }>(command, { trackId: track.id });
      item = response ?? null;
      status = response?.outcome === "noMatch" ? "No confident match found." : message;
      onChanged();
    } catch (failure) { status = cleanErrorText(String(failure)); } finally { busy = false; }
  }
  /** The guest's lookup reads the public catalogs only: "enrich_youtube_track" would write to the host's library. */
  async function lookUpForGuest() {
    if (busy) return;
    const id = track.id, mine = epoch;
    busy = true; status = ""; found = null;
    try {
      const response = await call<DisplayLookup>("resolve_youtube_display_artist", catalogLookupArguments(track));
      if (id !== track.id || mine !== epoch) return;
      // A name read from the channel alone is no catalog match.
      if (response?.resolved && response.basis === "catalog") found = response;
      else status = "No confident match found.";
    } catch (failure) {
      if (id === track.id && mine === epoch) status = cleanErrorText(String(failure));
    } finally { busy = false; }
  }
</script>
{#if isYoutube && (!guest || webDevice.allowed.search) && (item?.state === "suggested" || item?.state === "applied" || (missing && item?.state !== "dismissed") || status)}
<section class="youtube-enrichment" aria-label="Catalog suggestion">
  {#if item?.state === "suggested"}
    <p>Looks like <strong>{enrichmentLooksLike(item.match)}</strong> <small>({enrichmentSourceName(item.match?.source)})</small> ·
      <button type="button" disabled={busy} onclick={() => void act("accept_enrichment_suggestion", "Suggestion applied.")}>Accept</button>
      <button type="button" disabled={busy} onclick={() => void act("dismiss_enrichment_suggestion", "Suggestion dismissed.")}>Dismiss</button></p>
  {:else if item?.state === "applied"}
    <p>Filled {enrichmentFieldList(item.changes)} from {enrichmentSourceName(item.match?.source)}. <button type="button" disabled={busy} onclick={() => void act("undo_enrichment", "Enrichment undone.")}>Undo</button></p>
  {:else if found}
    <p>Looks like <strong>{enrichmentLooksLike(found)}</strong></p>
  {:else if missing && item?.state !== "dismissed"}
    <p>This video has no {named ? "album" : "artist"} yet. <button type="button" disabled={busy} onclick={() => void (guest ? lookUpForGuest() : act("enrich_youtube_track", "Lookup finished."))}>{busy ? "Looking up…" : "Look up in catalogs"}</button></p>
  {/if}
  {#if status}<p role="status">{status}</p>{/if}
</section>
{/if}
<style>
  .youtube-enrichment{margin:.5rem 0;padding:.5rem .65rem;border-left:3px solid var(--accent,#9dbfff);background:#ffffff08;font-size:.88rem}
  .youtube-enrichment p{margin:.15rem 0}.youtube-enrichment small{color:var(--muted,#a3a8ae)}
</style>
