<script lang="ts">
  import { pairLabel, type TempoPair } from "./lib/live-bpm";
  /**
   * The beat grid that REPLACES the playback bar in the artwork view: a zoomed window (8/12/16 s) of waveform sliding past a fixed
   * now-line, or the whole track with a moving playhead; drag to scrub, optional snap-to-beat, wheel/pinch/double-tap zoom, an
   * optional slim seek line below. Radio and live streams get beat ticks only. Everything per frame is a transform; waveform tiles
   * are drawn once to canvas (beat-strip-render.ts).
   */
  import { FrameClock, projected as projectSample, type PositionSample } from "./lib/visual-time";
  import { LivePhaseClock } from "./lib/tempo-lock";
  import { heardPosition } from "./lib/output-delay";
  import { onMount, untrack } from "svelte";
  import { pageVisibility } from "./lib/page-visibility.svelte";
  import type { Track, LiveBpmEstimate } from "./lib/types";
  import type { WaveformSnapshot } from "./lib/waveform-data";
  import type { SeekBookmarkMarker } from "./lib/track-bookmarks";
  import { beatSource, liveBeatFrom, parseBeatLevels, PositionClock, resolveBeatModel } from "./lib/beat-source";
  import { FALLBACK_PALETTE, loadCoverPalette, type CoverPalette } from "./lib/cover-palette";
  import { drawWhole, tileSignature, waveformGain, withAlpha } from "./lib/beat-strip-render";
  import { createRedrawGate, createTileStrip } from "./lib/seek-canvas";
  import { seekInteraction } from "./lib/seek-interaction.svelte";
  import SeekMarkers from "./SeekMarkers.svelte";
  import type { NoteAnchor } from "./lib/notes";
  import type { DetectedTrackObservation } from "./lib/playing-track-detection";
  import type { SeekBookmarkRequest } from "./lib/track-bookmarks";
  import SlimSeekLine from "./SlimSeekLine.svelte";
  import { formatKey } from "./lib/key-display";
  import { formatSeekTime } from "./lib/seek-preview";
  import { cycleZoom, scrubTime, snapToBeat, stepZoom, toggleWhole, wholeTrackLines, wholeTrackTime, windowSeconds, windowTrackTime, type GridZoom } from "./lib/beat-grid-seek";

  let { sample, playbackIdentity, track, positionSec = 0, duration = 0, playing = false, canSeek = true, loading = false, loadingSlow = false, isLive = false, live = null, liveAtMs = 0, beatOff = false, showLiveBpm = true, taggedBpm = null, pair = null, latencyMs = 0, seekTarget = null, waveform = null, coverUrl = null, bookmarks = [], noteAnchors = [], detections = [], detectionSourceOffset = 0, onBookmarkRequest, zoom = 12, onZoomChange, showTitle = false, placement = "bar", gridVertical = "bottom", album = "", onArtist, onAlbum, slim = true, snap = false, revealed = false, pageHidden = false, reducedMotion = false, onSeek, onReveal , themed = false}: {
    sample?: PositionSample; playbackIdentity?: string;
    track: Track; positionSec?: number; duration?: number; playing?: boolean; canSeek?: boolean; isLive?: boolean;
    live?: LiveBpmEstimate | null; liveAtMs?: number; /** Beat detection is off: ignore saved grids too. */ beatOff?: boolean; /** "Show live BPM": whether a live tempo may be printed. */ showLiveBpm?: boolean; taggedBpm?: number | null; pair?: TempoPair | null; latencyMs?: number; seekTarget?: number | null; waveform?: WaveformSnapshot | null; coverUrl?: string | null;
    bookmarks?: SeekBookmarkMarker[]; noteAnchors?: NoteAnchor[]; detections?: DetectedTrackObservation[]; detectionSourceOffset?: number; onBookmarkRequest?: (request: SeekBookmarkRequest) => void; showTitle?: boolean; placement?: "bar" | "across" | "full"; gridVertical?: "top" | "centre" | "bottom"; album?: string; onArtist?: () => void; onAlbum?: () => void; zoom?: GridZoom; onZoomChange?: (zoom: GridZoom) => void; slim?: boolean; snap?: boolean;
    /** The normal playback bar is showing: the grid fades out. */ revealed?: boolean;
    /** The song is being prepared or buffering: the slim line, or its place, shows it. */ loading?: boolean; /** Long enough to say so in words. */ loadingSlow?: boolean; pageHidden?: boolean; reducedMotion?: boolean; onSeek?: (seconds: number) => void; onReveal?: () => void;
    /** The theme sets the colours, as on the player's seek bar: nothing is taken from the cover. */ themed?: boolean;
  } = $props();

  const phaseOwner = $derived(JSON.stringify([track.id, live?.generation, live?.seekSerial]));
  const phaseClock = $derived.by(() => {
    void phaseOwner;
    return new LivePhaseClock();
  });
  const model = $derived(beatOff ? null : resolveBeatModel({ provenance: track.provenance, live: liveBeatFrom(live, liveAtMs) }));
  const gridModel = $derived(model?.source === "grid" ? model : null);
  const seekable = $derived(!isLive && canSeek && duration > 0);
  /** Reduce motion: no sliding waveform, the whole track with a moving playhead instead. */
  const effZoom = $derived<GridZoom>(isLive ? 12 : reducedMotion ? "whole" : zoom);
  const whole = $derived(effZoom === "whole" && !isLive);
  /** Streams with only a live tempo (no grid for this audio): beat ticks projected across the whole width, past and future, from the locked BPM and phase. */
  const projected = $derived(Boolean(model) && model!.source === "live" && !isLive && !whole);
  const windowSec = $derived(windowSeconds(effZoom, duration));
  const showSlim = $derived(slim && !whole && !isLive && duration > 0);
  const visible = $derived(!revealed && !pageHidden && !pageVisibility.hidden);
  let width = $state(0), height = $state(0);
  const bpmLabel = $derived(!model || model.source !== "grid" && !showLiveBpm ? ""
    : pair ? pairLabel(pair, width > 0 && width <= 360)
    : `${Math.round(taggedBpm ?? (model.source === "grid" ? model.grid.bpm : model.live.bpm))} BPM`);
  const keyLabel = $derived(track.key ? formatKey(track.key, "camelot") : "");
  const bookmarkSecs = $derived(bookmarks.map(b => b.positionSeconds).filter(t => Number.isFinite(t)));
  const snapFn = $derived(snap && gridModel ? (t: number) => snapToBeat(t, gridModel.grid, duration) : undefined);

  let root = $state.raw<HTMLElement>();
  let win = $state.raw<HTMLElement>();
  let trackEl = $state.raw<HTMLElement>(), wholeBase = $state.raw<HTMLCanvasElement>(), wholeAccent = $state.raw<HTMLCanvasElement>(), wholePlayed = $state.raw<HTMLElement>(), playhead = $state.raw<HTMLElement>(), ticksEl = $state.raw<HTMLElement>();
  let tipEl = $state.raw<HTMLElement>();
  let palette = $state<CoverPalette>(FALLBACK_PALETTE);
  let light = $state(false);
  let themeAccent = $state("#808080"), themeSurface = $state("#808080");
  let remaining = $state(false), curSec = $state(0);
  let touched = $state(false);
  /** The Now Playing page is scrolled down over its cards: the bar docks to the bottom on an opaque backdrop (no overlap, no duplicate title). */
  let docked = $state(false);
  let barText = $state(""), curText = $state("0:00"), tipText = $state("");
  /** The one seek gesture (shared with the playback bar): owner/identity/release rules and snap-to-beat live in seekInteraction. */
  const gesture = seekInteraction(() => track.id, () => !seekable, () => duration, t => { pending = { t, until: performance.now() + 900 }; onSeek?.(t); }, undefined, t => snapFn ? snapFn(t) : t);
  const dragging = $derived(gesture.target !== null);
  let lastWindowZoom: GridZoom = 12;
  $effect(() => { if (zoom !== "whole") lastWindowZoom = zoom; });
  const dpr = typeof window !== "undefined" ? Math.min(3, window.devicePixelRatio || 1) : 1;
  const clock = new PositionClock();
  const pps = $derived(width > 0 ? width / windowSec : 0);
  const plainWaveform = $derived(waveform ? $state.snapshot(waveform) as WaveformSnapshot : null);
  const gain = $derived(waveformGain(plainWaveform));
  const across = $derived(placement === "across");
  const full = $derived(placement === "full");
  /** The grid floats over the view (not in the chrome under the cover). */
  const over = $derived(across || (full && gridVertical !== "bottom"));
  // Over the artwork or the view (no box) the lines carry a soft halo and their ink follows what is underneath: a bright cover (or the pale
  // light-theme backdrop for Full width) gets dark ink with a light halo, everything else light ink with a dark halo (contrast >= 3:1 either way).
  const darkInk = $derived(over && (full ? light : palette.luma > 0.45));
  const lightUi = $derived((light && !over) || darkInk);
  /** Over the artwork the theme's ink could vanish into the cover, so the lines stay plain dark or light there. */
  const themeInk = $derived(over ? (darkInk ? "#141414" : "#ffffff") : themeAccent);
  const colors = $derived.by(() => {
    const accent = themed ? themeInk : lightUi ? palette.accentLight : palette.accent;
    const tint = themed ? themeInk : lightUi ? palette.tintLight : palette.tint;
    return { accent, tint, line: lightUi ? "rgba(24,22,30,.14)" : "rgba(255,255,255,.12)", barLine: withAlpha(accent, lightUi ? 0.5 : 0.55) };
  });
  /** Lines drawn straight over the artwork carry their soft outline in the bitmap. */
  const halo = $derived(over ? (darkInk ? "light" as const : "dark" as const) : undefined);
  /** Two strings and numbers, so a poll with the same song changes nothing. */
  const levels = $derived(gridModel ? parseBeatLevels(track.provenance) : null);
  const levelValues = $derived(levels?.values ?? ""), levelStart = $derived(levels?.startMs ?? 0);
  const levelKey = $derived.by(() => { let hash = levelValues.length; for (let i = 0; i < levelValues.length; i++) hash = Math.imul(hash ^ levelValues.charCodeAt(i), 16777619); return `${levelStart}:${hash}`; });
  const tileKey = $derived(JSON.stringify([pps, height, dpr, colors, gain, gridModel?.grid, halo, levelKey]));
  const wholeKey = $derived(JSON.stringify([width, height, dpr, colors, gain, duration, gridModel?.grid]));

  $effect(() => { const url = coverUrl; let current = true; void loadCoverPalette(url).then(p => { if (current) palette = p; }); return () => { current = false; }; });
  $effect(() => { if (!dragging) clock.update(positionSec, sample?.at ?? performance.now(), playing, sample, playbackIdentity); });

  // The normal playback bar (revealed) borrows the cover accent while the grid is in use, instead of the app green.
  $effect(() => {
    const footer = document.querySelector<HTMLElement>("footer.player"); if (!footer || themed) return;
    footer.style.setProperty("--accent", light ? palette.accentLight : palette.accent);
    return () => footer.style.removeProperty("--accent");
  });
  onMount(() => {
    const shell = root?.closest(".app-shell");
    const hex = document.createElement("canvas").getContext("2d");
    const read = () => {
      light = Boolean(shell?.classList.contains("light"));
      if (!shell || !hex) return;
      // The canvas wants #rrggbb; assigning to fillStyle normalises whatever the theme token holds.
      const token = (name: string) => { hex.fillStyle = "#808080"; hex.fillStyle = getComputedStyle(shell).getPropertyValue(name).trim(); return String(hex.fillStyle); };
      themeAccent = token("--accent"); themeSurface = token("--surface");
    };
    read();
    const mo = shell ? new MutationObserver(read) : null;
    mo?.observe(shell!, { attributes: true, attributeFilter: ["class", "data-theme", "data-print-palette", "style"] });
    const ro = new ResizeObserver(() => requestAnimationFrame(() => { if (win) { width = win.clientWidth; height = win.clientHeight; } }));
    if (win) { ro.observe(win); width = win.clientWidth; height = win.clientHeight; }
    const onScroll = (e: Event) => { const el = e.target; if (el instanceof HTMLElement && el.classList.contains("now-playing-view")) docked = el.scrollTop > 8; };
    document.addEventListener("scroll", onScroll, true);
    // The page reserves room for the docked bar: its height is published for the cards' bottom padding.
    const dockRo = root && shell instanceof HTMLElement ? new ResizeObserver(() => { if (root) (shell as HTMLElement).style.setProperty("--npg-dock-h", `${root.offsetHeight}px`); }) : null;
    if (root) dockRo?.observe(root);
    return () => { mo?.disconnect(); ro.disconnect(); dockRo?.disconnect(); (shell as HTMLElement | null)?.style.removeProperty("--npg-dock-h"); document.removeEventListener("scroll", onScroll, true); cancelAnimationFrame(raf); clearTiles(); };
  });

  // --- drawing: tiles (window mode) or the whole-track canvases; both only when their inputs change ---
  const strip = createTileStrip();
  const wholeGate = createRedrawGate();
  const clearTiles = () => strip.clear();
  function ensureTiles(eff: number, now: number) {
    if (!trackEl) return;
    strip.ensure({ host: trackEl, centreSec: eff, windowSec, pps, height, key: tileKey, waveform: plainWaveform, nowMs: now,
      request: () => ({ dpr, variant: "a", colors, gain, halo, levels, grid: gridModel?.grid ?? null, cum: gridModel?.cum ?? [] }) });
  }
  function ensureWhole() {
    if (!wholeBase || !wholeAccent || width <= 0 || height <= 0 || !(duration > 0)) return;
    const sig = tileSignature(plainWaveform, 0) + "|" + (plainWaveform?.bins.length ?? 0);
    if (!wholeGate.changed(wholeKey + sig, plainWaveform)) return;
    const lines = wholeTrackLines(gridModel?.grid ?? null, duration, width);
    const base = { width, height, dpr, waveform: plainWaveform, gain, duration, lines: lines.times, phraseKind: lines.kind };
    drawWhole(wholeBase, { ...base, color: withAlpha(lightUi ? colors.accent : colors.tint, lightUi ? 0.42 : 0.55), lineColor: withAlpha(lightUi ? colors.accent : colors.tint, 0.22) });
    drawWhole(wholeAccent, { ...base, color: colors.accent, lineColor: withAlpha(colors.accent, 0.35) });
  }
  $effect(() => { if (whole) { untrack(() => { clearTiles(); }); } else { wholeGate.reset(); } });

  // --- per-frame ---
  const STRIP_FRAME_MS = 1000 / 30;
  let raf = 0, dragT = 0, pending: { t: number; until: number } | null = null, lastBar = -2, lastSecond = -1, lastPlayedPx = -1, lastSlim = -1;
  const freeze = () => (typeof (globalThis as any).__burrataBeatFreeze === "number") ? (globalThis as any).__burrataBeatFreeze as number : null;
  function currentPosition(now: number): number {
    const fixed = freeze(); if (fixed != null) return fixed;
    if (dragging) return dragT;
    if (pending) { if (now > pending.until || Math.abs(positionSec - pending.t) < 0.6) pending = null; else return pending.t; }
    return clock.at(now);
  }
  /** What the listener hears: the time under the now-line. A drag already moves that time, so it is not delayed again. */
  const heardNow = (now: number) => dragging ? dragT : heardPosition(currentPosition(now), latencyMs, seekTarget);
  function tick(now: number) {
    const pos = Math.max(0, Math.min(duration || Infinity, currentPosition(now)));
    const eff = heardNow(now);
    const sec = Math.floor(pos);
    if (sec !== lastSecond) { lastSecond = sec; curText = formatSeekTime(pos); curSec = pos; }
    if (model) {
      const src = beatSource(model, { positionSec: eff + latencyMs / 1000, nowMs: now }, latencyMs, phaseClock);
      if (src.bar !== lastBar) { lastBar = src.bar ?? -1; }
      const text = src.bar != null ? `Bar ${src.bar} · ${src.beatInBar + 1}` : isLive ? `Beat ${src.beatInBar + 1}` : "";
      if (text !== barText) barText = text;
      if ((isLive || projected) && ticksEl && pps > 0) {
        const P = src.periodMs / 1000 * pps, K = Math.ceil(width / 2 / P) + 1;
        ticksEl.style.width = `${(width / P + 4) * P}px`;
        ticksEl.style.backgroundSize = `${P}px 100%`;
        ticksEl.style.transform = `translate3d(${(width / 2 - src.phase * P - K * P).toFixed(2)}px,0,0)`;
      }
    }
    if (whole) {
      ensureWhole();
      const x = duration > 0 ? eff / duration * width : 0;
      if (playhead) playhead.style.transform = `translate3d(${x.toFixed(2)}px,0,0)`;
      const px = Math.round(x);
      if (wholePlayed && px !== lastPlayedPx) { lastPlayedPx = px; wholePlayed.style.width = `${px}px`; }
    } else if (!isLive && trackEl && pps > 0) {
      ensureTiles(eff, now);
      trackEl.style.transform = `translate3d(${(width / 2 - eff * pps).toFixed(2)}px,0,0)`;
    }
  }
  $effect(() => {
    const on = visible && (playing || dragging) && freeze() == null && Boolean(model || duration);
    if (!on) return;
    const frames = new FrameClock();
    const loop = (now: number) => {
      const presentation = frames.presentation(now);
      if (now - lastDraw >= STRIP_FRAME_MS - 2) { lastDraw = now; tick(presentation); }
      raf = requestAnimationFrame(loop);
    };
    let lastDraw = 0;
    raf = requestAnimationFrame(loop);
    return () => cancelAnimationFrame(raf);
  });
  // Settled frame whenever anything shown changes while not animating (paused, hidden, frozen).
  $effect(() => {
    void [visible, playing, positionSec, seekTarget, latencyMs, duration, plainWaveform, tileKey, wholeKey, width, height, whole, effZoom, showSlim, isLive, model, bookmarkSecs.length];
    if (!visible || ((playing || dragging) && freeze() == null)) return;
    untrack(() => requestAnimationFrame(now => tick(now)));
  });

  // --- interaction ---
  let touchTimer: ReturnType<typeof setTimeout> | undefined;
  let startX = 0, startY = 0, startT = 0, moved = false, vertical = false, lastTap = 0;
  const pointers = new Map<number, { x: number; y: number }>();
  let pinchStart = 0, lastWheel = 0;
  const setZoom = (z: GridZoom) => { if (z !== effZoom) onZoomChange?.(z); };
  function tipAt(t: number, x: number) { tipText = formatSeekTime(t); if (tipEl && win) { const w = win.clientWidth; tipEl.style.left = `${Math.max(24, Math.min(w - 24, x))}px`; tipEl.style.opacity = "1"; } }
  /** Seek without snapping (the slim line). */
  function jump(t: number) { pending = { t, until: performance.now() + 900 }; onSeek?.(t); }
  const rectOf = () => win!.getBoundingClientRect();
  function down(e: PointerEvent) {
    touched = true; clearTimeout(touchTimer); touchTimer = setTimeout(() => touched = false, 3500);
    pointers.set(e.pointerId, { x: e.clientX, y: e.clientY });
    if (pointers.size === 2) { const [a, b] = [...pointers.values()]; pinchStart = Math.hypot(a!.x - b!.x, a!.y - b!.y); gesture.cancel(); if (tipEl) tipEl.style.opacity = "0"; return; }
    try { win?.setPointerCapture(e.pointerId); } catch { /* synthetic or already-released pointer */ }
    startX = e.clientX; startY = e.clientY; moved = false; vertical = false;
    startT = heardNow(performance.now());
    dragT = whole && seekable && win ? wholeTrackTime(e.clientX - rectOf().left, win.clientWidth, duration) : startT;
    if (seekable) gesture.begin(e.pointerId);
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
      if (e.pointerType === "touch" && dy < 0 && Math.abs(dy) > Math.abs(dx) * 1.5) { vertical = true; gesture.cancel(); onReveal?.(); return; }
      moved = true;
    }
    if (vertical || !moved || !seekable || !win) return;
    const rect = rectOf();
    dragT = whole ? wholeTrackTime(e.clientX - rect.left, rect.width, duration) : scrubTime(startT, dx, rect.width, windowSec, duration);
    gesture.drag(dragT);
    tipAt(gesture.target ?? dragT, whole ? e.clientX - rect.left : rect.width / 2);
    tick(performance.now());
  }
  function up(e: PointerEvent) {
    pointers.delete(e.pointerId);
    if (pointers.size > 0) return;
    if (tipEl) tipEl.style.opacity = "0";
    if (vertical) { vertical = false; return; }
    // A drag was committed by the shared gesture when the pointer was released (window-level listener).
    if (moved && seekable) return;
    if (!moved) {
      const now = performance.now();
      if (now - lastTap < 320) { lastTap = 0; gesture.cancel(); setZoom(toggleWhole(effZoom, lastWindowZoom)); return; }
      lastTap = now;
      if (whole && seekable && win) gesture.seekTo(wholeTrackTime(e.clientX - rectOf().left, win.clientWidth, duration));
    }
  }
  function cancel(e: PointerEvent) { pointers.delete(e.pointerId); gesture.cancel(); if (tipEl) tipEl.style.opacity = "0"; }
  function contextMenu(e: MouseEvent) {
    if (!onBookmarkRequest || isLive || !(duration > 0) || !win) return;
    e.preventDefault();
    gesture.cancel(); pointers.clear();
    const rect = rectOf(), x = e.clientX - rect.left, here = heardNow(performance.now());
    const keyboard = e.clientX === 0 && e.clientY === 0;
    const positionSeconds = keyboard ? here : whole ? wholeTrackTime(x, rect.width, duration) : windowTrackTime(x, rect.width, here, windowSec, duration);
    onBookmarkRequest({ kind: "add", positionSeconds, anchor: { x: e.clientX, y: e.clientY } });
  }
  function wheel(e: WheelEvent) {
    if (isLive) return;
    e.preventDefault();
    const now = performance.now(); if (now - lastWheel < 140) return; lastWheel = now;
    setZoom(stepZoom(effZoom, e.deltaY > 0 ? 1 : -1));
  }
  function key(e: KeyboardEvent) {
    if (!seekable) return;
    const step = e.shiftKey ? 15 : 5;
    if (e.key === "ArrowLeft") { e.preventDefault(); gesture.step(heardNow(performance.now()), -step); }
    else if (e.key === "ArrowRight") { e.preventDefault(); gesture.step(heardNow(performance.now()), step); }
    else if (e.key === "+" || e.key === "=") { e.preventDefault(); setZoom(stepZoom(effZoom, -1)); }
    else if (e.key === "-") { e.preventDefault(); setZoom(stepZoom(effZoom, 1)); }
  }
  const slimGap = $derived(slim && whole && !docked);
  const infoText = $derived([isLive ? "LIVE" : "", beatOff && !model ? "Beat detection off" : "", bpmLabel, !isLive && keyLabel ? keyLabel : "", barText ? barText.replace(" · ", ".") : ""].filter(Boolean).join(" · "));
  const receivedPosition = $derived(sample ? projectSample(positionSec, sample, playing, sample.received) : positionSec);
  const pos0 = $derived(heardPosition(receivedPosition, latencyMs, seekTarget));
  const zoomLabel = $derived(whole ? "Whole track" : `${effZoom} s`);
  const style = $derived(themed ? `--bg-accent:${themeInk};--bg-tint:${themeInk};--bg-deep:${themeSurface};--bg-blur:none`
    : `--bg-accent:${light ? palette.accentLight : palette.accent};--bg-tint:${light ? palette.tintLight : palette.tint};--bg-deep:${palette.deep};--bg-blur:${palette.blurUrl ? `url(${palette.blurUrl})` : "none"}`);
