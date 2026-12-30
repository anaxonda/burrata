import { useGuestManifest } from "./lib/install-app";
import { keepDocumentAtTop } from "./lib/viewport-reset";
import { installPageScroll } from "./lib/page-scroll";
import { inAndroidApp } from "./lib/android-app";
import { mount } from "svelte";
import { call, capabilities, desktop } from "./lib/api";

const tauriApp = () => capabilities().tauri;
import { fetchSession, HttpTransport, SHARING_CLOSED, SHARING_CLOSED_TEXT, SHARING_RETRY_MS } from "./lib/http-transport";
import { partyCodeFromHash } from "./lib/party";
import { webDevice } from "./lib/web-device.svelte";
import type { RemoteStatus } from "./lib/remote-server";
import { setLyricsHost } from "./lib/lyrics-lookup.svelte";
import { setTransport } from "./lib/transport";
import { beginBackupStartupReads } from "./lib/backup-startup-reads";
import { followSystemPageTone, resetPageTone } from "./lib/page-tone";
import { installNativeDropdowns } from "./lib/native-dropdown";
import { startupMark, timeStartupStep } from "./lib/startup-timing";
import { animationPrefs } from "./lib/animation-prefs.svelte"; // marks the page before anything is drawn
import "./lib/old-safari";
import "./lib/restore-focus"; // tracks pointer or keyboard from the first input (focus rings)
import "./style.css";
import "./desktop-layout.css";
import "./player.css";
import "./dropdown.css";
import "./phone-layout.css";
import "./np-layout.css";
import "./page-scroll.css";
import "./animations-off.css";
startupMark("main.start");
const target = document.getElementById("app")!;

function resetBurrataStorage(storage: Storage) {
  for (const key of Object.keys(storage)) {
    if (/^burrata[.:-]/.test(key)) storage.removeItem(key);
  }
}

const PAIRED_HINT_KEY = "burrata.web.paired";
let appModule: Promise<typeof import("./App.svelte")> | undefined;
/** One shared import of the app shell, so an early prefetch and the real start use the same request. */
const loadApp = () => (appModule ??= import("./App.svelte"));

/** The browser player, needed only by the full app: pairing and party pages never load it. */
let playerModule: Promise<typeof import("./lib/web-player")> | undefined;
const loadPlayer = () => (playerModule ??= import("./lib/web-player"));

/** A web browser on a phone scrolls the page itself; the desktop and Android apps never do. */
const startPageScroll = () => { if (!tauriApp() && !inAndroidApp()) installPageScroll(); };

