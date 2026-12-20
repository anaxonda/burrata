<script lang="ts">
  import { describeDelay, formatSeconds, type OutputDelayRecord } from "./lib/output-delay";

  let { record, busy = false, pending = null, error = "", measureNote = "", tapBeatNote = "", onMeasure, onTapBeat, onTapClicks, onAccept, onDiscard, onReset }: {
    record: OutputDelayRecord | null;
    busy?: boolean;
    pending?: { delayMs: number; confidence?: number; spreadMs?: number } | null;
    error?: string;
    /** Why measuring is unavailable here (empty when it is available). */
    measureNote?: string;
    /** Why "Tap to the beat" is unavailable for this song (empty when available). */
    tapBeatNote?: string;
    onMeasure?: () => void;
    onTapBeat?: () => void;
    onTapClicks?: () => void;
    onAccept?: () => void;
    onDiscard?: () => void;
    onReset?: () => void;
  } = $props();
  const canReset = $derived(Boolean(record && (record.measuredDelayMs != null || record.manualAdjustMs !== 0)));
</script>

<div class="od" data-output-delay>
  <p class="od-line" role="status">{record ? describeDelay(record) : "Looking for the output device…"}</p>
  {#if pending}
    <p class="od-confirm" role="alert">{pending.spreadMs != null ? "Tapped" : "Measured"} {formatSeconds(pending.delayMs)} ({pending.spreadMs != null ? `taps within ±${pending.spreadMs} ms` : `match strength ${(pending.confidence ?? 0).toFixed(0)}`}). Use it for this output?
      <button type="button" onclick={() => onAccept?.()}>Use it</button>
      <button type="button" onclick={() => onDiscard?.()}>Discard</button></p>
  {:else}
    <div class="od-actions">
      <button type="button" disabled={busy || Boolean(measureNote)} onclick={() => onMeasure?.()}>{busy ? "Listening… keep the music playing" : "Measure exactly"}</button>
      <button type="button" disabled={busy || Boolean(tapBeatNote)} title={tapBeatNote || "Tap along with the beat you hear; no microphone needed"} onclick={() => onTapBeat?.()}>Tap to the beat</button>
      <button type="button" disabled={busy} title="Plays a few clicks through the speaker; tap along. No microphone needed" onclick={() => onTapClicks?.()}>Tap to clicks</button>
      <button type="button" disabled={!canReset || busy} onclick={() => onReset?.()}>Reset</button>
    </div>
  {/if}
  {#if error}<p class="od-error" role="alert">{error}</p>{/if}
  {#if measureNote}<small>{measureNote} Tapping works without a microphone.</small>{:else}<small>Measure exactly listens with the microphone for about ten seconds (nothing is recorded or sent). Tapping needs no microphone.</small>{/if}{#if tapBeatNote}<small>{tapBeatNote}</small>{/if}
</div>

<style>
  .od{display:grid;gap:.35rem}.od-line,.od-confirm,.od-error{margin:0;font-size:.88rem}.od-error{color:#ffb4a8}
  .od-actions{display:flex;gap:.5rem;flex-wrap:wrap}.od small{color:#b5beb8}
</style>
