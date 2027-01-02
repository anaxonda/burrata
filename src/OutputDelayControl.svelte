<script lang="ts">
  import TimingAdjust from "./TimingAdjust.svelte";
  import { pairLabel, type TempoPair } from "./lib/live-bpm";
  import InfoPopover from "./InfoPopover.svelte";
  import { describeDelay, formatSeconds, type OutputDelayRecord } from "./lib/output-delay";

  let { record, showSpeaker = true, afterSpeaker, latencyMs = record?.manualAdjustMs ?? 0, onLatency, beatInfo, pair, onEnableBeatDetection, clicksNote = "", musicNote = "", busy = false, pending = null, error = "", measureNote = "", tapBeatNote = "", onMeasure, onTapBeat, onTapClicks, detect, onRemoveBeat, onAccept, onDiscard, onReset }: {
    showSpeaker?: boolean;
    afterSpeaker?: import("svelte").Snippet;
    record: OutputDelayRecord | null;
    latencyMs?: number;
    onLatency?: (ms: number) => void;
    clicksNote?: string;
    musicNote?: string;
    pair?: TempoPair | null;
    beatInfo?: { kind: "grid" | "tapped" | "live" | "tempo" | "analyzing" | "none" | "off"; bpm?: number | null; origin?: "library" | "stream" } | null;
    onEnableBeatDetection?: () => void;
    busy?: boolean;
    pending?: { delayMs: number; confidence?: number; spreadMs?: number } | null;
    error?: string;
    /** Why measuring is unavailable here (empty when it is available). */
    measureNote?: string;
    /** Why "Tap to the beat" is unavailable for this song (empty when available). */
    tapBeatNote?: string;
    onMeasure?: (method: "signal" | "music") => void;
    /** Null hides "Tap to the beat" (no beat views here). */
    onTapBeat?: (() => void) | null;
    onTapClicks?: () => void;
    /** Present only when this song has a beat correction. */
    detect?: { run: () => void; status: string };
    onRemoveBeat?: () => void;
    onAccept?: () => void;
    onDiscard?: () => void;
    onReset?: () => void;
  } = $props();
  const adjustment = {
    get target() { return record?.deviceKey ?? ""; },
    get seconds() { return latencyMs / 1000; },
    setSeconds: (seconds: number) => onLatency?.(Math.round(seconds * 1000)),
  };
</script>

