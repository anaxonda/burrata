<script lang="ts">
  /**
   * Beat effects over the cover: Pulse and Beat ring (the beat grid that replaces the playback bar is BeatGridSeek.svelte). One requestAnimationFrame loop that runs only while an effect is
   * visible, audio plays and the page is shown; every per-frame write is a compositor-only property (transform, opacity, scale).
   */
  import { FrameClock, type PositionSample } from "./lib/visual-time";
  import { LivePhaseClock } from "./lib/tempo-lock";
  import { onMount, untrack } from "svelte";
  import type { Track, LiveBpmEstimate } from "./lib/types";
  import { BeatHandover, beatOwner } from "./lib/beat-handover";
  import { PULSE_ATTACK_MS, beatEnvelope, effectiveStrength, liveBeatFrom, phraseSwell, PositionClock, pulseWeight, resolveBeatModel, shouldPulse } from "./lib/beat-source";
  import { cometAlpha, COMET_TAIL_DEG, ringPoint } from "./lib/beat-ring-geometry";
  import { pulseLimits, type BeatStrength } from "./lib/np-appearance";
  import { FALLBACK_PALETTE, loadCoverPalette, type CoverPalette } from "./lib/cover-palette";

  let { sample, playbackIdentity, track, positionSec = 0, playing = false, pulse = "off", ring = "off", latencyMs = 0, live = null, liveAtMs = 0, coverUrl = null, circular = false, reducedMotion = false, pageHidden = false, phaseClock: sharedPhaseClock, handover = new BeatHandover() }: {
    sample?: PositionSample; playbackIdentity?: string;
    track: Track; positionSec?: number; playing?: boolean;
    pulse?: BeatStrength; ring?: BeatStrength; latencyMs?: number;
    live?: LiveBpmEstimate | null; liveAtMs?: number; coverUrl?: string | null;
    circular?: boolean; reducedMotion?: boolean; pageHidden?: boolean;
    /** Live beat count shared with the spinning record, so both agree on which beat is the one. */ phaseClock?: LivePhaseClock;
    /** Moves from one beat source to the next, shared with the record for the same reason. */ handover?: BeatHandover;
  } = $props();

  const phaseOwner = $derived(JSON.stringify([track.id, live?.generation, live?.seekSerial]));
  const phaseClock = $derived.by(() => {
    void phaseOwner;
    return sharedPhaseClock ?? new LivePhaseClock();
  });
  const pulsePhase = $derived.by(() => { void phaseOwner; return new LivePhaseClock(); });
  // The pulse reads slightly ahead, so it changes source on its own.
  const pulseHandover = new BeatHandover();
  const handoverOwner = $derived(beatOwner(track.id, playbackIdentity));
  const model = $derived(resolveBeatModel({ provenance: track.provenance, live: liveBeatFrom(live, liveAtMs, 4, true) }));
  const anyOn = $derived(Boolean(model) && !reducedMotion && (pulse !== "off" || ring !== "off"));
  const running = $derived(anyOn && playing && !pageHidden);
  const segments = $derived(Math.max(2, Math.min(8, model?.source === "grid" ? model.grid.beatsPerBar : model?.source === "live" ? model.live.beatsPerBar : 4)));
  const showRing = $derived(anyOn && ring !== "off");
  const showPulse = $derived(anyOn && pulse !== "off");

  let root = $state<HTMLElement>();
  let palette = $state<CoverPalette>(FALLBACK_PALETTE);
  let light = $state(false);
  let fw = $state(0), fh = $state(0);
  let frame = $state<{ l: number; t: number; w: number; h: number } | null>(null);
  let barText = $state("");
  const clock = new PositionClock();
  $effect(() => { const url = coverUrl; let current = true; void loadCoverPalette(url).then(p => { if (current) palette = p; }); return () => { current = false; }; });
  $effect(() => { clock.update(positionSec, sample?.at ?? performance.now(), playing, sample, playbackIdentity); });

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
  let glowEl = $state.raw<HTMLElement>(), ringWrap = $state.raw<HTMLElement>();
  let dotEls: (HTMLElement | undefined)[] = [], arcEl = $state.raw<HTMLElement>(), cometCanvas = $state.raw<HTMLCanvasElement>();
  let lastTick = 0, shown: number[] = [], heroArt: HTMLElement | null = null, lastBar = -2, lastScale = 1, lastGlow = -1;
  const freeze = () => (typeof globalThis !== "undefined" && typeof (globalThis as any).__burrataBeatFreeze === "number") ? (globalThis as any).__burrataBeatFreeze as number : null;

  /** The comet is one small canvas (about the ring's size) redrawn per frame: a few dozen short strokes along the ring, instead of two
   *  screen-sized masked, blurred, rotating layers that software compositors re-composite every frame. */
  const mixHex = (hex: string, to: number, amount: number) => { const n = parseInt(hex.replace("#", "").padEnd(6, "0").slice(0, 6), 16); const c = [n >> 16, (n >> 8) & 255, n & 255].map(v => Math.round(v + (to - v) * amount)); return `rgb(${c[0]},${c[1]},${c[2]})`; };
  function drawComet(angle: number) {
    const cv = cometCanvas, ctx = cv?.getContext("2d");
    if (!cv || !ctx) return;
    const dpr = Math.min(2, globalThis.devicePixelRatio || 1), W = ringW, H = ringH;
    if (cv.width !== Math.round(W * dpr) || cv.height !== Math.round(H * dpr)) { cv.width = Math.round(W * dpr); cv.height = Math.round(H * dpr); }
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0); ctx.clearRect(0, 0, W, H);
    const inset = RING_OUT - RING_GAP, hw = W / 2 - inset, hh = H / 2 - inset, steps = 30, accent = light ? palette.accentLight : palette.accent;
    const body = light ? mixHex(accent, 0, 0.5) : accent, head = light ? mixHex(accent, 0, 0.85) : mixHex(accent, 255, 0.7);
    ctx.lineCap = "butt";
    let prev = ringPoint(angle, hw, hh, ringRx, circular);
    for (let i = 1; i <= steps; i++) {
      const d = (i / steps) * COMET_TAIL_DEG, pt = ringPoint(angle - d, hw, hh, ringRx, circular), a = cometAlpha(d - COMET_TAIL_DEG / steps / 2);
      if (a > 0.005) {
        const near = d < 30;
        ctx.beginPath(); ctx.moveTo(W / 2 + prev.x, H / 2 + prev.y); ctx.lineTo(W / 2 + pt.x, H / 2 + pt.y);
        // soft halo (wide, faint) under a 1.6 px core
        ctx.strokeStyle = body; ctx.globalAlpha = a * 0.22; ctx.lineWidth = 7; ctx.stroke();
        ctx.globalAlpha = a * 0.3; ctx.lineWidth = 4; ctx.stroke();
        ctx.strokeStyle = near ? head : body; ctx.globalAlpha = a; ctx.lineWidth = 1.6; ctx.stroke();
      }
      prev = pt;
    }
    ctx.globalAlpha = 1;
  }

  function tick(now: number, presentation = now) {
    if (!model) return;
    const dt = lastTick ? Math.min(100, now - lastTick) : 16; lastTick = now;
    const fixed = freeze();
    const pos = fixed ?? clock.at(presentation);
    const src = handover.at(model, handoverOwner, { positionSec: pos, nowMs: now }, latencyMs, phaseClock);
    const settled = fixed != null || !running;
    // Pulse: soft scale of the cover plus a halo around it.
    if (showPulse) {
      // The attack belongs to the upcoming beat (including its accent).
      const pulseSource = fixed == null && running
        ? pulseHandover.at(model, handoverOwner, { positionSec: pos + PULSE_ATTACK_MS / 1000, nowMs: presentation + PULSE_ATTACK_MS }, latencyMs, pulsePhase)
        : src;
      const ps = effectiveStrength(pulse, pulseSource.confidence);
      const env = settled && fixed == null ? 0 : ps !== "off" && shouldPulse(pulseSource, ps) ? beatEnvelope(pulseSource.msSinceBeat, pulseSource.periodMs) * pulseWeight(pulseSource.downbeat) : 0;
      const lim = pulseLimits(ps, reducedMotion);
      const scale = 1 + lim.scale * env, glow = Math.min(0.5, lim.opacity * 3 * env);
      if (!heroArt) heroArt = root?.closest(".artwork-stage")?.querySelector<HTMLElement>(".hero-art") ?? null;
      if (heroArt && !heroArt.style.willChange) heroArt.style.willChange = "scale"; // own compositor layer: scaling does not re-raster the cover and its shadow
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
      drawComet(angle);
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
  }

  const FRAME_MS = 1000 / 30;
  let raf = 0;
  $effect(() => {
    const on = running && freeze() == null;
    if (!on) return;
    // 30 fps is plenty for a soft envelope and halves the compositing/raster cost on weak or software-rendered systems; ticks keep their own dt.
    const frames = new FrameClock();
    const loop = (now: number) => {
      const presentation = frames.presentation(now);
      if (!lastTick || now - lastTick >= FRAME_MS - 2) tick(now, presentation);
      raf = requestAnimationFrame(loop);
    };
    lastTick = 0; raf = requestAnimationFrame(loop);
    return () => cancelAnimationFrame(raf);
  });
  // When not running (paused, hidden, frozen) draw one settled frame whenever anything it shows changes.
  $effect(() => {
    void [anyOn, running, pulse, ring, positionSec, fw, fh, segments, model];
    if (!model) return;
    if (running && freeze() == null) return;
    untrack(() => requestAnimationFrame(now => tick(now)));
  });
  // Reset the cover when pulse is switched off or the view is removed.
  $effect(() => {
    if (showPulse) return;
    untrack(() => { if (heroArt) heroArt.style.removeProperty("will-change"); if (heroArt && lastScale !== 1) { heroArt.style.removeProperty("scale"); lastScale = 1; } });
  });
  onMount(() => () => { cancelAnimationFrame(raf); if (heroArt) { heroArt.style.removeProperty("scale"); heroArt.style.removeProperty("will-change"); } });

  // Ring geometry (px): the hairline floats RING_GAP outside the cover; the ring box has RING_OUT of room on every side.
  const RING_OUT = $derived(Math.min(fw, fh) > 0 && Math.min(fw, fh) < 520 ? 6 : 14), RING_GAP = $derived(RING_OUT - 3);
  const ringW = $derived(fw + RING_OUT * 2), ringH = $derived(fh + RING_OUT * 2);
  const ringRx = $derived(circular ? Math.min(ringW, ringH) / 2 - (RING_OUT - RING_GAP) : 16 + RING_GAP);
  /** Where beat k sits on the ring: the ray from the centre at k/segments of a turn (the sweep's angle), clipped to the rounded rectangle. */
  function dotPos(k: number): { x: number; y: number } {
    const a = (k / segments) * Math.PI * 2, sx = Math.sin(a), sy = -Math.cos(a);
    const hw = ringW / 2 - (RING_OUT - RING_GAP), hh = ringH / 2 - (RING_OUT - RING_GAP);
    const t = circular ? Math.min(hw, hh) : Math.min(sx ? hw / Math.abs(sx) : Infinity, sy ? hh / Math.abs(sy) : Infinity);
    return { x: ringW / 2 + sx * t, y: ringH / 2 + sy * t };
  }
  const style = $derived(`--bv-accent:${light ? palette.accentLight : palette.accent};--bv-tint:${light ? palette.tintLight : palette.tint};--bv-deep:${palette.deep};--bv-blur:${palette.blurUrl ? `url(${palette.blurUrl})` : "none"}`);
</script>

<div class="bv" bind:this={root} {style} class:light class:circular aria-hidden="true">
  <div class="bv-frame" style:left={frame ? `${frame.l}px` : null} style:top={frame ? `${frame.t}px` : null} style:width={frame ? `${frame.w}px` : null} style:height={frame ? `${frame.h}px` : null} style:aspect-ratio={frame ? "auto" : null} style:transform={frame ? "none" : null}>
    {#if showPulse}<div class="bv-glow" bind:this={glowEl}></div>{/if}
    {#if showRing}
      <div class="bv-ring" bind:this={ringWrap} style:inset={`-${RING_OUT}px`}>
        <svg class="bv-track" viewBox={`0 0 ${ringW} ${ringH}`}><rect x={RING_OUT - RING_GAP} y={RING_OUT - RING_GAP} width={ringW - 2 * (RING_OUT - RING_GAP)} height={ringH - 2 * (RING_OUT - RING_GAP)} rx={ringRx} /></svg>
        <div class="bv-arc" bind:this={arcEl}>
          <canvas class="bv-comet" bind:this={cometCanvas}></canvas>
        </div>
        {#each Array.from({ length: segments }, (_, i) => i) as i (i)}
          {@const d = dotPos(i)}
          <i class="bv-dot-beat" bind:this={dotEls[i]} style:left={`${d.x}px`} style:top={`${d.y}px`}></i>
        {/each}
      </div>
      {#if barText}<span class="bv-counter">{barText}</span>{/if}
    {/if}
  </div>
</div>

<style>
  .bv { position: absolute; inset: 0; pointer-events: none; --bv-ink: #f4f2f7; --bv-ink-soft: rgba(244,242,247,.66); font-variant-numeric: tabular-nums; }
  .bv.light { --bv-ink: #1c1a22; --bv-ink-soft: rgba(28,26,34,.62); }
  /* Same box as the cover: the stage's content box, capped like .hero-art. */
  .bv-frame { position: absolute; left: 50%; top: 50%; width: min(calc(100% - 2 * var(--cover-gutter, 16px)), 1000px, var(--cover-height, 100vmin)); aspect-ratio: 1; transform: translate(-50%, -50%); }
  .bv-glow { position: absolute; inset: 0; border-radius: var(--preset-corner, 16px); opacity: 0; will-change: opacity; box-shadow: 0 0 44px 8px var(--bv-accent); }
  .light .bv-glow { box-shadow: 0 14px 54px -4px var(--bv-accent); }
  .circular .bv-glow { border-radius: 50%; }
  /* Beat ring: a hairline track, a soft comet that travels once around the cover per bar, and a light on each beat position. */
  .bv-ring { position: absolute; will-change: transform; transform-origin: 50% 50%; }
  .bv-track { position: absolute; inset: 0; width: 100%; height: 100%; overflow: visible; }
  .bv-track rect { fill: none; stroke: color-mix(in srgb, var(--bv-accent) 55%, white); stroke-width: 1; opacity: .26; }
  .light .bv-track rect { stroke: color-mix(in srgb, var(--bv-accent) 50%, #1c1a22); stroke-width: 1.5; opacity: .7; }
  .bv-arc { position: absolute; inset: 0; opacity: 0; will-change: opacity; }
  .bv-comet { position: absolute; inset: 0; width: 100%; height: 100%; }
  :global(.app-shell.np-gridbar) .bv-counter { display: none; }
  .bv-dot-beat { position: absolute; width: 7px; height: 7px; margin: 0; border-radius: 50%; opacity: 0; will-change: opacity, transform; background: color-mix(in srgb, var(--bv-accent) 70%, white); box-shadow: 0 0 8px 1px var(--bv-accent); transform: translate(-50%, -50%); }
  .light .bv-dot-beat { background: color-mix(in srgb, var(--bv-accent) 85%, black); box-shadow: 0 0 6px var(--bv-accent); }
  .bv-counter { position: absolute; left: 50%; bottom: -34px; transform: translateX(-50%); font-size: 10.5px; font-weight: 650; letter-spacing: .2em; text-transform: uppercase; color: var(--bv-ink-soft); text-shadow: 0 1px 8px rgba(0,0,0,.35); white-space: nowrap; }
  @media (max-height: 640px) { .bv-counter { display: none; } }
  @media (prefers-reduced-motion: reduce) { .bv-glow { transition: none; } }
</style>
