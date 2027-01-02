/**
 * The desktop window has been without focus for a minute: decoration rests and the seek bar moves once a second.
 * A window on another workspace or behind others is not reported as hidden (Wayland), but it does lose focus. The focus
 * is the native window's; browsers and Android have none here and never become idle.
 */
export const IDLE_AFTER_MS = 60_000;
export const windowIdle = $state({ idle: false });

// What is watched without being touched (Now Playing with its lyrics and visuals) keeps everything moving.
let unused = false, holds = 0;
function apply() {
  const idle = unused && holds === 0;
  windowIdle.idle = idle;
  document.documentElement.classList.toggle("window-idle", idle);
}
/** Nothing rests while this is held; returns the release. */
export function keepAwake(): () => void {
  holds++;
  apply();
  let held = true;
  return () => { if (held) { held = false; holds--; apply(); } };
}

type FocusSource = (changed: (focused: boolean) => void) => Promise<() => void>;

function nativeFocus(): FocusSource | null {
  const window_ = (globalThis.window as unknown as { __TAURI__?: { window?: { getCurrentWindow?: () => {
    onFocusChanged: (handler: (event: { payload: boolean }) => void) => Promise<() => void>;
  } } } } | undefined)?.__TAURI__?.window?.getCurrentWindow?.();
  if (!window_ || /Android/.test(navigator.userAgent)) return null;
  return changed => window_.onFocusChanged(({ payload }) => changed(payload));
}

const WAKES = ["pointermove", "pointerdown", "keydown", "wheel"] as const;

export function watchWindowIdle(source: FocusSource | null = nativeFocus()): () => void {
  if (!source) return () => {};
  let focused = true, stopped = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let unlisten: (() => void) | undefined;
  const set = (value: boolean) => { unused = value; apply(); };
  // Awake now; without focus, idle again a minute from now.
  const wake = () => {
    clearTimeout(timer);
    set(false);
    if (!focused) timer = setTimeout(() => set(true), IDLE_AFTER_MS);
  };
  const used = () => { if (!focused) wake(); };
  for (const name of WAKES) window.addEventListener(name, used, { capture: true, passive: true });
  void source(value => { if (!stopped) { focused = value; wake(); } })
    .then(off => { if (stopped) off(); else unlisten = off; })
    .catch(() => {});
  return () => {
    stopped = true;
    for (const name of WAKES) window.removeEventListener(name, used, { capture: true });
    unlisten?.();
    clearTimeout(timer);
    set(false);
  };
}
