<script lang="ts">
  import { onDestroy, untrack } from "svelte";
  import { call, capabilities, playable } from "./lib/api";
  import { inAndroidApp, remoteConnectAvailable } from "./lib/android-app";
  import { partyTool, skipText, trackLine, type PartyHostState } from "./lib/party";
  import { activeSyncedLine, canControlParty, cleanSyncedLines, keepScreenAwake, partyIsEmpty, plainLink, progressFraction, remainingText, screenLayout, type SyncedLine } from "./lib/party-screen";

  /** `onplaypause`, `onnext` and `paused` come from the main player, so the app's own paused state stays right. */
  type CurrentArtwork = { entryId: string; trackId: string; url: string };
  let { onclose, intervalMs = 2000, onplaypause, onnext, paused, currentArtwork, onCurrentArtworkError }: {
    onclose: () => void;
    intervalMs?: number;
    onplaypause?: () => void;
    onnext?: () => void;
    paused?: boolean;
    currentArtwork?: CurrentArtwork;
    onCurrentArtworkError?: (url: string) => void;
  } = $props();
  let party = $state<PartyHostState | null>(null);
  let error = $state("");
  let showQr = $state(true);
  let width = $state(typeof window === "undefined" ? 1920 : window.innerWidth);
  let height = $state(typeof window === "undefined" ? 1080 : window.innerHeight);
  const layout = $derived(screenLayout(width, height));

  // Playback position: the last host reading, moved on locally between refreshes.
  let basePosition = $state(0);
  let baseAt = $state(Date.now());
  let clock = $state(Date.now());

  // The screen leaves when the party it was showing ends, on every host.
  let wasActive = false;
  let refreshing = false;
  let refreshAgain = false;
  async function refresh(): Promise<void> {
    if (refreshing) { refreshAgain = true; return; }
    refreshing = true;
    try {
      do {
        refreshAgain = false;
        try {
          party = await partyTool<PartyHostState>("get_party");
          if (party?.active) wasActive = true;
          else if (wasActive) { onclose(); return; }
          basePosition = party?.nowPlaying?.position ?? 0;
          baseAt = Date.now();
          error = "";
        } catch {
          error = "Lost contact with the party.";
        }
      } while (refreshAgain && document.visibilityState !== "hidden");
    } finally { refreshing = false; }
  }

  type AndroidFullscreen = {
    postMessage: (request: "enter" | "exit") => void;
    onmessage: ((event: MessageEvent<string>) => void) | null;
  };
  const localAndroid = inAndroidApp();
  const android = localAndroid || remoteConnectAvailable();
  const androidFullscreen = localAndroid && !capabilities().guest
    ? (globalThis as { BurrataPartyFullscreen?: AndroidFullscreen }).BurrataPartyFullscreen
    : undefined;
  const nativeFullscreen = !android && capabilities().tauri;
  const browserFullscreen = !android && !nativeFullscreen &&
    typeof document !== "undefined" && typeof document.documentElement?.requestFullscreen === "function";
  let fullscreen = $state(browserFullscreen && document.fullscreenElement != null);
  let fullscreenPending = $state(false);
  let ownsNativeFullscreen = false;
  let mounted = true;
  const canFullscreen = nativeFullscreen || typeof androidFullscreen?.postMessage === "function" || browserFullscreen;
  let androidFullscreenRequested = false;

  function releaseAndroidFullscreen() {
    if (!androidFullscreenRequested) return;
    androidFullscreenRequested = false;
    try { androidFullscreen?.postMessage("exit"); } catch { /* The Activity is closing. */ }
  }

  $effect(() => {
    if (!androidFullscreen) return;
    androidFullscreen.onmessage = ({ data }) => {
      if (data === "entered") fullscreen = true;
      else if (data === "exited") fullscreen = false;
      else if (data === "unavailable") {
        androidFullscreenRequested = false;
        error = "Could not change full-screen mode.";
      } else return;
      fullscreenPending = false;
    };
    window.addEventListener("pagehide", releaseAndroidFullscreen);
    return () => {
      releaseAndroidFullscreen();
      window.removeEventListener("pagehide", releaseAndroidFullscreen);
      androidFullscreen.onmessage = null;
    };
  });

  function releaseNativeFullscreen(): void {
    if (!ownsNativeFullscreen) return;
    ownsNativeFullscreen = false;
    void call("set_now_playing_fullscreen", { fullscreen: false }).catch(() => {});
  }

  onDestroy(() => {
    mounted = false;
    if (!fullscreenPending) releaseNativeFullscreen();
  });

  async function toggleFullscreen(): Promise<void> {
    if (fullscreenPending) return;
    if (androidFullscreen) {
      fullscreenPending = true;
      try {
        androidFullscreenRequested = !fullscreen;
        androidFullscreen.postMessage(fullscreen ? "exit" : "enter");
      } catch {
        androidFullscreenRequested = fullscreen;
        fullscreenPending = false;
        error = "Could not change full-screen mode.";
      }
      return;
    }
    if (browserFullscreen) {
      if (document.fullscreenElement) await document.exitFullscreen().catch(() => {});
      else await document.documentElement.requestFullscreen().catch(() => {});
      return;
    }
    if (!nativeFullscreen) return;
    fullscreenPending = true;
    try {
      const next = !fullscreen;
      // Match native Now Playing. WebKit's DOM fullscreen transition can abort the desktop process.
      const previous = await call<boolean>("set_now_playing_fullscreen", { fullscreen: next });
      ownsNativeFullscreen = next && !previous;
      fullscreen = next;
    } catch {
      error = "Could not change full-screen mode.";
    } finally {
      fullscreenPending = false;
      if (!mounted) releaseNativeFullscreen();
    }
  }

  let refreshTimer: ReturnType<typeof setInterval> | null = null;
  let clockTimer: ReturnType<typeof setInterval> | null = null;
  function stopTimers(): void {
    if (refreshTimer) clearInterval(refreshTimer);
    if (clockTimer) clearInterval(clockTimer);
    refreshTimer = clockTimer = null;
  }
  function startTimers(): void {
    stopTimers();
    if (document.visibilityState === "hidden") return;
    refreshTimer = setInterval(() => void refresh(), intervalMs);
    clockTimer = setInterval(() => (clock = Date.now()), 250);
  }

  $effect(() => {
    const visibility = () => {
      if (document.visibilityState === "hidden") stopTimers();
      else { clock = Date.now(); void refresh(); startTimers(); }
    };
    document.addEventListener("visibilitychange", visibility);
    if (document.visibilityState !== "hidden") { void refresh(); startTimers(); }
    const key = (event: KeyboardEvent) => event.key === "Escape" && onclose();
    const resize = () => { width = window.innerWidth; height = window.innerHeight; };
    const fs = () => { if (browserFullscreen) fullscreen = document.fullscreenElement != null; };
    window.addEventListener("keydown", key);
    window.addEventListener("resize", resize);
    document.addEventListener("fullscreenchange", fs);
    const release = keepScreenAwake();
    return () => {
      stopTimers(); release();
      document.removeEventListener("visibilitychange", visibility);
      window.removeEventListener("keydown", key); window.removeEventListener("resize", resize);
      document.removeEventListener("fullscreenchange", fs);
    };
  });

  const playing = $derived(party?.nowPlaying ?? null);
  let failedCurrentArtwork = $state<CurrentArtwork>();
  const ownerArtwork = $derived(!capabilities().guest &&
    playing && currentArtwork?.entryId === playing.entryId && currentArtwork.trackId === playing.track.id &&
    !(failedCurrentArtwork?.entryId === currentArtwork.entryId && failedCurrentArtwork.url === currentArtwork.url)
    ? currentArtwork : undefined);
  const artwork = $derived(ownerArtwork?.url ?? (playing?.track.artworkUrl ? playable(playing.track.artworkUrl) : undefined));
  function artworkFailed(url: string) {
    if (ownerArtwork?.url !== url) return;
    failedCurrentArtwork = ownerArtwork;
    onCurrentArtworkError?.(url);
  }
  const queue = $derived(party?.queue ?? []);
  const empty = $derived(partyIsEmpty(playing, queue));
  const duration = $derived(playing?.duration ?? playing?.track.durationSeconds);
  const position = $derived.by(() => {
    const moved = playing?.paused ? 0 : Math.max(0, (clock - baseAt) / 1000);
    const at = basePosition + moved;
    return duration ? Math.min(at, duration) : at;
  });
  const name = $derived(party?.partyName || party?.settings?.hostName || "");
  const link = $derived(plainLink(party?.link?.link));
  const upNext = $derived(queue.slice(0, layout === "wide" ? 5 : layout === "phone" ? 3 : 4));
  const skipVotes = $derived(party?.skip && party.skip.mode === "vote" && party.skip.votes > 0 ? skipText(party.skip) : "");

  // Synced lyrics for the current track, when there are any.
  let lyrics = $state<SyncedLine[]>([]);
  let lyricsOn = $state(typeof localStorage === "undefined" || localStorage.getItem("burrata.party.kiosk.lyrics") !== "off");
  function setLyrics(on: boolean): void {
    lyricsOn = on;
    try { localStorage.setItem("burrata.party.kiosk.lyrics", on ? "on" : "off"); } catch { /* Not saved. */ }
  }
  const lyricsTrackKey = $derived.by(() => {
    const track = playing?.track;
    return !track || layout === "phone" ? "" : JSON.stringify([
      track.provider, track.id, track.title, track.artist, track.album, track.durationSeconds,
    ]);
  });
  $effect(() => {
    lyrics = [];
    if (!lyricsTrackKey) return;
    // Party refreshes return new track objects even when the visible song is unchanged.
    const track = untrack(() => playing?.track);
    if (!track) return;
    let stale = false;
    void call<{ status?: string; lines?: unknown }>("get_current_track_lyrics", {
      visibleTrack: { provider: track.provider ?? "", trackId: track.id, localPath: null, trackName: track.title ?? "", artistName: track.artist ?? "", albumName: track.album ?? null, durationSeconds: track.durationSeconds ?? 0, playbackRange: null },
    }).then((result) => { if (!stale && result?.status === "synced") lyrics = cleanSyncedLines(result.lines); }).catch(() => {});
    return () => { stale = true; };
  });
  const hasLyrics = $derived(lyrics.length > 0 && layout !== "phone");
  const active = $derived(activeSyncedLine(lyrics, position));
  const showLyrics = $derived(hasLyrics && lyricsOn);

  // Host controls: hidden until a tap, then five seconds. Only the host's own screen has them.
  const canControl = canControlParty(capabilities().guest);
  let controlsUntil = $state(0);
  const controlsShown = $derived(canControl && controlsUntil > clock);
  function reveal(): void { if (canControl) { controlsUntil = Date.now() + 5000; clock = Date.now(); } }
  const isPaused = $derived(paused ?? playing?.paused ?? false);
  async function control(action: "toggle" | "next"): Promise<void> {
    reveal();
    try {
      if (action === "toggle" && onplaypause) onplaypause();
      else if (action === "next" && onnext) onnext();
      else await call("playback_command", { command: { action: action === "next" ? "next" : isPaused ? "resume" : "pause" } });
      setTimeout(() => void refresh(), 300);
    } catch { error = "That did not work."; }
  }
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
<div class="kiosk" data-layout={layout} data-phone-landscape={layout === "phone" && width > height} data-empty={empty} role="dialog" tabindex="-1" aria-modal="true" aria-label="Party display" data-testid="party-kiosk-view" onclick={reveal}>
  {#if artwork}<div class="kiosk-backdrop" data-testid="kiosk-backdrop" style:background-image={`url("${artwork}")`}></div>{/if}
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <header class="kiosk-top" onclick={(event) => event.stopPropagation()}>
    <h3 class="kiosk-name" data-testid="kiosk-name">{name}</h3>
    {#if hasLyrics}<button type="button" class="secondary" data-testid="kiosk-lyrics-toggle" aria-label="Lyrics" aria-pressed={lyricsOn} onclick={() => setLyrics(!lyricsOn)}>Lyrics {lyricsOn ? "on" : "off"}</button>{/if}
    {#if canFullscreen}<button type="button" class="secondary" data-testid="kiosk-fullscreen" aria-pressed={fullscreen} disabled={fullscreenPending} onclick={() => void toggleFullscreen()}>{fullscreen ? "Exit full screen" : "Full screen"}</button>{/if}
    {#if party?.active}<button type="button" class="secondary" data-testid="kiosk-qr-toggle" aria-expanded={showQr} onclick={() => showQr = !showQr}>{showQr ? "Hide QR" : "Show QR"}</button>{/if}
    <button class="icon-button" type="button" aria-label="Close" onclick={onclose}>✕</button>
  </header>
  {#if party?.active}
    {#if empty}
      <section class="kiosk-first" data-testid="kiosk-empty">
        <h1>Add the first song</h1>
        {#if showQr}
          <div class="kiosk-qr kiosk-qr-big">{#if party.link?.qrSvg}{@html party.link.qrSvg}{/if}</div>
          <p class="kiosk-scan">Scan to add songs</p>
          <p class="kiosk-link" data-testid="kiosk-link">{link}</p>
        {/if}
      </section>
    {:else}
      <section class="kiosk-now">
        {#if artwork}{@const url = artwork}{#key url}<img src={url} alt="" data-testid="kiosk-cover" onerror={() => artworkFailed(url)} />{/key}{:else}<div class="kiosk-cover-empty" aria-hidden="true">♪</div>{/if}
        <div class="kiosk-info">
          <h1 data-testid="kiosk-title">{playing?.track.title ?? "Nothing playing yet"}</h1>
          {#if playing}<h2>{playing.track.artist ?? ""}</h2>{/if}
          {#if playing?.addedBy}<p class="kiosk-by">added by {playing.addedBy}</p>{/if}
          {#if isPaused && playing?.pausedBy}<p class="kiosk-by" data-testid="kiosk-paused-by">Paused by {playing.pausedBy}</p>{/if}
          {#if playing}
            <div class="kiosk-progress" data-testid="kiosk-progress" role="progressbar" aria-valuemin="0" aria-valuemax="100" aria-valuenow={Math.round(progressFraction(position, duration) * 100)}><div style:width={`${progressFraction(position, duration) * 100}%`}></div></div>
            <p class="kiosk-time" data-testid="kiosk-remaining">{remainingText(position, duration)}</p>
          {/if}
          {#if skipVotes}<p class="kiosk-votes" data-testid="kiosk-votes">{skipVotes}</p>{/if}
        </div>
        {#if showLyrics}
          <div class="kiosk-lyrics" data-testid="kiosk-lyrics" aria-live="off">
            <p class="kiosk-lyric-dim">{active > 0 ? lyrics[active - 1]?.text : ""}</p>
            <p class="kiosk-lyric-now" data-testid="kiosk-lyric-now">{active >= 0 ? lyrics[active]?.text : "♪"}</p>
            <p class="kiosk-lyric-dim">{lyrics[active + 1]?.text ?? ""}</p>
          </div>
        {/if}
        {#if upNext.length}
          <div class="kiosk-next" data-testid="kiosk-next">
            <h3>Up next</h3>
            <ol>
              {#each upNext as item (item.entryId)}
                <li><span class="kiosk-next-title">{trackLine(item.track)}</span>{#if item.addedBy} <small>added by {item.addedBy}</small>{/if}</li>
              {/each}
            </ol>
          </div>
        {/if}
      </section>
      <aside class="kiosk-join" class:qr-hidden={!showQr} data-testid="kiosk-join">
        {#if showQr}<div class="kiosk-qr">{#if party.link?.qrSvg}{@html party.link.qrSvg}{/if}</div>{/if}
        <div class="kiosk-join-text">
          {#if showQr}
            <p class="kiosk-scan">Scan to add songs</p>
            <p class="kiosk-link" data-testid="kiosk-link">{link}</p>
          {/if}
          <p class="kiosk-guests" data-testid="kiosk-guests">{party.connected ?? 0} here</p>
        </div>
      </aside>
    {/if}
    {#if controlsShown}
      <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
      <div class="kiosk-controls" data-testid="kiosk-controls" onclick={(event) => event.stopPropagation()}>
        <button type="button" class="primary" data-testid="kiosk-playpause" onclick={() => void control("toggle")}>{isPaused ? "Play" : "Pause"}</button>
        <button type="button" class="secondary" data-testid="kiosk-skip" onclick={() => void control("next")}>Skip</button>
      </div>
    {/if}
  {:else}
    <p class="kiosk-empty">{error || "No party is running."}</p>
  {/if}
</div>

<style>
  .kiosk { position: fixed; inset: 0; z-index: 1100; box-sizing: border-box; display: grid; grid-template-columns: minmax(0, 1fr) auto; grid-template-rows: auto 1fr; gap: 2vmin 3vw; padding: max(3vmin, env(safe-area-inset-top, 0px)) max(3vw, env(safe-area-inset-right, 0px)) max(3vmin, env(safe-area-inset-bottom, 0px)) max(3vw, env(safe-area-inset-left, 0px)); background: #0b0b10; color: #fff; overflow: auto; isolation: isolate; }
  .kiosk-backdrop { position: fixed; inset: -10%; z-index: -1; background-size: cover; background-position: center; filter: blur(60px) saturate(1.4) brightness(0.45); transition: background-image 0.6s; }
  .kiosk-top { grid-column: 1 / -1; display: flex; align-items: center; gap: 0.6rem; }
  .kiosk-name { margin: 0 auto 0 0; font-size: clamp(1.1rem, 2.4vw, 2.6rem); font-weight: 600; opacity: 0.9; }
  .kiosk {
    --base: #0b0b10;
    --surface: #181820;
    --raised: #282832;
    --text: #fff;
    --accent: #f0abfc;
    --accent-ink: #25102a;
    --btn-height: 44px;
  }
  .kiosk button { min-width: var(--btn-height); min-height: var(--btn-height); }
  .kiosk-now { min-width: 0; display: grid; grid-template-columns: minmax(0, auto) minmax(0, 1fr); grid-template-areas: "cover info" "cover next" "lyrics lyrics"; grid-template-rows: auto auto auto; column-gap: 4vw; row-gap: 2vmin; align-content: center; align-items: center; }
  .kiosk-now img, .kiosk-cover-empty { grid-area: cover; width: min(50vh, 32vw); aspect-ratio: 1; object-fit: cover; border-radius: 1.5vmin; box-shadow: 0 2vmin 6vmin rgba(0, 0, 0, 0.6); }
  .kiosk-cover-empty { display: grid; place-items: center; background: rgba(255, 255, 255, 0.08); font-size: 10vmin; }
  .kiosk-info { grid-area: info; min-width: 0; }
  h1 { font-size: clamp(2rem, 4.6vw, 6rem); margin: 0; line-height: 1.1; overflow-wrap: anywhere; }
  h2 { font-size: clamp(1.2rem, 2.6vw, 3.2rem); margin: 0.2em 0; opacity: 0.8; font-weight: 400; }
  .kiosk-by { color: #f0abfc; font-size: clamp(1rem, 1.7vw, 2.2rem); margin: 0.3em 0; }
  .kiosk-progress { height: max(4px, 0.5vmin); background: rgba(255, 255, 255, 0.2); border-radius: 99px; margin-top: 2vmin; overflow: hidden; }
  .kiosk-progress div { height: 100%; background: #fff; }
  .kiosk-time { margin: 0.4em 0 0; font-variant-numeric: tabular-nums; opacity: 0.7; font-size: clamp(0.9rem, 1.4vw, 1.8rem); }
  .kiosk-votes { color: #f0abfc; font-size: clamp(0.9rem, 1.4vw, 1.8rem); margin: 0.4em 0 0; }
  .kiosk-lyrics { grid-area: lyrics; text-align: center; }
  .kiosk-lyrics p { margin: 0.2em 0; overflow-wrap: anywhere; }
  .kiosk-lyric-now { font-size: clamp(1.6rem, 3.2vw, 4.2rem); font-weight: 700; line-height: 1.15; }
  .kiosk-lyric-dim { font-size: clamp(1rem, 1.8vw, 2.2rem); opacity: 0.45; min-height: 1.2em; }
  .kiosk-next { grid-area: next; }
  .kiosk-next h3 { margin: 0 0 0.4em; font-size: clamp(0.9rem, 1.3vw, 1.6rem); text-transform: uppercase; letter-spacing: 0.1em; opacity: 0.6; }
  .kiosk-next ol { margin: 0; padding: 0; list-style: none; font-size: clamp(1rem, 1.7vw, 2.2rem); }
  .kiosk-next li { padding: 0.25em 0; opacity: 0.85; }
  .kiosk-next small { color: #f0abfc; font-size: 0.75em; margin-left: 0.5em; }
  .kiosk-join { align-self: end; display: grid; justify-items: center; gap: 0.6rem; width: clamp(8rem, 15vw, 20rem); text-align: center; }
  .kiosk-qr { background: #fff; border-radius: 1.2vmin; overflow: hidden; width: 100%; aspect-ratio: 1; padding: 1vmin; box-sizing: border-box; }
  .kiosk-qr :global(svg) { width: 100%; height: 100%; display: block; }
  .kiosk-scan { margin: 0; font-weight: 600; font-size: clamp(0.9rem, 1.3vw, 1.8rem); }
  .kiosk-link { margin: 0; opacity: 0.75; font-size: clamp(0.75rem, 1vw, 1.3rem); overflow-wrap: anywhere; }
  .kiosk-guests { margin: 0; color: #f0abfc; font-size: clamp(0.75rem, 1vw, 1.3rem); }
  .kiosk-first { grid-column: 1 / -1; display: grid; justify-items: center; align-content: center; gap: 1.5vmin; text-align: center; }
  .kiosk-first h1 { font-size: clamp(2rem, 5vw, 6rem); }
  .kiosk-qr-big { width: min(50vh, 60vw); }
  .kiosk-first .kiosk-scan { font-size: clamp(1.2rem, 2.4vw, 3rem); }
  .kiosk-first .kiosk-link { font-size: clamp(1rem, 1.8vw, 2.4rem); }
  .kiosk-controls { position: fixed; left: 50%; bottom: calc(env(safe-area-inset-bottom, 0px) + 3vmin); transform: translateX(-50%); display: flex; gap: 1rem; padding: 0.6rem; border-radius: 999px; background: rgba(0, 0, 0, 0.6); }
  .kiosk-controls button { min-width: 6rem; }
  .kiosk-empty { grid-column: 1 / -1; text-align: center; font-size: 2rem; }

  /* Tablet portrait: one column, cover on top, the join code at the bottom. */
  .kiosk[data-layout="stacked"] { grid-template-columns: minmax(0, 1fr); grid-template-rows: auto 1fr auto; }
  .kiosk[data-layout="stacked"] .kiosk-now { grid-template-columns: minmax(0, 1fr); grid-template-areas: "cover" "info" "lyrics" "next"; justify-items: center; text-align: center; row-gap: 2.5vh; }
  .kiosk[data-layout="stacked"] .kiosk-now img, .kiosk[data-layout="stacked"] .kiosk-cover-empty { width: min(70vw, 38vh); }
  .kiosk[data-layout="stacked"] .kiosk-next { justify-self: stretch; text-align: left; }
  .kiosk[data-layout="stacked"] h1 { font-size: clamp(2rem, 6vw, 4rem); }
  .kiosk[data-layout="stacked"] .kiosk-join { grid-template-columns: auto 1fr; width: min(90%, 36rem); justify-self: center; text-align: left; align-items: center; }
  .kiosk[data-layout="stacked"] .kiosk-join .kiosk-qr { width: clamp(7rem, 22vw, 12rem); }
  .kiosk[data-layout="stacked"] .kiosk-scan { font-size: clamp(1rem, 2.6vw, 1.6rem); }
  .kiosk[data-layout="stacked"] .kiosk-link { font-size: clamp(0.8rem, 2vw, 1.2rem); }

  /* Phone layouts let long titles and the bounded queue scroll with the QR. */
  .kiosk[data-layout="phone"] { grid-template-columns: minmax(0, 1fr); grid-template-rows: auto auto auto; align-content: start; gap: 1rem; }
  .kiosk[data-layout="phone"] .kiosk-now { grid-template-columns: minmax(0, 1fr); grid-template-areas: "cover" "info" "next"; justify-items: center; text-align: center; }
  .kiosk[data-layout="phone"] .kiosk-now img, .kiosk[data-layout="phone"] .kiosk-cover-empty { width: min(62vw, 34vh); }
  .kiosk[data-layout="phone"] h1 { font-size: clamp(1.4rem, 7vw, 2.4rem); }
  .kiosk[data-layout="phone"] h2 { font-size: clamp(1rem, 4.5vw, 1.5rem); }
  .kiosk[data-layout="phone"] .kiosk-join { grid-template-columns: auto 1fr; width: 100%; text-align: left; align-items: center; }
  .kiosk[data-layout="phone"] .kiosk-join .kiosk-qr { width: min(34vw, 9rem); }
  .kiosk[data-layout="phone"] .kiosk-scan { font-size: 1rem; }
  .kiosk[data-layout="phone"] .kiosk-link { font-size: 0.8rem; }
  .kiosk[data-layout="phone"] .kiosk-top { flex-wrap: wrap; }
  .kiosk[data-layout="phone"] .kiosk-name { min-width: 0; font-size: 1rem; overflow-wrap: anywhere; }
  .kiosk[data-layout="phone"] .kiosk-qr-big { width: min(60vw, 40vh); }

  .kiosk[data-layout="phone"] .kiosk-next { min-width: 0; justify-self: stretch; text-align: left; overflow-wrap: anywhere; }
  .kiosk[data-layout="phone"] .kiosk-next ol { font-size: 1rem; }
  .kiosk[data-phone-landscape="true"] .kiosk-now {
    grid-template-columns: minmax(0, auto) minmax(0, 1fr);
    grid-template-areas: "cover info" "next next";
    text-align: left;
    justify-items: stretch;
  }
  .kiosk[data-phone-landscape="true"] .kiosk-now img,
  .kiosk[data-phone-landscape="true"] .kiosk-cover-empty { width: min(28vw, 42vh); }
  .kiosk[data-phone-landscape="true"] .kiosk-join { width: min(100%, 24rem); }
  .kiosk[data-phone-landscape="true"] .kiosk-join .kiosk-qr { width: min(24vw, 7rem); }

  .kiosk .kiosk-join.qr-hidden { grid-template-columns: minmax(0, 1fr); }

  /* Wide: the join code sits in the bottom-right corner, over nothing important. */
  .kiosk[data-layout="wide"] { grid-template-columns: minmax(0, 1fr); overflow: hidden; }
  .kiosk[data-layout="wide"] .kiosk-now { padding-right: clamp(0rem, 14vw, 18rem); }
  .kiosk[data-layout="wide"] .kiosk-join { position: fixed; right: max(3vw, env(safe-area-inset-right, 0px)); bottom: max(3vmin, env(safe-area-inset-bottom, 0px)); width: clamp(7rem, 11vw, 14rem); }
  .kiosk[data-empty="true"] .kiosk-join { display: none; }
</style>
