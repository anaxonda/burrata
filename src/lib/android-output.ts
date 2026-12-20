/** Output route and microphone permission bridge of the Android app (`BurrataAndroid` is injected by the native shell only). */
type Bridge = { outputRoute?: () => string; micAllowed?: () => boolean; requestMic?: () => void };
type Host = { BurrataAndroid?: Bridge; __burrataMicResult?: (granted: boolean) => void };

export interface AndroidOutputRoute { key: string; label: string; kind: string; latencyMs: number }

/** The audio output the system routes to (speaker, wired, Bluetooth) with its reported delay; null outside the Android app. */
export function androidOutputRoute(host: Host = window as unknown as Host): AndroidOutputRoute | null {
  try {
    const raw = host.BurrataAndroid?.outputRoute?.();
    if (!raw) return null;
    const v = JSON.parse(raw);
    if (typeof v?.key !== "string" || !v.key) return null;
    return { key: v.key, label: String(v.label ?? "Audio output"), kind: String(v.kind ?? "other"), latencyMs: Math.max(0, Math.round(Number(v.latencyMs) || 0)) };
  } catch { return null; }
}

export function androidMicBridge(host: Host = window as unknown as Host): boolean {
  return typeof host.BurrataAndroid?.requestMic === "function";
}

/** True when the microphone may be used; asks the first time (only called when the person taps "Measure exactly"). */
export function ensureAndroidMic(host: Host = window as unknown as Host, timeoutMs = 60_000): Promise<boolean> {
  return new Promise((resolve) => {
    const bridge = host.BurrataAndroid;
    if (!bridge?.requestMic) { resolve(true); return; }
    try { if (bridge.micAllowed?.()) { resolve(true); return; } } catch { /* ask */ }
    const timer = setTimeout(() => { host.__burrataMicResult = undefined; resolve(false); }, timeoutMs);
    host.__burrataMicResult = (granted: boolean) => { clearTimeout(timer); host.__burrataMicResult = undefined; resolve(granted === true); };
    try { bridge.requestMic(); } catch { clearTimeout(timer); host.__burrataMicResult = undefined; resolve(false); }
  });
}
