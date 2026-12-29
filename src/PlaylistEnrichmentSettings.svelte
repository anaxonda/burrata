<script lang="ts">
  import { onMount } from "svelte";
  import SettingRow from "./SettingRow.svelte";

  type Call = <T = unknown>(command: string, args?: Record<string, unknown>) => Promise<T>;
  type Status = { enabled: boolean; paused: boolean; running: boolean; playlists: number; tracks: number; done: number; remaining: number; skipped: number };

  let { call, desktop = false }: { call: Call; desktop?: boolean } = $props();
  let status = $state<Status | null>(null);
  let busy = $state(false);
  let message = $state("");

  async function load() {
    if (!desktop) return;
    try { status = await call<Status>("get_playlist_enrichment_status"); }
    catch (error) { message = String(error); }
  }
  onMount(() => { void load(); });

  async function toggle(enabled: boolean) {
    busy = true; message = "";
    try {
      status = await call<Status>("set_playlist_enrichment_enabled", { enabled });
      message = enabled ? "Playlist track enrichment is on." : "Playlist track enrichment is off.";
    } catch (error) { message = String(error); await load(); }
    finally { busy = false; }
  }

  const summary = $derived(status
    ? `${status.done} done · ${status.remaining} remaining · ${status.skipped} skipped${status.paused ? " · paused until restore review" : status.running ? " · working" : ""}`
    : "");
</script>

{#if desktop}
  <SettingRow id="playlist-enrichment-setting" label="Enrich playlist tracks" hint={`Looks up songs in public catalogs to fill missing playlist details. ${summary}`} infoLabel="About playlist track enrichment"
    info="For tracks in playlists you created (not account-linked or imported playlists), Burrata looks up an exact match — same title, artist and runtime — in public catalogs and fills a missing duration, ISRC, album or artist credits. It never replaces values you edited and skips ambiguous results. Runs slowly in the background.">
    <input type="checkbox" class="setting-switch" role="switch" aria-label="Enrich playlist tracks" disabled={busy || !status} checked={status?.enabled ?? true}
      onchange={(event) => void toggle(event.currentTarget.checked)} />
  </SettingRow>
  {#if message}<p role="status" class="playlist-enrichment-message">{message}</p>{/if}
{/if}

<style>
  .playlist-enrichment-message { margin: 4px 0 8px; font-size: 12px; color: var(--muted); }
</style>