/** Browser mode: HTTP transport, pairing screen until the cookie session exists. */
async function startWeb(): Promise<boolean> {
  // A tab can outlive a deployment. Retry missing chunks once per tab,
  // without interrupting playback or a speaker transfer.
  let stopWaiting: (() => void) | undefined;
  function recoverAssets(event?: Event) {
    if (!navigator.onLine || document.querySelector("[data-party-speaker]") || webDevice.partyView?.speakerAvailable) return;
    try {
      const key = "burrata.assetReload";
      if (sessionStorage.getItem(key)) return;
      const backend = webDevice.active?.player?.backend;
      // A failed track can still advance automatically to a playable successor.
      if (backend && !["idle", "ended", "paused"].includes(backend.snapshot().status)) {
        // Leave the failed import to the normal retry UI until local playback stops.
        stopWaiting ??= backend.on("native-playback-state", () => recoverAssets());
        return;
      }
      stopWaiting?.();
      stopWaiting = undefined;
      sessionStorage.setItem(key, "1");
      event?.preventDefault();
      location.reload();
    } catch { /* With no loop guard, leave the normal retry UI in charge. */ }
  }
  window.addEventListener("vite:preloadError", recoverAssets);
  const http = new HttpTransport({
    onUnauthorized: () => {
      if (webDevice.party) {
        // Re-enter through pairing so public status distinguishes removal from end.
        history.replaceState(null, "", location.pathname + location.search);
        location.reload();
        return;
      }
      // Say why the entry form came back (an expired or revoked guest) instead of reloading silently.
      try { if (sessionStorage.getItem("burrata.guest.active") === "1") sessionStorage.setItem("burrata.guest.endedReason", "Your guest access has ended."); } catch { /* storage unavailable */ }
      location.reload();
    },
    onSharingClosed: () => { window.dispatchEvent(new Event("burrata:guest-sharing-closed")); },
    confirmDeletion: request => import("./lib/confirm-deletion").then(module => module.confirmDeletion(request)),
    onVersion: (check) => {
      if (check.level === "error") {
        // The server and this page cannot work together: say so instead of failing call by call.
        resetPageTone();
        target.replaceChildren(Object.assign(document.createElement("p"), { textContent: check.message, role: "alert" }));
      } else {
        console.warn(check.message);
        window.dispatchEvent(new CustomEvent("burrata:version-warning", { detail: check.message }));
      }
    },
  });
  setTransport(http);
  // A browser that was paired before will almost surely open the app: fetch its code while the session check runs.
  try { if (localStorage.getItem(PAIRED_HINT_KEY) === "1") { void loadApp().catch(() => {}); } } catch { /* no storage */ }
  let session;
  try {
    session = await fetchSession();
  } catch (failure) {
    if ((failure as { code?: string } | null)?.code === SHARING_CLOSED) {
      resetPageTone();
      // The guest's access still stands: wait here and open the page once the host shares again.
      target.replaceChildren(Object.assign(document.createElement("p"), { textContent: SHARING_CLOSED_TEXT, role: "status", style: "padding: 16px" }));
      const again = () => void fetchSession().then(() => location.reload(), (next) => { if ((next as { code?: string } | null)?.code === SHARING_CLOSED) setTimeout(again, SHARING_RETRY_MS); else location.reload(); });
      setTimeout(again, SHARING_RETRY_MS);
      return false;
    }
    const message = document.createElement("p");
    message.setAttribute("role", "alert");
    resetPageTone();
    message.textContent = "Could not check your browser session.";
    const retry = document.createElement("button");
    retry.textContent = "Retry";
    retry.onclick = () => location.reload();
    target.replaceChildren(message, retry);
    return false;
  }
  if (!session || partyCodeFromHash(location.hash) || (location.hash === "#guest" && session.role === "owner")) {
    const { default: PairBrowser } = await import("./PairBrowser.svelte");
    followSystemPageTone();
    mount(PairBrowser, {
      target,
      props: { existingSession: session, onPaired: () => location.reload() },
    });
    return false;
  }
  if (session.party) {
    useGuestManifest();
    webDevice.attachParty(http, session.hostId ?? location.origin);
    return true;
  }
  http.setGuest(session.role === "guest");
  if (session.role === "guest") useGuestManifest();
  try { if (session.role === "guest") sessionStorage.setItem("burrata.guest.active", "1"); } catch { /* storage unavailable */ }
  http.setEmbedded(session.embedded === true);
  http.saveWindowPort = session.saveWindowPort ?? null;
  try { localStorage.setItem(PAIRED_HINT_KEY, "1"); } catch { /* storage unavailable: no prefetch next time */ }
  const owner = session.role === "owner";
  const playerReady = loadPlayer();
  // Independent startup reads run side by side: every sequential hop costs a full round trip on a slow link.
  const learnTools = owner
    ? http.callTool<{
        tools?: { name: string }[];
        features?: { playbackEngine?: boolean };
      }>("get_capabilities").then((caps) => {
        // Learn which tools this token may call, so the page never makes a call the server will refuse.
        const playbackEngine = caps?.features?.playbackEngine;
        if (typeof playbackEngine === "boolean") http.setHostPlaybackEngine(playbackEngine);
        if (Array.isArray(caps?.tools) && caps.tools.length) http.setVisibleTools(caps.tools.map((tool) => tool.name));
      }, () => { /* keep every control; the server still enforces */ })
    : Promise.resolve();
  if (owner) {
    // A browser paired by an older version has a name like "Linux armv81 f9fa94": rename it once, itself.
    // Not needed to show the page, so it never delays startup.
    void http.callTool<{ kind?: string; name?: string }>("get_my_permissions").then(async (me) => {
      if (me?.kind === "device" && me.name) {
        const { renameOldBrowser } = await import("./lib/device-name");
        await renameOldBrowser((name) => http.callTool("rename_this_device", { name }), me.name, navigator.userAgent, navigator.platform);
      }
    }).catch(() => { /* an older server has no such tool: the name stays */ });
  }
  // Audio plays in this browser; the queue is synced to the daemon (owner) or kept here (guest).
  const [player] = await Promise.all([playerReady.then(({ installWebPlayer }) => installWebPlayer(http, { guest: session.role === "guest", hostId: session.hostId, onSaveError: (message) => { webDevice.error = message; } })), learnTools]);
  webDevice.attach(player, http, session.role === "guest");
  if ((globalThis as { __BURRATA_NATIVE_OUTPUT__?: boolean }).__BURRATA_NATIVE_OUTPUT__ === true) {
    const { installAndroidShare } = await import("./lib/android-share");
    installAndroidShare();
  }
  return true;
}

