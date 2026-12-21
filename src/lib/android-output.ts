/** Output route and microphone permission bridge of the Android app (`BurrataAndroid` is injected by the native shell only). */
import { androidCall, localAndroidControls, androidPort, type AndroidHost } from "./android-bridge";
type Host = AndroidHost;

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
  return localAndroidControls() && androidPort(host) !== undefined;
}

/** True when the microphone may be used; asks the first time (only called when the person taps "Measure exactly"). */
export async function ensureAndroidMic(host: Host = window as unknown as Host, timeoutMs = 60_000): Promise<boolean> {
  const port = androidPort(host);
  if (!port) return true;
  if (!localAndroidControls()) return false;
  const allowed = await androidCall("micAllowed", [], port);
  if (allowed !== false) return allowed === true;
  return await androidCall("requestMic", [], port, timeoutMs) === true;
}
