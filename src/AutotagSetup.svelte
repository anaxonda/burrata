<script lang="ts">
  import SettingRow from "./SettingRow.svelte";
  export type AutotagDependency = {
    name: string;
    available: boolean;
    version?: string | null;
    message?: string;
  };

  let {
    part = "all",
    enabled = true,
    shazamFallback = true,
    dependencies = [],
    fpcalcAvailable,
    songrecAvailable,
    acoustIdConfigured = false,
    acoustidBuiltinKeyAvailable = false,
    busy = false,
    error = "",
    onChange,
    onChanged,
    onShazamChange,
    onSave,
    onConfigureAcoustId,
  }: {
    /** "main" is the Downloads row; "advanced" holds the fallback and tool details. */
    part?: "all" | "main" | "advanced";
    enabled?: boolean;
    shazamFallback?: boolean;
    dependencies?: AutotagDependency[];
    fpcalcAvailable?: boolean;
    songrecAvailable?: boolean;
    acoustIdConfigured?: boolean;
    acoustidBuiltinKeyAvailable?: boolean;
    busy?: boolean;
    error?: string;
    onChange?: (enabled: boolean) => void;
    onChanged?: (settings: { enabled: boolean; shazamFallback: boolean }) => void;
    onShazamChange?: (enabled: boolean) => void;
    onSave?: () => void;
    onConfigureAcoustId?: () => void;
  } = $props();
  const toolStatuses = $derived(dependencies.length ? dependencies : [
    ...(fpcalcAvailable === undefined ? [] : [{ name: "fpcalc", available: fpcalcAvailable }]),
    ...(songrecAvailable === undefined ? [] : [{ name: "songrec", available: songrecAvailable }]),
  ]);
  const ready = $derived(toolStatuses.length === 0 || toolStatuses.every((item) => item.available));
  function updateEnabled(value: boolean) { onChange?.(value); onChanged?.({ enabled: value, shazamFallback }); }
  function updateFallback(value: boolean) { onShazamChange?.(value); onChanged?.({ enabled, shazamFallback: value }); }
</script>

{#if part === "all" || part === "main"}
  <SettingRow id="autotag-title" label="Tag new downloads" hint="Looks up missing details online and writes them into downloaded files." infoLabel="About automatic tagging" info="When a new download finishes, Burrata can fill artist, title, and recording date from a strong match. Uncertain matches stay in review, and manual edits are protected.">
    <input type="checkbox" class="setting-switch" role="switch" checked={enabled} disabled={busy} onchange={(event) => updateEnabled(event.currentTarget.checked)} />
  </SettingRow>
  {#if !ready}<p class="autotag-note">Some fingerprint tools need setup. See Advanced.</p>{/if}
{/if}
{#if part === "all" || part === "advanced"}
  <SettingRow id="autotag-shazam-setting" label="Use Shazam as a fallback" hint="If text matching fails, sends an audio fingerprint to Shazam.">
    <input type="checkbox" class="setting-switch" role="switch" checked={shazamFallback} disabled={!enabled || busy || (!onShazamChange && !onChanged)} onchange={(event) => updateFallback(event.currentTarget.checked)} />
  </SettingRow>
  <SettingRow label="AcoustID" hint={acoustIdConfigured ? "Connection configured" : acoustidBuiltinKeyAvailable ? "Built-in key available · Recognition off" : "Optional audio fingerprint lookup"} wrap={false}>
    <button type="button" onclick={onConfigureAcoustId} disabled={!onConfigureAcoustId}>{acoustIdConfigured ? "Manage connection" : acoustidBuiltinKeyAvailable ? "Configure recognition" : "Set up connection"}</button>
  </SettingRow>
  {#if toolStatuses.length}
    <details class="dependencies">
      <summary>Fingerprint tools · {ready ? "Ready" : "Needs setup"}</summary>
      <ul>
        {#each toolStatuses as dependency (dependency.name)}
          <li class:missing={!dependency.available}>
            <span class="indicator" aria-hidden="true">{dependency.available ? "✓" : "!"}</span>
            <span><strong>{dependency.name}</strong>{#if dependency.version}<small>{dependency.version}</small>{:else if dependency.message}<small>{dependency.message}</small>{/if}</span>
            <span class="dependency-status">{dependency.available ? "Available" : "Not found"}</span>
          </li>
        {/each}
      </ul>
    </details>
  {/if}
{/if}
{#if error}<p class="error" role="alert">{error}</p>{/if}
{#if onSave}<div class="actions"><button class="primary" type="button" disabled={busy} onclick={onSave}>{busy ? "Saving…" : "Save tagging settings"}</button></div>{/if}

<style>
  .autotag-note { margin:0 0 6px; color:var(--warning); font-size:11px; }
  .dependencies { padding:10px 0 0; color:var(--muted); }
  .dependencies summary { cursor:pointer; font-size:12px; }
  .dependencies ul { display:grid; gap:10px; margin:12px 0 0; padding:0; list-style:none; }
  .dependencies li { display:grid; grid-template-columns:18px minmax(0,1fr) auto; align-items:center; gap:8px; font-size:11px; }
  .dependencies li>span:nth-child(2) { display:grid; gap:2px; min-width:0; }
  .dependencies li strong { color:var(--text); font-weight:550; }
  .dependencies li small { color:var(--muted); }
  .indicator { color:var(--accent); font-size:13px; }.missing .indicator,.missing .dependency-status { color:var(--warning); }
  .dependency-status { font-size:10px; }
  .error { color:var(--danger); font-size:11px; }
  .actions { display:flex; justify-content:flex-end; margin-top:13px; }
  .actions button { min-height:36px; padding:8px 12px; }
</style>