/**
 * Desktop remote mode: when the user chose "Use this server" in Settings the
 * UI runs against the paired daemon (see `lib/remote-server.ts`). Local mode
 * is untouched. "blocked" means the server could not be reached and a
 * recovery screen is showing.
 */
async function startRemote(): Promise<"local" | "remote" | "blocked"> {
  const tauri = window.__TAURI__;
  if (!tauri) return "local";
  let status: RemoteStatus | null = null;
  try {
    status = await call<RemoteStatus>("remote_status");
  } catch {
    return "local";
  }
  if (!status?.enabled) return "local";
  const bridge = {
    invoke: <T>(command: string, args?: Record<string, unknown>) => tauri.core.invoke<T>(command, args),
    listen: <T>(event: string, handler: (event: { payload: T }) => void) => tauri.event.listen<T>(event, handler),
  };
  try {
    const { startRemoteDesktop } = await import("./lib/remote-server");
    const remote = await startRemoteDesktop(bridge, () => {
      void bridge.invoke("remote_set_enabled", { enabled: false }).finally(() => location.reload());
    });
    webDevice.attach(remote.player, remote.http, false);
    setLyricsHost(`remote ${status.fingerprint ?? status.address ?? status.deviceId ?? ""}`);
    return "remote";
  } catch (failure) {
    const { default: RemoteUnavailable } = await import("./RemoteUnavailable.svelte");
    resetPageTone();
    mount(RemoteUnavailable, {
      target,
      props: { message: typeof failure === "string" ? failure : failure instanceof Error ? failure.message : "The server did not answer." },
    });
    return "blocked";
  }
}

async function start() {
  if (tauriApp()) {
    if ((await startRemote()) === "blocked") return;
  } else if (!(await startWeb())) return;
  let startupWarning = "";
  const desktopStartup = tauriApp();
  if (desktopStartup) {
    try {
      const status = await timeStartupStep("factoryReset", () => call<{ resetId: string | null; warning: string | null }>("get_factory_reset_status"));
      startupWarning = status.warning ?? "";
      if (status.resetId) {
        resetBurrataStorage(localStorage);
        resetBurrataStorage(sessionStorage);
        animationPrefs.reload();
        await call("ack_factory_reset", { resetId: status.resetId });
      }
    } catch {
      const message = document.createElement("p");
      message.setAttribute("role", "alert");
      resetPageTone();
      message.textContent = "Could not verify Burrata’s startup state. Restart Burrata to retry.";
      target.replaceChildren(message);
      return;
    }
  }
  // Dispatch the small native reads before loading and mounting the full UI.
  // Slow restore reads still use the in-app recovery UI.
  const startupBackupReads = desktopStartup ? beginBackupStartupReads(call) : undefined;
  const { default: App } = await loadApp();
  if (startupBackupReads) {
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      await Promise.race([startupBackupReads.settled, new Promise<void>(resolve => { timer = setTimeout(resolve, 35); })]);
    } finally {
      clearTimeout(timer);
    }
  }
  installNativeDropdowns(document.body);
  startPageScroll();
  keepDocumentAtTop();
  startupMark("app.mount.begin");
  mount(App, { target, props: { startupWarning, startupBackupReads } });
  startupMark("app.mount.end");
}

function showStartupFailure(): void {
  // A failed lazy import or mount can leave the initially empty web root
  // blank. Never replace a root that already contains a running UI.
  if (target.childElementCount) return;
  resetPageTone();
  const message = document.createElement("p");
  message.textContent = "Burrata could not finish opening. Please retry.";
  const retry = document.createElement("button");
  retry.type = "button";
  retry.textContent = "Retry";
  retry.onclick = () => location.reload();
  const failure = document.createElement("section");
  failure.setAttribute("role", "alert");
  failure.setAttribute("data-testid", "startup-failure");
  failure.append(message, retry);
  target.replaceChildren(failure);
}

void start().catch(() => showStartupFailure());
