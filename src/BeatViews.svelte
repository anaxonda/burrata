<script lang="ts">
  /**
   * Beat effects over the cover: Pulse, Beat ring, Grid strip. One requestAnimationFrame loop that runs only while an effect is
   * visible, audio plays and the page is shown; every per-frame write is a compositor-only property (transform, opacity, scale).
   * The waveform is drawn once per tile to a canvas (see beat-strip-render.ts) and only translated.
   */
  import { onMount, untrack } from "svelte";
  import type { Track, LiveBpmEstimate } from "./lib/types";
  import type { WaveformSnapshot } from "./lib/waveform-data";
  import { beatEnvelope, beatSource, effectiveStrength, liveBeatFrom, phraseSwell, PositionClock, pulseWeight, resolveBeatModel, shouldPulse } from "./lib/beat-source";
  import { pulseLimits, type BeatStrength, type GridPlacement } from "./lib/np-appearance";
  import { FALLBACK_PALETTE, loadCoverPalette, type CoverPalette } from "./lib/cover-palette";
  import { drawTile, tileSignature, TILE_SECONDS, waveformGain, withAlpha } from "./lib/beat-strip-render";
  import { formatKey } from "./lib/key-display";

  let { track, positionSec = 0, playing = false, pulse = "off", ring = "off", grid = "off", placement = "artwork", latencyMs = 0, live = null, liveAtMs = 0, waveform = null, coverUrl = null, circular = false, reducedMotion = false, pageHidden = false, gridVariant = "a" }: {
    track: Track; positionSec?: number; playing?: boolean;
    pulse?: BeatStrength; ring?: BeatStrength; grid?: BeatStrength; placement?: GridPlacement; latencyMs?: number;
    live?: LiveBpmEstimate | null; liveAtMs?: number; waveform?: WaveformSnapshot | null; coverUrl?: string | null;
    circular?: boolean; reducedMotion?: boolean; pageHidden?: boolean; gridVariant?: "a" | "b" | "c";
  } = $props();

  const model = $derived(resolveBeatModel({ provenance: track.provenance, live: liveBeatFrom(live, liveAtMs) }));
  const gridModel = $derived(model?.source === "grid" ? model : null);
  const anyOn = $derived(Boolean(model) && !reducedMotion && (pulse !== "off" || ring !== "off" || (grid !== "off" && Boolean(gridModel))));
  const running = $derived(anyOn && playing && !pageHidden);
  const segments = $derived(Math.max(2, Math.min(8, model?.source === "grid" ? model.grid.beatsPerBar : model?.source === "live" ? model.live.beatsPerBar : 4)));
  const showRing = $derived(anyOn && ring !== "off");
  let portraitPhone = $state(typeof window !== "undefined" && Boolean(window.matchMedia?.("(max-width: 700px) and (orientation: portrait)").matches));
  onMount(() => { const mq = window.matchMedia?.("(max-width: 700px) and (orientation: portrait)"); if (!mq) return; const on = () => { portraitPhone = mq.matches; }; mq.addEventListener("change", on); return () => mq.removeEventListener("change", on); });
  const effPlacement = $derived(placement === "screen" && !portraitPhone ? "screen" : "artwork");
  const showStrip = $derived(anyOn && grid !== "off" && Boolean(gridModel));
  const showPulse = $derived(anyOn && pulse !== "off");
  const bpmLabel = $derived(model ? `${Math.round(model.source === "grid" ? model.grid.bpm : model.live.bpm)} BPM` : "");
  const keyLabel = $derived(track.key ? formatKey(track.key, "camelot") : "");

  let root = $state<HTMLElement>();
  let palette = $state<CoverPalette>(FALLBACK_PALETTE);
  let light = $state(false);
  let fw = $state(0), fh = $state(0);
  let frame = $state<{ l: number; t: number; w: number; h: number } | null>(null);
  let stripWidth = $state(0), stripHeight = $state(0);
  let barText = $state("");
  const dpr = typeof window !== "undefined" ? Math.min(3, window.devicePixelRatio || 1) : 1;
  const clock = new PositionClock();
  const WINDOW_SEC = 10, NOW_FRACTION = 0.32;
  /** The App's waveform is a deep reactive proxy: read it once as plain data, never per frame. */
  const plainWaveform = $derived(waveform ? $state.snapshot(waveform) as WaveformSnapshot : null);
  const gain = $derived(waveformGain(plainWaveform));
  const pps = $derived(stripWidth > 0 ? stripWidth / WINDOW_SEC : 0);

  $effect(() => { const url = coverUrl; let current = true; void loadCoverPalette(url).then(p => { if (current) palette = p; }); return () => { current = false; }; });
  $effect(() => { clock.update(positionSec, performance.now(), playing); });

  onMount(() => {
    const shell = root?.closest(".app-shell");
    const read = () => { light = Boolean(shell?.classList.contains("light")); };
    read();
    const mo = shell ? new MutationObserver(read) : null;
    mo?.observe(shell!, { attributes: true, attributeFilter: ["class"] });
    // The frame follows the real cover box (layouts differ: phone portrait top-aligns the cover), untransformed offsets so pulse/spin do not matter.
    const stage = root?.closest<HTMLElement>(".artwork-stage");
    const hero = stage?.querySelector<HTMLElement>(".hero-art") ?? null;
    const measure = () => { if (!hero) return; frame = { l: hero.offsetLeft, t: hero.offsetTop, w: hero.offsetWidth, h: hero.offsetHeight }; fw = hero.offsetWidth; fh = hero.offsetHeight; };
    const ro = new ResizeObserver(() => requestAnimationFrame(measure));
    if (hero) { ro.observe(hero); if (stage) ro.observe(stage); }
    measure();
    return () => { mo?.disconnect(); ro.disconnect(); };
  });

  // --- per-frame state (plain variables, no reactivity) ---
  let glowEl = $state.raw<HTMLElement>(), ringWrap = $state.raw<HTMLElement>(), trackEl = $state.raw<HTMLElement>();
  let dotEls: (HTMLElement | undefined)[] = [], sweepEls: (HTMLElement | undefined)[] = [], arcEl = $state.raw<HTMLElement>();
  let lastTick = 0, shown: number[] = [], heroArt: HTMLElement | null = null, lastBar = -2, lastScale = 1, lastGlow = -1;
  const tiles = new Map<number, { canvas: HTMLCanvasElement; sig: string; key: string }>();
  let lastTileCheck = 0;
  const freeze = () => (typeof globalThis !== "undefined" && typeof (globalThis as any).__burrataBeatFreeze === "number") ? (globalThis as any).__burrataBeatFreeze as number : null;

  /** Over the artwork the strip is always dark glass (the cover is under it); across the screen it follows the theme. */
  const stripLight = $derived(light && effPlacement === "screen");
  const stripColors = $derived(stripLight
    ? { accent: palette.accentLight, tint: palette.tintLight, line: "rgba(24,22,30,.12)", barLine: withAlpha(palette.accentLight, 0.5) }
    : { accent: palette.accent, tint: palette.tint, line: "rgba(255,255,255,.11)", barLine: withAlpha(palette.accent, 0.55) });
  const tileKey = $derived(JSON.stringify([pps, stripHeight, dpr, gridVariant, stripColors, stripLight, gridModel?.grid.firstBeatMs, gridModel?.grid.bpm]));

  function ensureTiles(posEffSec: number, now: number) {
    if (!trackEl || !gridModel || pps <= 0 || stripHeight <= 0) return;
    const lo = Math.floor((posEffSec - NOW_FRACTION * WINDOW_SEC - 1) / TILE_SECONDS), hi = Math.floor((posEffSec + (1 - NOW_FRACTION) * WINDOW_SEC + 1) / TILE_SECONDS);
    const recheck = now - lastTileCheck > 600; if (recheck) lastTileCheck = now;
    for (let i = Math.max(0, lo); i <= hi; i++) {
      let t = tiles.get(i);
      if (!t) {
        const canvas = document.createElement("canvas");
        canvas.style.position = "absolute"; canvas.style.top = "0"; canvas.style.left = `${i * TILE_SECONDS * pps}px`;
        trackEl.appendChild(canvas); t = { canvas, sig: "", key: "" }; tiles.set(i, t);
      }
      const sig = recheck || !t.sig || t.key !== tileKey ? tileSignature(plainWaveform, i * TILE_SECONDS) : t.sig;
      if (t.key !== tileKey || t.sig !== sig) {
        t.canvas.style.left = `${i * TILE_SECONDS * pps}px`;
        drawTile(t.canvas, { startSec: i * TILE_SECONDS, pps, height: stripHeight, dpr, variant: gridVariant, colors: stripColors, waveform: plainWaveform, gain, grid: gridModel.grid, cum: gridModel.cum });
        t.sig = sig; t.key = tileKey;
      }
    }
    for (const [i, t] of tiles) if (i < lo - 1 || i > hi + 1) { t.canvas.remove(); tiles.delete(i); }
  }
  function clearTiles() { for (const t of tiles.values()) t.canvas.remove(); tiles.clear(); }
  $effect(() => { void tileKey; if (!showStrip) clearTiles(); });

  function tick(now: number) {
    if (!model) return;
    const dt = lastTick ? Math.min(100, now - lastTick) : 16; lastTick = now;
    const fixed = freeze();
    const pos = fixed ?? clock.at(now);
    const src = beatSource(model, { positionSec: pos, nowMs: now }, latencyMs);
    const settled = fixed != null || !running;
    // Pulse: soft scale of the cover plus a halo around it.
    if (showPulse) {
      const ps = effectiveStrength(pulse, src.confidence);
      const env = settled && fixed == null ? 0 : ps !== "off" && shouldPulse(src, ps) ? beatEnvelope(src.msSinceBeat, src.periodMs) * pulseWeight(src.downbeat) : 0;
      const lim = pulseLimits(ps, reducedMotion);
      const scale = 1 + lim.scale * env, glow = Math.min(0.5, lim.opacity * 3 * env);
      if (!heroArt) heroArt = root?.closest(".artwork-stage")?.querySelector<HTMLElement>(".hero-art") ?? null;
      if (heroArt && Math.abs(scale - lastScale) > 0.0001) { heroArt.style.setProperty("scale", String(scale)); lastScale = scale; }
      if (glowEl && Math.abs(glow - lastGlow) > 0.004) { glowEl.style.opacity = glow.toFixed(3); lastGlow = glow; }
    }
    // Ring: a soft highlight travels once around the cover per bar (rotating a conic layer under a static ring mask: compositor only);
    // the dots at the beat positions light as it passes.
    if (showRing && ringWrap) {
      const rs = effectiveStrength(ring, src.confidence);
      const k = rs === "strong" ? 1 : rs === "subtle" ? 0.68 : 0;
      const env = settled && fixed == null ? 0 : beatEnvelope(src.msSinceBeat, src.periodMs) * (src.downbeat ? 1 : 0.85);
      const sw = rs === "off" ? 0 : phraseSwell(src, rs);
      const angle = ((src.beatInBar + src.phase) / src.beatsPerBar) * 360;
      for (const el of sweepEls) if (el) el.style.transform = `translate(-50%, -50%) rotate(${angle.toFixed(2)}deg)`;
      if (arcEl) arcEl.style.opacity = Math.min(1, k * (0.78 + 0.22 * env + 0.25 * sw)).toFixed(3);
      for (let i = 0; i < segments; i++) {
        const target = k * (i < src.beatInBar ? 0.6 : i === src.beatInBar ? 0.55 + 0.45 * env : 0.3) + 0.2 * sw * k;
        const prev = shown[i] ?? target;
        const next = fixed != null ? target : prev + (target - prev) * (1 - Math.exp(-dt / (target > prev ? 25 : 110)));
        shown[i] = next;
        const el = dotEls[i]; if (el) { el.style.opacity = Math.max(0, Math.min(1, next)).toFixed(3); el.style.transform = `translate(-50%, -50%) scale(${(1 + (i === src.beatInBar ? 0.55 * env : 0)).toFixed(3)})`; }
      }
      ringWrap.style.transform = `scale(${(1 + 0.01 * sw * k).toFixed(4)})`;
      if (src.bar !== lastBar) { lastBar = src.bar ?? -1; barText = src.bar ? `Bar ${src.bar}` : ""; }
    }
    // Strip: only a translate.
    if (showStrip && trackEl && pps > 0) {
      const eff = pos - latencyMs / 1000;
      ensureTiles(eff, now);
      trackEl.style.transform = `translate3d(${(stripWidth * NOW_FRACTION - eff * pps).toFixed(2)}px,0,0)`;
      if (src.bar !== lastBar && !showRing) { lastBar = src.bar ?? -1; barText = src.bar ? `Bar ${src.bar}` : ""; }
    }
  }

  let raf = 0;
  $effect(() => {
    const on = running && freeze() == null;
    if (!on) return;
    const loop = (now: number) => { tick(now); raf = requestAnimationFrame(loop); };
    lastTick = 0; raf = requestAnimationFrame(loop);
    return () => cancelAnimationFrame(raf);
  });
  // When not running (paused, hidden, frozen) draw one settled frame whenever anything it shows changes.
  $effect(() => {
    void [anyOn, running, pulse, ring, grid, placement, positionSec, waveform, tileKey, fw, fh, segments, model];
    if (!model) return;
    if (running && freeze() == null) return;
    untrack(() => requestAnimationFrame(now => tick(now)));
  });
  // Reset the cover when pulse is switched off or the view is removed.
  $effect(() => {
    if (showPulse) return;
    untrack(() => { if (heroArt && lastScale !== 1) { heroArt.style.removeProperty("scale"); lastScale = 1; } });
  });
  onMount(() => () => { cancelAnimationFrame(raf); clearTiles(); if (heroArt) heroArt.style.removeProperty("scale"); });

  // Ring geometry (px): the hairline floats RING_GAP outside the cover; the ring box has RING_OUT of room on every side.
  const RING_OUT = $derived(Math.min(fw, fh) > 0 && Math.min(fw, fh) < 520 ? 6 : 14), RING_GAP = $derived(RING_OUT - 3);
  const ringW = $derived(fw + RING_OUT * 2), ringH = $derived(fh + RING_OUT * 2);
  const ringRx = $derived(circular ? Math.min(ringW, ringH) / 2 - (RING_OUT - RING_GAP) : 16 + RING_GAP);
  const maskUrl = (stroke: number) => `url("data:image/svg+xml;utf8,${encodeURIComponent(`<svg xmlns='http://www.w3.org/2000/svg' width='${ringW}' height='${ringH}' viewBox='0 0 ${ringW} ${ringH}'><rect x='${RING_OUT - RING_GAP}' y='${RING_OUT - RING_GAP}' width='${ringW - 2 * (RING_OUT - RING_GAP)}' height='${ringH - 2 * (RING_OUT - RING_GAP)}' rx='${ringRx}' fill='none' stroke='black' stroke-width='${stroke}'/></svg>`)}")`;
  /** Where beat k sits on the ring: the ray from the centre at k/segments of a turn (the sweep's angle), clipped to the rounded rectangle. */
  function dotPos(k: number): { x: number; y: number } {
    const a = (k / segments) * Math.PI * 2, sx = Math.sin(a), sy = -Math.cos(a);
    const hw = ringW / 2 - (RING_OUT - RING_GAP), hh = ringH / 2 - (RING_OUT - RING_GAP);
    const t = circular ? Math.min(hw, hh) : Math.min(sx ? hw / Math.abs(sx) : Infinity, sy ? hh / Math.abs(sy) : Infinity);
    return { x: ringW / 2 + sx * t, y: ringH / 2 + sy * t };
  }
  const style = $derived(`--bv-accent:${light ? palette.accentLight : palette.accent};--bv-tint:${light ? palette.tintLight : palette.tint};--bv-deep:${palette.deep};--bv-blur:${palette.blurUrl ? `url(${palette.blurUrl})` : "none"}`);
