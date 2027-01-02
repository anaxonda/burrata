<script module lang="ts">
  import MenuIcon from "./MenuIcon.svelte";
  const releaseCoverCache = new Map<string, { url: string; expires: number }>();
  /** This track has nothing to read: the artwork takes the middle instead of an empty lyrics column. */
  let noLyrics = $state(false);
</script>

<script lang="ts">
  import ChapterLink from "./ChapterLink.svelte";
  import { chapterOrigin } from "./lib/chapter-origin";
  import { topModal } from "./lib/modal-stack";
  import { stepMotion } from "./lib/step-motion";
  import { reducedMotionPref } from "./lib/reduced-motion.svelte";
  import HeartIcon from "./HeartIcon.svelte";
  import { dismissDetails } from "./lib/dismiss";
  import { onMount, type Snippet } from "svelte";
  import { keepAwake } from "./lib/window-idle.svelte";
  import ArtworkImage from "./ArtworkImage.svelte";
  import BeatViews from "./BeatViews.svelte";
  import type { BeatStrength } from "./lib/np-appearance";
  import type { LiveBpmEstimate } from "./lib/types";
  import { highResArtworkSources } from "./lib/artwork-url";
  import { loadCoverPalette } from "./lib/cover-palette";
  import { loadSoftCover, type SoftCover } from "./lib/soft-backdrop";
  import { darkBackdropVeil, lightBackdropOpacity, setNowPlayingPage } from "./lib/page-tone";
  import { pageVisibility } from "./lib/page-visibility.svelte";
  import PlaybackDisplayChoices from "./PlaybackDisplayChoices.svelte";
  import type { PlaybackArtworkMode, PlaybackTitleMode } from "./lib/playback-display";
  import ArtistInformation from "./ArtistInformation.svelte";
  import { artistIsOnlyChannel } from "./lib/channel-artist";
  import NowPlayingNotes from "./NowPlayingNotes.svelte";
  import RecordingInformation from "./RecordingInformation.svelte";
  import LyricsPanel, { type CurrentTrackLyrics, type LyricsSyncResult, type LyricCandidates } from "./LyricsPanel.svelte";
  import type {RecordingInformationResult, RecordingReleaseInfo} from "./lib/recording-information";
  import type { Track } from "./lib/types";
  import { shortArtistCredit, youtubeFeaturedArtist } from "./lib/track-display";
  import { fullscreenArtworkUpgradeCandidates, verifiedReleaseCoverUrls } from "./lib/fullscreen-artwork";
  import type { ArtistProfile, ArtistRef } from "./lib/artist-types";
  import { recordPlayState, driftSeconds, type BackgroundMovement } from "./lib/np-appearance";
  import { BeatHandover, beatOwner } from "./lib/beat-handover";
  import { effectiveStrength, liveBeatFrom, PositionClock, resolveBeatModel } from "./lib/beat-source";
  import { LivePhaseClock } from "./lib/tempo-lock";
  import { correctSpin, spinTarget, stepsPerTurn, SPIN_UPDATE_MS, type SpinLock, type SpinState } from "./lib/spin-lock";
  import { touchGestures, type TouchGestureOptions } from "./lib/touch-gestures";
  import { artworkGesturePrefs, type SideTapAction } from "./lib/artwork-gesture-prefs.svelte";
  import PlaylistOriginLine from "./PlaylistOriginLine.svelte";
  import type { PlaylistOrigin, PlaylistOriginTarget } from "./lib/playlist-origin";
  import { createArtworkDoubleTap, type ArtworkTransport, type SkipHint } from "./lib/artwork-double-tap";
  let { untimedLyrics = false, artworkFailed = false, onArtworkError, onStation, lyricsInset, radioLyrics, onRadioLyricsShown, sample, onOpenDisplay, ambientBackground = true, monochromeBackdrop = false, artworkStyle = "square", playing = false, spinSeconds = 1.8, spinLock = null, backgroundMovement = "drift", sideBySide = false, onNoLyrics, outputDelayMs = 0, playbackIdentity = "", beat = null, recordLabel = "none", onChooseSource, artworkGestures, artworkTransport, notesPlaylistId = null, notesPosition = null, notesOccurrenceId = null, musicVideoVersion, fallbackArtworkUrl = null, showFullArtwork = false, stationLogo = false, onShowFullArtworkChange, track, setTrack = track, artworkTrack = setTrack, lyricsTrack = track, contextLookupConfigured = false, contextLookupRevision = 0, absolutePosition = 0, loadLyrics, findLyrics, chooseLyrics, saveLyrics, exportLyrics, translationLanguage, translationOthers, changeTranslationLanguage, syncLyrics, syncScope, translationEnabled = false, translationCredentialPresent = false, translationFallbackAvailable = false, openTranslationSettings, translateLyrics, wordLookup = null, onSeek, nextTrack = null, title, displayArtist, titleMode = "full", onTitleModeChange, artworkUrl, sourceArtworkUrl, detectedArtworkUrl = null, artworkMode = "set", onArtworkModeChange, bottom = 100, loadArtist, loadRecording, onRecordingRelease, onClose, onArtist, onArtistRef, onArtistName, onAiTextSetting, onAlbum, onQueue, panelOpen = false, immersive = false, onToggleImmersive, onArtworkTap, onArtworkTouchSettled, artworkClickTaps = false, onFavorite, embedded = false, details = true, extra, doubleTapSides, playlistOrigin = null, onOpenPlaylistOrigin }: {
    musicVideoVersion?: string;
    /** The playlist the playing entry was started from. */ playlistOrigin?: PlaylistOrigin | null; onOpenPlaylistOrigin?: (target: PlaylistOriginTarget) => void;
    /** Blurred cover behind the whole view (false: plain colour). */ ambientBackground?: boolean;
    /** Tone down the ambient layers independently of foreground artwork. */
    monochromeBackdrop?: boolean;
    /** The artwork is a radio station logo (shown on a backdrop sized by its shape). */ stationLogo?: boolean;
    /** Beat effects (Pulse / Beat ring / Grid strip) over the cover; null or all Off draws nothing. */
    /** Output delay in ms (device delay plus fine adjustment): lyrics highlight later by this much. */
    outputDelayMs?: number;
    sample?: import("./lib/visual-time").PositionSample;
    playbackIdentity?: string;
    beat?: { track?: Track | null; pulse: BeatStrength; ring: BeatStrength; latencyMs: number; live: LiveBpmEstimate | null; liveAtMs: number } | null;
    onNoLyrics?: (none: boolean) => void; recordLabel?: "none" | "cover"; artworkStyle?: "square" | "record"; playing?: boolean; /** Seconds per turn of the record. */ spinSeconds?: number; /** The record also follows the beat position. */ spinLock?: SpinLock | null; backgroundMovement?: BackgroundMovement; /** Artwork left, lyrics right (desktop, wide windows only: the CSS media query gates it). */ sideBySide?: boolean;
    artworkFailed?: boolean;
    onArtworkError?: (url: string) => void;
    fallbackArtworkUrl?: string | null;
    /** Opens the Display menu (presets, background, cover, beat, layout); desktop corner button, phones use the ⋯ menu. */ onOpenDisplay?: (anchor: DOMRect) => void;
    track: Track; setTrack?: Track; artworkTrack?: Track; contextLookupConfigured?: boolean; contextLookupRevision?: number; nextTrack?: Track | null; title: string; artworkUrl?: string | null; sourceArtworkUrl?: string | null; bottom?: number; /** Height of the playback bar when it shows, if the view itself runs under it. */ lyricsInset?: number;
    showFullArtwork?: boolean; onShowFullArtworkChange?: (show: boolean) => void;
    displayArtist?: string; titleMode?: PlaybackTitleMode; onTitleModeChange?: (mode: PlaybackTitleMode) => void;
    detectedArtworkUrl?: string | null; artworkMode?: PlaybackArtworkMode; onArtworkModeChange?: (mode: PlaybackArtworkMode) => void;
    onSeek?: (seconds: number) => void;
    saveLyrics?: (sourceHash: string) => Promise<unknown>; exportLyrics?: (sourceHash: string,text:string) => Promise<{cancelled?:boolean}>; translationLanguage?:string; translationOthers?: { second?: string | null; last?: string | null }; changeTranslationLanguage?: (language:string)=>Promise<unknown>;
    untimedLyrics?: boolean; onStation?: boolean; radioLyrics?: import("./lib/radio-lyrics").RadioLyrics | null; onRadioLyricsShown?: () => void; lyricsTrack?: Track; absolutePosition?: number; loadLyrics?: () => Promise<CurrentTrackLyrics>; findLyrics?: () => Promise<LyricCandidates>; chooseLyrics?: (scopeId: string, id: string, text?: string, expectedPaste?: string) => Promise<CurrentTrackLyrics>; syncLyrics?: () => Promise<LyricsSyncResult | null>; syncScope?: string;
    openTranslationSettings?: () => void;
    translationEnabled?: boolean; translationCredentialPresent?: boolean; translationFallbackAvailable?: boolean; wordLookup?: { manage: boolean; translate: boolean; explain?: boolean; words?: boolean; ai?: import("./lib/lyrics-lookup.svelte").PhraseModel | null; reload?: () => Promise<unknown> } | null; translateLyrics?: null | ((sourceHash: string, lines: {id:string;timeSeconds:number|null;text:string}[]) => Promise<import("./lib/lyrics-translation").LyricsTranslationResult>);
    loadArtist?: (track: Track) => Promise<ArtistProfile | null>;
    loadRecording?: (track: Track) => Promise<RecordingInformationResult>;
    onChooseSource?: (track: Track) => void;
    onRecordingRelease?: (release:RecordingReleaseInfo, artist:ArtistRef|null) => void; onClose?: () => void; onArtist?: () => void; onArtistRef?: (artist: ArtistRef) => void; onArtistName?: (name: string) => void; onAiTextSetting?: () => void;
    artworkGestures?: TouchGestureOptions;
    /** The player's own transport handlers, for double tap on the artwork. */ artworkTransport?: ArtworkTransport;
    onAlbum?: () => void; onQueue?: () => void; panelOpen?: boolean; immersive?: boolean; onToggleImmersive?: () => void; onArtworkTap?: () => void; /** See `DoubleTapOptions.onSettled`. */ onArtworkTouchSettled?: (taps: number) => void; /** A mouse click taps too; otherwise only a finger does. */ artworkClickTaps?: boolean; onFavorite?: () => void;
    /** Saved playlist being viewed and the playing entry's 0-based position in it, when the playing track belongs to it. */
    notesPlaylistId?: string | null; notesPosition?: number | null; notesOccurrenceId?: string | null;
    /** Sits in its parent instead of covering the screen (the party guest's page). */
    embedded?: boolean;
    /** False: artwork and title only, no artist, recording, notes, credits, queue or lyrics cards. */
    details?: boolean;
    /** Shown under the title (the party guest's controls). */
    extra?: Snippet;
    /** Fixes what a double tap at the sides does, over this device's choice (a party guest cannot seek). */
    doubleTapSides?: SideTapAction;
  } = $props();
  function contextTrackIdentity(value: Track): string { const range=value.playbackRange; return JSON.stringify([value.id,value.provider,value.title,value.artist,value.album ?? "",value.version ?? "",value.recordingDate ?? "",range ? [range.parentTrackId,range.chapterId,range.startTime,range.endTime] : null]); }
  const contextTargets = $derived.by(() => contextTrackIdentity(lyricsTrack) !== contextTrackIdentity(setTrack)
    ? [{track:lyricsTrack,label:"Detected song",targetKind:"song" as const},{track:setTrack,label:"Full set",targetKind:"set" as const}]
    : undefined);
  const featuredArtist = $derived(youtubeFeaturedArtist(track));
  const credits = $derived.by(() => {
    const provenance = track.provenance && typeof track.provenance === "object" ? track.provenance as Record<string, unknown> : {};
    const catalog = provenance.catalog && typeof provenance.catalog === "object" ? provenance.catalog as Record<string, unknown> : {};
    const raw = Array.isArray(provenance.artistCredits) && provenance.artistCredits.length ? provenance.artistCredits : catalog.artists;
    if (!Array.isArray(raw)) return [];
    return raw.slice(0, 50).flatMap(value => {
      if (!value || typeof value !== "object" || typeof value.name !== "string" || !value.name.trim()) return [];
      return [{name: value.name.trim(), role: typeof value.role === "string" && value.role.trim() ? value.role : "Credited performer"}];
    });
  });
  let view: HTMLElement;
  let preferredReleaseCover = $state<{ scope: string; url: string } | null>(null);
  const releaseCoverUrls = $derived.by(() => {
    if (artworkFailed) return [];
    const selected = sourceArtworkUrl || artworkUrl || artworkTrack.artworkUrl || fallbackArtworkUrl;
    if (selected && !/^https:\/\/(?:i\.ytimg\.com|img\.youtube\.com)\//i.test(selected)) return [];
    return verifiedReleaseCoverUrls(artworkTrack);
  });
  const releaseCoverScope = $derived(releaseCoverUrls.join("|"));
  const verifiedReleaseCover = $derived(preferredReleaseCover?.scope === releaseCoverScope ? preferredReleaseCover?.url : null);
  $effect(() => {
    const candidates = releaseCoverUrls;
    const scope = releaseCoverScope;
    if (!scope || !showSetArtwork || typeof Image !== "function") return;
    const cached = releaseCoverCache.get(scope);
    if (cached && cached.expires > Date.now()) {
      preferredReleaseCover = { scope, url: cached.url };
      return;
    }
    let current = true;
    const probe = new Image();
    function load(index: number) {
      if (!current || !candidates[index]) return;
      probe.onload = () => {
        if (current && probe.naturalWidth >= 250 && probe.naturalHeight >= 250) {
          const url = candidates[index]!;
          if (releaseCoverCache.size >= 64) {
            const oldest = releaseCoverCache.keys().next().value;
            if (oldest) releaseCoverCache.delete(oldest);
          }
          releaseCoverCache.set(scope, { url, expires: Date.now() + 30 * 60_000 });
          preferredReleaseCover = { scope, url };
        } else load(index + 1);
      };
      probe.onerror = () => load(index + 1);
      probe.src = candidates[index]!;
    }
    load(0);
    return () => { current = false; probe.onload = null; probe.onerror = null; };
  });
  const pageHidden = $derived(pageVisibility.hidden);
  const discState = $derived(recordPlayState(playing, pageHidden));
  const backdropUrl = $derived(artworkMode !== "set" && detectedArtworkUrl ? detectedArtworkUrl : highResArtworkSources([verifiedReleaseCover, artworkUrl, artworkFailed ? null : artworkTrack.artworkUrl, fallbackArtworkUrl]).find(Boolean) ?? null);
  /** Pre-blurred ambient: the cover sampled once into a tiny smooth bitmap that the browser scales up, so no live blur filter runs on a screen-sized
   *  (and drifting) layer. Cross-origin covers the canvas cannot read fall back to the blurred image. */
  let backdropBlur = $state<string | null>(null);
  let softCover = $state.raw<SoftCover | null>(null);
  $effect(() => { const tiny = backdropBlur; let current = true; softCover = null; if (tiny) void loadSoftCover(tiny, monochromeBackdrop).then(soft => { if (current) softCover = soft; }); return () => { current = false; }; });
  /** Mean luminance of the cover (0..1): a dark cover must not turn the light-theme backdrop mid-grey, so the backdrop opacity follows it. */
  let backdropLuma = $state(0.35);
  const darkVeil = $derived(darkBackdropVeil(backdropLuma));
  $effect(() => {
    const url = backdropUrl; let current = true; backdropBlur = null;
    if (url) void loadCoverPalette(url).then(p => { if (current) { backdropBlur = p.blurUrl; backdropLuma = p.luma; } });
    return () => { current = false; };
  });
  /** The page behind the view (Safari paints it under its own bars) takes the colour the view ends in; closing gives the theme's back. */
  // Watched from across the room: the window does not rest while this is on screen.
  $effect(() => keepAwake());
  $effect(() => { if (!embedded) setNowPlayingPage({ ambient: ambientBackground, floor: softCover?.floor ?? null, luma: backdropLuma }); });
  $effect(() => { if (!embedded) return () => setNowPlayingPage(null); });
  /** The backdrop lives beside the app shell content, not inside the (sometimes half-width) view, so it spans the whole screen. */
  function portal(node: HTMLElement) { (node.closest(".app-shell") ?? document.body).appendChild(node); return { destroy() { node.remove(); } }; }
  const reducedMotion = $derived(reducedMotionPref.value);
  const driftCycle = $derived(driftSeconds(backgroundMovement, reducedMotion));
  let discEl = $state<HTMLElement>();
  let discAnim: Animation | null = null;
  let shownRate = 0;
  /** "Both artworks" shows two covers side by side, so it is never drawn as one disc. */
  const record = $derived(artworkStyle === "record" && !(artworkMode === "both" && Boolean(detectedArtworkUrl)));
  /** The disc's animation turns once in this many ms at playbackRate 1. */
  const DISC_MS = 1800;
  let discSteps = 54, easing = false;
  /** Speed of the beat last locked to (playbackRate), kept while the beat is lost for the same track and choice. */
  let lockedRate = 0, lockedKey = "";
  function setSteps(anim: Animation, steps: number) {
    if (discSteps % 12 === 0 && Math.abs(steps / discSteps - 1) < 0.15) return;
    if (steps === discSteps) return;
    discSteps = steps;
    anim.effect?.updateTiming({ easing: `steps(${steps}, end)` });
  }
  const beatTrack = $derived(beat?.track ?? track);
  const spinKey = $derived(`${beatTrack.id}|${spinLock}`);
  /** Starting, stopping and tempo changes ease the turning speed over ~1 s (never a jump); reduce-motion keeps the disc still. */
  $effect(() => {
    const el = discEl; const seconds = spinSeconds; const key = spinKey;
    const still = discState !== "running" || reducedMotion;
    const hidden = pageHidden;
    if (!record || !el || typeof el.animate !== "function") { discAnim?.cancel(); discAnim = null; shownRate = 0; return; }
    if (!discAnim) { discSteps = 54; discAnim = el.animate([{ transform: "rotate(0deg)" }, { transform: "rotate(360deg)" }], { duration: DISC_MS, iterations: Infinity, easing: "steps(54, end)" /* 30 steps a second at base speed: half the compositing cost of a 60 fps rotation, 6.7° per step is not visible as judder */ }); discAnim.pause(); }
    const anim = discAnim, held = spinLock && lockedKey === key ? lockedRate : 0;
    // Hidden: stop at once. No frames run there, so an eased stop would never finish.
    if (hidden) { anim.pause(); shownRate = 0; return; }
    const target = still || !Number.isFinite(seconds) ? 0 : held || DISC_MS / 1000 / Math.max(0.2, seconds);
    // Once locked, the lock owns the speed: a new tempo estimate must not restart the ease.
    if (target > 0 && held && anim.playState === "running") return;
    if (target > 0) setSteps(anim, Math.abs(target - 1) < 0.01 ? 54 : stepsPerTurn(DISC_MS / 1000 / target));
    if (target > 0 && anim.playState !== "running") { anim.playbackRate = Math.max(shownRate, 0.01); anim.play(); }
    const from = shownRate, start = performance.now();
    let frame = 0;
    easing = true;
    const step = (now: number) => {
      const t = Math.max(0, Math.min(1, (now - start) / 1000)), eased = t * t * (3 - 2 * t);
      shownRate = from + (target - from) * eased;
      if (shownRate > 0.01) anim.playbackRate = shownRate;
      if (t < 1) frame = requestAnimationFrame(step); else { easing = false; if (target === 0) anim.pause(); }
    };
    frame = requestAnimationFrame(step);
    return () => { cancelAnimationFrame(frame); easing = false; };
  });

  // The record follows the beat position: the same beat source, clock and latency as the ring and pulse (see lib/spin-lock.ts).
  const liveOwner = $derived(JSON.stringify([beatTrack.id, beat?.live?.generation, beat?.live?.seekSerial]));
  const phaseClock = $derived.by(() => { void liveOwner; return new LivePhaseClock(); });
  const beatHandover = new BeatHandover();
  const handoverOwner = $derived(beatOwner(beatTrack.id, playbackIdentity));
  const spinModel = $derived(spinLock && beat && record ? resolveBeatModel({ provenance: beatTrack.provenance, live: liveBeatFrom(beat.live, beat.liveAtMs, 4, true) }) : null);
  const spinClock = new PositionClock();
  $effect(() => { spinClock.update(absolutePosition, sample?.at ?? performance.now(), playing, sample, playbackIdentity); });
  const spinLocking = $derived(Boolean(spinModel) && discState === "running" && !reducedMotion);
  /** A few corrections a second to the compositor animation's speed; nothing is written per frame. */
  $effect(() => {
    if (!spinLocking || !discEl) return;
    let state: SpinState = { speed: 0, error: 0 };
    let timer: ReturnType<typeof setTimeout> | undefined, frame = 0;
    const setRate = (rate: number) => {
      const anim = discAnim;
      if (!anim || Math.abs(rate - shownRate) < 0.001) return;
      shownRate = rate;
      if (anim.updatePlaybackRate) anim.updatePlaybackRate(rate); else anim.playbackRate = rate;
    };
    const update = (now: number) => {
      timer = setTimeout(() => { frame = requestAnimationFrame(update); }, SPIN_UPDATE_MS);
      const anim = discAnim, model = spinModel;
      if (!anim || !model || !beat || !spinLock || easing || anim.currentTime == null) return;
      // Ring or pulse advance the live beat count while they are on; otherwise the record does.
      const driven = beat.pulse !== "off" || beat.ring !== "off";
      const shared = phaseClock;
      const reader = { at: (songMs: number, anchorMs: number, bpm: number) => (driven ? shared.peek(songMs) : null) ?? shared.at(songMs, anchorMs, bpm) } as LivePhaseClock;
      const src = beatHandover.at(model, handoverOwner, { positionSec: spinClock.at(now), nowMs: now }, beat.latencyMs, reader);
      // No usable beat: keep turning evenly at the last speed.
      if (effectiveStrength("strong", src.confidence) === "off") { if (lockedKey === spinKey) setRate(lockedRate); return; }
      const target = spinTarget(spinLock, src);
      lockedRate = target.omega * DISC_MS / 360000; lockedKey = spinKey;
      setSteps(anim, stepsPerTurn(360 / target.omega));
      // Ease from the speed the disc really has (it may have just started on a rounded tempo).
      state = correctSpin({ ...state, speed: shownRate * 360000 / DISC_MS }, Number(anim.currentTime) * 360 / DISC_MS, target, 180 / discSteps);
      setRate(state.speed * DISC_MS / 360000);
    };
    frame = requestAnimationFrame(update);
    return () => {
      clearTimeout(timer); cancelAnimationFrame(frame);
      if (lockedKey === spinKey && discState === "running") setRate(lockedRate);
    };
  });
  let artworkMenu = $state<HTMLDetailsElement>();
  const doubleTapAction = createArtworkDoubleTap(() => artworkTransport!, () => ({ sides: doubleTapSides ?? artworkGesturePrefs.sides, skipSeconds: artworkGesturePrefs.skipSeconds }));
  let pressedBy = "";
  let skipHint = $state<SkipHint | null>(null);
  let skipHintTimer: ReturnType<typeof setTimeout> | undefined;
  const doubleTapOn = $derived(Boolean(artworkTransport) && artworkGesturePrefs.doubleTap);
  const stageGestures = $derived<TouchGestureOptions>({
    ...artworkGestures,
    doubleTap: doubleTapOn ? {
      onSingleTap: onArtworkTap,
      onSettled: onArtworkTouchSettled,
      onDoubleTap: (zone, extra) => {
        const hint = doubleTapAction(zone, extra);
        if (!hint) return;
        skipHint = hint;
        clearTimeout(skipHintTimer);
        skipHintTimer = setTimeout(() => skipHint = null, 800);
      },
    } : undefined,
  });
  const playerInset = $derived(Math.max(0, Number.isFinite(bottom) ? bottom : 0));
  const showSetArtwork = $derived(artworkMode !== "detected" || !detectedArtworkUrl);
  const artistText = $derived(displayArtist ?? track.artist ?? "");
  /** The album line is dropped when it only repeats the artist or the title (internet radio: station name as artist and album). */
  const origin = $derived(chapterOrigin(track));
  const showAlbum = $derived.by(() => {
    const norm = (value: string | null | undefined) => (value ?? "").trim().toLowerCase();
    const album = norm(track.album);
    return Boolean(album) && album !== norm(artistText) && album !== norm(title);
  });
  function closeDisplayMenu() {
    if (!artworkMenu) return;
    artworkMenu.open = false;
    artworkMenu.querySelector<HTMLElement>("summary")?.focus();
  }
  onMount(() => {
    const previous = document.activeElement;
    view.scrollTop = 0;
    view.focus({ preventScroll: true });
    return () => { clearTimeout(skipHintTimer); if (previous instanceof HTMLElement && previous.isConnected) previous.focus(); };
  });
</script>
<svelte:window onkeydown={(event) => { if (event.key === "Escape" && onClose && !panelOpen && !event.defaultPrevented && !topModal()) { event.preventDefault(); onClose(); } }} />
<section bind:this={view} class="now-playing-view" class:ambient={ambientBackground} class:embedded class:side-by-side={sideBySide && Boolean(loadLyrics) && !noLyrics} style:bottom={`${playerInset}px`} style:--player-inset={`${playerInset}px`} aria-label="Expanded Now Playing" tabindex="-1">
  {#if onToggleImmersive || onOpenDisplay}
    <div class="fullscreen-corner">
      {#if onOpenDisplay}<button type="button" class="true-fullscreen-button display-button" aria-label="Display" title="Display" aria-haspopup="dialog" onclick={(event) => onOpenDisplay?.(event.currentTarget.getBoundingClientRect())}>
        <svg viewBox="0 0 24 24" width="19" height="19" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" aria-hidden="true"><path d="M4 7h9m4 0h3M4 17h3m4 0h9M4 12h5m4 0h7"/><circle cx="15" cy="7" r="2"/><circle cx="9" cy="17" r="2"/><circle cx="11" cy="12" r="2"/></svg>
      </button>{/if}
      {#if onToggleImmersive}
      <button type="button" class="true-fullscreen-button" aria-label={immersive ? "Exit true fullscreen" : "Enter true fullscreen"} aria-pressed={immersive} title={immersive ? "Exit true fullscreen (Escape)" : "Enter true fullscreen"} onclick={onToggleImmersive}>
        <svg viewBox="0 0 24 24" width="19" height="19" fill="none" stroke="currentColor" stroke-width="1.8" aria-hidden="true"><path d="M9 4H4v5m11-5h5v5M4 15v5h5m11-5v5h-5"/></svg>
      </button>
      {/if}
    </div>
  {/if}
  {#if ambientBackground}<div class="np-backdrop" aria-hidden="true" use:portal style:--np-drift={`${driftCycle}s`} style:--np-light-op={lightBackdropOpacity(backdropLuma)} style:--np-dark-op={darkVeil.opacity} style:--np-veil-top={`${darkVeil.top * 100}%`} style:--np-veil-bottom={`${darkVeil.bottom * 100}%`} style:--np-drift-steps={Math.max(1, Math.round(driftCycle * 8))} class:drifting={driftCycle > 0 && Boolean(backdropBlur)} class:drift-paused={pageHidden || !playing}>{#if backdropUrl}<span class="np-backdrop-crop" use:stepMotion={{ moving: driftCycle > 0 && playing && !pageHidden }}>{#if backdropBlur}{#if softCover}<i class="np-backdrop-tiny" style:--np-soft={`url(${softCover.dark})`} style:--np-soft-light={`url(${softCover.light})`}></i>{/if}{:else}<img src={backdropUrl} alt="" decoding="async" />{/if}</span>{/if}</div>{/if}
  <div class="artwork-stage" class:double-tap={doubleTapOn} role="presentation" onpointerdown={(event) => { pressedBy = event.pointerType; }} onclick={() => { if (artworkClickTaps || pressedBy === "touch") onArtworkTap?.(); }} use:touchGestures={stageGestures}>
    {#if artworkMode !== "set" && detectedArtworkUrl}
      <img class="artwork-ambient detected-ambient" src={detectedArtworkUrl} alt="" aria-hidden="true" loading="lazy" decoding="async" />
    {/if}
    <!-- The record's drop shadow is its own still layer: on the disc it would turn with it. -->
    {#if record}<div class="record-shadow" aria-hidden="true"></div>{/if}
    <div class="hero-art" bind:this={discEl} class:record={record} class:both-art={artworkMode === "both" && Boolean(detectedArtworkUrl)} class:full-artwork={showFullArtwork} class:label-cover={record && recordLabel === "cover"} class:soft-face={Boolean(softCover)}>
      {#if showSetArtwork}
        <ArtworkImage {onArtworkError} urls={highResArtworkSources([verifiedReleaseCover, artworkUrl, artworkFailed ? null : artworkTrack.artworkUrl, fallbackArtworkUrl])} upgradeCandidates={artworkFailed || verifiedReleaseCover ? [] : fullscreenArtworkUpgradeCandidates(sourceArtworkUrl ? {...artworkTrack, artworkUrl:sourceArtworkUrl} : artworkTrack)} ambient rejectPlaceholder fillFrame fit={showFullArtwork ? "contain" : "cover"} generated={artworkTrack.provider === "radio" ? { title: artworkTrack.title, album: artworkTrack.title } : artworkTrack} logo={stationLogo} generatedText={false} label={record} />
      {/if}
      {#if (artworkMode === "detected" || artworkMode === "both") && detectedArtworkUrl}
        <img class="detected-artwork" src={detectedArtworkUrl} alt="Detected track artwork" />
      {/if}
      {#if record && recordLabel === "cover" && softCover}<i class="record-face" style:background-image={`url(${softCover.record})`} aria-hidden="true"></i>{/if}
      {#if record && recordLabel === "cover" && backdropUrl}<i class="record-label" style:background-image={`url("${backdropUrl}")`} aria-hidden="true"></i>{/if}
    </div>
    {#if record}<div class="record-sheen" aria-hidden="true"></div>{/if}
    <div class="np-overlay-slot" data-np-overlay>{#if beat && (beat.pulse !== "off" || beat.ring !== "off")}<BeatViews {sample} {playbackIdentity} {phaseClock} handover={beatHandover} track={beatTrack} positionSec={absolutePosition} {playing} pulse={beat.pulse} ring={beat.ring} latencyMs={beat.latencyMs} live={beat.live} liveAtMs={beat.liveAtMs} coverUrl={backdropUrl} circular={record} reducedMotion={reducedMotion} {pageHidden} />{/if}</div>
    {#if skipHint}<div class="skip-hint {skipHint.side}" class:still={reducedMotion} role="status">{skipHint.text}</div>{/if}
  </div>
  <div class="content">
    {#if onTitleModeChange || (detectedArtworkUrl && onArtworkModeChange)}
      <header>
        {#if onTitleModeChange || (detectedArtworkUrl && onArtworkModeChange)}
          <details use:dismissDetails class="artwork-menu" bind:this={artworkMenu}>
            <summary class="dropdown-trigger" aria-label="Fullscreen display options" title="Title and artwork display"><MenuIcon name="more" /></summary>
            <div class="artwork-choice dropdown-menu" role="group" aria-label="Fullscreen display">
              <PlaybackDisplayChoices {titleMode} {artworkMode} allowSideBySide
                onTitleModeChange={onTitleModeChange ? mode => { onTitleModeChange?.(mode); closeDisplayMenu(); } : undefined}
                onArtworkModeChange={detectedArtworkUrl && onArtworkModeChange ? mode => { onArtworkModeChange?.(mode); closeDisplayMenu(); } : undefined} />
            </div>
          </details>
        {/if}
      </header>
    {/if}
    <div class="recording">
      <h1>{title}</h1>
      {#if musicVideoVersion}<p class="album-caption">{musicVideoVersion}</p>{/if}
      {#if artistText.trim()}{@const shownArtist = shortArtistCredit(artistText)}{#if onArtist}<button class="artist-link entity-link" title={shownArtist.truncated ? shownArtist.full : undefined} onclick={onArtist}>{shownArtist.text}</button>{:else}<p class="artist-caption">{shownArtist.text}</p>{/if}
      {:else if featuredArtist}{#if onArtist}<button class="artist-link entity-link" title="Featured artist from the video title" onclick={onArtist}>{featuredArtist}</button>{:else}<p class="artist-caption">{featuredArtist}</p>{/if}
      {:else}<p class="artist-caption">Artist unknown</p>{/if}
      {#if origin && !origin.album}<ChapterLink {origin} />{:else if showAlbum}
        {#if onAlbum}<button class="album-link entity-link" onclick={onAlbum}>{track.album}</button>
        {:else}<p class="album-caption">{track.album}</p>{/if}
      {/if}
      {#if playlistOrigin}<PlaylistOriginLine origin={playlistOrigin} onOpen={onOpenPlaylistOrigin ? () => onOpenPlaylistOrigin(playlistOrigin.target) : undefined} />{/if}
      {#if onFavorite}<button class="favorite" onclick={onFavorite} aria-label={track.favorite ? "Remove from Liked Songs" : "Add to Liked Songs"} aria-pressed={track.favorite}><HeartIcon filled={track.favorite} /></button>{/if}
      {@render extra?.()}
    </div>
    {#if details && loadArtist && onArtist && onQueue}
    <div class="cards">
      <article class="artist-card">{#if !artistIsOnlyChannel(track)}<ArtistInformation {track} {loadArtist} {onArtist} {onArtistRef} {onArtistName} {onAiTextSetting} />{/if}{#if loadRecording}<RecordingInformation {onChooseSource} catalogEnrichment {track} {loadRecording} {contextLookupConfigured} {contextLookupRevision} {contextTargets} onRelease={onRecordingRelease} onArtist={onArtistRef} />{/if}</article>
      <div class="right-cards"><NowPlayingNotes {track} playlistId={notesPlaylistId} position={notesPosition} occurrenceId={notesOccurrenceId} currentPosition={absolutePosition} {onSeek} /><article><h2>Credits</h2>{#if credits.length}{#each credits as credit}<p class="credit-name">{credit.name}</p><small>{credit.role}</small>{/each}{:else if featuredArtist}<p class="credit-name">{featuredArtist}</p><small>Featured artist from the video title</small>{:else}<p class="credit-name">{track.artist || "Artist unknown"}</p><small>Credited performers</small>{/if}{#if track.remixers?.length}<p class="credit-name">{track.remixers.join(", ")}</p><small>Remix</small>{/if}{#if track.label}<p class="credit-name">{track.label}</p><small>Label</small>{/if}</article>
      <article><div class="card-heading"><h2>Next in queue</h2><button class="subtle" onclick={onQueue}>Open queue</button></div>{#if nextTrack}<div class="next-track"><div class="next-art"><ArtworkImage urls={[nextTrack.artworkUrl]} /></div><div><strong>{nextTrack.title}</strong><p>{nextTrack.artist}</p></div></div>{:else}<p>No more tracks queued.</p>{/if}</article></div>
      {#if loadLyrics}<article class="lyrics-card"><LyricsPanel untimed={untimedLyrics} {onStation} radio={radioLyrics} {onRadioLyricsShown} {sample} {outputDelayMs} {playing} {playbackIdentity} track={lyricsTrack} transcriptTrack={setTrack} absolutePosition={absolutePosition + (setTrack?.playbackRange?.startTime ?? 0)} bottomInset={lyricsInset ?? bottom} {onSeek} {loadLyrics} {findLyrics} {chooseLyrics} {saveLyrics} {exportLyrics} {translationLanguage} {translationOthers} {changeTranslationLanguage} {openTranslationSettings} {syncLyrics} {syncScope} {translationEnabled} {translationCredentialPresent} {translationFallbackAvailable} {translateLyrics} {wordLookup} pinned={sideBySide} onNoLyrics={none => { noLyrics = none; onNoLyrics?.(none); }} /></article>{/if}
    </div>
    {/if}
  </div>
</section>
<style>
  .now-playing-view {
    --cover-gutter: clamp(12px, 3vmin, 32px);
    --stage-height: max(0px, calc(100dvh - var(--player-inset)));
    --cover-height: max(0px, calc(var(--stage-height) - 2 * var(--cover-gutter)));
    position: fixed;
    inset: 0;
    z-index: 55;
    overflow-x: hidden;
    overflow-y: auto;
    overscroll-behavior: contain;
    background: var(--base, #101512);
    color: var(--text);
    outline: none;
  }
  .artwork-stage {
    --artwork-ambient-blur: 90px;
    --artwork-ambient-opacity: .38;
    box-sizing: border-box;
    display: grid;
    place-items: center;
    position: relative;
    isolation: isolate;
    overflow: hidden;
    height: var(--stage-height);
    padding: var(--cover-gutter);
  }
  .artwork-stage :global(.artwork-ambient) {
    mask-image: linear-gradient(#000 59%, transparent 79%);
  }
  .artwork-stage:has(.hero-art :global(.artwork-ambient)) > .detected-ambient {
    display: none;
  }
  .hero-art {
    width: min(100%, 1000px, var(--cover-height));
    min-width: 0;
    aspect-ratio: 1;
    border-radius: var(--preset-corner, 16px);
    overflow: hidden;
    box-shadow: var(--cover-shadow, 0 18px 60px #0003);
  }
  /* One ambient backdrop for every Now Playing layout: the blurred cover over the whole screen under a scrim (theme colours),
     so text and controls keep their contrast in dark and light. The phone landscape controls column is transparent over it. */
  .np-backdrop { position: fixed; inset: 0; z-index: 54; overflow: hidden; pointer-events: none; background: var(--base, #101512); }
  /* The same square crop as the visible cover (object-fit: cover), scaled up to cover the whole screen: the black side bars of 16:9
     thumbnails never reach the backdrop. */
  .np-backdrop-crop { position: absolute; left: 50%; top: 50%; width: max(100vw, 100dvh); height: max(100vw, 100dvh); transform: translate(-50%, -50%); overflow: hidden; opacity: calc(var(--np-dark-op, .5) * var(--wash, 1)); }
  /* Slow Plexamp/Apple-Music-like drift of the ambient background: transform only, long cycles, no jumps. */
  .np-backdrop.drifting .np-backdrop-crop { will-change: transform; animation: np-drift var(--np-drift, 70s) steps(var(--np-drift-steps, 560), end) infinite alternate; }
  /* 8 steps a second: the drift moves a fraction of a pixel per step (invisible), but a screen-sized layer is re-composited 8x, not 60x, a second (software compositing: ~62% -> ~12% of a core). */
  .np-backdrop.drift-paused .np-backdrop-crop { animation-play-state: paused; }
  /* In WebKitGTK even these steps would redraw 60x a second: lib/step-motion moves them on instead. */
  :global(html.stepped-motion) .np-backdrop.drifting .np-backdrop-crop { animation-play-state: paused; animation-delay: calc(0s - var(--motion-at, 0s)); }
  @keyframes np-drift { from { transform: translate(-50%, -50%) scale(1.12) translate(-3%, -2%) rotate(-2deg); } to { transform: translate(-50%, -50%) scale(1.22) translate(3%, 2%) rotate(2deg); } }
  /* The blur is part of the bitmap (lib/soft-backdrop.ts): the drift only moves a finished picture, no filter runs per frame. */
  .np-backdrop-tiny { display: block; position: absolute; inset: -6%; background: var(--np-soft) 0 0 / 100% 100%; }
  :global(.app-shell.light) .np-backdrop-tiny { background-image: var(--np-soft-light); }
  /* Only where the cover's pixels cannot be read (no palette): a filtered picture, which therefore does not drift. */
  .np-backdrop-crop img { width: 100%; height: 100%; object-fit: cover; filter: blur(60px) saturate(var(--ambient-saturation, 1.2)); }
  .np-backdrop::after { content: ""; position: absolute; inset: 0; background: linear-gradient(color-mix(in srgb, var(--base, #101512) var(--np-veil-top, 45%), transparent), color-mix(in srgb, var(--base, #101512) var(--np-veil-bottom, 85%), transparent)); }
  /* Light theme: a clearly visible pastel of the cover (not a white wash); the base shows through only softly. */
  :global(.app-shell.light) .np-backdrop-crop { opacity: calc(var(--np-light-op, .5) * var(--wash, 1)); }
  :global(.app-shell.light) .np-backdrop-crop img { filter: blur(60px) saturate(var(--ambient-saturation, 1.1)) brightness(1.12); }
  :global(.app-shell.light) .np-backdrop::after { background: linear-gradient(rgba(255,255,255,.05), rgba(255,255,255,.42)); }
  /* In Now Playing the playback bar is translucent so the ambient backdrop runs edge to edge beneath it (no seam); a soft local scrim keeps text legible. */
  :global(.app-shell.np-open > footer.player) { background: linear-gradient(transparent, color-mix(in srgb, var(--base, #101512) 40%, transparent)) !important; border-top-color: transparent !important; box-shadow: none !important; backdrop-filter: none; }
  :global(.app-shell.light.np-open footer.player) { background: linear-gradient(transparent, color-mix(in srgb, #fff calc(40% * var(--wash, 1)), transparent)) !important; }
  @media (prefers-reduced-transparency: reduce), (prefers-reduced-data: reduce) { .np-backdrop-crop { display: none; } }
  /* ARTWORK MOTION RULES (spinning record, background drift, beat views). Priority: never jarring.
     - Speed changes, start and stop ease over >= 1 s; no jumps when the track changes.
     - Beat pulses follow the beat at any tempo (no per-second cap) because they stay small: scale <= ~2-4%, or a glow/brightness
       change well under ~10% luminance (<= ~0.15 opacity), soft ease-out 150-250 ms, downbeat only slightly stronger, no colour jumps.
       On Subtle above ~180 BPM pulse every other beat; Strong pulses every beat.
     - Only true FLASHES (WCAG 2.3.1: large, bright luminance change over a big area, e.g. phrase markers on Strong) are limited
       to <= 3 per second; a phrase marker on Subtle is a gentle swell.
     - Settings: Background movement (Still/Slow drift/Lively), Spin speed, per-effect Beat strength (Off/Subtle/Strong, see pulseLimits()); prefers-reduced-motion is fully still.
     Overlay slot for the beat views: above the cover, below the controls; empty (and inert) until they exist. */
  /* The halo and ring of the beat views may reach beyond the stage; the ambient cover mask stays clipped. */
  .artwork-stage:has(.bv) { overflow: visible; }
  /* Controls hidden (auto-hide): the cover stays exactly where it is (no shift, no clip against the view edge); only the bar fades out and the slim line fades in. */
  /* Tablet portrait: the stage is as tall as the cover is wide, so the title and artist sit right under the cover instead of far below the fold. */
  @media (min-width: DESKTOP_MIN_WIDTH) and (max-aspect-ratio: 1/1) {
    :global(.app-shell:not(.phone):not(.np-gridbar)) .now-playing-view:not(.side-by-side) { --stage-height: min(max(0px, calc(100dvh - var(--player-inset))), calc(100vw - 24px)); --cover-height: max(0px, calc(var(--stage-height) - 56px - var(--cover-gutter))); }
    :global(.app-shell:not(.phone):not(.np-gridbar)) .now-playing-view:not(.side-by-side) .artwork-stage { padding-block-start: 56px; }
  }
  @media (prefers-reduced-motion: reduce) { .artwork-stage { transition: none; } }
  /* Pulse glow and Beat ring extend ~50 px beyond the cover: keep room on the sides and below so the view never clips them and the ring never touches the title. */
  .artwork-stage:has(:global(.bv-glow)), .artwork-stage:has(:global(.bv-ring)) { padding-inline: max(var(--cover-gutter), 52px); padding-block-end: max(var(--cover-gutter), 44px); }
  /* The bar number sits 34 px below the ring's cover: size the cover so it fits inside the stage instead of being cut off at the player. */
  @media (min-height: 641px) and (min-aspect-ratio: 1/1) {
    :global(.app-shell:not(.phone):not(.np-gridbar)) .now-playing-view:has(:global(.bv-ring)) { --cover-height: max(0px, calc(var(--stage-height) - 2 * max(var(--cover-gutter), 38px))); }
    :global(.app-shell:not(.phone):not(.np-gridbar)) .now-playing-view:has(:global(.bv-ring)) .artwork-stage { padding-block: max(var(--cover-gutter), 38px); }
  }
  /* overflow:hidden on the stage clipped the cover glow into a hard horizontal edge (the y≈426 seam on phones). */
  :global(.app-shell.phone) .artwork-stage, :global(.app-shell.np-gridbar) .artwork-stage { overflow: visible; }
  /* A big dark shadow is clipped flat by the Now Playing view's bottom edge (olive seam on pastel backdrops): keep it inside the gap. */
  :global(.app-shell.light) .hero-art:not(.record) { box-shadow: var(--cover-shadow, 0 2px 20px rgba(60, 30, 70, .2)); }
  :global(.app-shell.phone) .artwork-stage :global(.artwork-ambient), :global(.app-shell.light) .artwork-stage :global(.artwork-ambient) { display: none; }
  /* Light theme backdrop: oversize the blurred crop so its faded edges stay off-screen (no grey bands), and use a pale cover-tinted base instead of the dark one. */
  :global(.app-shell.light) .np-backdrop { background: color-mix(in srgb, var(--base, #d8d4d8) 22%, #fff); }
  :global(.app-shell.light) .np-backdrop-crop { width: calc(max(100vw, 100dvh) * 1.3); height: calc(max(100vw, 100dvh) * 1.3); }
  /* Vinyl sheen: fixed light that stays put while the disc turns (it is a sibling of the rotating disc), groove texture and rim shadow. */
  /* Sideways they follow the stage (justify-items), like the cover: small phones put it on the left. */
  .hero-art, .record-sheen, .record-shadow { grid-area: 1 / 1; }
  .record-shadow { width: min(100%, 1000px, var(--cover-height)); aspect-ratio: 1; border-radius: 50%; pointer-events: none; align-self: center; box-shadow: var(--cover-shadow, 0 18px 60px #0006); will-change: transform; /* its own layer: otherwise the wide blur is painted again while the disc turns */ }
  :global(.app-shell.light) .record-shadow { box-shadow: var(--cover-shadow, 0 2px 20px rgba(60, 30, 70, .2)); }
  .record-sheen { z-index: 1; width: min(100%, 1000px, var(--cover-height)); aspect-ratio: 1; border-radius: 50%; pointer-events: none; align-self: center;
    background:
      conic-gradient(from 28deg, transparent 0 5%, rgba(255,255,255,.16) 10%, transparent 17%, transparent 50%, rgba(255,255,255,.11) 60%, transparent 68%),
      repeating-radial-gradient(circle, rgba(255,255,255,.05) 0 1px, transparent 1px 3px);
    -webkit-mask: radial-gradient(circle, transparent 0 3%, #000 4% 100%); mask: radial-gradient(circle, transparent 0 3%, #000 4% 100%);
    /* White light only, drawn normally: the same pixels as `mix-blend-mode: screen` gave, without blending over the turning disc on every frame. */
    box-shadow: inset 0 0 0 1px rgba(255,255,255,.08); }
  .hero-art.record > :global(.image-frame), .hero-art.record > img.detected-artwork { box-shadow: 0 0 0 2px rgba(0,0,0,.65), 0 0 18px 3px rgba(0,0,0,.75); }
  .np-overlay-slot { position: absolute; inset: 0; z-index: 2; pointer-events: none; }
  /* Double tap on the artwork: no browser zoom or selection under the two taps. */
  .artwork-stage.double-tap { touch-action: manipulation; user-select: none; -webkit-user-select: none; -webkit-touch-callout: none; }
  /* Its hint sits over the tapped third without taking room; its own dark pill reads over any cover. */
  .skip-hint { position: absolute; top: 50%; z-index: 3; translate: -50% -50%; padding: 10px 16px; border-radius: var(--preset-corner, 999px); background: rgba(8,8,12,.78); box-shadow: 0 0 0 1px rgba(255,255,255,.35); color: #fff; font-size: 17px; font-weight: 650; font-variant-numeric: tabular-nums; white-space: nowrap; pointer-events: none; animation: skip-hint-in .12s ease-out; }
  .skip-hint.left { left: 16.667%; }
  .skip-hint.right { left: 83.333%; }
  .skip-hint.still { animation: none; }
  @keyframes skip-hint-in { from { opacity: 0; scale: .85; } }
  /* Artwork and lyrics side by side (desktop option): the stage fills the left half, the right half holds the title and the lyrics. */
  @media (min-width: 1100px) {
    /* Half of the view, not of the window: the open side panel (--np-panel) takes its share. The stage is fixed, so % would mean the window. */
    .now-playing-view.side-by-side { --np-half: calc((100vw - var(--np-panel, 0px)) / 2); }
    .now-playing-view.side-by-side .artwork-stage { position: fixed; left: 0; top: 0; width: var(--np-half); height: var(--stage-height); }
    .now-playing-view.side-by-side .content { width: calc(50% - 48px); max-width: none; margin: 0 0 0 calc(50% + 24px); --np-side-gutter: max(0px, calc((var(--stage-height) - min(calc(var(--np-half) - 2 * var(--cover-gutter)), 1000px, var(--cover-height))) / 2)); padding: calc(var(--np-side-gutter) - 8px) 0 var(--np-side-gutter); height: var(--stage-height); box-sizing: border-box; display: flex; flex-direction: column; overflow: hidden; }
    .now-playing-view.side-by-side .recording { margin: 8px 0 12px; max-width: none; flex: none; }
    .now-playing-view.side-by-side .cards { display: flex; align-items: stretch; flex: 1 1 0; min-height: 0; margin-top: 0; }
    .now-playing-view.side-by-side .cards > :not(.lyrics-card) { display: none; }
    .now-playing-view.side-by-side .lyrics-card { flex: 1 1 0; min-height: 0; align-self: stretch; overflow-y: auto; background: transparent; padding: 8px 0; scroll-behavior: smooth; }
    /* The lyrics take all the height under the title; the toolbar is plain (no frosted bar over a transparent column). */
    .now-playing-view.side-by-side .lyrics-card :global(.lyrics-panel:not(.fullscreen)) { height: 100%; display: flex; flex-direction: column; }
    .now-playing-view.side-by-side .lyrics-card :global(.lyrics-panel:not(.fullscreen) > *) { flex-shrink: 0; }
    /* The options menu ends where the column does, and scrolls inside. */
    .now-playing-view.side-by-side .lyrics-card :global(.lyrics-panel:not(.fullscreen) .lyrics-menu-content) { max-height: max(160px, calc(var(--stage-height) - var(--np-side-gutter) - 240px)); }
    .now-playing-view.side-by-side .lyrics-card :global(.lyrics-panel:not(.fullscreen) > :is(.lyrics-scroll, .lyrics-unsynced)) { flex: 1 1 0; min-height: 0; max-height: none; }
    .now-playing-view.side-by-side .lyrics-card :global(.lyrics-panel:not(.fullscreen) > .lyrics-column-headings) { padding-bottom: 8px; }
    .now-playing-view.side-by-side .lyrics-card :global(.lyrics-panel:not(.fullscreen) .lyrics-heading) { position: static; justify-content: flex-end; background: none; backdrop-filter: none; -webkit-backdrop-filter: none; }
  }
  .now-playing-view.ambient { background: transparent; }
  /* Embedded in a page: the artwork takes what the title and controls leave, so nothing is below the fold on a usual screen. */
  .now-playing-view.embedded { position: relative; inset: auto; z-index: 55; flex: 1; min-height: 0; display: flex; flex-direction: column; --cover-gutter: 12px; }
  .embedded .artwork-stage { flex: 1 1 0; height: auto; min-height: 112px; --cover-height: calc(100dvh - 23rem); overflow: visible; /* the cover's shadow and beat rings must not end in a hard edge */ }
  .embedded .content { flex: none; width: auto; margin: 0; padding: 0 16px 10px; }
  .embedded .recording { margin: 0 auto; padding-right: 0; text-align: center; }
  .embedded .recording h1 { font-size: clamp(18px, 5vw, 26px); margin-bottom: 4px; }
  .embedded .artist-caption, .embedded .album-caption { margin: 0; }
  @supports (width: 1cqh) {
    .embedded .artwork-stage { container-type: size; }
    .embedded .hero-art, .embedded .record-sheen, .embedded .record-shadow { width: min(100cqw, 100cqh, 1000px); }
  }
  /* A turning record's corners must not become something to scroll to. */
  .embedded .artwork-stage:has(.record) { overflow: hidden; }
  /* The cover's blurred glow would end in a hard edge at the stage beside the controls. */
  .embedded .artwork-stage :global(.artwork-ambient) { display: none; }
  /* Short screens: artwork beside the title and controls. */
  @media (max-height: 500px) {
    .now-playing-view.embedded { flex-direction: row; }
    .embedded .artwork-stage { flex: 0 0 42%; min-height: 0; }
    .embedded .content { flex: 1; min-width: 0; display: flex; flex-direction: column; justify-content: safe center; padding: 4px 8px; overflow-y: auto; }
    .embedded .recording { margin: auto; }
    .embedded .recording h1 { font-size: 18px; }
  }
  /* The smallest phones: the album line gives way, so the controls fit without scrolling. */
  @media (max-height: 500px) and (max-width: 360px) { .embedded .album-caption { display: none; } }
  .np-backdrop { contain: strict; }
  .artwork-stage { background: transparent; }
  /* Spinning record: the cover is the label of a vinyl disc that turns while playing (GPU rotate; paused keeps the angle). */
  .hero-art.record { border-radius: 50%; overflow: hidden; box-shadow: none; position: relative; background:
    radial-gradient(circle, #0000 0 33%, #000 33.5% 34%, transparent 34.5%),
    repeating-radial-gradient(circle, #1a1a1a 0 2px, #0c0c0c 2px 4px);
    will-change: transform; }
  .hero-art.record > :global(.image-frame), .hero-art.record > img.detected-artwork { position: absolute; inset: 3%; width: 94%; height: 94%; border-radius: 50%; overflow: hidden; }
  .hero-art.record::after { content: ""; position: absolute; left: 50%; top: 50%; width: 5%; height: 5%; transform: translate(-50%, -50%); border-radius: 50%; background: #0e0e10; box-shadow: 0 0 0 2px #0008, inset 0 0 3px #000; }
  .hero-art.record.label-cover:not(.soft-face) > :global(.image-frame), .hero-art.record.label-cover:not(.soft-face) > img.detected-artwork { filter: brightness(.34) saturate(var(--ambient-saturation, .6)) blur(16px); }
  .hero-art.record.label-cover.soft-face > :global(.image-frame), .hero-art.record.label-cover.soft-face > img.detected-artwork { opacity: 0; }
  .record-face { position: absolute; inset: 3%; border-radius: 50%; background-size: 100% 100%; box-shadow: inset 0 0 32px 8px rgba(0,0,0,.7); /* the soft dark edge the blurred frame had */ }
  .record-label { position: absolute; left: 50%; top: 50%; width: 42%; height: 42%; transform: translate(-50%, -50%); border-radius: 50%; background-size: cover; background-position: 50% 50%; box-shadow: 0 0 0 2px rgba(0,0,0,.7), 0 0 0 5px rgba(255,255,255,.08); }
  /* No spindle hole over a station logo or generated label text. */
  .hero-art.record:has(:global(.logo-frame))::after, .hero-art.record:has(:global(img.generated-cover))::after { display: none; }
  .content {
    container-type: inline-size;
    width: min(calc(100% - 64px), 1300px);
    margin: 0 auto;
    padding: 24px 0;
  }
  header {
    position: relative;
    z-index: 1;
    min-height: 44px;
    padding: 0;
    gap: 16px;
  }
  .recording{width:100%;box-sizing:border-box;align-self:stretch;max-width:650px;margin:16px auto 0;position:relative;padding-right:55px}.recording h1{font-size:clamp(22px,3vw,36px);margin:0 0 10px;overflow-wrap:anywhere}.artist-link,.album-link{display:block;max-width:100%;text-align:left;white-space:normal;overflow-wrap:anywhere}.artist-link,.artist-caption{font-size:18px}.artist-caption{margin:0}.album-link,.album-caption{font-size:14px;color:var(--muted);margin:8px 0 0}.favorite{position:absolute;right:0;top:8px;background:transparent;border:0;color:var(--accent);font-size:30px}.cards{align-items:start;display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:18px;margin-top:24px}.right-cards{display:grid;grid-template-columns:minmax(0,1fr);align-content:start;gap:18px}article{background:var(--surface);border-radius:var(--preset-corner, 18px);padding:28px;min-width:0}.lyrics-card{grid-column:1/-1}h2{font-size:24px;margin:0 0 22px}p{line-height:1.6;color:var(--muted);overflow-wrap:anywhere}.credit-name{color:var(--text);margin:18px 0 2px}small{color:var(--muted)}.subtle{background:transparent;border:0;color:var(--muted);padding:0;font-size:13px;cursor:pointer}.card-heading{display:flex;flex-wrap:wrap;align-items:baseline;justify-content:space-between;gap:16px}.next-track{display:flex;align-items:center;gap:16px}.next-art{width:64px;height:64px;flex-shrink:0;border-radius:var(--preset-corner, 5px);overflow:hidden}.next-track strong{overflow-wrap:anywhere}.next-track p{margin:5px 0 0}button:hover:not(:disabled){text-decoration:underline}button:focus-visible{outline:2px solid var(--accent);outline-offset:5px}@media(max-width: PHONE_MAX_WIDTH){.content{width:calc(100% - 36px)}}@media(max-height:600px){.recording{margin-top:12px}.recording h1{font-size:18px;line-height:1.15;margin-bottom:6px}.artist-link,.artist-caption{font-size:15px}.album-link,.album-caption{font-size:12px;margin-top:5px}}
  @container (max-width: 630px) {
    .cards { grid-template-columns: minmax(0, 1fr); }
    .lyrics-card { grid-column: auto; }
    article { padding: 22px; }
    h2 { font-size: 21px; }
  }
  .artwork-menu{position:relative;margin-left:auto;flex:none}
  .artwork-menu summary{display:grid;place-items:center;list-style:none;width:44px;height:44px;font-size:18px;cursor:pointer}
  .artwork-menu summary::-webkit-details-marker{display:none}
  .artwork-menu summary:focus-visible{outline:2px solid var(--accent);outline-offset:3px}
  .artwork-choice{position:absolute;top:calc(100% + 4px);right:0;display:grid;gap:2px;margin:0;width:210px;max-width:calc(100vw - 110px);box-sizing:border-box}
  .hero-art.both-art{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));width:min(100%,1200px,calc(2 * var(--cover-height) + 12px));aspect-ratio:auto;gap:12px;overflow:visible;box-shadow:none;border-radius:0}.hero-art.both-art > :global(*){width:100%;min-width:0;height:auto;aspect-ratio:1;justify-self:center;border-radius:var(--preset-corner, 12px);overflow:hidden;object-fit:cover}
  .artist-card :global(.artist-name){max-width:100%;white-space:normal;overflow-wrap:anywhere}
  .hero-art > img.detected-artwork{width:100%;height:100%;object-fit:cover}
  .hero-art.full-artwork > img.detected-artwork{object-fit:contain}
  .fullscreen-corner{position:fixed;z-index:2;top:0;right:0;padding:12px;display:flex;align-items:center;gap:.35rem}
  .true-fullscreen-button{display:grid;place-items:center;width:38px;height:38px;padding:0;opacity:0;transition:opacity .15s}
  .artwork-fit-button{opacity:0;transition:opacity .15s}
  .fullscreen-corner:hover button,.fullscreen-corner button:focus-visible{opacity:1}
  @media (hover:none){.true-fullscreen-button{opacity:1}}
</style>
