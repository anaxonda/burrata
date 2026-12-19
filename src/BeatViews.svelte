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

  let { track, positionSec = 0, playing = false, pulse = "off", ring = "off", grid = "off", placement = "artwork", latencyMs = 0, live = null, liveAtMs = 0, waveform = null, coverUrl = null, circular = false, reducedMotion = false, pageHidden = false, ringVariant = "a", gridVariant = "a" }: {
    track: Track; positionSec?: number; playing?: boolean;
    pulse?: BeatStrength; ring?: BeatStrength; grid?: BeatStrength; placement?: GridPlacement; latencyMs?: number;
    live?: LiveBpmEstimate | null; liveAtMs?: number; waveform?: WaveformSnapshot | null; coverUrl?: string | null;
    circular?: boolean; reducedMotion?: boolean; pageHidden?: boolean; ringVariant?: "a" | "b" | "c"; gridVariant?: "a" | "b" | "c";
  } = $props();

  const model = $derived(resolveBeatModel({ provenance: track.provenance, live: liveBeatFrom(live, liveAtMs) }));
  const gridModel = $derived(model?.source === "grid" ? model : null);
  const anyOn = $derived(Boolean(model) && !reducedMotion && (pulse !== "off" || ring !== "off" || (grid !== "off" && Boolean(gridModel))));
  const running = $derived(anyOn && playing && !pageHidden);
  const segments = $derived(Math.max(2, Math.min(8, model?.source === "grid" ? model.grid.beatsPerBar : model?.source === "live" ? model.live.beatsPerBar : 4)));
  const showRing = $derived(anyOn && ring !== "off");
  const showStrip = $derived(anyOn && grid !== "off" && Boolean(gridModel));
  const showPulse = $derived(anyOn && pulse !== "off");
  const bpmLabel = $derived(model ? `${Math.round(model.source === "grid" ? model.grid.bpm : model.live.bpm)} BPM` : "");
  const keyLabel = $derived(track.key ? formatKey(track.key, "camelot") : "");

  let root = $state<HTMLElement>();
  let palette = $state<CoverPalette>(FALLBACK_PALETTE);
  let light = $state(false);
  let size = $state(0);
  let frame = $state<{ l: number; t: number; s: number } | null>(null);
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
    const measure = () => { if (!hero) return; const side = Math.min(hero.offsetWidth, hero.offsetHeight); frame = { l: hero.offsetLeft + (hero.offsetWidth - side) / 2, t: hero.offsetTop + (hero.offsetHeight - side) / 2, s: side }; size = side; };
    const ro = new ResizeObserver(() => requestAnimationFrame(measure));
    if (hero) { ro.observe(hero); if (stage) ro.observe(stage); }
    measure();
    return () => { mo?.disconnect(); ro.disconnect(); };
  });

  // --- per-frame state (plain variables, no reactivity) ---
  let glowEl = $state.raw<HTMLElement>(), ringWrap = $state.raw<HTMLElement>(), trackEl = $state.raw<HTMLElement>();
  let segEls: (SVGElement | undefined)[] = [];
  let lastTick = 0, shown: number[] = [], heroArt: HTMLElement | null = null, lastBar = -2, lastScale = 1, lastGlow = -1;
  const tiles = new Map<number, { canvas: HTMLCanvasElement; sig: string; key: string }>();
  let lastTileCheck = 0;
  const freeze = () => (typeof globalThis !== "undefined" && typeof (globalThis as any).__burrataBeatFreeze === "number") ? (globalThis as any).__burrataBeatFreeze as number : null;

  /** Over the artwork the strip is always dark glass (the cover is under it); across the screen it follows the theme. */
  const stripLight = $derived(light && placement === "screen");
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
    // Ring: the segments of the bar light in sequence; the finished ones stay softly lit.
    if (showRing && ringWrap) {
      const rs = effectiveStrength(ring, src.confidence);
      const k = rs === "strong" ? 1 : rs === "subtle" ? 0.68 : 0;
      const env = settled && fixed == null ? 0 : beatEnvelope(src.msSinceBeat, src.periodMs) * (src.downbeat ? 1 : 0.85);
      const sw = rs === "off" ? 0 : phraseSwell(src, rs);
      for (let i = 0; i < segments; i++) {
        const dim = ringVariant === "b" ? 0.34 : 0.12, passed = ringVariant === "b" ? 0.62 : 0.46;
        const target = k * (i < src.beatInBar ? passed : i === src.beatInBar ? 0.5 + 0.5 * env : dim) + 0.2 * sw * k;
        const prev = shown[i] ?? target;
        const rate = target > prev ? 25 : 110; // quick, soft attack; slower release
        const next = fixed != null ? target : prev + (target - prev) * (1 - Math.exp(-dt / rate));
        shown[i] = next;
        const el = segEls[i]; if (el) el.style.opacity = Math.max(0, Math.min(1, next)).toFixed(3);
      }
      ringWrap.style.transform = `scale(${(1 + 0.012 * sw * k).toFixed(4)})`;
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
    void [anyOn, running, pulse, ring, grid, placement, positionSec, waveform, tileKey, size, segments, model];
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

  // Ring geometry in px: the ring floats 7 px outside the cover.
  const RING_OUT = $derived(size > 0 && size < 500 ? 9 : 14), RING_GAP = $derived(RING_OUT / 2);
  const ringSize = $derived(size + RING_OUT * 2);
  const ringRx = $derived(circular ? ringSize / 2 - RING_GAP : 16 + RING_GAP);
  const ringStroke = $derived(ringVariant === "c" ? 3.2 : ringVariant === "b" ? 7 : 1.6);
  const segGap = $derived(ringVariant === "c" ? 5 : ringVariant === "b" ? 0 : 6);
  // Segments are centred on the four sides (corners are the gaps); the rect path starts after the top-left corner.
  const ringStart = $derived.by(() => { const w = ringSize - RING_GAP * 2, rx = Math.min(ringRx, w / 2); const per = 4 * (w - 2 * rx) + 2 * Math.PI * rx; return per > 0 ? (w / 2 - rx) / per * 1000 : 0; });
  function dash(i: number): { array: string; offset: number } {
    const unit = 1000 / segments;
    const center = ringStart + i * unit + (circular ? unit / 2 : 0);
    if (ringVariant === "b") return { array: `0.001 ${1000}`, offset: -center };
    const len = unit - segGap * 10;
    return { array: `${len} ${1000 - len}`, offset: -(center - len / 2) };
  }
  const style = $derived(`--bv-accent:${light ? palette.accentLight : palette.accent};--bv-tint:${light ? palette.tintLight : palette.tint};--bv-deep:${palette.deep};--bv-blur:${palette.blurUrl ? `url(${palette.blurUrl})` : "none"}`);
</script>

<div class="bv" bind:this={root} {style} class:light class:circular data-ring={ringVariant} data-grid={gridVariant} data-placement={placement} aria-hidden="true">
  <div class="bv-frame" style:left={frame ? `${frame.l}px` : null} style:top={frame ? `${frame.t}px` : null} style:width={frame ? `${frame.s}px` : null} style:transform={frame ? "none" : null}>
    {#if showPulse}<div class="bv-glow" bind:this={glowEl}></div>{/if}
    {#if showRing}
      <div class="bv-ring" bind:this={ringWrap} style:inset={`-${RING_OUT}px`}>
        {#if ringVariant !== "a"}
          <svg class="bv-track" viewBox={`0 0 ${ringSize} ${ringSize}`}><rect x={RING_GAP} y={RING_GAP} width={ringSize - RING_GAP * 2} height={ringSize - RING_GAP * 2} rx={ringRx} /></svg>
        {/if}
        {#each Array.from({ length: segments }, (_, i) => i) as i (i)}
          {@const d = dash(i)}
          <svg class="bv-seg" bind:this={segEls[i]} viewBox={`0 0 ${ringSize} ${ringSize}`}>
            <rect class="glow" pathLength="1000" x={RING_GAP} y={RING_GAP} width={ringSize - RING_GAP * 2} height={ringSize - RING_GAP * 2} rx={ringRx} stroke-width={ringStroke * 3.2} stroke-dasharray={d.array} stroke-dashoffset={d.offset} />
            <rect class="line" pathLength="1000" x={RING_GAP} y={RING_GAP} width={ringSize - RING_GAP * 2} height={ringSize - RING_GAP * 2} rx={ringRx} stroke-width={ringStroke} stroke-dasharray={d.array} stroke-dashoffset={d.offset} />
          </svg>
        {/each}
      </div>
      {#if barText && !showStrip}<span class="bv-counter">{barText}</span>{/if}
    {/if}
    {#if showStrip}
      <div class="bv-strip" class:screen={placement === "screen"} class:glass-light={stripLight} style:--bv-accent={stripLight ? palette.accentLight : palette.accent} style:--bv-tint={stripLight ? palette.tintLight : palette.tint}>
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
  .bv-glow { position: absolute; inset: 0; border-radius: 16px; opacity: 0; will-change: opacity; box-shadow: 0 0 70px 18px var(--bv-accent), 0 0 18px 2px var(--bv-accent); }
  .circular .bv-glow { border-radius: 50%; }
  /* Beat ring: one SVG layer per segment, only its opacity changes. The glow is a pre-blurred duplicate stroke, rasterised once. */
  .bv-ring { position: absolute; will-change: transform; transform-origin: 50% 50%; }
  .bv-seg, .bv-track { position: absolute; inset: 0; width: 100%; height: 100%; overflow: visible; }
  .bv-seg { opacity: 0; will-change: opacity; }
  .bv-seg rect, .bv-track rect { fill: none; }
  .bv-seg .line { stroke: var(--bv-accent); stroke-linecap: round; }
  .bv-seg .glow { stroke: var(--bv-accent); stroke-linecap: round; opacity: .55; filter: blur(5px); }
  .bv-track rect { stroke: var(--bv-accent); stroke-width: 1; opacity: .26; }
  [data-ring="b"] .bv-seg .glow { filter: blur(7px); opacity: .8; }
  [data-ring="b"] .bv-seg .line { stroke: color-mix(in srgb, var(--bv-accent) 75%, white); }
  .light[data-ring="b"] .bv-seg .line { stroke: color-mix(in srgb, var(--bv-accent) 82%, black); }
  [data-ring="c"] .bv-seg .line { stroke: color-mix(in srgb, var(--bv-accent) 82%, var(--bv-ink)); }
  [data-ring="c"] .bv-seg .glow { filter: blur(8px); opacity: .45; }
  .bv-counter { position: absolute; left: 50%; bottom: -34px; transform: translateX(-50%); font-size: 10.5px; font-weight: 650; letter-spacing: .2em; text-transform: uppercase; color: var(--bv-ink-soft); text-shadow: 0 1px 8px rgba(0,0,0,.35); white-space: nowrap; }
  @media (max-height: 640px) { .bv-counter { display: none; } }
  /* Grid strip: frosted glass over the cover. The "frost" is the cover itself, pre-blurred once (a 24 px sample scaled up), so no
     backdrop blur is animated. */
  .bv-strip { position: absolute; left: 4%; right: 4%; bottom: 4.5%; height: clamp(54px, 21%, 110px); border-radius: 18px; overflow: hidden; isolation: isolate;
    background: linear-gradient(180deg, rgba(255,255,255,.09), rgba(255,255,255,0) 55%), color-mix(in srgb, var(--bv-deep) 74%, rgba(4,4,8,.55));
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
  .bv-strip.screen { position: fixed; left: max(4vw, calc(50% - 560px)); right: max(4vw, calc(50% - 560px)); bottom: auto; top: calc(var(--stage-height, 100dvh) * .62); height: clamp(64px, calc(var(--stage-height, 100dvh) * .2), 150px); }
  [data-grid="b"] .bv-strip.screen { left: 0; right: 0; border-radius: 0; }
  .circular .bv-strip:not(.screen) { left: 21%; right: 21%; bottom: 3%; }
  @media (max-width: 480px) { .bv-head { font-size: 10px; padding: 6px 12px 0; } .bv-strip { border-radius: 14px; } }
  @media (prefers-reduced-motion: reduce) { .bv-seg, .bv-glow { transition: none; } }
</style>
