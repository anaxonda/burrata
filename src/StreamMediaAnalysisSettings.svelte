<script lang="ts">
  import SettingRow from "./SettingRow.svelte";
  import StreamAnalysisAction from "./StreamAnalysisAction.svelte";
  import StreamMediaAnalysisAction, { type StreamMediaAnalysisActionState } from "./StreamMediaAnalysisAction.svelte";
  import type { StreamAnalysisActionState } from "./StreamAnalysisAction.svelte";
  let {
    enabled, status = "", onEnabledChange,
    mediaEligible = false, mediaState = "idle", mediaStatus = "", onMediaStart = () => {}, onMediaCancel = () => {},
    observedEligible = false, observedState = "idle", observedStatus = "", observedResult = "", cachedResult = "", onObservedStart = () => {}, onObservedCancel = () => {},
    localEligible = false, localBusy = false, localStatus = "", onLocalStart = () => {}, onLocalCancel = () => {},
  }: {
    enabled: boolean; status?: string; onEnabledChange: (enabled: boolean) => void;
    mediaEligible?: boolean; mediaState?: StreamMediaAnalysisActionState; mediaStatus?: string;
    onMediaStart?: () => void; onMediaCancel?: () => void;
    observedEligible?: boolean; observedState?: StreamAnalysisActionState; observedStatus?: string; observedResult?: string; cachedResult?: string;
    onObservedStart?: () => void; onObservedCancel?: () => void;
    localEligible?: boolean; localBusy?: boolean; localStatus?: string;
    onLocalStart?: () => void; onLocalCancel?: () => void;
  } = $props();
</script>

<SettingRow id="stream-media-analysis-setting" label="Analyze full streamed tracks in background" hint="Find BPM, key, and a full waveform while you listen." infoLabel="About streamed track analysis" info="One eligible stream at a time is analyzed locally, up to 15 minutes. This uses network and CPU. Audio is not saved and track metadata is unchanged.">
  <input
    type="checkbox"
    class="setting-switch" role="switch"
    aria-label="Analyze full streamed tracks in background"
    checked={enabled}
    onchange={(event) => onEnabledChange(event.currentTarget.checked)}
  />
</SettingRow>

{#if status && !(mediaEligible || mediaState !== "idle")}<p class="analysis-status" role="status">{status}</p>{/if}
{#if mediaEligible || mediaState !== "idle"}
  <div class="stream-media-analysis-control">
    <StreamMediaAnalysisAction eligible={mediaEligible} state={mediaState} status={mediaStatus || status} onStart={onMediaStart} onCancel={onMediaCancel} />
    {#if mediaStatus || status}<small role="status">{mediaStatus || status}</small>{/if}
  </div>
{/if}
{#if observedEligible || observedState !== "idle"}
  <div class="stream-media-analysis-control">
    <StreamAnalysisAction eligible={observedEligible} state={observedState} onStart={onObservedStart} onCancel={onObservedCancel} />
    {#if observedStatus}<small role="status">{observedStatus}</small>{/if}
    {#if observedResult}<small>{observedResult}</small>{/if}
  </div>
{/if}
{#if cachedResult}<div class="stream-media-analysis-control"><small role="status">{cachedResult}</small></div>{/if}
{#if localEligible}
  <div class="local-waveform-analysis-control">
    <div class="local-waveform-analysis-copy">
      <strong>Local file waveform</strong>
      <small>Local waveforms are analyzed automatically when needed and reused later.</small>
    </div>
    <div class="local-waveform-analysis-action">
      {#if localBusy}<button type="button" aria-label="Cancel waveform analysis" onclick={onLocalCancel}>Cancel waveform analysis</button>
      {:else}<button type="button" aria-label="Analyze full local waveform" onclick={onLocalStart}>{localStatus === "Full local waveform ready." ? "Full waveform ready" : "Analyze full file waveform"}</button>{/if}
      {#if localStatus}<small role="status">{localStatus}</small>{/if}
    </div>
  </div>
{/if}

<style>
  .stream-media-analysis-control{display:flex;align-items:center;gap:.65rem;flex-wrap:wrap;margin:.35rem 0 .65rem}
  .stream-media-analysis-control small{color:var(--muted,#aeb8b3);font-size:.82rem}
  .local-waveform-analysis-control{display:grid;gap:.55rem;margin:.75rem 0 .65rem;padding:.7rem .8rem;border:1px solid var(--line,#35413c);border-radius:var(--preset-corner, 8px);background:color-mix(in srgb,var(--surface,#1a211e) 72%,transparent)}
  .local-waveform-analysis-copy{display:grid;gap:.25rem;max-width:60rem}
  .local-waveform-analysis-copy strong{font-size:.9rem}
  .local-waveform-analysis-copy small,.local-waveform-analysis-action small{color:var(--muted,#aeb8b3);font-size:.82rem;line-height:1.45}
  .local-waveform-analysis-action{display:flex;align-items:center;gap:.65rem;flex-wrap:wrap}
  .local-waveform-analysis-action button{min-height:2rem}
</style>