<div class="od" data-output-delay>
  {#if showSpeaker}
    <section>
      <header><h3>Speaker delay <small>all songs on this speaker</small></h3>
        <InfoPopover label="About speaker delay">Use this when lyrics and beat are both off. The sound reaches you late, for example over Snapcast, AirPlay or Bluetooth. Applies to every song on this speaker. Test sound: the music pauses and the microphone listens to a short test sound; most precise. Music: the microphone listens to the song that is playing. Tapping: the music pauses and you tap along with clicks; no microphone needed. You see the result before it is used. Reset forgets the measured delay and sets the fine adjustment to 0; beats you tapped stay.</InfoPopover>
      </header>
      <p class="od-line">{record ? describeDelay(record) : "Looking for the output device…"}</p>
      {#if pending}
        <p class="od-confirm" role="alert">{pending.spreadMs != null ? "Tapped" : "Measured"} {formatSeconds(pending.delayMs)} ({pending.spreadMs != null ? `taps within ±${pending.spreadMs} ms` : `match strength ${(pending.confidence ?? 0).toFixed(0)}`}). System {record?.systemDelayMs == null ? "unknown" : formatSeconds(record.systemDelayMs)}, previous measurement {record?.measuredDelayMs == null ? "none" : formatSeconds(record.measuredDelayMs)}. Use it for this output?
          <button type="button" onclick={() => onAccept?.()}>Use it</button>
          <button type="button" onclick={() => onDiscard?.()}>Discard</button></p>
      {:else}
        <span>Measure it with:</span>
        <div class="od-actions">
          <button type="button" disabled={busy || Boolean(measureNote)} onclick={() => onMeasure?.("signal")}>{busy ? "Listening…" : "Test sound"}</button>
          <button type="button" disabled={busy || Boolean(measureNote || musicNote)} onclick={() => onMeasure?.("music")}>Music</button>
          <button type="button" disabled={busy || !record?.deviceKey || Boolean(clicksNote)} onclick={() => onTapClicks?.()}>Tapping</button>
        </div>
        {#if measureNote || musicNote}<small>{measureNote || musicNote}</small>{/if}
        {#if clicksNote}<small>{clicksNote}</small>{/if}
      {/if}
      {#if error}<p class="od-error" role="alert">{error}</p>{/if}
      <TimingAdjust speaker {adjustment} disabled={busy || (!record && Boolean(error))} onReset={record?.measuredDelayMs != null || latencyMs !== 0 ? onReset : undefined} />
    </section>
  {/if}
  {@render afterSpeaker?.()}
  {#if onTapBeat || beatInfo}
    <section>
      <header><h3>Beat <small>only this song</small></h3>
        <InfoPopover label="About this song's beat">Use this when only the beat is off. Tap along with the song that is playing. Changes only this song's beat. Detect again forgets the saved beat of this song and analyses it once more.</InfoPopover>
      </header>
      {#if beatInfo}
        <p class="dm-beatinfo" role="status" data-kind={beatInfo.kind}>
          {#if beatInfo.kind === "grid"}{beatInfo.origin === "stream" ? "Analysed beat grid (from this stream)." : "Analysed beat grid."}
          {:else if beatInfo.kind === "tapped"}Following the beat you tapped.
          {:else if beatInfo.kind === "live"}Following the live tempo{beatInfo.bpm ? ` (${pair ? pairLabel(pair) : Math.round(beatInfo.bpm) + " BPM"})` : ""}.
          {:else if beatInfo.kind === "tempo"}Live tempo{beatInfo.bpm ? ` ${pair ? pairLabel(pair) : Math.round(beatInfo.bpm) + " BPM"}` : ""}: the beat position is approximate, so effects stay subtle.
          {:else if beatInfo.kind === "analyzing"}No beat info for this track yet. Analyzing…
          {:else if beatInfo.kind === "off"}Beat detection is off.{#if onEnableBeatDetection} <button type="button" class="dm-link" onclick={onEnableBeatDetection}>Turn on</button>{/if}
          {:else}No beat info for this track, so Pulse and Ring have nothing to follow.{/if}
        </p>
      {/if}
      {#if onTapBeat}
        <div class="od-actions">
          <button type="button" disabled={busy || Boolean(tapBeatNote)} onclick={onTapBeat}>Tap to the beat</button>
          {#if detect}<button type="button" disabled={busy || detect.status === "Detecting…"} onclick={detect.run}>Detect again</button>{/if}
          {#if onRemoveBeat}<button type="button" disabled={busy} onclick={onRemoveBeat}>Remove beat correction</button>{/if}
        </div>
        {#if detect?.status}<p role="status">{detect.status}</p>{/if}
        {#if tapBeatNote && beatInfo?.kind !== "off"}<small>{tapBeatNote}</small>{/if}
      {/if}
    </section>
  {/if}
</div>

<style>
  .od, section { display:grid; gap:6px; min-width:0; font-size:13px; overflow-wrap:anywhere }
  section:not(:first-child) { border-top:1px solid var(--line); margin-top:6px; padding-top:8px }
  header,.od-actions { display:flex; align-items:center; gap:6px; flex-wrap:wrap }
  .od { container-type:inline-size }
  .od :global(section > header) { display:flex; flex-wrap:nowrap; justify-content:space-between; align-items:center; height:32px; min-height:0; padding:0; margin:0 }
  .od :global(header h3) { white-space:nowrap }
  .od :global(header .info-popover summary) { width:28px; height:28px }
  @media (pointer:coarse) { .od :global(header .info-popover summary::after) { inset:-8px } }
  @container (max-width: 275px) { .od :global(h3 small) { display:none } }
  :global(#output-delay) .od-actions button { flex:none }
  :global(#output-delay) section { max-width:100% }
  :global(#output-delay) .od :global(.timing-adjust) { max-width:360px }
  h3 small { font-weight:400 }
  h3,p { margin:0; font-size:inherit }
  .od-error { color:var(--danger) }
  .od-actions button,.od-confirm button { width:auto; padding:4px 8px; min-height:44px; justify-content:center }
  .od-actions button { flex:1 0 auto; width:auto !important; margin:0; font-size:13px }
  small,.dm-beatinfo { color:var(--muted); font-size:12px }
  .dm-link { width:auto; color:var(--accent); text-decoration:underline }
</style>
