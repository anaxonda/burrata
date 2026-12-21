/** Output route and microphone permission bridge of the Android app (`BurrataAndroid` is injected by the native shell only). */
import { androidCall, androidPort, type AndroidHost } from "./android-bridge";
type Host = AndroidHost & { __burrataMicResult?: (granted: boolean) => void };

export interface AndroidOutputRoute { key: string; label: string; kind: string; latencyMs: number }

/** The audio output the system routes to (speaker, wired, Bluetooth) with its reported delay; null outside the Android app. */
export async function androidOutputRoute(host: Host = window as unknown as Host): Promise<AndroidOutputRoute | null> {
  try {
    const raw = await androidCall("outputRoute", [], androidPort(host));
    if (typeof raw !== "string" || !raw) return null;
    const v = JSON.parse(raw);
    if (typeof v?.key !== "string" || !v.key) return null;
    return { key: v.key, label: String(v.label ?? "Audio output"), kind: String(v.kind ?? "other"), latencyMs: Math.max(0, Math.round(Number(v.latencyMs) || 0)) };
  } catch { return null; }
}

export function androidMicBridge(host: Host = window as unknown as Host): boolean {
  return androidPort(host) !== undefined;
}

/** True when the microphone may be used; asks the first time (only called when the person taps "Measure exactly"). */
export async function ensureAndroidMic(host: Host = window as unknown as Host, timeoutMs = 60_000): Promise<boolean> {
  const port = androidPort(host);
  if (!port || await androidCall("micAllowed", [], port) === true) return true;
  return new Promise((resolve) => {
    const timer = setTimeout(() => { host.__burrataMicResult = undefined; resolve(false); }, timeoutMs);
    host.__burrataMicResult = (granted: boolean) => { clearTimeout(timer); host.__burrataMicResult = undefined; resolve(granted === true); };
    void androidCall("requestMic", [], port).then((ok) => { if (!ok) host.__burrataMicResult?.(false); });
  });
}
