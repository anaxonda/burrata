<script lang="ts">
  import SettingChoice from "./SettingChoice.svelte";
  import { loudnessMeasurementSourceLabel, type LoudnessAnalysisJobStatus, type LoudnessPlaybackStatus, type LoudnessSettings as Settings, type NormalizationMode } from "./lib/loudness-normalization";
  import SettingRow from "./SettingRow.svelte";
  import { call } from "./lib/api";

  let { part = "mode", settings, onSettingsSaved, playbackStatus = null, analysisJob = null, pendingAnalysisCount = 0, analysisMessage = "", onCancelAnalysis, onRetryAnalysis }: {
    part?: "mode" | "idle";
    settings: Settings;
    onSettingsSaved: (settings: Settings) => void | Promise<void>;
    playbackStatus?: LoudnessPlaybackStatus | null;
    analysisJob?: LoudnessAnalysisJobStatus | null;
    pendingAnalysisCount?: number;
    analysisMessage?: string;
    onCancelAnalysis?: () => void;
    onRetryAnalysis?: () => void;
  } = $props();

  const mac = typeof navigator !== "undefined" && /Macintosh/i.test(navigator.userAgent) && !(navigator.maxTouchPoints > 1);
  let mode = $derived(settings.mode);
  let saveError = $state("");

  async function changeMode(value: string): Promise<void> {
    if (value !== "off" && value !== "track" && value !== "album") return;
    await save({ ...settings, mode: value as NormalizationMode });
  }

  async function changeOnline(value: string) {
    if (value === "played" || value === "wifi" || value === "always") {
      await save({ ...settings, measureOnlineSongs: value });
    }
  }

  async function save(next: Settings) {
    saveError = "";
    try {
      await call("set_loudness_settings", { settings: next });
      await onSettingsSaved(next);
    } catch (error) {
      saveError = error instanceof Error ? error.message : "Could not save loudness settings.";
    }
  }

  async function changeAnalyzeWhenIdle(enabled: boolean): Promise<void> {
    saveError = "";
    const next: Settings = { ...settings, analyzeWhenIdle: enabled };
    try { await call("set_loudness_settings", { settings: next }); await onSettingsSaved(next); }
    catch (error) { saveError = error instanceof Error ? error.message : "Could not save the idle analysis setting."; }
  }

  function statusMessage(): string {
    if (mode === "off") return "Off: playback levels are unchanged.";
    if (playbackStatus?.status === "off") return "Waiting for playback to select normalization.";
    if (!playbackStatus || playbackStatus.status === "unavailable") return playbackStatus?.reason ?? "Waiting for a trusted measurement for this audio source.";
    const source = loudnessMeasurementSourceLabel(playbackStatus.measurementSource);
    if (playbackStatus.status === "album_fallback_track") {
      return playbackStatus.reason
        ? `Using track gain${gainText()} · ${source}. ${playbackStatus.reason}`
        : `Using track gain because trusted album analysis is unavailable${gainText()} · ${source}.`;
    }
    return `Applied ${gainText().trim()} · ${source}.${playbackStatus.reason ? ` ${playbackStatus.reason}` : ""}`;
  }

  function gainText(): string {
    const gain = playbackStatus?.appliedGainDb;
    if (typeof gain !== "number" || !Number.isFinite(gain)) return "";
    return ` ${gain > 0 ? "+" : ""}${gain.toFixed(1)} dB`;
  }
</script>

{#if part === "idle"}
  <SettingRow id="loudness-idle-setting" label="Analyze loudness only while paused" hint="Keeps playback responsive." info="Whole-file analysis uses CPU and disk. Pending selected work is kept for this session. Resuming playback cancels the current pass and queues those tracks again; nothing is scanned automatically at startup.">
    <input class="setting-switch idle-option" type="checkbox" checked={settings.analyzeWhenIdle} onchange={event => changeAnalyzeWhenIdle(event.currentTarget.checked)} />
  </SettingRow>
  {#if saveError}<p class="loudness-error" role="alert">{saveError}</p>{/if}
{:else}
  <SettingRow id="loudness-title" label="Even out volume" infoLabel="About loudness normalization" info="Each track: all songs sound about equally loud. Good for playlists and shuffle. Album: quiet and loud songs on an album stay that way. Good for whole albums.">
    <SettingChoice label="Loudness normalization mode" value={mode} options={[{value:"off",label:"Off"},{value:"track",label:"Each track"},{value:"album",label:"Album"}]} onchange={changeMode} />
  </SettingRow>
  {#if saveError}<p class="loudness-error" role="alert">{saveError}</p>{/if}
  {#if mode === "album"}
    <SettingRow id="loudness-online-setting" label="Measure online songs" info={`Only while played uses no extra data. Measuring ahead loads the whole album (about 50 MB). Mobile data charges may apply. ${mac ? "Ahead on Wi-Fi loads nothing ahead because macOS can’t confirm an unmetered connection." : "Ahead on Wi-Fi waits if Burrata can’t tell whether the connection is metered."}`}>
      <SettingChoice label="Measure online songs" value={settings.measureOnlineSongs ?? "played"} options={[{value:"played",label:"Only while played"},{value:"wifi",label:"Ahead on Wi-Fi"},{value:"always",label:"Always ahead"}]} onchange={changeOnline} />
    </SettingRow>
  {/if}
  {#if mode !== "off"}<p class="loudness-status" role="status">{statusMessage()}</p>{/if}
  {#if analysisJob || pendingAnalysisCount || analysisMessage}<section class="analysis-status" aria-label="Selected loudness analysis">
    {#if analysisJob}<p>{analysisJob.status === "completed" ? "Analysis complete" : analysisJob.status === "failed" ? "Analysis failed: " + (analysisJob.error ?? "unknown error") : analysisJob.status === "cancelled" ? "Analysis paused" : "Analyzing " + analysisJob.completed + " of " + analysisJob.total + " selected tracks"}</p>{#if analysisJob.status === "queued" || analysisJob.status === "running"}<progress max={analysisJob.total || 1} value={analysisJob.completed}></progress>{/if}{/if}
    {#if pendingAnalysisCount}<p>{pendingAnalysisCount} explicitly selected tracks queued until playback is idle.</p>{/if}
    {#if analysisMessage}<p>{analysisMessage}</p>{/if}
    <div>{#if onCancelAnalysis && (analysisJob?.status === "queued" || analysisJob?.status === "running" || pendingAnalysisCount)}<button type="button" onclick={onCancelAnalysis}>Cancel loudness analysis</button>{/if}{#if onRetryAnalysis && pendingAnalysisCount && (!analysisJob || analysisJob.status === "failed" || analysisJob.status === "cancelled")}<button type="button" onclick={onRetryAnalysis}>Retry selected analysis</button>{/if}</div>
  </section>{/if}
{/if}

<style>
  p{margin:0 0 6px;color:var(--muted,#a3a8ae);font-size:12px;line-height:1.45}
  .loudness-status{padding-left:2px}
  .loudness-error{color:var(--danger,#ff8c8c)}
  .analysis-status{display:grid;gap:.4rem;margin:4px 0 8px;padding:.65rem;border:1px solid var(--line,#454a50);border-radius:var(--preset-corner, 7px)}.analysis-status div{display:flex;gap:.5rem}.analysis-status progress{width:100%}
</style>
