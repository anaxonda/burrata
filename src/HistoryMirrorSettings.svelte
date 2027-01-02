<script lang="ts">
  import { onMount } from "svelte";
  import InfoPopover from "./InfoPopover.svelte";

  type Call = <T = unknown>(command: string, args?: Record<string, unknown>) => Promise<T>;
  type HistoryMirrorOptions = { schemaVersion: number; recentDays: number | null };

  let { call, desktop = false }: { call: Call; desktop?: boolean } = $props();
  let options = $state<HistoryMirrorOptions>({ schemaVersion: 1, recentDays: null });
  let scope = $state<"all" | "recent">("all");
  let recentDays = $state(30);
  let busy = $state(false);
  let message = $state("");

  onMount(() => {
    if (!desktop) return;
    void call<HistoryMirrorOptions>("get_history_mirror_options")
      .then((saved) => {
        options = saved;
        scope = saved.recentDays === null ? "all" : "recent";
        recentDays = saved.recentDays ?? 30;
      })
      .catch((error) => { message = String(error); });
  });

  const validDays = $derived(Number.isInteger(recentDays) && recentDays >= 1 && recentDays <= 3650);
  // Autosave: each change to the scope or day count is applied immediately.
  async function save() {
    if (!desktop || scope === "recent" && !validDays) return;
    busy = true;
    message = "";
    try {
      const requested = { schemaVersion: 1, recentDays: scope === "recent" ? recentDays : null };
      options = await call<HistoryMirrorOptions>("set_history_mirror_options", { options: requested });
      try {
        await call("sync_playlists");
      } catch (error) {
        message = `History options saved, but playlist sync failed: ${String(error)}`;
        return;
      }
      message = scope === "all"
        ? "History options saved: all retained history will be included when Listening history is mirrored. Oversized histories are partitioned by month."
        : `History options saved: the last ${recentDays} days will be included when Listening history is mirrored. This scope is identified in its playlist title and metadata.`;
    } catch (error) {
      message = String(error);
    } finally {
      busy = false;
    }
  }
</script>

<section class="history-mirror-settings" aria-labelledby="history-mirror-settings-title">
  <div class="history-mirror-heading"><h3 id="history-mirror-settings-title">Listening history copy</h3><InfoPopover label="About the listening history copy">Choose which retained history to include when the Listening history playlist is written to a local M3U copy. These options apply when playlist files are kept in sync and Listening history is included.</InfoPopover></div>
  {#if !desktop}
    <p>History copy settings require the Burrata desktop app.</p>
  {:else}
    <p>History included in the Listening history M3U copy.</p>
    <div class="history-mirror-scope" role="radiogroup" aria-label="History to include">
      <label><input type="radio" name="history-mirror-scope" value="all" bind:group={scope} disabled={busy} onchange={() => { scope = "all"; void save(); }} /> All retained history</label>
      <label><input type="radio" name="history-mirror-scope" value="recent" bind:group={scope} disabled={busy} onchange={() => { scope = "recent"; void save(); }} /> Recent history</label>
    </div>
    {#if scope === "recent"}
      <label class="history-mirror-days" for="history-mirror-recent-days">Days to include
        <input id="history-mirror-recent-days" type="number" min="1" max="3650" step="1" bind:value={recentDays} disabled={busy} onchange={() => void save()} />
      </label>
      {#if !validDays}<small role="alert">Enter 1 to 3650 days.</small>{:else}<small>The limit is shown in the exported playlist name.</small>{/if}
    {/if}
    {#if message}<p role="status">{message}</p>{/if}
  {/if}
</section>

<style>
  .history-mirror-settings{display:grid;gap:8px;padding:10px 0;border-top:1px solid var(--line)}
  .history-mirror-heading{display:flex;align-items:center;gap:8px}
  .history-mirror-settings h3,.history-mirror-settings p{margin:0}
  .history-mirror-settings h3{font-size:13px;font-weight:600}
  .history-mirror-settings p,.history-mirror-settings small{color:var(--muted);font-size:12px;line-height:1.45}
  .history-mirror-scope{display:flex;flex-wrap:wrap;gap:4px 16px}
  .history-mirror-settings label{display:flex;flex-direction:row;align-items:center;gap:8px;margin:0;font-size:12px;color:var(--text)}
  /* Radios keep their native size (the settings-wide label > input rule would
     stretch them) so each option stays on one line. */
  .history-mirror-scope label{white-space:nowrap}
  .history-mirror-scope input[type="radio"]{flex:none;width:auto;max-width:none;margin:0;accent-color:var(--accent)}
  .history-mirror-settings input[type="number"]{max-width:110px;padding:6px 8px;border:1px solid var(--line);border-radius:var(--preset-corner, 7px);background:var(--surface);color:var(--text);font:inherit}
</style>
