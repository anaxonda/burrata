<script lang="ts">
  /**
   * The beat grid that REPLACES the playback bar in the artwork view: a zoomed window (8/12/16 s) of waveform sliding past a fixed
   * now-line, or the whole track with a moving playhead; drag to scrub, optional snap-to-beat, wheel/pinch/double-tap zoom, an
   * optional slim seek line below. Radio and live streams get beat ticks only. Everything per frame is a transform; waveform tiles
   * are drawn once to canvas (beat-strip-render.ts).
   */
  import { onMount, untrack } from "svelte";
  import type { Track, LiveBpmEstimate } from "./lib/types";
  import type { WaveformSnapshot } from "./lib/waveform-data";
  import type { SeekBookmarkMarker } from "./lib/track-bookmarks";
  import { beatSource, liveBeatFrom, PositionClock, resolveBeatModel } from "./lib/beat-source";
  import { FALLBACK_PALETTE, loadCoverPalette, type CoverPalette } from "./lib/cover-palette";
  import { drawTile, drawWhole, tileSignature, TILE_SECONDS, waveformGain, withAlpha } from "./lib/beat-strip-render";
  import { formatKey } from "./lib/key-display";
  import { formatSeekTime } from "./lib/seek-preview";
  import { cycleZoom, scrubTime, snapToBeat, stepZoom, toggleWhole, wholeTrackLines, wholeTrackTime, windowSeconds, type GridZoom } from "./lib/beat-grid-seek";

  let { track, positionSec = 0, duration = 0, playing = false, canSeek = true, isLive = false, live = null, liveAtMs = 0, latencyMs = 0, waveform = null, coverUrl = null, bookmarks = [], zoom = 12, onZoomChange, slim = true, snap = false, revealed = false, top = false, pageHidden = false, reducedMotion = false, onSeek, onReveal }: {
    track: Track; positionSec?: number; duration?: number; playing?: boolean; canSeek?: boolean; isLive?: boolean;
    live?: LiveBpmEstimate | null; liveAtMs?: number; latencyMs?: number; waveform?: WaveformSnapshot | null; coverUrl?: string | null;
    bookmarks?: SeekBookmarkMarker[]; zoom?: GridZoom; onZoomChange?: (zoom: GridZoom) => void; slim?: boolean; snap?: boolean;
    /** The normal playback bar is showing: the grid fades out. */ revealed?: boolean; /** Dock at the top edge (phone landscape, seek on top). */ top?: boolean;
    pageHidden?: boolean; reducedMotion?: boolean; onSeek?: (seconds: number) => void; onReveal?: () => void;
  } = $props();

  const model = $derived(resolveBeatModel({ provenance: track.provenance, live: liveBeatFrom(live, liveAtMs) }));
  const gridModel = $derived(model?.source === "grid" ? model : null);
  const seekable = $derived(!isLive && canSeek && duration > 0);
  /** Reduce motion: no sliding waveform, the whole track with a moving playhead instead. */
  const effZoom = $derived<GridZoom>(isLive ? 12 : reducedMotion ? "whole" : zoom);
  const whole = $derived(effZoom === "whole" && !isLive);
  const windowSec = $derived(windowSeconds(effZoom, duration));
  const showSlim = $derived(slim && !whole && !isLive && duration > 0);
  const visible = $derived(!revealed && !pageHidden);
  const bpmLabel = $derived(model ? `${Math.round(model.source === "grid" ? model.grid.bpm : model.live.bpm)} BPM` : "");
  const keyLabel = $derived(track.key ? formatKey(track.key, "camelot") : "");
  const bookmarkSecs = $derived(bookmarks.map(b => b.positionSeconds).filter(t => Number.isFinite(t)));

  let root = $state.raw<HTMLElement>();
  let win = $state.raw<HTMLElement>();
  let trackEl = $state.raw<HTMLElement>(), wholeBase = $state.raw<HTMLCanvasElement>(), wholeAccent = $state.raw<HTMLCanvasElement>(), wholePlayed = $state.raw<HTMLElement>(), playhead = $state.raw<HTMLElement>(), ticksEl = $state.raw<HTMLElement>();
  let slimFill = $state.raw<HTMLElement>(), slimKnob = $state.raw<HTMLElement>(), slimBox = $state.raw<HTMLElement>(), tipEl = $state.raw<HTMLElement>();
  let palette = $state<CoverPalette>(FALLBACK_PALETTE);
  let light = $state(false);
  let width = $state(0), height = $state(0);
  let remaining = $state(false), curSec = $state(0);
  let touched = $state(false);
  let barText = $state(""), curText = $state("0:00"), tipText = $state("");
  let dragging = $state(false);
  let lastWindowZoom: GridZoom = 12;
  $effect(() => { if (zoom !== "whole") lastWindowZoom = zoom; });
  const dpr = typeof window !== "undefined" ? Math.min(3, window.devicePixelRatio || 1) : 1;
  const clock = new PositionClock();
  const pps = $derived(width > 0 ? width / windowSec : 0);
  const plainWaveform = $derived(waveform ? $state.snapshot(waveform) as WaveformSnapshot : null);
  const gain = $derived(waveformGain(plainWaveform));
  const colors = $derived(light
    ? { accent: palette.accentLight, tint: palette.tintLight, line: "rgba(24,22,30,.14)", barLine: withAlpha(palette.accentLight, 0.5) }
    : { accent: palette.accent, tint: palette.tint, line: "rgba(255,255,255,.12)", barLine: withAlpha(palette.accent, 0.55) });
  const tileKey = $derived(JSON.stringify([pps, height, dpr, colors, gridModel?.grid.firstBeatMs, gridModel?.grid.bpm, bookmarkSecs.join(",")]));
  const wholeKey = $derived(JSON.stringify([width, height, dpr, colors, duration, gridModel?.grid.bpm, bookmarkSecs.length]));

  $effect(() => { const url = coverUrl; let current = true; void loadCoverPalette(url).then(p => { if (current) palette = p; }); return () => { current = false; }; });
  $effect(() => { if (!dragging) clock.update(positionSec, performance.now(), playing); });

  // The normal playback bar (revealed) borrows the cover accent while the grid is in use, instead of the app green.
  $effect(() => {
    const footer = document.querySelector<HTMLElement>("footer.player"); if (!footer) return;
    footer.style.setProperty("--accent", light ? palette.accentLight : palette.accent);
    return () => footer.style.removeProperty("--accent");
  });
  onMount(() => {
    const shell = root?.closest(".app-shell");
    const read = () => { light = Boolean(shell?.classList.contains("light")); };
    read();
    const mo = shell ? new MutationObserver(read) : null;
    mo?.observe(shell!, { attributes: true, attributeFilter: ["class"] });
    const ro = new ResizeObserver(() => requestAnimationFrame(() => { if (win) { width = win.clientWidth; height = win.clientHeight; } }));
    if (win) { ro.observe(win); width = win.clientWidth; height = win.clientHeight; }
    return () => { mo?.disconnect(); ro.disconnect(); cancelAnimationFrame(raf); clearTiles(); };
  });

  // --- drawing: tiles (window mode) or the whole-track canvases ---
  const tiles = new Map<number, { canvas: HTMLCanvasElement; sig: string; key: string }>();
  let lastTileCheck = 0, lastWholeKey = "", lastWholeSig = "";
  function clearTiles() { for (const t of tiles.values()) t.canvas.remove(); tiles.clear(); }
  function ensureTiles(eff: number, now: number) {
    if (!trackEl || pps <= 0 || height <= 0) return;
    const lo = Math.floor((eff - windowSec / 2 - 1) / TILE_SECONDS), hi = Math.floor((eff + windowSec / 2 + 1) / TILE_SECONDS);
    const recheck = now - lastTileCheck > 600; if (recheck) lastTileCheck = now;
    for (let i = Math.max(0, lo); i <= hi; i++) {
      let t = tiles.get(i);
      if (!t) {
        const canvas = document.createElement("canvas");
        canvas.style.position = "absolute"; canvas.style.top = "0";
        trackEl.appendChild(canvas); t = { canvas, sig: "", key: "" }; tiles.set(i, t);
      }
      const sig = recheck || !t.sig || t.key !== tileKey ? tileSignature(plainWaveform, i * TILE_SECONDS) : t.sig;
      if (t.key !== tileKey || t.sig !== sig) {
        t.canvas.style.left = `${i * TILE_SECONDS * pps}px`;
        drawTile(t.canvas, { startSec: i * TILE_SECONDS, pps, height, dpr, variant: "a", colors, waveform: plainWaveform, gain, grid: gridModel?.grid ?? null, cum: gridModel?.cum ?? [], bookmarks: bookmarkSecs });
        t.sig = sig; t.key = tileKey;
      }
    }
    for (const [i, t] of tiles) if (i < lo - 1 || i > hi + 1) { t.canvas.remove(); tiles.delete(i); }
  }
  function ensureWhole() {
    if (!wholeBase || !wholeAccent || width <= 0 || height <= 0 || !(duration > 0)) return;
    const sig = tileSignature(plainWaveform, 0) + "|" + (plainWaveform?.bins.length ?? 0);
    if (wholeKey === lastWholeKey && sig === lastWholeSig) return;
    lastWholeKey = wholeKey; lastWholeSig = sig;
    const lines = wholeTrackLines(gridModel?.grid ?? null, duration, width);
    const base = { width, height, dpr, waveform: plainWaveform, gain, duration, lines: lines.times, phraseKind: lines.kind };
    drawWhole(wholeBase, { ...base, color: light ? "rgba(24,22,30,.5)" : "rgba(255,255,255,.5)", lineColor: light ? "rgba(24,22,30,.2)" : "rgba(255,255,255,.18)" });
    drawWhole(wholeAccent, { ...base, color: colors.accent, lineColor: withAlpha(colors.accent, 0.55) });
  }
  $effect(() => { if (whole) { untrack(() => { clearTiles(); }); } else { lastWholeKey = ""; } });

  // --- per-frame ---
  let raf = 0, dragT = 0, pending: { t: number; until: number } | null = null, lastBar = -2, lastSecond = -1, lastPlayedPx = -1, lastSlim = -1;
  const freeze = () => (typeof (globalThis as any).__burrataBeatFreeze === "number") ? (globalThis as any).__burrataBeatFreeze as number : null;
  function currentPosition(now: number): number {
    const fixed = freeze(); if (fixed != null) return fixed;
    if (dragging) return dragT;
    if (pending) { if (now > pending.until || Math.abs(positionSec - pending.t) < 0.6) pending = null; else return pending.t; }
    return clock.at(now);
  }
  function tick(now: number) {
    const pos = Math.max(0, Math.min(duration || Infinity, currentPosition(now)));
    const eff = pos - latencyMs / 1000;
    const sec = Math.floor(pos);
    if (sec !== lastSecond) { lastSecond = sec; curText = formatSeekTime(pos); curSec = pos; }
    if (model) {
      const src = beatSource(model, { positionSec: pos, nowMs: now }, latencyMs);
      if (src.bar !== lastBar) { lastBar = src.bar ?? -1; }
      const text = src.bar != null ? `Bar ${src.bar} · ${src.beatInBar + 1}` : isLive ? `Beat ${src.beatInBar + 1}` : "";
      if (text !== barText) barText = text;
      if (isLive && ticksEl && pps > 0) {
        const P = src.periodMs / 1000 * pps, K = Math.ceil(width / 2 / P) + 1;
        ticksEl.style.width = `${(width / P + 4) * P}px`;
        ticksEl.style.backgroundSize = `${P}px 100%`;
        ticksEl.style.transform = `translate3d(${(width / 2 - src.phase * P - K * P).toFixed(2)}px,0,0)`;
      }
    }
    if (whole) {
      ensureWhole();
      const x = duration > 0 ? pos / duration * width : 0;
      if (playhead) playhead.style.transform = `translate3d(${x.toFixed(2)}px,0,0)`;
      const px = Math.round(x);
      if (wholePlayed && px !== lastPlayedPx) { lastPlayedPx = px; wholePlayed.style.width = `${px}px`; }
    } else if (!isLive && trackEl && pps > 0) {
      ensureTiles(eff, now);
      trackEl.style.transform = `translate3d(${(width / 2 - eff * pps).toFixed(2)}px,0,0)`;
    }
    if (showSlim && slimFill && slimBox && duration > 0) {
      const f = Math.max(0, Math.min(1, pos / duration)), w = slimBox.clientWidth;
      if (Math.abs(f - lastSlim) > 0.0004) { lastSlim = f; slimFill.style.transform = `scaleX(${f.toFixed(4)})`; if (slimKnob) slimKnob.style.transform = `translate3d(${(f * w).toFixed(1)}px,0,0)`; }
    }
  }
  $effect(() => {
    const on = visible && (playing || dragging) && freeze() == null && Boolean(model || duration);
    if (!on) return;
    const loop = (now: number) => { tick(now); raf = requestAnimationFrame(loop); };
    raf = requestAnimationFrame(loop);
    return () => cancelAnimationFrame(raf);
  });
  // Settled frame whenever anything shown changes while not animating (paused, hidden, frozen).
  $effect(() => {
    void [visible, playing, positionSec, duration, plainWaveform, tileKey, wholeKey, width, height, whole, effZoom, showSlim, isLive, model, bookmarkSecs.length];
    if (!visible) return;
    untrack(() => requestAnimationFrame(now => tick(now)));
  });

  // --- interaction ---
  let touchTimer: ReturnType<typeof setTimeout> | undefined;
  let startX = 0, startY = 0, startT = 0, moved = false, vertical = false, lastTap = 0;
  const pointers = new Map<number, { x: number; y: number }>();
  let pinchStart = 0, lastWheel = 0;
  const setZoom = (z: GridZoom) => { if (z !== effZoom) onZoomChange?.(z); };
  function tipAt(t: number, x: number) { tipText = formatSeekTime(t); if (tipEl && win) { const w = win.clientWidth; tipEl.style.left = `${Math.max(24, Math.min(w - 24, x))}px`; tipEl.style.opacity = "1"; } }
  function finish(t: number) {
    const target = Math.max(0, Math.min(duration, snap && gridModel ? snapToBeat(t, gridModel.grid, duration) : t));
    pending = { t: target, until: performance.now() + 900 };
    onSeek?.(target);
  }
  function down(e: PointerEvent) {
    touched = true; clearTimeout(touchTimer); touchTimer = setTimeout(() => touched = false, 3500);
    pointers.set(e.pointerId, { x: e.clientX, y: e.clientY });
    if (pointers.size === 2) { const [a, b] = [...pointers.values()]; pinchStart = Math.hypot(a!.x - b!.x, a!.y - b!.y); dragging = false; if (tipEl) tipEl.style.opacity = "0"; return; }
    win?.setPointerCapture(e.pointerId);
    startX = e.clientX; startY = e.clientY; moved = false; vertical = false;
    startT = currentPosition(performance.now());
    if (seekable && win) {
      if (whole) { dragT = wholeTrackTime(e.clientX - win.getBoundingClientRect().left, win.clientWidth, duration); }
      else dragT = startT;
    }
  }
  function move(e: PointerEvent) {
    if (!pointers.has(e.pointerId)) return;
    pointers.set(e.pointerId, { x: e.clientX, y: e.clientY });
    if (pointers.size === 2) {
      const [a, b] = [...pointers.values()]; const d = Math.hypot(a!.x - b!.x, a!.y - b!.y);
      if (pinchStart > 0 && (d / pinchStart > 1.3 || d / pinchStart < 0.77)) { setZoom(stepZoom(effZoom, d > pinchStart ? -1 : 1)); pinchStart = d; }
      return;
    }
    const dx = e.clientX - startX, dy = e.clientY - startY;
    if (!moved && !vertical && Math.hypot(dx, dy) > 8) {
      if (e.pointerType === "touch" && dy < 0 && Math.abs(dy) > Math.abs(dx) * 1.5) { vertical = true; onReveal?.(); return; }
      moved = true;
      if (seekable) dragging = true;
    }
    if (vertical || !moved || !seekable || !win) return;
    const rect = win.getBoundingClientRect();
    dragT = whole ? wholeTrackTime(e.clientX - rect.left, rect.width, duration) : scrubTime(startT, dx, rect.width, windowSec, duration);
    const shown = snap && gridModel ? snapToBeat(dragT, gridModel.grid, duration) : dragT;
    tipAt(shown, whole ? e.clientX - rect.left : rect.width / 2);
    tick(performance.now());
  }
  function up(e: PointerEvent) {
    pointers.delete(e.pointerId);
    if (pointers.size > 0) return;
    if (tipEl) tipEl.style.opacity = "0";
    const wasDragging = dragging; dragging = false;
    if (vertical) { vertical = false; return; }
    if (wasDragging && seekable) { finish(dragT); return; }
    if (!moved) {
      const now = performance.now();
      if (now - lastTap < 320) { lastTap = 0; setZoom(toggleWhole(effZoom, lastWindowZoom)); return; }
      lastTap = now;
      if (whole && seekable && win) finish(wholeTrackTime(e.clientX - win.getBoundingClientRect().left, win.clientWidth, duration));
    }
  }
  function cancel(e: PointerEvent) { pointers.delete(e.pointerId); dragging = false; if (tipEl) tipEl.style.opacity = "0"; }
  function wheel(e: WheelEvent) {
    if (isLive) return;
    e.preventDefault();
    const now = performance.now(); if (now - lastWheel < 140) return; lastWheel = now;
    setZoom(stepZoom(effZoom, e.deltaY > 0 ? 1 : -1));
  }
  function slimDown(e: PointerEvent) {
    if (!seekable || !slimBox) return;
    const r = slimBox.getBoundingClientRect();
    const t = Math.max(0, Math.min(duration, (e.clientX - r.left) / r.width * duration));
    pending = { t, until: performance.now() + 900 }; onSeek?.(t);
  }
  function key(e: KeyboardEvent) {
    if (!seekable) return;
    const step = e.shiftKey ? 15 : 5;
    if (e.key === "ArrowLeft") { e.preventDefault(); finish(currentPosition(performance.now()) - step); }
    else if (e.key === "ArrowRight") { e.preventDefault(); finish(currentPosition(performance.now()) + step); }
    else if (e.key === "+" || e.key === "=") { e.preventDefault(); setZoom(stepZoom(effZoom, -1)); }
    else if (e.key === "-") { e.preventDefault(); setZoom(stepZoom(effZoom, 1)); }
  }
  const zoomLabel = $derived(whole ? "Whole track" : `${effZoom} s`);
  const style = $derived(`--bg-accent:${light ? palette.accentLight : palette.accent};--bg-tint:${light ? palette.tintLight : palette.tint};--bg-deep:${palette.deep};--bg-blur:${palette.blurUrl ? `url(${palette.blurUrl})` : "none"}`);
