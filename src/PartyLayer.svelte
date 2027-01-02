<script lang="ts">
  import { dismissWhile } from "./lib/dismiss";
  /**
   * The party layer drawn over Now Playing: the join QR and link, a few "Up next" songs, the guest count, who paused. The song, artwork,
   * lyrics and visuals are Now Playing itself (its Display menu: host only). `standalone` (no Now Playing of the party's player on
   * this screen) draws its own backdrop with the party's current song, or the big "Add the first song" QR while there is none. The layer polls the party while it is visible and closes itself when the party ends.
   */
  import { onDestroy } from "svelte";
  import QueueRow from "./QueueRow.svelte";
  import { call, capabilities } from "./lib/api";
  import { partyArtworkSources } from "./lib/catalog-artwork";
  import { inAndroidApp, remoteConnectAvailable } from "./lib/android-app";
  import { partyTool, skipText, trackLine, type PartyHostState } from "./lib/party";
  import type { Track } from "./lib/types";
  import { canControlParty, keepScreenAwake, partyIsEmpty, plainLink, screenLayout } from "./lib/party-screen";

  let { onclose, intervalMs = 2000, standalone = false, paused, onOpenDisplay, onOpenSettings, onJump }: {
    /** Host only: opens Party settings (Devices & Sharing). */
    onOpenSettings?: () => void;
    onclose: () => void; intervalMs?: number;
    /** The party's song is not in a Now Playing behind the layer (nothing plays, or the host plays it elsewhere): the layer draws it. */
    standalone?: boolean; paused?: boolean;
    /** Host only: opens the Display menu (visuals). Guests never get the party screen. */
    onOpenDisplay?: (anchor: DOMRect) => void;
    /** Host only: jump playback to a queued entry (party entry ids are the playback queue's entry ids). */
    onJump?: (entryId: string) => void;
  } = $props();
  let party = $state<PartyHostState | null>(null);
  let error = $state("");
  let showQr = $state(true);
  let width = $state(typeof window === "undefined" ? 1920 : window.innerWidth);
  let height = $state(typeof window === "undefined" ? 1080 : window.innerHeight);
  const layout = $derived(screenLayout(width, height));
  const landscapePhone = $derived(layout === "phone" && width > height);
  /** Narrow portrait layouts keep Up next in a collapsible bottom sheet; wide and phone-landscape show it as a side list. */
  const sheet = $derived(layout !== "wide" && !landscapePhone);
  let nextOpen = $state(false);
  let joinOpen = $state(false);
  let menuOpen = $state(false);

  // The control row (Display, Full screen, Hide QR, close) is hidden until the pointer moves, a touch or a key arrives; it fades out again
  // after a few idle seconds (same rule as "Hide controls when idle"). Keyboard focus reveals it and keeps it while focus is inside.
  let controlsShown = $state(false);
  let topEl = $state<HTMLElement>();
  let hideTimer: ReturnType<typeof setTimeout> | null = null;
  const HIDE_AFTER_MS = 3000;
  function pokeControls() {
    controlsShown = true;
    if (hideTimer) clearTimeout(hideTimer);
    hideTimer = setTimeout(function idle() {
      hideTimer = null;
      if (menuOpen || (topEl && topEl.contains(document.activeElement))) { hideTimer = setTimeout(idle, HIDE_AFTER_MS); return; }
      controlsShown = false;
    }, HIDE_AFTER_MS);
  }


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
  function stopTimers(): void {
    if (refreshTimer) clearInterval(refreshTimer);
    refreshTimer = null;
  }
  function startTimers(): void {
    stopTimers();
    if (document.visibilityState === "hidden") return;
    refreshTimer = setInterval(() => void refresh(), intervalMs);
  }

  $effect(() => {
    const visibility = () => {
      if (document.visibilityState === "hidden") stopTimers();
      else { void refresh(); startTimers(); }
    };
    document.addEventListener("visibilitychange", visibility);
    if (document.visibilityState !== "hidden") { void refresh(); startTimers(); }
    // Capture phase + preventDefault: Escape closes the party screen first, not Now Playing underneath it.
    const key = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      // The topmost thing closes first: this layer's own menu, then any open dialog (Display, menus, sheets), then the party screen.
      if (menuOpen) { event.preventDefault(); menuOpen = false; return; }
      if (document.querySelector('dialog[open], .phone-sheet:not(dialog), .phone-actions:not(dialog)')) return;
      event.preventDefault(); onclose();
    };
    const resize = () => { width = window.innerWidth; height = window.innerHeight; };
    const fs = () => { if (browserFullscreen) fullscreen = document.fullscreenElement != null; };
    const poke = () => pokeControls();
    const pokes = ["pointermove", "pointerdown", "touchstart", "keydown", "focusin"] as const;
    for (const name of pokes) window.addEventListener(name, poke, { passive: true, capture: true });
    window.addEventListener("keydown", key, true);
    window.addEventListener("resize", resize);
    document.addEventListener("fullscreenchange", fs);
    const release = keepScreenAwake();
    return () => {
      stopTimers(); release();
      for (const name of pokes) window.removeEventListener(name, poke, true);
      if (hideTimer) clearTimeout(hideTimer);
      document.removeEventListener("visibilitychange", visibility);
      window.removeEventListener("keydown", key, true); window.removeEventListener("resize", resize);
      document.removeEventListener("fullscreenchange", fs);
    };
  });


  const playing = $derived(party?.nowPlaying ?? null);
  const queue = $derived(party?.queue ?? []);
  const empty = $derived(partyIsEmpty(playing, queue));
  // Only the song itself, so that a new reading of the same song does not load its artwork again.
  const songKey = $derived(playing ? JSON.stringify([playing.entryId, playing.track]) : "");
  const song = $derived(standalone && songKey ? (JSON.parse(songKey) as [string, Track])[1] : null);
  const name = $derived(party?.partyName || party?.settings?.hostName || "");
  const link = $derived(plainLink(party?.link?.link));
  const queueCount = $derived(party?.queueTotal ?? queue.length);
  const guestsText = $derived((party?.connected ?? 0) === 0 ? "No guests yet" : (party?.connected ?? 0) === 1 ? "1 guest" : `${party?.connected} guests`);
  const skipVotes = $derived(party?.skip && party.skip.mode === "vote" && party.skip.votes > 0 ? skipText(party.skip) : "");
  const isPaused = $derived(paused ?? playing?.paused ?? false);
  const host = canControlParty(capabilities().guest);
  const canJump = $derived(host && Boolean(onJump));
  function jump(entryId: string) { onJump?.(entryId); window.setTimeout(() => void refresh(), 400); }
