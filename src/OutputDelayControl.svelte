<script lang="ts">
  import InfoPopover from "./InfoPopover.svelte";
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
      <span class="od-action"><button type="button" disabled={busy || Boolean(measureNote)} onclick={() => onMeasure?.("signal")}>{busy ? "Listening…" : "Measure exactly"}</button>
        <InfoPopover label="About Measure exactly">Finds out how late this speaker plays. The music pauses for a few seconds, the speaker plays a short test sound and the microphone listens for it. The most precise way. You see the result before it is used.</InfoPopover></span>
      <span class="od-action"><button type="button" disabled={busy || Boolean(measureNote)} onclick={() => onMeasure?.("music")}>Measure with the music</button>
        <InfoPopover label="About Measure with the music">The same measurement without a test sound: the microphone listens to the song that is playing. The music has to be loud enough to hear, and it is less precise in a noisy room.</InfoPopover></span>
      {#if onTapBeat !== null}<span class="od-action"><button type="button" disabled={busy || Boolean(tapBeatNote)} title={tapBeatNote || undefined} onclick={() => onTapBeat?.()}>Tap to the beat</button>
        <InfoPopover label="About Tap to the beat">For a song whose beat effects are off, or run twice or half as fast. Tap along with the song that is playing. This corrects the beat of this song only and does not change the speaker's delay. No microphone needed.</InfoPopover></span>{/if}
      <span class="od-action"><button type="button" disabled={busy} onclick={() => onTapClicks?.()}>Tap to clicks</button>
        <InfoPopover label="About Tap to clicks">Finds out how late this speaker plays, without a microphone. The speaker plays steady clicks; tap on every high one. You see the result before it is used.</InfoPopover></span>
      <span class="od-action"><button type="button" disabled={!canReset || busy} onclick={() => onReset?.()}>Reset</button>
        <InfoPopover label="About Reset">Removes the measured delay of this speaker and sets the fine adjustment back to 0. Burrata then uses the delay the system reports, if there is one. Beat corrections of songs stay.</InfoPopover></span>
    </div>
  {/if}
  {#if onRemoveBeat}<div class="od-actions"><button type="button" disabled={busy} onclick={() => onRemoveBeat()}>Remove beat correction</button></div>{/if}
  {#if error}<p class="od-error" role="alert">{error}</p>{/if}
  {#if measureNote}<small>{measureNote} Tapping works without a microphone.</small>{:else}<small>Measure exactly pauses music briefly and plays a short test sound while the microphone listens.</small>{/if}{#if onTapBeat !== null && tapBeatNote}<small>{tapBeatNote}</small>{/if}
</div>

<style>
  .od{display:grid;gap:.35rem}.od-line,.od-confirm,.od-error{margin:0;font-size:.88rem}.od-error{color:#ffb4a8}
  .od-actions{display:flex;gap:.5rem .75rem;flex-wrap:wrap}.od-action{display:inline-flex;align-items:center;gap:.35rem}.od small{color:#b5beb8}
</style>
