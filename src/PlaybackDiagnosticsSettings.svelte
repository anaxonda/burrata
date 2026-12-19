<script lang="ts">
  import SettingChoice from "./SettingChoice.svelte";
  import SettingsDisclosure from "./SettingsDisclosure.svelte";
  import { onMount } from "svelte";
  import InfoPopover from "./InfoPopover.svelte";
  import SettingRow from "./SettingRow.svelte";

  export type PlaybackDiagnosticsStatus = { enabled: boolean; eventCount: number; maxEvents: number; droppedEvents?: number; nativeEventCount?: number; maxNativeEvents?: number; droppedNativeEvents?: number };
  type ExportResult = { cancelled: boolean; path?: string; eventCount?: number };
  type NativeCall = <T = unknown>(command: string, args?: Record<string, unknown>) => Promise<T>;
  let { enabled, onEnabledChange, call }: {
    enabled: boolean;
    onEnabledChange: (enabled: boolean) => void | Promise<void>;
    call: NativeCall;
  } = $props();

  let status = $state<PlaybackDiagnosticsStatus | null>(null);
  let loading = $state(false);
  let working = $state(false);
  let error = $state("");
  let message = $state("");
  let browserPlayback = $state("not_tested");
  let alternateNetworkPlayback = $state("not_tested");
  let vpn = $state("unknown");
  let requestEpoch = 0;
  onMount(() => { void refresh(); });

  async function refresh() {
    const epoch = ++requestEpoch;
    loading = true;
    error = "";
    try {
      const result = await call<PlaybackDiagnosticsStatus>("get_playback_diagnostics_status");
      if (epoch === requestEpoch) status = result;
    } catch (failure) {
      if (epoch === requestEpoch) error = failure instanceof Error ? failure.message : String(failure);
    } finally {
      if (epoch === requestEpoch) loading = false;
    }
  }
  async function toggle(enabledNow: boolean) {
    working = true; error = ""; message = "";
    try {
      await onEnabledChange(enabledNow);
      await refresh();
      message = enabledNow ? "Playback diagnostics enabled." : "Playback diagnostics disabled.";
    } catch (failure) { error = failure instanceof Error ? failure.message : String(failure); }
    finally { working = false; }
  }
  async function clearEvents() {
    working = true; error = ""; message = "";
    try {
      await call("clear_playback_diagnostics");
      await refresh();
      message = "Playback diagnostic events cleared.";
    } catch (failure) { error = failure instanceof Error ? failure.message : String(failure); }
    finally { working = false; }
  }
  async function exportReport() {
    working = true; error = ""; message = "";
    try {
      const testerObservations = browserPlayback === "not_tested" && alternateNetworkPlayback === "not_tested" && vpn === "unknown"
        ? null : {browserPlayback,alternateNetworkPlayback,vpn};
      const result = await call<ExportResult>("export_playback_diagnostics", {testerObservations});
      if (result?.cancelled) message = "Export cancelled.";
      else if (result?.path) message = `Exported ${result.eventCount ?? status?.eventCount ?? 0} playback diagnostic events to ${result.path}. No report was uploaded.`;
      else message = "Playback diagnostics exported.";
    } catch (failure) { error = failure instanceof Error ? failure.message : String(failure); }
    finally { working = false; }
  }
</script>

<SettingsDisclosure class="playback-diagnostics" headingId="playback-diagnostics-title" title="Playback reports">
  <div class="heading"><p class="settings-group-hint">Record, reproduce the playback problem, then export before closing Burrata.</p><InfoPopover label="About playback reports">Reports include timestamps, public source links, playback stages and redacted errors. They exclude credentials, signed stream URLs, private-link tokens, titles and user-agent strings. Events stay in memory until exported. Export saves a file; it does not upload a report.</InfoPopover></div>
  <SettingRow label="Record playback problems">
    <input type="checkbox" class="setting-switch" role="switch" aria-label="Enable playback diagnostics" checked={enabled} disabled={working} onchange={event => void toggle(event.currentTarget.checked)} />
  </SettingRow>
  <SettingRow label="Report" hint="Saves a file; nothing is uploaded." wrap={false}>
    <button class="export" type="button" disabled={working} onclick={() => void exportReport()}>{working ? "Working…" : "Export report…"}</button>
  </SettingRow>
  <details class="report-details"><summary>Report details</summary>
    {#if loading}<p role="status">Loading diagnostics status…</p>
    {:else if status}<p class="diagnostics-count" role="status">{status.eventCount} of {status.maxEvents} source events stored{#if status.droppedEvents} · {status.droppedEvents} older source events dropped{/if} · {status.enabled ? "logging enabled" : "logging disabled"}{#if status.maxNativeEvents} · {status.nativeEventCount ?? 0} of {status.maxNativeEvents} Native timeline events{#if status.droppedNativeEvents} · {status.droppedNativeEvents} older Native events dropped{/if}{/if}</p>
    {:else}<p class="diagnostics-count">Diagnostics status is unavailable.</p>{/if}
    <div class="diagnostics-actions">
      <button type="button" disabled={working || loading} onclick={() => void refresh()}>Refresh status</button>
      <button type="button" disabled={working || !(status?.eventCount || status?.nativeEventCount)} onclick={() => void clearEvents()}>Clear diagnostic events</button>
    </div>
    <details><summary>Optional reproduction details</summary>
      <p>For the same failing source, record comparisons you have tried. These choices are included in the exported report.</p>
      <div class="diagnostic-choice"><span>Same source in browser</span><SettingChoice label="Same source in browser" value={browserPlayback} options={[{value:"not_tested",label:"Not tested"},{value:"works",label:"Plays"},{value:"fails",label:"Fails"}]} onchange={value => { browserPlayback = value as typeof browserPlayback; }} /></div>
      <div class="diagnostic-choice"><span>Same source on another network</span><SettingChoice label="Same source on another network" value={alternateNetworkPlayback} options={[{value:"not_tested",label:"Not tested"},{value:"works",label:"Plays"},{value:"fails",label:"Fails"}]} onchange={value => { alternateNetworkPlayback = value as typeof alternateNetworkPlayback; }} /></div>
      <div class="diagnostic-choice"><span>VPN during reproduction</span><SettingChoice label="VPN during reproduction" value={vpn} options={[{value:"unknown",label:"Unknown"},{value:"enabled",label:"Enabled"},{value:"disabled",label:"Disabled"}]} onchange={value => { vpn = value as typeof vpn; }} /></div>
    </details>
  </details>
  {#if message}<p role="status" class="diagnostics-message">{message}</p>{/if}
  {#if error}<p role="alert" class="diagnostics-error">{error}</p>{/if}
</SettingsDisclosure>

<style>
  .heading{display:flex;align-items:center;gap:.4rem}.report-details{font-size:.82rem}.report-details > :not(summary){margin-top:.55rem}.report-details label{display:flex;flex-direction:column;align-items:stretch;gap:.35rem;margin:.55rem 0 0}
  p{margin:0;color:var(--muted,#a3a8ae);font-size:12px;line-height:1.45}.report-details > summary{cursor:pointer;padding:8px 0;font-size:12px}
  .diagnostics-count{font-size:.78rem}.diagnostics-actions{display:flex;gap:.45rem;flex-wrap:wrap}
  
  button:disabled{opacity:.55;cursor:not-allowed}.diagnostics-message{color:var(--success,#75d49a)}.diagnostics-error{color:var(--danger,#ff8c8c)}
</style>
