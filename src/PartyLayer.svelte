<script lang="ts">
  /**
   * The party layer drawn over Now Playing: the join QR and link, a few "Up next" songs, the guest count, who paused. The song, artwork,
   * lyrics and visuals are Now Playing itself (its Display menu: host only). `standalone` (nothing playing yet) draws its own backdrop
   * with the big "Add the first song" QR. The layer polls the party while it is visible and closes itself when the party ends.
   */
  import { onDestroy } from "svelte";
  import { call, capabilities } from "./lib/api";
  import { inAndroidApp, remoteConnectAvailable } from "./lib/android-app";
  import { partyTool, skipText, trackLine, type PartyHostState } from "./lib/party";
  import { canControlParty, keepScreenAwake, partyIsEmpty, plainLink, screenLayout } from "./lib/party-screen";

  let { onclose, intervalMs = 2000, standalone = false, paused, onOpenDisplay }: {
    onclose: () => void; intervalMs?: number;
    /** No Now Playing behind the layer (nothing is playing): it draws its own backdrop. */
    standalone?: boolean; paused?: boolean;
    /** Host only: opens the Display menu (visuals). Guests never get the party screen. */
    onOpenDisplay?: (anchor: DOMRect) => void;
  } = $props();
  let party = $state<PartyHostState | null>(null);
  let error = $state("");
  let showQr = $state(true);
  let width = $state(typeof window === "undefined" ? 1920 : window.innerWidth);
  let height = $state(typeof window === "undefined" ? 1080 : window.innerHeight);
  const layout = $derived(screenLayout(width, height));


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
    const key = (event: KeyboardEvent) => { if (event.key === "Escape") { event.preventDefault(); onclose(); } };
    const resize = () => { width = window.innerWidth; height = window.innerHeight; };
    const fs = () => { if (browserFullscreen) fullscreen = document.fullscreenElement != null; };
    window.addEventListener("keydown", key, true);
    window.addEventListener("resize", resize);
    document.addEventListener("fullscreenchange", fs);
    const release = keepScreenAwake();
    return () => {
      stopTimers(); release();
      document.removeEventListener("visibilitychange", visibility);
      window.removeEventListener("keydown", key, true); window.removeEventListener("resize", resize);
      document.removeEventListener("fullscreenchange", fs);
    };
  });


  const playing = $derived(party?.nowPlaying ?? null);
  const queue = $derived(party?.queue ?? []);
  const empty = $derived(partyIsEmpty(playing, queue));
  const name = $derived(party?.partyName || party?.settings?.hostName || "");
  const link = $derived(plainLink(party?.link?.link));
  const upNext = $derived(queue.slice(0, layout === "wide" ? 4 : layout === "phone" ? 2 : 3));
  const skipVotes = $derived(party?.skip && party.skip.mode === "vote" && party.skip.votes > 0 ? skipText(party.skip) : "");
  const isPaused = $derived(paused ?? playing?.paused ?? false);
  const host = canControlParty(capabilities().guest);
</script>

