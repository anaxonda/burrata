<script lang="ts">
  /** The sleek 3 px seek line: played part in the cover accent, bookmark dots, knob on hover, click or tap to jump. Shared by the beat grid and the auto-hide mode. */
  import { FALLBACK_PALETTE, loadCoverPalette, type CoverPalette } from "./lib/cover-palette";
  let { playing = false, rate = 1, positionSec = 0, duration = 0, bookmarks = [], canSeek = true, accent: accentProp = "", tint: tintProp = "", coverUrl = null, onSeek }: {
    playing?: boolean; rate?: number; positionSec?: number; duration?: number; bookmarks?: number[]; canSeek?: boolean; accent?: string; tint?: string; coverUrl?: string | null; onSeek?: (seconds: number) => void;
  } = $props();
  let palette = $state<CoverPalette>(FALLBACK_PALETTE);
  $effect(() => { if (accentProp || !coverUrl) return; const url = coverUrl; let on = true; void loadCoverPalette(url).then(p => { if (on) palette = p; }); return () => { on = false; }; });
  const accent = $derived(accentProp || palette.accent), tint = $derived(tintProp || palette.tint);
  let box = $state.raw<HTMLElement>();
  const f = $derived(duration > 0 ? Math.max(0, Math.min(1, positionSec / duration)) : 0);
  // Animate forward from the sample on the compositor. A transition to
  // each incoming value continually trails it by the transition duration.
  let fill = $state.raw<HTMLElement>();
  $effect(() => {
    if (!playing || !fill?.animate || duration <= 0 || f >= 1) return;
    const end = Math.min(1, f + rate / duration);
    const animation = fill.animate([{ transform: `scaleX(${f})` }, { transform: `scaleX(${end})` }],
      { duration: (end - f) * duration * 1000 / rate, fill: "forwards" });
    return () => animation.cancel();
  });
  function jump(e: PointerEvent) {
    if (!canSeek || !(duration > 0) || !box) return;
    const r = box.getBoundingClientRect();
    onSeek?.(Math.max(0, Math.min(duration, (e.clientX - r.left) / r.width * duration)));
  }
</script>

<div class="slim" bind:this={box} onpointerdown={jump} role="presentation" style:--sl-accent={accent} style:--sl-tint={tint}>
  <div class="track"><div class="fill" bind:this={fill} style:transform={`scaleX(${f.toFixed(4)})`}></div>{#each bookmarks as t (t)}<i class="bm" style:left={`${duration > 0 ? t / duration * 100 : 0}%`}></i>{/each}</div>
  <i class="knob" style:left={`${(f * 100).toFixed(2)}%`}></i>
</div>

<style>
  .slim { position: relative; height: 16px; display: flex; align-items: center; cursor: pointer; touch-action: none; }
  .track { position: relative; width: 100%; height: 3px; border-radius: 2px; background: color-mix(in srgb, currentColor 46%, transparent); }
  .fill { position: absolute; inset: 0; border-radius: 2px; transform-origin: 0 50%; background: var(--sl-accent); will-change: transform; }
  .knob { position: absolute; top: 50%; width: 10px; height: 10px; margin: -5px 0 0 -5px; border-radius: 50%; background: #fff; box-shadow: 0 0 0 3px color-mix(in srgb, var(--sl-accent) 35%, transparent), 0 1px 4px rgba(0,0,0,.4); opacity: 0; transition: opacity .15s; pointer-events: none; }
  .slim:hover .knob { opacity: 1; }
  .bm { position: absolute; top: 50%; width: 7px; height: 7px; margin: -3.5px 0 0 -3.5px; border-radius: 50%; background: var(--sl-accent); box-shadow: 0 0 0 1.5px rgba(255,255,255,.85); }
</style>
