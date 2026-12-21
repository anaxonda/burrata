<script lang="ts">
  /**
   * Now Playing "Timing & controls" sheet, opened from the ⋯ menu: everything that is not a display choice (output delay and visual delay,
   * what Pulse/Ring follow, hide-controls behaviour, party screen, settings link). The Display menu keeps display items only.
   */
  import type { ComponentProps } from "svelte";
  import ActionSheet from "./ActionSheet.svelte";
  import OutputDelayControl from "./OutputDelayControl.svelte";
  import type { MenuAnchorRect } from "./lib/menu-geometry";
  import type { NpDisplayConfig } from "./lib/np-display";

  let { config, anchorRect = null, hideControls = true, onHideControls, latencyMs = 0, onLatency, outputDelay = null, beatInfo = null, onEnableLiveBpm, partyScreen, onChange, onMoreSettings, onClose }: {
    config: NpDisplayConfig; anchorRect?: MenuAnchorRect | null;
    /** Auto-hide of the playback controls in the artwork view (a separate stored setting). */
    hideControls?: boolean; onHideControls?: (value: boolean) => void;
    /** Visual delay in ms (positive = beat effects later), the same stored offset as Settings → Beat latency offset. */
    latencyMs?: number; onLatency?: (ms: number) => void;
    outputDelay?: ComponentProps<typeof OutputDelayControl> | null;
    beatInfo?: { kind: "grid" | "live" | "tempo" | "analyzing" | "none"; bpm?: number | null; origin?: "library" | "stream" } | null; onEnableLiveBpm?: () => void;
    partyScreen?: { label: string; onOpen: () => void };
    onChange: (patch: Partial<NpDisplayConfig>) => void; onMoreSettings: () => void; onClose: () => void;
  } = $props();
</script>

<ActionSheet label="Timing and controls" title="Timing & controls" closeLabel="Close timing and controls" {anchorRect} groups={[]} {onClose} class="np-display-menu">
  {#snippet extra()}
    <div class="dm">
      <section aria-label="Timing">
          <h3>Timing</h3>
          {#if onLatency}<div class="dm-row">
            {#if outputDelay}<OutputDelayControl {...outputDelay} />{/if}
            <label class="dm-label" for="dm-visual-delay">{outputDelay ? "Fine adjustment" : "Visual delay"} <output>{latencyMs > 0 ? "+" : ""}{(latencyMs / 1000).toFixed(2)} s</output></label>
            <input id="dm-visual-delay" type="range" min="-2000" max="2000" step="10" value={latencyMs} aria-label="Visual delay" oninput={(event) => onLatency?.(Number(event.currentTarget.value))} />
            <small>Added on top of the output delay for lyrics, Pulse, Ring and the beat grid: later (+) or earlier (−).{#if latencyMs !== 0} <button type="button" class="dm-link" onclick={() => onLatency?.(0)}>Reset</button>{/if}</small>
          </div>{/if}
          {#if beatInfo && (config.pulse !== "off" || config.ring !== "off")}
            <p class="dm-beatinfo" role="status" data-kind={beatInfo.kind}>
              {#if beatInfo.kind === "grid"}{beatInfo.origin === "stream" ? "Analysed beat grid (from this stream)." : "Analysed beat grid."}
              {:else if beatInfo.kind === "live"}Following the live tempo{beatInfo.bpm ? ` (${Math.round(beatInfo.bpm)} BPM)` : ""}.
              {:else if beatInfo.kind === "tempo"}Live tempo {beatInfo.bpm ? `${Math.round(beatInfo.bpm)} BPM` : ""}: the beat position is approximate, so effects stay subtle.
              {:else if beatInfo.kind === "analyzing"}No beat info for this track yet. Analyzing…
              {:else}No beat info for this track yet, so Pulse and Ring have nothing to follow.{#if onEnableLiveBpm} <button type="button" class="dm-link" onclick={onEnableLiveBpm}>Turn on live tempo</button>{/if}{/if}
            </p>
          {/if}
      </section>

      <section aria-label="Controls">
        <h3>Controls</h3>
        {#if onHideControls}<label class="dm-check"><input type="checkbox" checked={hideControls} onchange={(event) => onHideControls?.(event.currentTarget.checked)} /><span>Hide controls when idle</span></label>{/if}
        <label class="dm-check"><input type="checkbox" checked={config.slimKeep} onchange={(event) => onChange({ slimKeep: event.currentTarget.checked })} /><span>Keep a slim seek bar when controls hide</span></label>
      </section>

      <div class="dm-foot">
        {#if partyScreen}<button type="button" class="dm-link" onclick={() => { partyScreen.onOpen(); onClose(); }}>{partyScreen.label}</button>{/if}
        <button type="button" class="dm-link" onclick={() => { onMoreSettings(); onClose(); }}>More settings…</button>
      </div>
    </div>
  {/snippet}
</ActionSheet>

<style>
  .dm { display: grid; gap: 12px; padding: 6px 14px 12px; min-width: 0; max-width: 100%; box-sizing: border-box; }
  section { display: grid; gap: 6px; }
  h3 { margin: 0; font-size: 11px; letter-spacing: .12em; text-transform: uppercase; color: var(--muted); font-weight: 600; }
  .dm-row { display: grid; gap: 5px; }
  .dm-label { font-size: 13px; color: var(--text); margin: 0; }
  .dm-row small { color: var(--muted); font-size: 12px; }
  .dm-beatinfo { margin: 0; font-size: 12px; color: var(--muted); line-height: 1.4; }
  .dm-beatinfo .dm-link { padding: 0; min-height: 0; font-size: 12px; }
  .dm-row input[type=range] { width: 100%; }
  .dm-row output { color: var(--muted); font-variant-numeric: tabular-nums; margin-left: 6px; }
  .dm-row small .dm-link { padding: 0; min-height: 0; font-size: 12px; }
  /* The global label rule stacks its children and adds a margin; a toggle row is left-aligned and compact. */
  .dm .dm-check { display: flex; flex-direction: row; align-items: center; justify-content: flex-start; text-align: left; gap: 10px; min-height: 32px; margin: 0; font-size: 14px; color: var(--text); cursor: pointer; }
  .dm-check input { width: 18px; height: 18px; flex: none; margin: 0; }
  .dm-foot { display: flex; flex-wrap: wrap; gap: 6px 18px; padding-top: 4px; border-top: 1px solid var(--line); }
  .dm-link { width: auto !important; background: transparent; border: 0; padding: 10px 0; min-height: 40px; color: var(--accent); font: inherit; cursor: pointer; text-decoration: underline; text-underline-offset: .2em; }
  button:focus-visible, input:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
</style>