</script>

<div class="bgs" class:revealed class:top class:light class:live={isLive} bind:this={root} {style} role="group" aria-label="Beat grid seek" aria-hidden={revealed ? "true" : undefined} inert={revealed}>
  <div class="bgs-grid" class:whole bind:this={win} role="slider" tabindex="0" aria-label={isLive ? "Live beat grid" : "Beat grid, drag to seek"} aria-valuemin={0} aria-valuemax={Math.round(duration)} aria-valuenow={Math.round(positionSec)} aria-valuetext={`${formatSeekTime(positionSec)} of ${formatSeekTime(duration)}`}
    aria-disabled={!seekable} onpointerdown={down} onpointermove={move} onpointerup={up} onpointercancel={cancel} onwheel={wheel} onkeydown={key}>
    {#if whole}
      <canvas class="g-wc g-base" bind:this={wholeBase}></canvas>
      <div class="g-played" bind:this={wholePlayed}><canvas class="g-wc" bind:this={wholeAccent}></canvas></div>
      {#each bookmarkSecs as t (t)}<i class="g-bm" style:left={`${duration > 0 ? t / duration * 100 : 0}%`}></i>{/each}
      <i class="g-playhead" bind:this={playhead}></i>
    {:else if isLive}
      <div class="g-ticks" bind:this={ticksEl}></div>
      <i class="g-nowline"></i>
    {:else}
      <div class="g-trackline" bind:this={trackEl}></div>
      <i class="g-nowline"></i>
    {/if}
    <div class="g-head" class:touched><span class="g-bpm">{bpmLabel}</span>{#if keyLabel && !isLive}<span class="g-dot">·</span><span class="g-key">{keyLabel}</span>{/if}{#if isLive}<span class="g-live-tag">LIVE</span>{/if}<span class="g-bar">{barText}</span>{#if !isLive && duration > 0}<button type="button" class="g-zoom" title="Zoom" aria-label={`Zoom: ${zoomLabel}. Tap to change`} onpointerdown={(e) => e.stopPropagation()} onclick={(e) => { e.stopPropagation(); setZoom(cycleZoom(effZoom)); }}><svg viewBox="0 0 16 16" width="11" height="11" aria-hidden="true"><circle cx="6.5" cy="6.5" r="4.3" fill="none" stroke="currentColor" stroke-width="1.5"/><path d="M10 10l4 4" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/></svg>{whole ? "Whole" : `${effZoom} s`}</button>{/if}</div>
    <div class="g-tip" bind:this={tipEl}>{tipText}</div>
  </div>
  {#if showSlim}
    <div class="g-slim" bind:this={slimBox} onpointerdown={slimDown} role="presentation">
      <div class="g-track"><div class="g-fill" bind:this={slimFill}></div>{#each bookmarkSecs as t (t)}<i class="g-sbm" style:left={`${t / duration * 100}%`}></i>{/each}</div>
      <i class="g-knob" bind:this={slimKnob}></i>
    </div>
  {/if}
  <div class="g-times">
    <button type="button" class="g-cur" onclick={() => onReveal?.()} aria-label="Show playback controls" title="Show playback controls">{curText}</button>
    <button type="button" class="g-dur" onclick={() => remaining = !remaining} aria-label="Toggle remaining time">{isLive ? "" : remaining ? "−" + formatSeekTime(Math.max(0, duration - curSec)) : formatSeekTime(duration)}</button>
  </div>
</div>

<style>
  .bgs { position: fixed; left: 0; right: 0; margin: 0 auto; width: min(calc(100% - 96px), 1600px); bottom: calc(16px + env(safe-area-inset-bottom, 0px)); z-index: 61; color: #f4f2f7; font-variant-numeric: tabular-nums; transition: opacity .25s ease, transform .25s ease; --bg-ink: #f4f2f7; --bg-soft: rgba(244,242,247,.66); }
  .bgs.light { color: #1c1a22; --bg-ink: #1c1a22; --bg-soft: rgba(28,26,34,.62); }
  .bgs.top { bottom: auto; top: calc(8px + env(safe-area-inset-top, 0px)); }
  .bgs.revealed { opacity: 0; pointer-events: none; transform: translateY(-6px); }
  @media (max-width: 700px) { .bgs { width: calc(100% - 32px); } }
  /* Phone portrait: title line + grid are centred in the space below the cover. */
  @media (orientation: portrait) and (max-width: 700px) { .bgs:not(.top) { bottom: auto; top: calc(var(--np-stage, 430px) + (100dvh - var(--np-stage, 430px)) / 2 - 36px); } }
  /* Phone landscape: the cover fills the left half, so the grid takes the right column where the seek bar lives. */
  @media (orientation: landscape) and (max-height: 600px) { .bgs { left: calc(var(--np-left, 50%) + 12px); right: calc(14px + env(safe-area-inset-right, 0px)); width: auto; margin: 0; } .bgs:not(.top) { bottom: auto; top: calc(50% - 24px); } }
  .bgs-grid { position: relative; height: 64px; border-radius: 14px; overflow: hidden; cursor: grab; touch-action: pan-y; outline: none; isolation: isolate;
    background: linear-gradient(180deg, rgba(255,255,255,.09), rgba(255,255,255,.03)), color-mix(in srgb, var(--bg-deep) 58%, rgba(8,8,12,.4));
    box-shadow: inset 0 0 0 1px rgba(255,255,255,.13), inset 0 1px 0 rgba(255,255,255,.18), 0 14px 34px -12px rgba(0,0,0,.5); }
  .bgs.light .bgs-grid { background: linear-gradient(180deg, rgba(255,255,255,.7), rgba(255,255,255,.4)), color-mix(in srgb, var(--bg-accent) 9%, rgba(250,248,246,.7)); box-shadow: inset 0 0 0 1px rgba(255,255,255,.7), 0 12px 30px -12px rgba(40,30,60,.3); }
  .bgs-grid:active { cursor: grabbing; }
  .bgs-grid:focus-visible { box-shadow: 0 0 0 2px var(--bg-accent); }
  .bgs-grid[aria-disabled="true"] { cursor: default; }
  .bgs-grid::before { content: ""; position: absolute; inset: 0; z-index: -1; background: var(--bg-blur) 50% 50% / cover; opacity: .2; filter: saturate(1.2); }
  .bgs.light .bgs-grid::before { opacity: .16; }
  @media (max-width: 700px) { .bgs-grid { height: 56px; border-radius: 12px; } }
  .g-trackline { position: absolute; left: 0; top: 0; height: 100%; width: 0; will-change: transform; }
  .g-nowline { position: absolute; left: 50%; top: 5px; bottom: 5px; width: 2px; margin-left: -1px; border-radius: 2px; background: var(--bg-accent); box-shadow: 0 0 10px 1px var(--bg-accent); pointer-events: none; }
  .g-nowline::before { content: ""; position: absolute; left: 50%; top: -3px; width: 5px; height: 5px; margin-left: -2.5px; border-radius: 50%; background: var(--bg-accent); }
  .bgs-grid::after { content: ""; position: absolute; inset: 0; pointer-events: none; background: linear-gradient(90deg, rgba(8,8,12,.28) 0, transparent 8%, transparent 92%, rgba(8,8,12,.28) 100%); }
  .bgs.light .bgs-grid::after { background: linear-gradient(90deg, rgba(250,248,246,.5) 0, transparent 8%, transparent 92%, rgba(250,248,246,.5) 100%); }
  .g-head { position: absolute; left: 0; right: 0; top: 0; display: flex; align-items: baseline; gap: 7px; padding: 8px 14px 0; font-size: 10.5px; font-weight: 650; letter-spacing: .12em; text-transform: uppercase; color: color-mix(in srgb, var(--bg-ink) 84%, transparent); white-space: nowrap; pointer-events: none; z-index: 2; text-shadow: 0 1px 6px rgba(0,0,0,.35); }
  .bgs.light .g-head { text-shadow: none; }
  .g-head > span:first-child, .g-head > .g-bar { padding: 1px 7px; border-radius: 999px; background: rgba(8,8,12,.34); } .bgs.light .g-head > span:first-child, .bgs.light .g-head > .g-bar { background: rgba(255,255,255,.55); }
  .g-bpm { color: var(--bg-ink); } .g-key { color: #fff; background: color-mix(in srgb, var(--bg-accent) 70%, #000); padding: 0 6px; border-radius: 999px; } .bgs.light .g-head .g-key { color: #fff; } .g-head .g-key { color: #fff; } .bgs.light .g-key { color: var(--bg-accent); } .g-dot { opacity: .5; }
  .g-zoom { pointer-events: auto; display: inline-flex; align-items: center; gap: 4px; margin-left: 8px; padding: 1px 7px; border: 0; border-radius: 999px; background: rgba(8,8,12,.34); color: inherit; font: inherit; letter-spacing: .08em; cursor: pointer; opacity: 0; transition: opacity .2s; }
  .bgs.light .g-zoom { background: rgba(255,255,255,.55); }
  .bgs-grid:hover .g-zoom, .bgs-grid:focus-within .g-zoom, .g-head.touched .g-zoom, .g-zoom:focus-visible { opacity: 1; }
  .g-live-tag { color: var(--bg-accent); } .g-bar { margin-left: auto; }
  .g-tip { position: absolute; top: -26px; transform: translateX(-50%); padding: 2px 7px; border-radius: 6px; background: rgba(8,8,12,.82); color: #fff; font-size: 11px; opacity: 0; pointer-events: none; transition: opacity .12s; z-index: 3; }
  /* Whole track */
  .g-wc { display: block; position: absolute; left: 0; top: 0; }
  .g-played { position: absolute; left: 0; top: 0; bottom: 0; width: 0; overflow: hidden; }
  .g-playhead { position: absolute; left: 0; top: 4px; bottom: 4px; width: 1.5px; margin-left: -.75px; border-radius: 2px; background: var(--bg-ink); will-change: transform; pointer-events: none; }
  .g-bm { position: absolute; bottom: 5px; width: 5px; height: 5px; margin-left: -2.5px; border-radius: 50%; background: #fff; box-shadow: 0 0 0 1px var(--bg-accent); pointer-events: none; }
  /* Live: beat ticks only */
  .g-ticks { position: absolute; left: 0; top: 50%; height: 12px; margin-top: -6px; will-change: transform; background-image: radial-gradient(circle at 50% 50%, var(--bg-accent) 0 2.6px, transparent 3.2px); background-repeat: repeat-x; background-position: 0 50%; opacity: .85; }
  .live .bgs-grid { cursor: default; }
  /* Slim seek line */
  .g-slim { position: relative; height: 16px; margin-top: 6px; display: flex; align-items: center; cursor: pointer; touch-action: none; }
  .g-slim .g-track { position: relative; width: 100%; height: 3px; border-radius: 2px; background: color-mix(in srgb, var(--bg-ink) 38%, transparent); overflow: visible; }
  .g-slim .g-fill { position: absolute; inset: 0; border-radius: 2px; transform-origin: 0 50%; transform: scaleX(0); background: linear-gradient(90deg, var(--bg-tint), var(--bg-accent)); will-change: transform; }
  .g-slim .g-knob { position: absolute; left: 0; top: 50%; width: 10px; height: 10px; margin: -5px 0 0 -5px; border-radius: 50%; background: #fff; box-shadow: 0 0 0 3px color-mix(in srgb, var(--bg-accent) 35%, transparent), 0 1px 4px rgba(0,0,0,.4); opacity: 0; transition: opacity .15s; will-change: transform; pointer-events: none; }
  .g-slim:hover .g-knob { opacity: 1; }
  .g-sbm { position: absolute; top: 50%; width: 7px; height: 7px; margin: -3.5px 0 0 -3.5px; border-radius: 50%; background: var(--bg-accent); box-shadow: 0 0 0 1.5px rgba(255,255,255,.85); }
  .g-times { display: flex; align-items: baseline; justify-content: space-between; margin-top: 0; padding: 0 4px; font-size: 11.5px; color: var(--bg-soft); }
  .g-times .g-cur { background: transparent; border: 0; padding: 4px 6px; margin: -4px -6px; color: var(--bg-ink); font: inherit; cursor: pointer; border-radius: 6px; }
  .g-times .g-cur:hover { text-decoration: none; background: color-mix(in srgb, var(--bg-ink) 10%, transparent); }
  .g-times .g-dur { background: transparent; border: 0; padding: 4px 6px; margin: -4px -6px; color: inherit; font: inherit; cursor: pointer; border-radius: 6px; }
</style>
