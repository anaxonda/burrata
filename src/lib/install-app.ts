/** "Install Burrata": add the web player to a phone's home screen. Shown only in a browser, never in the desktop or Android app. */

export type InstallHint =
  | { kind: "prompt" }
  | { kind: "ios" }
  | { kind: "none" };

/** The Chrome install event; not in the DOM typings. */
export interface InstallPromptEvent extends Event {
  prompt(): Promise<void>;
  userChoice: Promise<{ outcome: "accepted" | "dismissed" }>;
}

export interface InstallEnvironment {
  /** The page is served to a browser (HTTP transport), not inside a Burrata app. */
  browser: boolean;
  userAgent: string;
  maxTouchPoints: number;
  /** Already running as an installed app (display-mode: standalone, or iOS `navigator.standalone`). */
  standalone: boolean;
  /** Chrome offered an install prompt we are holding. */
  promptAvailable: boolean;
}

export const isIosDevice = (userAgent: string, maxTouchPoints: number): boolean =>
  /iPad|iPhone|iPod/.test(userAgent) || (/Macintosh/.test(userAgent) && maxTouchPoints > 1);

/** Safari only: Chrome, Firefox and Edge on iOS cannot add to the home screen the same way. */
export const isIosSafari = (userAgent: string, maxTouchPoints: number): boolean =>
  isIosDevice(userAgent, maxTouchPoints) && /Safari/.test(userAgent) && !/CriOS|FxiOS|EdgiOS|OPiOS/.test(userAgent);

export function installHint(env: InstallEnvironment): InstallHint {
  if (!env.browser || env.standalone) return { kind: "none" };
  if (env.promptAvailable) return { kind: "prompt" };
  if (isIosSafari(env.userAgent, env.maxTouchPoints)) return { kind: "ios" };
  return { kind: "none" };
}

export function isStandalone(win: Pick<Window, "matchMedia"> & { navigator: Navigator & { standalone?: boolean } } = window): boolean {
  return win.matchMedia?.("(display-mode: standalone)").matches === true || win.navigator.standalone === true;
}

/** Holds Chrome's install event until the person taps Install. */
export function createInstallPrompt(target: EventTarget = window) {
  let held: InstallPromptEvent | null = null;
  const listeners = new Set<() => void>();
  const notify = () => listeners.forEach((fn) => fn());
  target.addEventListener("beforeinstallprompt", (event) => {
    event.preventDefault();
    held = event as InstallPromptEvent;
    notify();
  });
  target.addEventListener("appinstalled", () => {
    held = null;
    notify();
  });
  return {
    available: () => held !== null,
    subscribe(fn: () => void) {
      listeners.add(fn);
      return () => listeners.delete(fn);
    },
    /** Show Chrome's install dialog. Returns whether the person accepted. */
    async install(): Promise<boolean> {
      const event = held;
      if (!event) return false;
      held = null;
      notify();
      await event.prompt();
      return (await event.userChoice).outcome === "accepted";
    },
  };
}

let shared: ReturnType<typeof createInstallPrompt> | null = null;
/** One listener for the page, started at boot: Chrome fires the event early, before Settings is open. */
export function sharedInstallPrompt() {
  return (shared ??= createInstallPrompt());
}
