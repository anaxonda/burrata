/** True inside the Android app (the shell sets this flag and injects the `BurrataAndroid` bridge). */
export const inAndroidApp = (host: { __BURRATA_NATIVE_OUTPUT__?: boolean } = globalThis as never): boolean =>
  host.__BURRATA_NATIVE_OUTPUT__ === true;

type RemoteBridge = {
  connectRemote?: (link: string) => string;
  /** Open the camera scanner; the text of the QR code arrives through `window.__burrataQrScanned`. */
  scanQr?: () => void;
  remoteInfo?: () => string;
  forgetRemote?: () => void;
};
const bridge = (): RemoteBridge | undefined => (globalThis as { BurrataAndroid?: RemoteBridge }).BurrataAndroid;

export const remoteConnectAvailable = (b: RemoteBridge | undefined = bridge()): boolean => typeof b?.connectRemote === "function";

type Callbacks = {
  __burrataQrScanned?: (result: { text?: string; error?: string }) => void;
};
const host = (): Callbacks => globalThis as unknown as Callbacks;

export const scanAvailable = (b: RemoteBridge | undefined = bridge()): boolean => typeof b?.scanQr === "function";

/** Scan a pairing QR code with the camera. Resolves with its text, or null when cancelled. */
export function scanPairingQr(b: RemoteBridge | undefined = bridge(), timeoutMs = 120_000): Promise<string | null> {
  return new Promise((resolve, reject) => {
    if (!scanAvailable(b)) return reject(new Error("Scanning is not available here"));
    const done = () => { clearTimeout(timer); host().__burrataQrScanned = undefined; };
    const timer = setTimeout(() => { done(); resolve(null); }, timeoutMs);
    host().__burrataQrScanned = (result) => {
      done();
      if (result.error) reject(new Error(result.error));
      else resolve(result.text ? result.text : null);
    };
    try { b!.scanQr!(); } catch (error) { done(); reject(error instanceof Error ? error : new Error(String(error))); }
  });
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
export function connectRemote(link: string, b: RemoteBridge | undefined = bridge()): string {
  if (!remoteConnectAvailable(b)) return "Connecting to another Burrata is not available here";
  if (!parseRemoteLink(link)) return "Paste the pairing link from the other Burrata (burrata://pair?... or https://...#pair=CODE)";
  return b!.connectRemote!(link.trim()) || "";
}