</script>

<div class="bv" bind:this={root} {style} class:light class:circular data-grid={gridVariant} data-placement={placement} aria-hidden="true">
  <div class="bv-frame" style:left={frame ? `${frame.l}px` : null} style:top={frame ? `${frame.t}px` : null} style:width={frame ? `${frame.w}px` : null} style:height={frame ? `${frame.h}px` : null} style:aspect-ratio={frame ? "auto" : null} style:transform={frame ? "none" : null}>
    {#if showPulse}<div class="bv-glow" bind:this={glowEl}></div>{/if}
    {#if showRing}
      <div class="bv-ring" bind:this={ringWrap} style:inset={`-${RING_OUT}px`} style:--arc-core={maskUrl(1.6)} style:--arc-glow={maskUrl(7)}>
        <svg class="bv-track" viewBox={`0 0 ${ringW} ${ringH}`}><rect x={RING_OUT - RING_GAP} y={RING_OUT - RING_GAP} width={ringW - 2 * (RING_OUT - RING_GAP)} height={ringH - 2 * (RING_OUT - RING_GAP)} rx={ringRx} /></svg>
        <div class="bv-arc" bind:this={arcEl}>
          <div class="arc-layer glow"><i class="sweep" bind:this={sweepEls[0]} style:width={`${Math.max(ringW, ringH) * 1.5}px`} style:height={`${Math.max(ringW, ringH) * 1.5}px`}></i></div>
          <div class="arc-layer core"><i class="sweep" bind:this={sweepEls[1]} style:width={`${Math.max(ringW, ringH) * 1.5}px`} style:height={`${Math.max(ringW, ringH) * 1.5}px`}></i></div>
        </div>
        {#each Array.from({ length: segments }, (_, i) => i) as i (i)}
          {@const d = dotPos(i)}
          <i class="bv-dot-beat" bind:this={dotEls[i]} style:left={`${d.x}px`} style:top={`${d.y}px`}></i>
        {/each}
      </div>
      {#if barText && !showStrip}<span class="bv-counter">{barText}</span>{/if}
    {/if}
    {#if showStrip}
      <div class="bv-strip" class:screen={effPlacement === "screen"} class:glass-light={stripLight} style:--bv-accent={stripLight ? palette.accentLight : palette.accent} style:--bv-tint={stripLight ? palette.tintLight : palette.tint}>
        <div class="bv-head"><span class="bv-bpm">{bpmLabel}</span>{#if keyLabel}<span class="bv-dot">·</span><span class="bv-key">{keyLabel}</span>{/if}{#if barText}<span class="bv-bar">{barText}</span>{/if}</div>
        <div class="bv-window" bind:clientWidth={stripWidth} bind:clientHeight={stripHeight}>
          <div class="bv-trackline" bind:this={trackEl}></div>
          <i class="bv-past" style:width={`${NOW_FRACTION * 100}%`}></i>
          <i class="bv-now" style:left={`${NOW_FRACTION * 100}%`}></i>
        </div>
      </div>
    {/if}
  </div>
</div>

<style>
  .bv { position: absolute; inset: 0; pointer-events: none; --bv-ink: #f4f2f7; --bv-ink-soft: rgba(244,242,247,.66); font-variant-numeric: tabular-nums; }
  .bv.light { --bv-ink: #1c1a22; --bv-ink-soft: rgba(28,26,34,.62); }
  .bv-strip { --bv-ink: #f4f2f7; --bv-ink-soft: rgba(244,242,247,.68); }
  .bv-strip.glass-light { --bv-ink: #1c1a22; --bv-ink-soft: rgba(28,26,34,.62); }
  /* Same box as the cover: the stage's content box, capped like .hero-art. */
  .bv-frame { position: absolute; left: 50%; top: 50%; width: min(calc(100% - 2 * var(--cover-gutter, 16px)), 1000px, var(--cover-height, 100vmin)); aspect-ratio: 1; transform: translate(-50%, -50%); }
  .bv-glow { position: absolute; inset: 0; border-radius: 16px; opacity: 0; will-change: opacity; box-shadow: 0 0 44px 8px var(--bv-accent); }
  .light .bv-glow { box-shadow: 0 14px 54px -4px var(--bv-accent); }
  .circular .bv-glow { border-radius: 50%; }
  /* Beat ring: a hairline track, a soft comet that travels once around the cover per bar, and a light on each beat position. */
  .bv-ring { position: absolute; will-change: transform; transform-origin: 50% 50%; }
  .bv-track { position: absolute; inset: 0; width: 100%; height: 100%; overflow: visible; }
  .bv-track rect { fill: none; stroke: color-mix(in srgb, var(--bv-accent) 55%, white); stroke-width: 1; opacity: .26; }
  .light .bv-track rect { stroke: var(--bv-accent); opacity: .4; }
  .bv-arc { position: absolute; inset: 0; opacity: 0; will-change: opacity; }
  .arc-layer { position: absolute; inset: 0; overflow: hidden; -webkit-mask-size: 100% 100%; mask-size: 100% 100%; -webkit-mask-repeat: no-repeat; mask-repeat: no-repeat; }
  .arc-layer.core { -webkit-mask-image: var(--arc-core); mask-image: var(--arc-core); }
  .arc-layer.glow { -webkit-mask-image: var(--arc-glow); mask-image: var(--arc-glow); filter: blur(5px); opacity: .7; }
  .sweep { position: absolute; left: 50%; top: 50%; will-change: transform; transform: translate(-50%, -50%);
    background: conic-gradient(from 0deg, transparent 0deg, transparent 282deg, color-mix(in srgb, var(--bv-accent) 16%, transparent) 306deg, color-mix(in srgb, var(--bv-accent) 70%, transparent) 342deg, color-mix(in srgb, var(--bv-accent) 70%, white) 357deg, transparent 360deg); }
  .light .sweep { background: conic-gradient(from 0deg, transparent 0deg, transparent 282deg, color-mix(in srgb, var(--bv-accent) 22%, transparent) 306deg, color-mix(in srgb, var(--bv-accent) 80%, transparent) 342deg, color-mix(in srgb, var(--bv-accent) 85%, black) 357deg, transparent 360deg); }
  .bv-dot-beat { position: absolute; width: 5px; height: 5px; margin: 0; border-radius: 50%; opacity: 0; will-change: opacity, transform; background: color-mix(in srgb, var(--bv-accent) 70%, white); box-shadow: 0 0 8px 1px var(--bv-accent); transform: translate(-50%, -50%); }
  .light .bv-dot-beat { background: color-mix(in srgb, var(--bv-accent) 85%, black); box-shadow: 0 0 6px var(--bv-accent); }
  .bv-counter { position: absolute; left: 50%; bottom: -34px; transform: translateX(-50%); font-size: 10.5px; font-weight: 650; letter-spacing: .2em; text-transform: uppercase; color: var(--bv-ink-soft); text-shadow: 0 1px 8px rgba(0,0,0,.35); white-space: nowrap; }
  @media (max-height: 640px) { .bv-counter { display: none; } }
  /* Grid strip: frosted glass over the cover. The "frost" is the cover itself, pre-blurred once (a 24 px sample scaled up), so no
     backdrop blur is animated. */
  .bv-strip { position: absolute; left: 4%; right: 4%; bottom: 4.5%; height: clamp(54px, 21%, 110px); border-radius: 18px; overflow: hidden; isolation: isolate;
    background: linear-gradient(180deg, rgba(255,255,255,.13), rgba(255,255,255,.03) 60%), color-mix(in srgb, var(--bv-deep) 70%, rgba(4,4,8,.5));
    box-shadow: inset 0 0 0 1px rgba(255,255,255,.16), inset 0 1px 0 rgba(255,255,255,.22), 0 16px 38px -8px rgba(0,0,0,.5), 0 2px 6px rgba(0,0,0,.25); color: var(--bv-ink); display: flex; flex-direction: column; }
  .bv-strip::before { content: ""; position: absolute; inset: 0; z-index: -1; background: var(--bv-blur) 50% 100% / 108% 480% no-repeat; opacity: .42; filter: saturate(1.2); }
  .bv-strip.glass-light { background: linear-gradient(180deg, rgba(255,255,255,.7), rgba(255,255,255,.35)), color-mix(in srgb, var(--bv-accent) 9%, rgba(250,248,246,.66)); box-shadow: inset 0 0 0 1px rgba(255,255,255,.7), 0 14px 34px -10px rgba(40,30,60,.28), 0 1px 3px rgba(40,30,60,.12); }
  .bv-strip.glass-light::before { opacity: .22; }
  .bv-head { flex: none; display: flex; align-items: baseline; gap: 7px; padding: 9px 18px 0; font-size: 11px; font-weight: 650; letter-spacing: .12em; text-transform: uppercase; color: color-mix(in srgb, var(--bv-ink) 86%, transparent); white-space: nowrap; }
  .bv-bpm { color: var(--bv-ink); }
  .bv-key { color: color-mix(in srgb, var(--bv-accent) 70%, white); }
  .glass-light .bv-key { color: var(--bv-accent); }
  .bv-bar { margin-left: auto; }
  .bv-dot { opacity: .5; }
  .bv-window { position: relative; flex: 1 1 auto; min-height: 0; overflow: hidden; -webkit-mask-image: linear-gradient(90deg, transparent, #000 9%, #000 90%, transparent); mask-image: linear-gradient(90deg, transparent, #000 9%, #000 90%, transparent); }
  .bv-trackline { position: absolute; left: 0; top: 0; height: 100%; width: 0; will-change: transform; }
  .bv-past { position: absolute; left: 0; top: 0; bottom: 0; background: linear-gradient(90deg, rgba(10,10,14,.34) 80%, transparent); }
  .glass-light .bv-past { background: linear-gradient(90deg, rgba(246,244,241,.55) 80%, transparent); }
  .bv-now { position: absolute; top: 5px; bottom: 5px; width: 2px; margin-left: -1px; border-radius: 2px; background: var(--bv-accent); box-shadow: 0 0 10px 1px var(--bv-accent), 0 0 2px var(--bv-accent); }
  .bv-now::before, .bv-now::after { content: ""; position: absolute; left: 50%; width: 5px; height: 5px; margin-left: -2.5px; background: var(--bv-accent); border-radius: 50%; }
  .bv-now::before { top: -3px; } .bv-now::after { display: none; }
  /* Variant b: no glass box, only a soft scrim, hairline ticks (Teenage Engineering). */
  [data-grid="b"] .bv-strip { background: linear-gradient(0deg, rgba(6,6,10,.62), rgba(6,6,10,.0)); box-shadow: none; border-radius: 0 0 16px 16px; left: 0; right: 0; bottom: 0; height: clamp(60px, 24%, 120px); }
  [data-grid="b"] .bv-strip::before { display: none; }
  [data-grid="b"] .bv-strip.glass-light { background: linear-gradient(0deg, rgba(250,248,246,.72), rgba(250,248,246,0)); }
  [data-grid="b"] .bv-now { top: 0; bottom: 0; width: 1.5px; box-shadow: 0 0 8px var(--bv-accent); } [data-grid="b"] .bv-now::before, [data-grid="b"] .bv-now::after { display: none; }
  [data-grid="b"] .bv-past { display: none; }
  /* Variant c: denser glass, filled ribbon waveform, accent hairline along the top. */
  [data-grid="c"] .bv-strip { border-radius: 14px; background: linear-gradient(180deg, rgba(255,255,255,.07), rgba(255,255,255,0)), color-mix(in srgb, var(--bv-deep) 85%, rgba(4,4,8,.6)); }
  [data-grid="c"] .bv-strip::after { content: ""; position: absolute; left: 12%; right: 12%; top: 0; height: 1px; background: linear-gradient(90deg, transparent, var(--bv-accent), transparent); opacity: .8; }
  [data-grid="c"] .bv-now { width: 1.5px; }
  /* Across the whole screen: bottom third, full width over artwork and ambient backdrop, still translucent. */
  .bv-strip.screen { position: fixed; left: 0; right: 0; bottom: auto; top: calc(var(--stage-height, 100dvh) * .58); height: clamp(90px, calc(var(--stage-height, 100dvh) * .26), 190px); border-radius: 0; box-shadow: none;
    background: transparent; filter: drop-shadow(0 1px 6px rgba(0,0,0,.4));
    -webkit-mask-image: linear-gradient(180deg, transparent, #000 30%, #000 70%, transparent); mask-image: linear-gradient(180deg, transparent, #000 30%, #000 70%, transparent); }
  .bv-strip.screen::before, .bv-strip.screen::after { display: none; }
  .bv-strip.screen.glass-light { background: transparent; box-shadow: none; filter: drop-shadow(0 1px 6px rgba(255,255,255,.55)); }
  .bv-strip.screen.glass-light .bv-head { color: rgba(38,20,30,.8); }
  .bv-strip.screen .bv-past { display: none; }
  .bv-strip.screen .bv-now { top: 18%; bottom: 18%; }
  .bv-strip.screen .bv-head { padding: 26px calc(max(3vw, 12px) + 8px) 0; }
  .bv-strip.screen .bv-window { margin: 0 max(3vw, 12px); }
  .circular .bv-strip:not(.screen) { left: 31%; right: 31%; bottom: 11%; height: clamp(48px, 17%, 90px); }
  @media (max-width: 480px) { .bv-head { font-size: 10px; padding: 6px 12px 0; } .bv-strip { border-radius: 14px; } }
  @media (prefers-reduced-motion: reduce) { .bv-glow { transition: none; } }
</style>
