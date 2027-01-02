<script lang="ts">
  /** The sleek 3 px seek line: played part in the cover accent, bookmark dots, knob on hover, click or tap to jump. Shared by the beat grid and the auto-hide mode. */
  import { onMount } from "svelte";
  import { pageVisibility } from "./lib/page-visibility.svelte";
  import { isWebKitGtk } from "./lib/step-motion";
  import { windowIdle } from "./lib/window-idle.svelte";
  import { FALLBACK_PALETTE, loadCoverPalette, type CoverPalette } from "./lib/cover-palette";
  let { playing = false, rate = 1, positionSec = 0, duration = 0, bookmarks = [], canSeek = true, accent: accentProp = "", tint: tintProp = "", coverUrl = null, loading = false, onSeek }: {
    playing?: boolean; rate?: number; positionSec?: number; duration?: number; bookmarks?: number[]; canSeek?: boolean; accent?: string; tint?: string; coverUrl?: string | null; /** Being prepared or buffering: a segment runs along the line until the sound starts. */ loading?: boolean; onSeek?: (seconds: number) => void;
  } = $props();
  let palette = $state<CoverPalette>(FALLBACK_PALETTE);
  $effect(() => { if (accentProp || !coverUrl) return; const url = coverUrl; let on = true; void loadCoverPalette(url).then(p => { if (on) palette = p; }); return () => { on = false; }; });
  const accent = $derived(accentProp || palette.accent), tint = $derived(tintProp || palette.tint);
  let box = $state.raw<HTMLElement>();
  const f = $derived(duration > 0 ? Math.max(0, Math.min(1, (windowIdle.idle ? Math.floor(positionSec) : positionSec) / duration)) : 0);
  // Animate forward from the sample on the compositor. A transition to
  // each incoming value continually trails it by the transition duration.
  // The line moves about one pixel a second, so it moves in whole device pixels (no frame for an invisible change),
  // and a sample that agrees with the running animation leaves it running.
  let fill = $state.raw<HTMLElement>();
  let width = $state(0);
  const LOOKAHEAD_S = 2;
  let running: { animation: Animation; key: string; from: number; to: number; ms: number } | null = null;
  const stop = () => { running?.animation.cancel(); running = null; };
  $effect(() => {
    const at = f, speed = rate, total = duration, pixels = width * (globalThis.devicePixelRatio || 1);
    // WebKitGTK redraws the whole window 60x a second while it runs: there the line just follows the reports.
    if (!playing || pageVisibility.hidden || isWebKitGtk() || !fill?.animate || total <= 0 || at >= 1) { stop(); return; }
    const key = `${total}|${speed}|${pixels}`;
    if (running?.key === key) {
      const elapsed = Number(running.animation.currentTime ?? 0);
      const shown = running.from + (running.to - running.from) * Math.min(1, elapsed / running.ms);
      if (Math.abs(shown - at) * total < 0.5 && elapsed < running.ms - 500) return;
    }
    stop();
    // A short way ahead only: the line stops by itself when reports stop.
    const to = Math.min(1, at + LOOKAHEAD_S * speed / total);
    const ms = (to - at) * total * 1000 / speed;
    const steps = Math.max(1, Math.round((to - at) * pixels));
    const animation = fill.animate([{ transform: `scaleX(${at})` }, { transform: `scaleX(${to})` }],
      { duration: ms, fill: "forwards", ...(pixels > 0 ? { easing: `steps(${steps}, end)` } : {}) });
    running = { animation, key, from: at, to, ms };
  });
  onMount(() => stop);
  function jump(e: PointerEvent) {
    if (!canSeek || !(duration > 0) || !box) return;
    const r = box.getBoundingClientRect();
    onSeek?.(Math.max(0, Math.min(duration, (e.clientX - r.left) / r.width * duration)));
  }
</script>

<div class="slim" bind:this={box} bind:clientWidth={width} onpointerdown={jump} role="presentation" style:--sl-accent={accent} style:--sl-tint={tint}>
  <div class="track"><div class="fill" bind:this={fill} style:transform={`scaleX(${f.toFixed(4)})`}></div>{#each bookmarks as t (t)}<i class="bm" style:left={`${duration > 0 ? t / duration * 100 : 0}%`}></i>{/each}{#if loading}<span class="slim-loading"><i></i></span>{/if}</div>
  {#if duration > 0}<i class="knob" style:left={`${(f * 100).toFixed(2)}%`}></i>{/if}
</div>

<style>
  .slim { position: relative; height: 16px; display: flex; align-items: center; cursor: pointer; touch-action: none; }
  .track { position: relative; width: 100%; height: 3px; border-radius: var(--preset-corner, 2px); background: color-mix(in srgb, currentColor 46%, transparent); }
  .fill { position: absolute; inset: 0; border-radius: var(--preset-corner, 2px); transform-origin: 0 50%; background: var(--sl-accent); will-change: transform; }
  .knob { position: absolute; top: 50%; width: 10px; height: 10px; margin: -5px 0 0 -5px; border-radius: 50%; background: #fff; box-shadow: 0 0 0 3px color-mix(in srgb, var(--sl-accent) 35%, transparent), 0 1px 4px rgba(0,0,0,.4); opacity: 0; transition: opacity .15s; pointer-events: none; }
  .slim:hover .knob { opacity: 1; }
  .bm { position: absolute; top: 50%; width: 7px; height: 7px; margin: -3.5px 0 0 -3.5px; border-radius: 50%; background: var(--sl-accent); box-shadow: 0 0 0 1.5px rgba(255,255,255,.85); }
  .slim-loading { position: absolute; inset: 0; overflow: hidden; border-radius: var(--preset-corner, 2px); pointer-events: none; animation: slim-load-in .2s ease .15s backwards; }
  .slim-loading i { position: absolute; inset: 0 auto 0 0; width: 32%; border-radius: var(--preset-corner, 2px); background: currentColor; animation: slim-load 1.4s ease-in-out infinite; }
  @keyframes slim-load-in { from { opacity: 0; } }
  @keyframes slim-load { from { transform: translateX(-100%); } to { transform: translateX(313%); } }
  @keyframes slim-load-calm { from { opacity: .35; } to { opacity: .9; } }
  @media (prefers-reduced-motion: reduce) { .slim-loading i { width: 100%; opacity: .7; animation: slim-load-calm 1.6s ease-in-out infinite alternate; } }
  /* Animations off in Settings: the same calm pulse. A loading sign that stands still would look finished. */
  :global(html.animations-off) .slim-loading i { width: 100%; opacity: .7; animation: slim-load-calm 1.6s ease-in-out infinite alternate; }
</style>