</script>

<div class="bgs" class:across class:full class:over class:darkink={darkInk} class:bar={placement === "bar"} class:vtop={full && gridVertical === "top"} class:vcentre={full && gridVertical === "centre"} class:touched class:docked class:revealed class:light class:themed class:live={isLive} bind:this={root} {style} role="group" aria-label="Beat grid seek" aria-hidden={revealed ? "true" : undefined} inert={revealed}>
  {#if showTitle && !docked}<div class="g-title"><strong>{track.title}</strong>{#if track.artist || album}<span class="g-sub">{#if track.artist}<button type="button" onclick={() => onArtist?.()}>{track.artist}</button>{/if}{#if track.artist && album}<span class="g-sep" aria-hidden="true">·</span>{/if}{#if album}<button type="button" onclick={() => onAlbum?.()}>{album}</button>{/if}</span>{/if}</div>{/if}
  <div class="bgs-grid" class:whole bind:this={win} role="slider" tabindex="0" aria-label={isLive ? "Live beat grid" : "Beat grid, drag to seek"} aria-valuemin={0} aria-valuemax={Math.round(duration)} aria-valuenow={Math.round(positionSec)} aria-valuetext={`${formatSeekTime(positionSec)} of ${formatSeekTime(duration)}`}
    aria-disabled={!seekable} onpointerdown={down} onpointermove={move} onpointerup={up} onpointercancel={cancel} onwheel={wheel} onkeydown={key} oncontextmenu={contextMenu}>
    {#if whole}
      <canvas class="g-wc g-base" bind:this={wholeBase}></canvas>
      <div class="g-played" bind:this={wholePlayed}><canvas class="g-wc" bind:this={wholeAccent}></canvas></div>
      <SeekMarkers {duration} interactive={false} {bookmarks} {noteAnchors} {detections} {detectionSourceOffset} accent={colors.accent} />
      <i class="g-playhead" bind:this={playhead}></i>
    {:else if isLive}
      <div class="g-ticks" bind:this={ticksEl}></div>
      <i class="g-nowline"></i>
    {:else}
      <div class="g-trackline" bind:this={trackEl}><SeekMarkers {duration} {pps} interactive={false} {bookmarks} {noteAnchors} {detections} {detectionSourceOffset} accent={colors.accent} /></div>
      {#if projected}<div class="g-ticks g-proj" bind:this={ticksEl}></div>{/if}
      <i class="g-nowline"></i>
    {/if}
    <div class="g-tip" bind:this={tipEl}>{tipText}</div>
  </div>
  {#if showSlim}<div class="g-slimwrap"><SlimSeekLine playing={playing && pos0 <= receivedPosition - latencyMs / 1000} rate={sample?.rate} positionSec={pos0} {duration} bookmarks={bookmarkSecs} canSeek={seekable} accent={colors.accent} tint={colors.tint} {loading} onSeek={jump} /></div>{:else if slimGap}<div class="g-slimwrap g-slimgap" aria-hidden="true">{#if loading}<SlimSeekLine loading canSeek={false} accent={colors.accent} tint={colors.tint} />{/if}</div>{/if}
  <div class="g-times" class:paired={Boolean(pair && bpmLabel)}>
    {#if loading && !showSlim && !slimGap}<div class="g-loadline"><SlimSeekLine loading canSeek={false} accent={colors.accent} tint={colors.tint} /></div>{/if}
    <button type="button" class="g-cur" onclick={() => onReveal?.()} aria-label="Show playback controls" title="Show playback controls">{curText}</button>
    <span class="g-info">{loading && loadingSlow ? "Loading…" : infoText}</span>
    <span class="g-right">{#if !isLive && duration > 0}<button type="button" class="g-zoom" title="Zoom" aria-label={`Zoom: ${zoomLabel}. Tap to change`} onclick={() => setZoom(cycleZoom(effZoom))}><svg viewBox="0 0 16 16" width="11" height="11" aria-hidden="true"><circle cx="6.5" cy="6.5" r="4.3" fill="none" stroke="currentColor" stroke-width="1.5"/><path d="M10 10l4 4" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/></svg>{whole ? "Whole" : `${effZoom} s`}</button>{/if}<button type="button" class="g-dur" onclick={() => remaining = !remaining} aria-label="Toggle remaining time">{isLive ? "" : remaining ? "−" + formatSeekTime(Math.max(0, duration - curSec)) : formatSeekTime(duration)}</button></span>
  </div>
</div>

<style>
  /* The chrome (title block, grid, slim line, times) sits right under the cover; --npg-* come from np-layout.css (one composition rule). */
  .bgs { position: fixed; left: 0; right: 0; top: var(--npg-chrome-top, auto); margin: 0 auto; width: min(calc(100% - 96px), 1600px); bottom: auto; z-index: 61; color: #f4f2f7; font-variant-numeric: tabular-nums; transition: opacity .25s ease; --bg-ink: #f4f2f7; --bg-soft: rgba(244,242,247,.66); }
  :global(.app-shell.np-side) .bgs { left: 0; right: 50%; width: auto; margin: 0 24px; }
  :global(.app-shell.np-side) .bgs .g-title { display: none; }
  :global(.app-shell.np-side) .bgs.over .bgs-grid { left: 16px; right: calc(50% + 16px); }
  .bgs.light { color: #1c1a22; --bg-ink: #1c1a22; --bg-soft: rgba(28,26,34,.62); }
  /* Docked (page scrolled): bottom of the screen, opaque, grid in the flow, like the normal playback bar. Placed last in the cascade on purpose. */
  .bgs.docked { top: auto !important; bottom: 0; box-sizing: border-box; padding: 10px 12px calc(8px + var(--sai-bottom)); border-radius: var(--preset-corner, 14px) var(--preset-corner, 14px) 0 0;
    background: color-mix(in srgb, var(--bg-deep) 94%, #000); -webkit-backdrop-filter: blur(14px); backdrop-filter: blur(14px); box-shadow: 0 -10px 28px -8px rgba(0,0,0,.45); }
  .bgs.docked.light { background: color-mix(in srgb, var(--bg-accent) 8%, rgb(250 248 246 / .97)); box-shadow: 0 -10px 28px -8px rgba(40,30,60,.25); }
  .bgs.themed:not(.over) { color: var(--text); --bg-ink: var(--text); --bg-soft: var(--muted); }
  .bgs.themed.docked, .bgs.themed.docked.light { background: var(--surface); }
  .bgs.docked .bgs-grid { position: relative !important; left: auto !important; right: auto !important; top: auto !important; translate: none !important; overflow: hidden; border-radius: var(--preset-corner, 12px); }
  .bgs.docked.full .g-slimwrap, .bgs.docked.full .g-times { margin-left: 4px; margin-right: 4px; }
  .bgs.revealed { opacity: 0; pointer-events: none; }
  @media (max-width: PHONE_MAX_WIDTH) { .bgs { width: calc(100% - 32px); } }
  /* Phone landscape with the grid in a bar: the cover fills the left column, so the chrome takes the right column, centred vertically. */
  @media (orientation: landscape) and (max-height: PHONE_SHORT_MAX_HEIGHT) { .bgs.bar { left: calc(var(--np-left, 50%) + 12px); right: calc(14px + var(--sai-right)); width: auto; margin: 0; top: 50%; translate: 0 -50%; } }
  .bgs-grid { position: relative; height: 64px; border-radius: var(--preset-corner, 14px); overflow: hidden; cursor: grab; touch-action: pan-y; outline: none; isolation: isolate;
    background: linear-gradient(180deg, rgba(255,255,255,.09), rgba(255,255,255,.03)), color-mix(in srgb, var(--bg-deep) 58%, rgba(8,8,12,.4));
    box-shadow: inset 0 0 0 1px rgba(255,255,255,.13), inset 0 1px 0 rgba(255,255,255,.18), 0 14px 34px -12px rgba(0,0,0,.5); }
  .bgs.light .bgs-grid { background: linear-gradient(180deg, rgba(255,255,255,.7), rgba(255,255,255,.4)), color-mix(in srgb, var(--bg-accent) 9%, rgba(250,248,246,.7)); box-shadow: inset 0 0 0 1px rgba(255,255,255,.7), 0 12px 30px -12px rgba(40,30,60,.3); }
  .bgs.themed:not(.over) .bgs-grid { background: var(--surface); box-shadow: inset 0 0 0 1px var(--line); }
  .bgs-grid:active { cursor: grabbing; }
  .bgs-grid:focus-visible { box-shadow: 0 0 0 2px var(--bg-accent); }
  .bgs-grid[aria-disabled="true"] { cursor: default; }
  .bgs-grid::before { content: ""; position: absolute; inset: 0; z-index: -1; background: var(--bg-blur) 50% 50% / cover; opacity: .2; filter: saturate(1.2); }
  .bgs.light .bgs-grid::before { opacity: .16; }
  @media (max-width: PHONE_MAX_WIDTH) { .bgs-grid { height: 56px; border-radius: var(--preset-corner, 12px); } }
  .g-trackline { position: absolute; left: 0; top: 0; height: 100%; width: 0; will-change: transform; }
  .g-nowline { position: absolute; left: 50%; top: 5px; bottom: 5px; width: 2px; margin-left: -1px; border-radius: var(--preset-corner, 2px); background: var(--bg-accent); box-shadow: 0 0 10px 1px var(--bg-accent); pointer-events: none; }
  .g-nowline::before { content: ""; position: absolute; left: 50%; top: -3px; width: 5px; height: 5px; margin-left: -2.5px; border-radius: 50%; background: var(--bg-accent); }
  .bgs-grid::after { content: ""; position: absolute; inset: 0; pointer-events: none; background: linear-gradient(90deg, rgba(8,8,12,.28) 0, transparent 8%, transparent 92%, rgba(8,8,12,.28) 100%); }
  .bgs.light .bgs-grid::after { background: linear-gradient(90deg, rgba(250,248,246,.5) 0, transparent 8%, transparent 92%, rgba(250,248,246,.5) 100%); }
  /* Title block: always visible (title, then artist and album as links), centred, one line each. */
  .g-title { display: grid; justify-items: center; gap: 2px; margin-bottom: 10px; text-align: center; text-shadow: 0 1px 8px rgba(0,0,0,.28); min-width: 0; padding-inline: 12px; }
  .g-title strong { display: block; max-width: 100%; font-size: 17px; font-weight: 650; line-height: 1.25; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .g-sub { display: flex; gap: 8px; justify-content: center; align-items: baseline; max-width: 100%; font-size: 13.5px; color: var(--bg-soft); white-space: nowrap; min-width: 0; }
  .g-sub > * { overflow: hidden; text-overflow: ellipsis; min-width: 0; }
  /* A long album title gives way first; the artist keeps its name up to most of the line. */
  .g-sub > button:has(+ .g-sep) { flex: 0 0 auto; max-width: 60%; }
  .g-sub button { border: 0; background: transparent; padding: 2px 0; margin: 0; color: inherit; font: inherit; cursor: pointer; text-decoration: none; }
  .g-sub button:hover, .g-sub button:focus-visible { color: var(--bg-ink); text-decoration: underline; text-underline-offset: .2em; }
  .g-sub .g-sep { flex: none; opacity: .6; overflow: visible; line-height: 1.5; }
  .bgs.light .g-title { text-shadow: none; }
  @media (orientation: landscape) and (max-height: PHONE_SHORT_MAX_HEIGHT) { .g-title strong { font-size: 16px; } }
  .g-tip { position: absolute; top: -26px; transform: translateX(-50%); padding: 2px 7px; border-radius: var(--preset-corner, 6px); background: rgba(8,8,12,.82); color: #fff; font-size: 11px; opacity: 0; pointer-events: none; transition: opacity .12s; z-index: 3; }
  /* Whole track */
  .g-wc { display: block; position: absolute; left: 0; top: 0; }
  .g-played { position: absolute; left: 0; top: 0; bottom: 0; width: 0; overflow: hidden; }
  .g-playhead { position: absolute; left: 0; top: 4px; bottom: 4px; width: 1.5px; margin-left: -.75px; border-radius: var(--preset-corner, 2px); background: var(--bg-ink); will-change: transform; pointer-events: none; }
  /* Live: beat ticks only */
  .g-ticks { position: absolute; left: 0; top: 50%; height: 12px; margin-top: -6px; will-change: transform; background-image: radial-gradient(circle at 50% 50%, var(--bg-accent) 0 2.6px, transparent 3.2px); background-repeat: repeat-x; background-position: 0 50%; opacity: .85; }
  .g-ticks.g-proj { opacity: .55; pointer-events: none; }
  .live .bgs-grid { cursor: default; }
  /* Slim seek line */
  /* Across the artwork / Full width (top, centre): no box. Waveform and lines are drawn straight onto the view with a very soft shadow
     underneath and faded ends. Across sits in the lower third of the cover, Full width spans the whole view at the chosen height. */
  .bgs.over .bgs-grid { position: fixed; left: 16px; right: 16px; background: none !important; box-shadow: none !important; border-radius: 0; overflow: visible; translate: 0 -50%; -webkit-mask-image: linear-gradient(90deg, transparent, #000 7%, #000 93%, transparent); mask-image: linear-gradient(90deg, transparent, #000 7%, #000 93%, transparent); }
  .bgs.over .bgs-grid::before, .bgs.over .bgs-grid::after { display: none; }
  /* The moving strip's tiles carry this outline themselves (beat-strip-render.ts); only its markers and the still canvases are filtered. */
  .bgs.over .g-trackline > :global(:not(canvas)), .bgs.over .g-wc { filter: drop-shadow(0 0 2px rgba(0,0,0,.6)) drop-shadow(0 0 8px rgba(0,0,0,.35)); }
  .bgs.over.darkink .g-trackline > :global(:not(canvas)), .bgs.over.darkink .g-wc { filter: drop-shadow(0 0 2px rgba(255,255,255,.75)) drop-shadow(0 0 7px rgba(255,255,255,.4)); }
  .bgs.across .bgs-grid { top: calc(var(--npg-pt, 0px) + var(--npg-y0, 0px) + var(--npg-g, 16px) + var(--npg-cover, 300px) * .8); }
  .bgs.full.over .bgs-grid { left: 0; right: 0; }
  .bgs.vtop .bgs-grid { top: calc(var(--npg-pt, 0px) + var(--npg-gtop, 40px)); }
  .bgs.vcentre .bgs-grid { top: calc(var(--npg-pt, 0px) + var(--npg-y0, 0px) + var(--npg-g, 16px) + var(--npg-cover, 300px) * .5); }
  /* Full width at the bottom: the grid sits in the chrome under the cover like the bar, edge to edge, without the box. */
  /* Full width is edge to edge (only a safe-area / rounded-corner inset), for the strip and for the slim line and times under it, at every placement. */
  .bgs.full { width: 100%; }
  .bgs.full:not(.over) .bgs-grid { background: none !important; box-shadow: none !important; border-radius: 0; -webkit-mask-image: linear-gradient(90deg, transparent, #000 7%, #000 93%, transparent); mask-image: linear-gradient(90deg, transparent, #000 7%, #000 93%, transparent); }
  .bgs.full:not(.over) .bgs-grid::before, .bgs.full:not(.over) .bgs-grid::after { display: none; }
  .bgs.full .g-slimwrap, .bgs.full .g-times { margin-left: max(16px, var(--sai-left)); margin-right: max(16px, var(--sai-right)); }
  .g-slimwrap { margin-top: 6px; }
  /* The whole-track view needs no slim line; its place stays, so the zoom button does not move under the pointer. */
  .g-slimgap { height: 16px; }
  .g-loadline { position: absolute; inset: -7px 0 auto; color: var(--bg-ink); pointer-events: none; }
  .g-times { position: relative; display: grid; grid-template-columns: 1fr auto 1fr; align-items: center; margin-top: 2px; padding: 0 4px; font-size: 11.5px; color: var(--bg-soft); }
  .g-cur, .g-dur { background: transparent; border: 0; padding: 4px 6px; margin: -4px -6px; color: var(--bg-ink); font: inherit; cursor: pointer; border-radius: var(--preset-corner, 6px); }
  .g-cur:hover, .g-dur:hover { background: color-mix(in srgb, var(--bg-ink) 10%, transparent); }
  .g-cur { justify-self: start; } .g-right { justify-self: end; display: inline-flex; align-items: center; gap: 14px; }
  .g-info { width: 23ch; text-align: center; letter-spacing: .04em; font-size: 11px; white-space: nowrap; }
  .paired .g-info { width: auto; min-width: 23ch; }
  @media (max-width: 400px) {
    .paired .g-info { min-width: 0; font-size: 10px; letter-spacing: 0; }
    .paired .g-right { gap: 6px; }
    .paired .g-zoom { padding-inline: 2px; }
  }
  .g-zoom { display: inline-flex; align-items: center; gap: 4px; padding: 1px 7px; margin-right: 2px; border: 0; border-radius: var(--preset-corner, 999px); background: color-mix(in srgb, var(--bg-ink) 9%, rgba(255,255,255,.35)); color: var(--bg-ink); font: inherit; font-size: 10.5px; letter-spacing: .06em; cursor: pointer; opacity: 0; transition: opacity .2s; }
  .bgs:hover .g-zoom, .bgs:focus-within .g-zoom, .bgs.touched .g-zoom { opacity: 1; }
</style>
