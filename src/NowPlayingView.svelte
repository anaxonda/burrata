<script module lang="ts">
  const releaseCoverCache = new Map<string, { url: string; expires: number }>();
</script>

<script lang="ts">
  import HeartIcon from "./HeartIcon.svelte";
  import { dismissDetails } from "./lib/dismiss";
  import { onMount } from "svelte";
  import ArtworkImage from "./ArtworkImage.svelte";
  import { highResArtworkSources } from "./lib/artwork-url";
  import PlaybackDisplayChoices from "./PlaybackDisplayChoices.svelte";
  import type { PlaybackArtworkMode, PlaybackTitleMode } from "./lib/playback-display";
  import ArtistInformation from "./ArtistInformation.svelte";
  import NowPlayingNotes from "./NowPlayingNotes.svelte";
  import RecordingInformation from "./RecordingInformation.svelte";
  import LyricsPanel, { type CurrentTrackLyrics, type LyricsSyncResult, type LyricCandidates } from "./LyricsPanel.svelte";
  import type {RecordingInformationResult, RecordingReleaseInfo} from "./lib/recording-information";
  import type { Track } from "./lib/types";
  import { shortArtistCredit, youtubeFeaturedArtist } from "./lib/track-display";
  import { fullscreenArtworkUpgradeCandidates, verifiedReleaseCoverUrls } from "./lib/fullscreen-artwork";
  import type { ArtistProfile, ArtistRef } from "./lib/artist-types";
  import { touchGestures, type TouchGestureOptions } from "./lib/touch-gestures";
  let { onChooseSource, artworkGestures, notesPlaylistId = null, notesPosition = null, notesOccurrenceId = null, musicVideoVersion, fallbackArtworkUrl = null, showFullArtwork = false, onShowFullArtworkChange, track, setTrack = track, artworkTrack = setTrack, lyricsTrack = track, contextLookupConfigured = false, contextLookupRevision = 0, absolutePosition = 0, loadLyrics, findLyrics, chooseLyrics, saveLyrics, exportLyrics, translationLanguage, changeTranslationLanguage, syncLyrics, syncScope, translationEnabled = false, translationCredentialPresent = false, translateLyrics, onSeek, nextTrack = null, title, displayArtist, titleMode = "full", onTitleModeChange, artworkUrl, sourceArtworkUrl, detectedArtworkUrl = null, artworkMode = "set", onArtworkModeChange, bottom = 100, context = "Now playing", loadArtist, loadRecording, onRecordingRelease, onClose, onArtist, onArtistRef, onArtistName, onAlbum, onQueue, panelOpen = false, immersive = false, onToggleImmersive, onArtworkTap, onFavorite }: {
    musicVideoVersion?: string;
    fallbackArtworkUrl?: string | null;
    track: Track; setTrack?: Track; artworkTrack?: Track; contextLookupConfigured?: boolean; contextLookupRevision?: number; nextTrack?: Track | null; title: string; artworkUrl?: string | null; sourceArtworkUrl?: string | null; bottom?: number; context?: string;
    showFullArtwork?: boolean; onShowFullArtworkChange?: (show: boolean) => void;
    displayArtist?: string; titleMode?: PlaybackTitleMode; onTitleModeChange?: (mode: PlaybackTitleMode) => void;
    detectedArtworkUrl?: string | null; artworkMode?: PlaybackArtworkMode; onArtworkModeChange?: (mode: PlaybackArtworkMode) => void;
    onSeek?: (seconds: number) => void;
    saveLyrics?: (sourceHash: string) => Promise<unknown>; exportLyrics?: (sourceHash: string,text:string) => Promise<{cancelled?:boolean}>; translationLanguage?:string; changeTranslationLanguage?: (language:string)=>Promise<unknown>;
    lyricsTrack?: Track; absolutePosition?: number; loadLyrics?: () => Promise<CurrentTrackLyrics>; findLyrics?: () => Promise<LyricCandidates>; chooseLyrics?: (scopeId: string, id: string) => Promise<CurrentTrackLyrics>; syncLyrics?: () => Promise<LyricsSyncResult | null>; syncScope?: string;
    translationEnabled?: boolean; translationCredentialPresent?: boolean; translateLyrics?: (sourceHash: string, lines: {id:string;timeSeconds:number|null;text:string}[]) => Promise<import("./lib/lyrics-translation").LyricsTranslationResult>;
    loadArtist: (track: Track) => Promise<ArtistProfile | null>;
    loadRecording?: (track: Track) => Promise<RecordingInformationResult>;
    onChooseSource?: (track: Track) => void;
    onRecordingRelease?: (release:RecordingReleaseInfo, artist:ArtistRef|null) => void; onClose: () => void; onArtist: () => void; onArtistRef?: (artist: ArtistRef) => void; onArtistName?: (name: string) => void;
    artworkGestures?: TouchGestureOptions;
    onAlbum?: () => void; onQueue: () => void; panelOpen?: boolean; immersive?: boolean; onToggleImmersive?: () => void; onArtworkTap?: () => void; onFavorite: () => void;
    /** Saved playlist being viewed and the playing entry's 0-based position in it, when the playing track belongs to it. */
    notesPlaylistId?: string | null; notesPosition?: number | null; notesOccurrenceId?: string | null;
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
  let artworkMenu = $state<HTMLDetailsElement>();
  const playerInset = $derived(Math.max(0, Number.isFinite(bottom) ? bottom : 0));
  const showSetArtwork = $derived(artworkMode !== "detected" || !detectedArtworkUrl);
  const artistText = $derived(displayArtist ?? track.artist);
  function closeDisplayMenu() {
    if (!artworkMenu) return;
    artworkMenu.open = false;
    artworkMenu.querySelector<HTMLElement>("summary")?.focus();
  }
  onMount(() => {
    const previous = document.activeElement;
    view.scrollTop = 0;
    view.focus({ preventScroll: true });
    return () => { if (previous instanceof HTMLElement && previous.isConnected) previous.focus(); };
  });
</script>
<svelte:window onkeydown={(event) => { if (event.key === "Escape" && !panelOpen && !event.defaultPrevented) { event.preventDefault(); onClose(); } }} />
<section bind:this={view} class="now-playing-view" style:bottom={`${playerInset}px`} style:--player-inset={`${playerInset}px`} aria-label="Expanded Now Playing" tabindex="-1">
  {#if onToggleImmersive || onShowFullArtworkChange}
    <div class="fullscreen-corner">
      {#if onShowFullArtworkChange}<button type="button" class="artwork-fit-button" aria-pressed={showFullArtwork} onclick={() => onShowFullArtworkChange?.(!showFullArtwork)}>Show full artwork</button>{/if}
      {#if onToggleImmersive}
      <button type="button" class="true-fullscreen-button" aria-label={immersive ? "Exit true fullscreen" : "Enter true fullscreen"} aria-pressed={immersive} title={immersive ? "Exit true fullscreen (Escape)" : "Enter true fullscreen"} onclick={onToggleImmersive}>
        <svg viewBox="0 0 24 24" width="19" height="19" fill="none" stroke="currentColor" stroke-width="1.8" aria-hidden="true"><path d="M9 4H4v5m11-5h5v5M4 15v5h5m11-5v5h-5"/></svg>
      </button>
      {/if}
    </div>
  {/if}
  <div class="artwork-stage" role="presentation" onclick={() => onArtworkTap?.()} use:touchGestures={artworkGestures ?? { accepts: () => false }}>
    {#if artworkMode !== "set" && detectedArtworkUrl}
      <img class="artwork-ambient detected-ambient" src={detectedArtworkUrl} alt="" aria-hidden="true" loading="lazy" decoding="async" />
    {/if}
    <div class="hero-art" class:both-art={artworkMode === "both" && Boolean(detectedArtworkUrl)} class:full-artwork={showFullArtwork}>
      {#if showSetArtwork}
        <ArtworkImage urls={highResArtworkSources([verifiedReleaseCover, artworkUrl, artworkTrack.artworkUrl, fallbackArtworkUrl])} upgradeCandidates={verifiedReleaseCover ? [] : fullscreenArtworkUpgradeCandidates(sourceArtworkUrl ? {...artworkTrack, artworkUrl:sourceArtworkUrl} : artworkTrack)} ambient rejectPlaceholder fillFrame fit={showFullArtwork ? "contain" : "cover"} />
      {/if}
      {#if (artworkMode === "detected" || artworkMode === "both") && detectedArtworkUrl}
        <img class="detected-artwork" src={detectedArtworkUrl} alt="Detected track artwork" />
      {/if}
    </div>
  </div>
  <div class="content">
    {#if context !== "Now playing" || onTitleModeChange || (detectedArtworkUrl && onArtworkModeChange)}
      <header>
        {#if context !== "Now playing"}<div><small>PLAYING FROM</small><strong>{context}</strong></div>{/if}
        {#if onTitleModeChange || (detectedArtworkUrl && onArtworkModeChange)}
          <details use:dismissDetails class="artwork-menu" bind:this={artworkMenu}>
            <summary class="dropdown-trigger" aria-label="Fullscreen display options" title="Title and artwork display">⋯</summary>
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
      {#if artistText.trim()}{@const shownArtist = shortArtistCredit(artistText)}<button class="artist-link" title={shownArtist.truncated ? shownArtist.full : undefined} onclick={onArtist}>{shownArtist.text}</button>
      {:else if featuredArtist}<button class="artist-link" title="Featured artist from the video title" onclick={onArtist}>{featuredArtist}</button>
      {:else}<p class="artist-caption">Artist unknown</p>{/if}
      {#if track.album}
        {#if onAlbum}<button class="album-link" onclick={onAlbum}>{track.album}</button>
        {:else}<p class="album-caption">{track.album}</p>{/if}
      {/if}
      <button class="favorite" onclick={onFavorite} aria-label={track.favorite ? "Remove from favorites" : "Add to favorites"} aria-pressed={track.favorite}><HeartIcon filled={track.favorite} /></button>
    </div>
    <div class="cards">
      <article class="artist-card"><ArtistInformation {track} {loadArtist} {onArtist} {onArtistRef} {onArtistName} />{#if loadRecording}<RecordingInformation {onChooseSource} catalogEnrichment {track} {loadRecording} {contextLookupConfigured} {contextLookupRevision} {contextTargets} onRelease={onRecordingRelease} onArtist={onArtistRef} />{/if}</article>
      <div class="right-cards"><NowPlayingNotes {track} playlistId={notesPlaylistId} position={notesPosition} occurrenceId={notesOccurrenceId} currentPosition={absolutePosition} {onSeek} /><article><h2>Credits</h2>{#if credits.length}{#each credits as credit}<p class="credit-name">{credit.name}</p><small>{credit.role}</small>{/each}{:else if featuredArtist}<p class="credit-name">{featuredArtist}</p><small>Featured artist from the video title</small>{:else}<p class="credit-name">{track.artist || "Artist unknown"}</p><small>Credited performers</small>{/if}{#if track.remixers?.length}<p class="credit-name">{track.remixers.join(", ")}</p><small>Remix</small>{/if}{#if track.label}<p class="credit-name">{track.label}</p><small>Label</small>{/if}</article>
      <article><div class="card-heading"><h2>Next in queue</h2><button class="subtle" onclick={onQueue}>Open queue</button></div>{#if nextTrack}<div class="next-track"><div class="next-art"><ArtworkImage urls={[nextTrack.artworkUrl]} /></div><div><strong>{nextTrack.title}</strong><p>{nextTrack.artist}</p></div></div>{:else}<p>No more tracks queued.</p>{/if}</article></div>
      {#if loadLyrics}<article class="lyrics-card"><LyricsPanel track={lyricsTrack} transcriptTrack={setTrack} {absolutePosition} bottomInset={bottom} {onSeek} {loadLyrics} {findLyrics} {chooseLyrics} {saveLyrics} {exportLyrics} {translationLanguage} {changeTranslationLanguage} {syncLyrics} {syncScope} {translationEnabled} {translationCredentialPresent} {translateLyrics} /></article>{/if}
    </div>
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
    border-radius: 16px;
    overflow: hidden;
    box-shadow: 0 18px 60px #0003;
  }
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
  header div { display: grid; gap: 5px; min-width: 0; overflow-wrap: anywhere; }
  header small { font-size: 10px; letter-spacing: .14em; }
  .recording{width:100%;box-sizing:border-box;align-self:stretch;max-width:650px;margin:16px auto 0;position:relative;padding-right:55px}.recording h1{font-size:clamp(22px,3vw,36px);margin:0 0 10px;overflow-wrap:anywhere}.artist-link,.album-link{display:block;max-width:100%;border:0;background:transparent;color:inherit;text-align:left;padding:0;white-space:normal;overflow-wrap:anywhere;cursor:pointer;text-decoration:underline;text-underline-offset:.2em}.artist-link,.artist-caption{font-size:18px}.artist-caption{margin:0}.album-link,.album-caption{font-size:14px;color:var(--muted);margin:8px 0 0}.favorite{position:absolute;right:0;top:8px;background:transparent;border:0;color:var(--accent);font-size:30px}.cards{align-items:start;display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:18px;margin-top:24px}.right-cards{display:grid;grid-template-columns:minmax(0,1fr);align-content:start;gap:18px}article{background:var(--surface);border-radius:18px;padding:28px;min-width:0}.lyrics-card{grid-column:1/-1}h2{font-size:24px;margin:0 0 22px}p{line-height:1.6;color:var(--muted);overflow-wrap:anywhere}.credit-name{color:var(--text);margin:18px 0 2px}small{color:var(--muted)}.subtle{background:transparent;border:0;color:var(--muted);padding:0;font-size:13px;cursor:pointer}.card-heading{display:flex;flex-wrap:wrap;align-items:baseline;justify-content:space-between;gap:16px}.next-track{display:flex;align-items:center;gap:16px}.next-art{width:64px;height:64px;flex-shrink:0;border-radius:5px;overflow:hidden}.next-track strong{overflow-wrap:anywhere}.next-track p{margin:5px 0 0}button:hover:not(:disabled){text-decoration:underline}button:focus-visible{outline:2px solid var(--accent);outline-offset:5px}@media(max-width: PHONE_MAX_WIDTH){.content{width:calc(100% - 36px)}}@media(max-height:600px){.recording{margin-top:12px}.recording h1{font-size:18px;line-height:1.15;margin-bottom:6px}.artist-link,.artist-caption{font-size:15px}.album-link,.album-caption{font-size:12px;margin-top:5px}}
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
  .hero-art.both-art{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));width:min(100%,1200px,calc(2 * var(--cover-height) + 12px));aspect-ratio:auto;gap:12px;overflow:visible;box-shadow:none;border-radius:0}.hero-art.both-art > :global(*){width:100%;min-width:0;height:auto;aspect-ratio:1;justify-self:center;border-radius:12px;overflow:hidden;object-fit:cover}
  .artist-card :global(.artist-name){max-width:100%;white-space:normal;overflow-wrap:anywhere}
  .hero-art > img.detected-artwork{width:100%;height:100%;object-fit:cover}
  .hero-art.full-artwork > img.detected-artwork{object-fit:contain}
  .fullscreen-corner{position:fixed;z-index:2;top:0;right:0;padding:12px;display:flex;align-items:center;gap:.35rem}
  .true-fullscreen-button{display:grid;place-items:center;width:38px;height:38px;padding:0;opacity:0;transition:opacity .15s}
  .artwork-fit-button{opacity:0;transition:opacity .15s}
  .fullscreen-corner:hover button,.fullscreen-corner button:focus-visible{opacity:1}
  @media (hover:none){.true-fullscreen-button{opacity:1}}
</style>
