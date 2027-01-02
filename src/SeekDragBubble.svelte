<script lang="ts">
  import { formatSeekTime } from "./lib/seek-preview";
  /** Shown while a finger or pointer drags a seek bar: where the song is now, where it will go on release. */
  let { position, target, duration }: { position: number; target: number; duration: number } = $props();
  const delta = $derived(Math.round(target - position));
  const sign = $derived(delta > 0 ? "+" : delta < 0 ? "−" : "");
  const detail = $derived(`${formatSeekTime(position)} → ${formatSeekTime(target)}${delta !== 0 ? ` · ${sign}${formatSeekTime(Math.abs(delta))}` : ""}`);
  const fraction = $derived(duration > 0 ? Math.max(0, Math.min(1, target / duration)) : 0);
</script>
<div class="seek-drag-bubble" style:--seek-x={`${fraction * 100}%`} role="status" aria-live="off" data-testid="seek-drag-bubble">
  <strong>{formatSeekTime(target)}</strong>
  <small>{detail}</small>
</div>
<style>
  /* Above the thumb and clear of the finger; clamped so it never leaves the bar's width. */
  .seek-drag-bubble { position: absolute; z-index: 12; bottom: calc(100% + 18px); left: clamp(70px, var(--seek-x), calc(100% - 70px)); transform: translateX(-50%);
    display: grid; justify-items: center; gap: 1px; padding: 6px 12px; border-radius: var(--preset-corner, 10px); background: var(--surface, #17191c); color: var(--text, #eef5f0);
    border: 1px solid var(--accent, #71bda2); box-shadow: 0 4px 14px #0009; font-variant-numeric: tabular-nums; white-space: nowrap; pointer-events: none; }
  strong { font-size: 20px; line-height: 1.1; }
  small { font-size: 12px; color: var(--muted, #a3a8ae); line-height: 1.1; }
</style>
