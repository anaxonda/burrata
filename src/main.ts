import { mount } from "svelte";
import { call, capabilities, desktop } from "./lib/api";

const tauriApp = () => capabilities().tauri;
import { fetchSession, HttpTransport } from "./lib/http-transport";
import { installWebPlayer } from "./lib/web-player";
import { setTransport } from "./lib/transport";
import { beginBackupStartupReads } from "./lib/backup-startup-reads";
import { installNativeDropdowns } from "./lib/native-dropdown";
import { startupMark, timeStartupStep } from "./lib/startup-timing";
import "./style.css";
import "./desktop-layout.css";
import "./player.css";
import "./dropdown.css";
startupMark("main.start");
const target = document.getElementById("app")!;

function resetBurrataStorage(storage: Storage) {
  for (const key of Object.keys(storage)) {
    if (/^burrata[.:-]/.test(key)) storage.removeItem(key);
  }
}

/** Browser mode: HTTP transport, pairing screen until the cookie session exists. */
async function startWeb(): Promise<boolean> {
  const http = new HttpTransport({ onUnauthorized: () => location.reload() });
  setTransport(http);
  const session = await fetchSession().catch(() => null);
  if (session) {
    http.setGuest(session.role === "guest");
    // Audio plays in this browser; the queue is synced to the daemon (owner) or kept here (guest).
    const player = await installWebPlayer(http, { guest: session.role === "guest" });
    const { default: WebPlayerExtras } = await import("./WebPlayerExtras.svelte");
    const extras = document.createElement("div");
    document.body.append(extras);
    mount(WebPlayerExtras, { target: extras, props: { player, http, guest: session.role === "guest" } });
    return true;
  }
  const { default: PairBrowser } = await import("./PairBrowser.svelte");
  mount(PairBrowser, {
    target,
    props: { onPaired: () => location.reload() },
  });
  return false;
}

async function start() {
  if (!tauriApp() && !(await startWeb())) return;
  let startupWarning = "";
  const desktopStartup = tauriApp();
  if (desktopStartup) {
    try {
      const status = await timeStartupStep("factoryReset", () => call<{ resetId: string | null; warning: string | null }>("get_factory_reset_status"));
      startupWarning = status.warning ?? "";
      if (status.resetId) {
        resetBurrataStorage(localStorage);
        resetBurrataStorage(sessionStorage);
        await call("ack_factory_reset", { resetId: status.resetId });
      }
    } catch {
      const message = document.createElement("p");
      message.setAttribute("role", "alert");
      message.textContent = "Could not verify Burrata’s startup state. Restart Burrata to retry.";
      target.replaceChildren(message);
      return;
    }
  }
  // Dispatch the small native reads before loading and mounting the full UI.
  // Slow restore reads still use the in-app recovery UI.
  const startupBackupReads = desktopStartup ? beginBackupStartupReads(call) : undefined;
  const { default: App } = await import("./App.svelte");
  if (startupBackupReads) {
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      await Promise.race([startupBackupReads.settled, new Promise<void>(resolve => { timer = setTimeout(resolve, 35); })]);
    } finally {
      clearTimeout(timer);
    }
  }
  installNativeDropdowns(document.body);
  startupMark("app.mount.begin");
  mount(App, { target, props: { startupWarning, startupBackupReads } });
  startupMark("app.mount.end");
}

void start();
