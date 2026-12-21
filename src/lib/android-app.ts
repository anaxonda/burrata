import { androidCall, localAndroidControls, checkAndroidResult, androidPort, type AndroidPort } from "./android-bridge";
/** True inside the Android app (the shell sets this flag and injects the `BurrataAndroid` bridge). */
export const inAndroidApp = (host: { __BURRATA_NATIVE_OUTPUT__?: boolean } = globalThis as never): boolean =>
  host.__BURRATA_NATIVE_OUTPUT__ === true;

export const remoteConnectAvailable = (b: AndroidPort | undefined = androidPort()): boolean => typeof b?.postMessage === "function";

export const scanAvailable = (b: AndroidPort | undefined = androidPort()): boolean => localAndroidControls() && typeof b?.postMessage === "function";

/** Scan a pairing QR code with the camera. Resolves with its text, or null when cancelled. */
export async function scanPairingQr(b: AndroidPort | undefined = androidPort(), timeoutMs = 120_000): Promise<string | null> {
  if (!scanAvailable(b)) throw new Error("Scanning is not available here");
  const result = await androidCall("scanQr", [], b, timeoutMs);
  checkAndroidResult(result);
  return result && typeof result === "object" && "text" in result && typeof result.text === "string"
    ? result.text || null : null;
}

/** What the user pasted: a `burrata://pair?...` link or an https address with `#pair=CODE`. */
export function parseRemoteLink(text: string): { address: string; code: string; fingerprint: string | null } | null {
  const value = text.trim();
  try {
    if (value.startsWith("burrata://")) {
      const url = new URL(value);
      const address = url.searchParams.getAll("address").find((a) => a.startsWith("https://"));
      const code = url.searchParams.get("code");
      if (!address || !code) return null;
      return { address: new URL(address).origin, code, fingerprint: url.searchParams.get("fp") };
    }
    const url = new URL(value);
    if (url.protocol !== "https:") return null;
    const code = /(?:^#|&)pair=([A-Za-z0-9-]+)/.exec(url.hash)?.[1];
    return code ? { address: url.origin, code, fingerprint: url.searchParams.get("fp") } : null;
  } catch {
    return null;
  }
}

/** Ask the shell to open another Burrata server (it pins the certificate, then pairs). Returns an error message or "". */
export async function connectRemote(link: string, b: AndroidPort | undefined = androidPort()): Promise<string> {
  if (!localAndroidControls() || !remoteConnectAvailable(b)) return "Connecting to another Burrata is not available here";
  if (!parseRemoteLink(link)) return "Paste the pairing link from the other Burrata (burrata://pair?... or https://...#pair=CODE)";
  const result = await androidCall("connectRemote", [link.trim()], b);
  return typeof result === "string" ? result : "Connecting to another Burrata is not available here";
}