</script>

<div class="pl" class:standalone class:withSheet={standalone && sheet && queue.length > 0} data-layout={layout} data-phone-landscape={layout === "phone" && width > height} data-empty={empty} role="region" aria-label="Party screen" data-testid="party-layer">
  <header class="pl-top" class:shown={controlsShown} bind:this={topEl}>
    {#if !playing || width > 390}
    <h3 class="pl-name" data-testid="kiosk-name">{name}{#if layout === "wide" && !showQr && party?.active}<span class="pl-guests-pin" data-testid="kiosk-guests-pin"> · {guestsText}</span>{/if}</h3>
    {/if}
    <div class="pl-controls" data-testid="party-controls" data-shown={controlsShown}>
      {#if layout === "phone"}
        <div class="pl-more" use:dismissWhile={{ open: menuOpen, onDismiss: () => { menuOpen = false; } }}>
          <button type="button" class="pl-btn" aria-label="More party screen options" aria-haspopup="menu" aria-expanded={menuOpen} data-testid="party-more" onclick={() => menuOpen = !menuOpen}>⋯</button>
          {#if menuOpen}
            <div class="pl-menu" role="menu">
              {#if host && onOpenDisplay}<button type="button" role="menuitem" data-testid="party-display" onclick={(event) => { menuOpen = false; onOpenDisplay?.(event.currentTarget.getBoundingClientRect()); }}>Display</button>{/if}
              {#if host && onOpenSettings}<button type="button" role="menuitem" data-testid="party-settings-menu" onclick={() => { menuOpen = false; onOpenSettings?.(); }}>Party settings</button>{/if}
              {#if canFullscreen}<button type="button" role="menuitem" data-testid="kiosk-fullscreen-menu" disabled={fullscreenPending} onclick={() => { menuOpen = false; void toggleFullscreen(); }}>{fullscreen ? "Exit full screen" : "Full screen"}</button>{/if}
              {#if party?.active}<button type="button" role="menuitem" data-testid="kiosk-qr-toggle-menu" onclick={() => { menuOpen = false; showQr = !showQr; }}>{showQr ? "Hide QR" : "Show QR"}</button>{/if}
            </div>
          {/if}
        </div>
      {:else}
        {#if host && onOpenDisplay}<button type="button" class="pl-btn" data-testid="party-display" aria-haspopup="dialog" onclick={(event) => onOpenDisplay?.(event.currentTarget.getBoundingClientRect())}>Display</button>{/if}
        {#if host && onOpenSettings}<button type="button" class="pl-btn" data-testid="party-settings" onclick={() => onOpenSettings?.()}>Party settings</button>{/if}
        {#if canFullscreen}<button type="button" class="pl-btn" data-testid="kiosk-fullscreen" aria-pressed={fullscreen} disabled={fullscreenPending} onclick={() => void toggleFullscreen()}>{fullscreen ? "Exit full screen" : "Full screen"}</button>{/if}
        {#if party?.active}<button type="button" class="pl-btn" data-testid="kiosk-qr-toggle" aria-expanded={showQr} onclick={() => showQr = !showQr}>{showQr ? "Hide QR" : "Show QR"}</button>{/if}
      {/if}
      <button class="pl-btn pl-close" type="button" aria-label="Close party screen" onclick={onclose}>✕</button>
    </div>
  </header>
  {#if error && party?.active}<p class="pl-stale" role="status" data-testid="kiosk-error">{error}{error.startsWith("Lost contact") ? " Showing the last known state." : ""}</p>{/if}
  {#if party?.active}
    {#if empty}
      <section class="pl-first" data-testid="kiosk-empty">
        <h1>Add the first song</h1>
        {#if showQr}
          <div class="pl-qr pl-qr-big">{#if party.link?.qrSvg}{@html party.link.qrSvg}{/if}</div>
          <p class="pl-scan">Scan to add songs</p>
          <p class="pl-link" data-testid="kiosk-link">{link}</p>
        {/if}
      </section>
    {:else}
      {#if song}
        <div class="pl-now" data-testid="party-now">
          <!-- Loaded when it is needed: the app start stays free of Now Playing. -->
          {#await import("./NowPlayingView.svelte") then { default: NowPlayingView }}
          <NowPlayingView embedded details={false} bottom={0} track={song} artworkTrack={song} title={song.title} artworkUrl={partyArtworkSources(song)[0] ?? null}
            ambientBackground={false} playing={!isPaused} playbackIdentity={playing?.entryId ?? ""} absolutePosition={playing?.position ?? 0} />
          {/await}
        </div>
      {/if}
      {#if isPaused && playing?.pausedBy}<p class="pl-paused" data-testid="kiosk-paused-by">Paused by {playing.pausedBy}</p>{/if}
      {#if queue.length}
        <div class="pl-next" class:sheet class:open={!sheet || nextOpen} data-testid="kiosk-next">
          {#if sheet}
            <button type="button" class="pl-next-head" aria-expanded={nextOpen} data-testid="kiosk-next-toggle" onclick={() => nextOpen = !nextOpen}>Up next · {queueCount}<span aria-hidden="true">{nextOpen ? "▾" : "▴"}</span></button>
          {:else}
            <h3>Up next · {queueCount}</h3>
          {/if}
          {#if !sheet || nextOpen}
            <ul class="pl-next-list" data-testid="kiosk-next-list">
              {#each queue as item (item.entryId)}
                <QueueRow track={item.track} addedBy={item.addedBy} selectTestId="kiosk-next-item" selectLabel={`Play ${trackLine(item.track)} now`} onSelect={canJump ? () => jump(item.entryId) : undefined} />
              {/each}
            </ul>
          {/if}
          {#if skipVotes}<p class="pl-votes" data-testid="kiosk-votes">{skipVotes}</p>{/if}
        </div>
      {/if}
      <aside class="pl-join" class:qr-hidden={!showQr} class:chip={layout !== "wide"} class:open={layout === "wide" || joinOpen} data-testid="kiosk-join">
        {#if layout !== "wide"}<button type="button" class="pl-chip" aria-expanded={joinOpen} data-testid="kiosk-join-toggle" onclick={() => joinOpen = !joinOpen}>Join · <span data-testid="kiosk-guests-chip">{guestsText}</span></button>{/if}
        {#if layout === "wide" || joinOpen}
          {#if showQr}<div class="pl-qr">{#if party.link?.qrSvg}{@html party.link.qrSvg}{/if}</div>{/if}
          <div class="pl-join-text">
            {#if showQr}
              <p class="pl-scan">Scan to add songs</p>
              <p class="pl-link" data-testid="kiosk-link">{link}</p>
            {/if}
            <p class="pl-guests" data-testid="kiosk-guests">{guestsText}</p>
          </div>
        {/if}
      </aside>
    {/if}
  {:else}
    <p class="pl-empty">{error || "No party is running."}</p>
  {/if}
</div>

<style>
  .pl { position: fixed; inset: 0; z-index: 75; pointer-events: none; color: #fff; box-sizing: border-box; padding: max(2.2vmin, var(--sai-top)) max(2.4vw, var(--sai-right)) max(2.2vmin, var(--sai-bottom)) max(2.4vw, var(--sai-left)); --accent: #f0abfc; text-shadow: 0 1px 10px rgba(0,0,0,.55); }
  .pl.standalone { pointer-events: auto; background: #0b0b10; }
  /* Light theme: Now Playing behind the layer is light, so text on it takes the theme ink; the dark pills keep white. */
  /* Over Now Playing, votes and guest counts take the theme's party colour. */
  :global(.app-shell) .pl:not(.standalone) { --accent: var(--party); }
  :global(.app-shell.light) .pl:not(.standalone) { color: var(--text); text-shadow: none; --accent: var(--party); }
  :global(.app-shell.light) .pl:not(.standalone) :is(.pl-stale, .pl-paused, .pl-join.chip, .pl-menu),
  :global(.app-shell.light) .pl:not(.standalone):is([data-layout="stacked"], [data-layout="phone"]) .pl-join { color: #fff; --accent: #f0abfc; }
  .pl > * { pointer-events: auto; }
  .pl-top { position: absolute; left: max(2.4vw, var(--sai-left)); top: max(1.6vmin, var(--sai-top)); right: max(2.4vw, var(--sai-right)); width: auto; min-height: 0; padding: 0; display: flex; justify-content: flex-start; align-items: center; gap: .5rem; flex-wrap: wrap; pointer-events: none; }
  .pl-top > * { pointer-events: auto; }
  .pl-name { margin: 0 .4rem 0 0; font-size: clamp(1rem, 1.8vw, 2rem); font-weight: 600; opacity: .92; }
  .pl-btn { min-height: 40px; min-width: 40px; padding: 0 14px; border-radius: var(--preset-corner, 999px); border: 1px solid rgba(255,255,255,.28); background: rgba(10,10,16,.55); color: #fff; font: inherit; font-size: 13px; cursor: pointer; text-shadow: none; backdrop-filter: blur(6px); }
  .pl-stale { position: absolute; left: 50%; top: max(56px, 8vmin); transform: translateX(-50%); margin: 0; padding: 6px 14px; border-radius: var(--preset-corner, 999px); background: rgba(120,20,20,.8); font-size: 13px; text-shadow: none; }
  .pl-btn:hover { background: rgba(10,10,16,.75); }
  .pl-btn:focus-visible { outline: 2px solid #fff; outline-offset: 2px; }
  .pl-name { min-width: 0; }
  /* Phones are always full screen and the strip below has the QR: a single compact header row. */
  .pl[data-layout="phone"] .pl-top { right: max(2.4vw, var(--sai-right)); flex-wrap: nowrap; }
  .pl[data-layout="phone"] .pl-name { flex: 1 1 auto; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 1rem; }
  .pl[data-layout="phone"] [data-testid="kiosk-fullscreen"], .pl[data-layout="phone"] [data-testid="kiosk-qr-toggle"] { display: none; }
  /* The party's song when no Now Playing is behind the layer: the free space between Up next and the join card (wide, phone
     landscape) or between the join chip and the Up next sheet (portrait). */
  /* z-index 0 keeps Now Playing's own layers inside, so the header, its menu, Join and Up next stay above it. */
  .pl-now { z-index: 0; --base: #0b0b10; --text: #fff; --muted: rgba(255,255,255,.72); position: absolute; display: flex; inset: calc(max(1.6vmin, var(--sai-top)) + 52px) calc(max(2.4vw, var(--sai-left), var(--sai-right)) + clamp(10rem, 20vw, 24rem) + 2vw) max(2.2vmin, var(--sai-bottom)); pointer-events: none; }
  .pl[data-layout="stacked"] .pl-now, .pl[data-layout="phone"] .pl-now { inset: calc(max(1.6vmin, var(--sai-top)) + 96px) max(2.4vw, var(--sai-right)) calc(52px + var(--sai-bottom)) max(2.4vw, var(--sai-left)); }
  .pl[data-phone-landscape="true"] .pl-now { inset: calc(max(1.6vmin, var(--sai-top)) + 44px) max(2.4vw, var(--sai-right)) max(8px, var(--sai-bottom)) calc(max(2.4vw, var(--sai-left)) + min(30vw, 16rem) + 12px); }
  /* Portrait: the cover is as high as it is wide, and the title follows right below it. */
  @media (orientation: portrait) and (min-height: 501px) {
    .pl-now :global(.now-playing-view) { justify-content: center; }
    .pl-now :global(.artwork-stage) { flex: 0 1 auto; aspect-ratio: 1; }
  }
  .pl-now :global(.recording h1) { display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2; line-clamp: 2; overflow: hidden; }
  .pl[data-layout="wide"] .pl-now :global(.recording h1) { font-size: clamp(1.5rem, 2.6vw, 3.5rem); }
  .pl[data-layout="wide"] .pl-now :global(:is(.artist-caption, .album-caption)) { font-size: clamp(1rem, 1.5vw, 2rem); }
  /* Wide: Up next on the left, the join card on the right, both vertically centred beside the cover. */
  .pl-next { position: absolute; left: max(2.4vw, var(--sai-left)); top: 50%; transform: translateY(-50%); width: clamp(10rem, 20vw, 24rem); max-height: 60vh; overflow: hidden; }
  .pl-next h3 { margin: 0 0 .4em; font-size: clamp(.8rem, 1vw, 1.1rem); text-transform: uppercase; letter-spacing: .12em; opacity: .7; }
  .pl-next ul { margin: 0; padding: 0; list-style: none; font-size: clamp(.9rem, 1.3vw, 1.5rem); --party: var(--accent); }
  .pl-next :global(.queue-row small) { font-size: .75em; }
  /* Nobody can hover a party screen for the rest of a cut line: rows wrap, except titles in the narrow wide-screen side column. */
  .pl-next :global(.queue-row .line) { white-space: normal; overflow-wrap: anywhere; -webkit-mask-image: none; mask-image: none; }
  .pl[data-layout="wide"] .pl-next :global(.queue-row strong.line) { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .pl-votes { margin: .6em 0 0; color: var(--accent); font-size: .9rem; }
  .pl-join { position: absolute; right: max(2.4vw, var(--sai-right)); top: 50%; transform: translateY(-50%); display: grid; justify-items: center; gap: .6rem; width: clamp(8rem, 13vw, 16rem); text-align: center; }
  .pl-qr { background: #fff; border-radius: var(--preset-corner, 1.2vmin); overflow: hidden; width: 100%; aspect-ratio: 1; padding: 1vmin; box-sizing: border-box; box-shadow: 0 .8vmin 3vmin rgba(0,0,0,.45); }
  .pl-qr :global(svg) { width: 100%; height: 100%; display: block; }
  .pl-scan { margin: 0; font-weight: 600; font-size: clamp(.85rem, 1.1vw, 1.4rem); }
  .pl-link { margin: 0; opacity: .85; font-size: clamp(.72rem, .9vw, 1.1rem); overflow-wrap: anywhere; }
  .pl-guests { margin: 0; color: var(--accent); font-size: clamp(.8rem, 1vw, 1.2rem); }
  .pl-paused { position: absolute; top: max(1.6vmin, var(--sai-top)); left: 50%; transform: translateX(-50%); margin: 0; padding: .3rem .9rem; border-radius: var(--preset-corner, 999px); background: rgba(10,10,16,.6); font-size: .95rem; pointer-events: none; }
  .pl-first { position: absolute; inset: 0; display: grid; justify-items: center; align-content: center; gap: 1.5vmin; text-align: center; }
  .pl-first h1 { font-size: clamp(2rem, 5vw, 6rem); margin: 0; }
  .pl-qr-big { width: min(50vh, 60vw); }
  .pl-first .pl-scan { font-size: clamp(1.2rem, 2.4vw, 3rem); }
  .pl-first .pl-link { font-size: clamp(1rem, 1.8vw, 2.4rem); }
  .pl-empty { position: absolute; inset: 0; display: grid; place-items: center; font-size: 2rem; margin: 0; }
  /* Narrow windows and phones: one compact strip under the name (QR left, link and guests right, Up next below it). */
  .pl[data-layout="stacked"] .pl-next, .pl[data-layout="phone"] .pl-next { top: auto; bottom: max(1.4vmin, var(--sai-bottom)); left: 50%; transform: translateX(-50%); width: min(92vw, 34rem); text-align: center; }
  .pl[data-layout="stacked"] .pl-next h3, .pl[data-layout="phone"] .pl-next h3 { display: none; }
  .pl[data-layout="stacked"] .pl-join, .pl[data-layout="phone"] .pl-join { top: calc(max(1.6vmin, var(--sai-top)) + 52px); right: max(2.4vw, var(--sai-right)); transform: none; grid-template-columns: auto auto; width: auto; max-width: 70vw; text-align: left; align-items: center; gap: .6rem; padding: .4rem .6rem; border-radius: var(--preset-corner, 1rem); background: rgba(10,10,16,.55); backdrop-filter: blur(8px); }
  .pl[data-layout="stacked"] .pl-join .pl-qr, .pl[data-layout="phone"] .pl-join .pl-qr { width: clamp(4.2rem, 16vw, 7rem); padding: 5px; }
  .pl[data-layout="phone"] .pl-scan { font-size: .8rem; } .pl[data-layout="phone"] .pl-link { font-size: .72rem; }
  /* Phone landscape: the cover is centred, so Up next takes the free left side and the name leaves room for the collapse chevron. */
  .pl[data-phone-landscape="true"] .pl-top { left: calc(52px + var(--sai-left)); }
  .pl[data-phone-landscape="true"] .pl-next { top: 50%; bottom: auto; left: max(2.4vw, var(--sai-left)); transform: translateY(-50%); width: min(30vw, 16rem); text-align: left; }
  /* A small phone on its side: the narrow column gives the cover art's room to the titles. */
  @media (max-width: 599px) { .pl[data-phone-landscape="true"] .pl-next :global(.queue-row :is(img, .art)) { display: none; } }
  .pl .pl-join.qr-hidden { grid-template-columns: minmax(0, 1fr); }
  /* Wide with the QR hidden: the guest count moves next to the party name instead of floating alone at the right edge. */
  .pl[data-layout="wide"] .pl-join.qr-hidden { display: none; }
  .pl-guests-pin { color: var(--accent); font-weight: 500; }
  /* The beat-grid title spans the whole width; keep it clear of the Up next column (and balanced on the right). */
  :global(.app-shell:has(.pl[data-phone-landscape="true"]) .g-title) { padding-inline: calc(max(2.4vw, var(--sai-left)) + min(30vw, 16rem) + 12px); }
  @media (prefers-reduced-motion: no-preference) { .pl-join, .pl-next { transition: opacity .3s; } }
  /* --- header: reserved row; controls hidden until activity --- */
  .pl-top { z-index: 1; pointer-events: none; flex-wrap: nowrap; justify-content: space-between; min-height: 44px; }
  .pl-top > * { pointer-events: none; }
  .pl-name { flex: 1 1 auto; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; user-select: none; }
  .pl-controls { display: flex; align-items: center; gap: .5rem; flex: 0 0 auto; margin-inline-start: auto; /* a phone hides the name */ opacity: 0; transition: opacity .25s ease; }
  .pl-top.shown .pl-controls, .pl-top:focus-within .pl-controls { opacity: 1; }
  .pl-top.shown .pl-controls > *, .pl-top:focus-within .pl-controls > * { pointer-events: auto; }
  .pl-more { position: relative; }
  .pl-menu { position: absolute; right: 0; top: calc(100% + 6px); min-width: 10rem; display: grid; padding: 4px; border-radius: var(--preset-corner, 12px); background: rgba(14,14,20,.94); border: 1px solid rgba(255,255,255,.18); text-shadow: none; z-index: 2; }
  .pl-menu button { min-height: 44px; padding: 0 14px; text-align: left; background: transparent; border: 0; color: #fff; font: inherit; font-size: 14px; border-radius: var(--preset-corner, 8px); cursor: pointer; }
  .pl-menu button:hover, .pl-menu button:focus-visible { background: rgba(255,255,255,.12); outline: none; }
  .pl[data-layout="phone"] .pl-top { right: max(2.4vw, var(--sai-right)); }
  .pl[data-layout="phone"] [data-testid="kiosk-fullscreen"], .pl[data-layout="phone"] [data-testid="kiosk-qr-toggle"] { display: none; }
  /* --- Up next: scrollable, clickable, thin overlay scrollbar --- */
  .pl-next { overflow: visible; max-height: none; display: flex; flex-direction: column; min-height: 0; }
  .pl-next-list { overflow-y: auto; max-height: 56vh; overscroll-behavior: contain; scrollbar-width: thin; scrollbar-color: rgba(255,255,255,.35) transparent; padding-right: 4px; }
  .pl-next-list::-webkit-scrollbar { width: 6px; } .pl-next-list::-webkit-scrollbar-thumb { background: rgba(255,255,255,.3); border-radius: var(--preset-corner, 3px); } .pl-next-list::-webkit-scrollbar-track { background: transparent; }
  .pl[data-layout="phone"] .pl-next ul { font-size: .85rem; }
  .pl-next-head { display: flex; align-items: center; justify-content: center; gap: .5rem; width: 100%; min-height: 44px; padding: 0 16px; border-radius: var(--preset-corner, 14px) var(--preset-corner, 14px) 0 0; border: 0; background: rgba(10,10,16,.72); backdrop-filter: blur(8px); color: #fff; font: inherit; font-weight: 600; text-shadow: none; cursor: pointer; }
  .pl-next.sheet { left: 0; right: 0; bottom: 0; top: auto; transform: none; width: auto; max-width: none; margin: 0 auto; text-align: left; }
  .pl[data-layout="stacked"] .pl-next.sheet, .pl[data-layout="phone"] .pl-next.sheet { left: 50%; transform: translateX(-50%); width: min(100vw, 34rem); bottom: 0; }
  /* The sheet's own height includes votes and, when expanded, the scrolling list. */
  .pl.withSheet { display: grid; grid-template-rows: minmax(0, 1fr) auto; padding: 0; }
  .pl.withSheet .pl-now { grid-row: 1 / 2; bottom: 8px; }
  .pl.withSheet:has(.pl-next.open) .pl-now :global(.artwork-stage) { min-height: 0; }
  .pl.withSheet .pl-next.sheet { position: relative; grid-row: 2; left: auto; transform: none; }
  .pl.withSheet .pl-next.sheet:not(.open) { padding-bottom: var(--sai-bottom); }
  .pl-next.sheet.open .pl-next-list { max-height: 42vh; background: rgba(10,10,16,.78); backdrop-filter: blur(8px); margin: 0; padding: 4px 8px calc(8px + var(--sai-bottom)); }
  .pl[data-layout="stacked"] .pl-next h3, .pl[data-layout="phone"] .pl-next h3 { display: block; }
  /* --- Join: a corner chip on narrow screens, expanding on tap; always below the header row --- */
  .pl-join.chip { top: calc(max(1.6vmin, var(--sai-top)) + 52px); right: max(2.4vw, var(--sai-right)); transform: none; display: grid; justify-items: end; gap: .5rem; width: auto; max-width: 80vw; padding: 0; color: inherit; /* not the ink of the app's own .chip */ }
  .pl-chip { min-height: 36px; padding: 0 12px; border-radius: var(--preset-corner, 999px); border: 1px solid rgba(255,255,255,.28); background: rgba(10,10,16,.6); color: #fff; font: inherit; font-size: 12.5px; text-shadow: none; backdrop-filter: blur(6px); cursor: pointer; }
  /* Over a light theme's paper the buttons are the theme's own, not dark glass. */
  :global(.app-shell.light) .pl:not(.standalone) :is(.pl-chip, .pl-btn) { background: var(--surface); color: var(--text); border-color: var(--line); backdrop-filter: none; }
  .pl-join.chip.open { grid-template-columns: auto; padding: 10px; border-radius: var(--preset-corner, 14px); background: rgba(10,10,16,.78); backdrop-filter: blur(8px); text-align: left; justify-items: stretch; }
  .pl-join.chip.open .pl-qr { width: clamp(6rem, 30vw, 9rem); justify-self: center; }
  .pl[data-phone-landscape="true"] .pl-next { top: 50%; bottom: auto; transform: translateY(-50%); }
  /* Over Now Playing the list ends above the waveform and the seek bar, and scrolls. */
  .pl[data-phone-landscape="true"]:not(.standalone) .pl-next { top: calc(max(1.6vmin, var(--sai-top)) + 52px); bottom: calc(128px + var(--sai-bottom)); transform: none; }
  .pl[data-phone-landscape="true"]:not(.standalone) .pl-next-list { min-height: 0; max-height: none; }

  /* Phone: the title keeps left of Now Playing's collapse handle (96 px wide), in two lines rather than under it. */
  .pl[data-layout="phone"]:not([data-phone-landscape="true"]) .pl-name { max-width: calc(50vw - 52px - max(2.4vw, var(--sai-left))); white-space: normal; display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2; line-clamp: 2; font-size: .9rem; line-height: 1.2; }
  /* The closed Join chip is the only shape: the strip's card behind it belongs to the open state. */
  .pl[data-layout] .pl-join.chip:not(.open) { padding: 0; border: 0; background: none; backdrop-filter: none; }
  :global(.app-shell.light) .pl:not(.standalone) .pl-next.sheet :is(.pl-next-head, .pl-next-list) { background: var(--surface); color: var(--text); border: 0 solid var(--line); border-width: 1px 1px 0; backdrop-filter: none; scrollbar-color: var(--line) transparent; }
  :global(.app-shell.light) .pl:not(.standalone) .pl-next.sheet .pl-next-list { border-top-width: 0; }
  /* Over Now Playing: its corner buttons repeat Display and Full screen here, and its content starts below the header row. */
  :global(.app-shell:has(.pl:not(.standalone)) .fullscreen-corner) { display: none; }
  :global(.app-shell.np-gridbar:not(.phone):not(.np-gvtop):has(.pl:not(.standalone))) { --npg-top: calc(max(1.6vmin, var(--sai-top)) + 52px); }
  :global(.app-shell.app-shell:not(.phone):not(.np-gridbar):has(.pl:not(.standalone)) .now-playing-view .artwork-stage) { padding-block-start: calc(max(1.6vmin, var(--sai-top)) + 52px); --cover-height: max(0px, calc(var(--stage-height) - max(1.6vmin, var(--sai-top)) - 52px - var(--cover-gutter))); }

  /* While the party screen is up: errors lie over the top of the cover (never over the header, the title, the join code or Up next), no
     other app notices, and no stray scrollbar on the view behind. */
  :global(.app-shell.app-shell.app-shell:has([data-testid="party-layer"]) .notification-stack) { position: fixed; z-index: 80; inset-block: calc(max(1.6vmin, var(--sai-top)) + 60px) auto; inset-inline: calc(max(2.4vw, var(--sai-left), var(--sai-right)) + clamp(10rem, 20vw, 24rem) + 2vw); width: auto; margin: 0 auto; max-width: 34rem; }
  :global(.app-shell.app-shell.app-shell:has([data-testid="party-layer"]:not([data-layout="wide"])) .notification-stack) { inset-block-start: calc(max(1.6vmin, var(--sai-top)) + 100px); inset-inline: 12px; }
  /* Phone landscape: cover and title share a row, so the error goes below the title. */
  :global(.app-shell.app-shell.app-shell:has(.pl[data-phone-landscape="true"]) .notification-stack) { inset-block: auto max(8px, var(--sai-bottom)); inset-inline: calc(max(2.4vw, var(--sai-left)) + min(30vw, 16rem) + 12px) max(2.4vw, var(--sai-right)); }
  :global(.app-shell:has([data-testid="party-layer"]) .notification-stack .banner.notice) { display: none; }
  /* With a song that plays elsewhere on the screen, a failure of this device's own player has no place there; it is back after leaving. */
  :global(.app-shell:has([data-testid="party-now"]) .notification-stack .player-error) { display: none; }
  :global(.app-shell:has([data-testid="party-layer"]) .now-playing-view) { scrollbar-width: none; }
  :global(.app-shell:has([data-testid="party-layer"]) .now-playing-view::-webkit-scrollbar) { display: none; }
</style>