<div class="pl" class:standalone data-layout={layout} data-phone-landscape={layout === "phone" && width > height} data-empty={empty} role="region" aria-label="Party screen" data-testid="party-layer">
  <header class="pl-top">
    <h3 class="pl-name" data-testid="kiosk-name">{name}</h3>
    {#if host && onOpenDisplay}<button type="button" class="pl-btn" data-testid="party-display" aria-haspopup="dialog" onclick={(event) => onOpenDisplay?.(event.currentTarget.getBoundingClientRect())}>Display</button>{/if}
    {#if canFullscreen}<button type="button" class="pl-btn" data-testid="kiosk-fullscreen" aria-pressed={fullscreen} disabled={fullscreenPending} onclick={() => void toggleFullscreen()}>{fullscreen ? "Exit full screen" : "Full screen"}</button>{/if}
    {#if party?.active}<button type="button" class="pl-btn" data-testid="kiosk-qr-toggle" aria-expanded={showQr} onclick={() => showQr = !showQr}>{showQr ? "Hide QR" : "Show QR"}</button>{/if}
    <button class="pl-btn pl-close" type="button" aria-label="Close party screen" onclick={onclose}>✕</button>
  </header>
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
      {#if isPaused && playing?.pausedBy}<p class="pl-paused" data-testid="kiosk-paused-by">Paused by {playing.pausedBy}</p>{/if}
      {#if upNext.length}
        <div class="pl-next" data-testid="kiosk-next">
          <h3>Up next</h3>
          <ol>
            {#each upNext as item (item.entryId)}
              <li><span class="pl-next-title">{trackLine(item.track)}</span>{#if item.addedBy} <small>added by {item.addedBy}</small>{/if}</li>
            {/each}
          </ol>
          {#if skipVotes}<p class="pl-votes" data-testid="kiosk-votes">{skipVotes}</p>{/if}
        </div>
      {/if}
      <aside class="pl-join" class:qr-hidden={!showQr} data-testid="kiosk-join">
        {#if showQr}<div class="pl-qr">{#if party.link?.qrSvg}{@html party.link.qrSvg}{/if}</div>{/if}
        <div class="pl-join-text">
          {#if showQr}
            <p class="pl-scan">Scan to add songs</p>
            <p class="pl-link" data-testid="kiosk-link">{link}</p>
          {/if}
          <p class="pl-guests" data-testid="kiosk-guests">{party.connected ?? 0} here</p>
        </div>
      </aside>
    {/if}
  {:else}
    <p class="pl-empty">{error || "No party is running."}</p>
  {/if}
</div>

<style>
  .pl { position: fixed; inset: 0; z-index: 75; pointer-events: none; color: #fff; box-sizing: border-box; padding: max(2.2vmin, env(safe-area-inset-top, 0px)) max(2.4vw, env(safe-area-inset-right, 0px)) max(2.2vmin, env(safe-area-inset-bottom, 0px)) max(2.4vw, env(safe-area-inset-left, 0px)); --accent: #f0abfc; text-shadow: 0 1px 10px rgba(0,0,0,.55); }
  .pl.standalone { pointer-events: auto; background: #0b0b10; }
  .pl > * { pointer-events: auto; }
  .pl-top { position: absolute; left: max(2.4vw, env(safe-area-inset-left, 0px)); top: max(1.6vmin, env(safe-area-inset-top, 0px)); right: 64px; width: auto; min-height: 0; padding: 0; display: flex; justify-content: flex-start; align-items: center; gap: .5rem; flex-wrap: wrap; pointer-events: none; }
  .pl-top > * { pointer-events: auto; }
  .pl-name { margin: 0 .4rem 0 0; font-size: clamp(1rem, 1.8vw, 2rem); font-weight: 600; opacity: .92; }
  .pl-btn { min-height: 40px; min-width: 40px; padding: 0 14px; border-radius: 999px; border: 1px solid rgba(255,255,255,.28); background: rgba(10,10,16,.55); color: #fff; font: inherit; font-size: 13px; cursor: pointer; text-shadow: none; backdrop-filter: blur(6px); }
  .pl-btn:hover { background: rgba(10,10,16,.75); }
  .pl-btn:focus-visible { outline: 2px solid #fff; outline-offset: 2px; }
  .pl-name { min-width: 0; }
  /* Phones are always full screen and the strip below has the QR: a single compact header row. */
  .pl[data-layout="phone"] .pl-top { right: max(2.4vw, env(safe-area-inset-right, 0px)); flex-wrap: nowrap; }
  .pl[data-layout="phone"] .pl-name { flex: 1 1 auto; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 1rem; }
  .pl[data-layout="phone"] [data-testid="kiosk-fullscreen"], .pl[data-layout="phone"] [data-testid="kiosk-qr-toggle"] { display: none; }
  /* Wide: Up next on the left, the join card on the right, both vertically centred beside the cover. */
  .pl-next { position: absolute; left: max(2.4vw, env(safe-area-inset-left, 0px)); top: 50%; transform: translateY(-50%); width: clamp(10rem, 20vw, 24rem); max-height: 60vh; overflow: hidden; }
  .pl-next h3 { margin: 0 0 .4em; font-size: clamp(.8rem, 1vw, 1.1rem); text-transform: uppercase; letter-spacing: .12em; opacity: .7; }
  .pl-next ol { margin: 0; padding: 0; list-style: none; font-size: clamp(.9rem, 1.3vw, 1.5rem); }
  .pl-next li { padding: .3em 0; opacity: .92; overflow-wrap: anywhere; }
  .pl-next small { display: block; color: var(--accent); font-size: .7em; }
  .pl-votes { margin: .6em 0 0; color: var(--accent); font-size: .9rem; }
  .pl-join { position: absolute; right: max(2.4vw, env(safe-area-inset-right, 0px)); top: 50%; transform: translateY(-50%); display: grid; justify-items: center; gap: .6rem; width: clamp(8rem, 13vw, 16rem); text-align: center; }
  .pl-qr { background: #fff; border-radius: 1.2vmin; overflow: hidden; width: 100%; aspect-ratio: 1; padding: 1vmin; box-sizing: border-box; box-shadow: 0 .8vmin 3vmin rgba(0,0,0,.45); }
  .pl-qr :global(svg) { width: 100%; height: 100%; display: block; }
  .pl-scan { margin: 0; font-weight: 600; font-size: clamp(.85rem, 1.1vw, 1.4rem); }
  .pl-link { margin: 0; opacity: .85; font-size: clamp(.72rem, .9vw, 1.1rem); overflow-wrap: anywhere; }
  .pl-guests { margin: 0; color: var(--accent); font-size: clamp(.8rem, 1vw, 1.2rem); }
  .pl-paused { position: absolute; top: max(1.6vmin, env(safe-area-inset-top, 0px)); left: 50%; transform: translateX(-50%); margin: 0; padding: .3rem .9rem; border-radius: 999px; background: rgba(10,10,16,.6); font-size: .95rem; pointer-events: none; }
  .pl-first { position: absolute; inset: 0; display: grid; justify-items: center; align-content: center; gap: 1.5vmin; text-align: center; }
  .pl-first h1 { font-size: clamp(2rem, 5vw, 6rem); margin: 0; }
  .pl-qr-big { width: min(50vh, 60vw); }
  .pl-first .pl-scan { font-size: clamp(1.2rem, 2.4vw, 3rem); }
  .pl-first .pl-link { font-size: clamp(1rem, 1.8vw, 2.4rem); }
  .pl-empty { position: absolute; inset: 0; display: grid; place-items: center; font-size: 2rem; margin: 0; }
  /* Narrow windows and phones: one compact strip under the name (QR left, link and guests right, Up next below it). */
  .pl[data-layout="stacked"] .pl-next, .pl[data-layout="phone"] .pl-next { top: auto; bottom: max(1.4vmin, env(safe-area-inset-bottom, 0px)); left: 50%; transform: translateX(-50%); width: min(92vw, 34rem); text-align: center; }
  .pl[data-layout="stacked"] .pl-next h3, .pl[data-layout="phone"] .pl-next h3 { display: none; }
  .pl[data-layout="phone"] .pl-next ol { font-size: .85rem; }
  .pl[data-layout="phone"] .pl-next li { padding: .1em 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .pl[data-layout="phone"] .pl-next small, .pl[data-layout="stacked"] .pl-next small { display: inline; margin-left: .4em; }
  .pl[data-layout="stacked"] .pl-join, .pl[data-layout="phone"] .pl-join { top: calc(max(1.6vmin, env(safe-area-inset-top, 0px)) + 52px); right: max(2.4vw, env(safe-area-inset-right, 0px)); transform: none; grid-template-columns: auto auto; width: auto; max-width: 70vw; text-align: left; align-items: center; gap: .6rem; padding: .4rem .6rem; border-radius: 1rem; background: rgba(10,10,16,.55); backdrop-filter: blur(8px); }
  .pl[data-layout="stacked"] .pl-join .pl-qr, .pl[data-layout="phone"] .pl-join .pl-qr { width: clamp(4.2rem, 16vw, 7rem); padding: 5px; }
  .pl[data-layout="phone"] .pl-scan { font-size: .8rem; } .pl[data-layout="phone"] .pl-link { font-size: .72rem; }
  /* Phone landscape: the cover is centred, so Up next takes the free left side and the name leaves room for the collapse chevron. */
  .pl[data-phone-landscape="true"] .pl-top { left: calc(52px + env(safe-area-inset-left, 0px)); }
  .pl[data-phone-landscape="true"] .pl-next { top: 50%; bottom: auto; left: max(2.4vw, env(safe-area-inset-left, 0px)); transform: translateY(-50%); width: min(30vw, 16rem); text-align: left; }
  .pl[data-phone-landscape="true"] .pl-next li { white-space: normal; }
  .pl[data-phone-landscape="true"] .pl-next small { display: block; margin-left: 0; }
  .pl .pl-join.qr-hidden { grid-template-columns: minmax(0, 1fr); }
  @media (prefers-reduced-motion: no-preference) { .pl-join, .pl-next { transition: opacity .3s; } }
</style>
