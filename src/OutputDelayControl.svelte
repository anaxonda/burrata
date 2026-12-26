<script lang="ts">
  import { describeDelay, formatSeconds, type OutputDelayRecord } from "./lib/output-delay";

  let { record, busy = false, pending = null, error = "", measureNote = "", tapBeatNote = "", onMeasure, onTapBeat, onTapClicks, onRemoveBeat, onAccept, onDiscard, onReset }: {
    record: OutputDelayRecord | null;
    busy?: boolean;
    pending?: { delayMs: number; confidence?: number; spreadMs?: number } | null;
    error?: string;
    /** Why measuring is unavailable here (empty when it is available). */
    measureNote?: string;
    /** Why "Tap to the beat" is unavailable for this song (empty when available). */
    tapBeatNote?: string;
    onMeasure?: (method: "signal" | "music") => void;
    /** Null hides "Tap to the beat" (guests have no beat effects to fix). */
    onTapBeat?: (() => void) | null;
    onTapClicks?: () => void;
    /** Present only when this song has a beat correction. */
    onRemoveBeat?: () => void;
    onAccept?: () => void;
    onDiscard?: () => void;
    onReset?: () => void;
  } = $props();
  const canReset = $derived(Boolean(record && (record.measuredDelayMs != null || record.manualAdjustMs !== 0)));
</script>

<div class="od" data-output-delay>
  <p class="od-line" role="status">{record ? describeDelay(record) : "Looking for the output device…"}</p>
  {#if pending}
    <p class="od-confirm" role="alert">{pending.spreadMs != null ? "Tapped" : "Measured"} {formatSeconds(pending.delayMs)} ({pending.spreadMs != null ? `taps within ±${pending.spreadMs} ms` : `match strength ${(pending.confidence ?? 0).toFixed(0)}`}). System {record?.systemDelayMs == null ? "unknown" : formatSeconds(record.systemDelayMs)}, previous measurement {record?.measuredDelayMs == null ? "none" : formatSeconds(record.measuredDelayMs)}. Use it for this output?
      <button type="button" onclick={() => onAccept?.()}>Use it</button>
      <button type="button" onclick={() => onDiscard?.()}>Discard</button></p>
  {:else}
    <div class="od-actions">
      <button type="button" disabled={busy || Boolean(measureNote)} onclick={() => onMeasure?.("signal")}>{busy ? "Listening…" : "Measure exactly"}</button>
      <button type="button" disabled={busy || Boolean(measureNote)} onclick={() => onMeasure?.("music")}>Measure with the music</button>
      {#if onTapBeat !== null}<button type="button" disabled={busy || Boolean(tapBeatNote)} title={tapBeatNote || "Tap along with the song to set the beat; no microphone needed"} onclick={() => onTapBeat?.()}>Tap to the beat</button>{/if}
      <button type="button" disabled={busy} title="Plays steady clicks through the speaker; tap on every high one. No microphone needed" onclick={() => onTapClicks?.()}>Tap to clicks</button>
      <button type="button" disabled={!canReset || busy} onclick={() => onReset?.()}>Reset</button>
    </div>
  {/if}
  {#if onRemoveBeat}<div class="od-actions"><button type="button" disabled={busy} onclick={() => onRemoveBeat()}>Remove beat correction</button></div>{/if}
  {#if error}<p class="od-error" role="alert">{error}</p>{/if}
  {#if measureNote}<small>{measureNote} Tapping works without a microphone.</small>{:else}<small>Measure exactly pauses music briefly and plays a short test sound while the microphone listens.</small>{/if}{#if onTapBeat !== null && tapBeatNote}<small>{tapBeatNote}</small>{/if}
</div>

<style>
  .od{display:grid;gap:.35rem}.od-line,.od-confirm,.od-error{margin:0;font-size:.88rem}.od-error{color:#ffb4a8}
  .od-actions{display:flex;gap:.5rem;flex-wrap:wrap}.od small{color:#b5beb8}
</style>
