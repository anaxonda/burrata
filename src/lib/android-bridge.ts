export type AndroidPort = {
  postMessage(message: string): void;
  onmessage?: (event: { data: string }) => void;
};
export type AndroidHost = { BurrataAndroid?: AndroidPort };
type Method = "searchLyrics" | "setBarsLight" | "keepScreenOn" | "connectRemote" | "scanQr" | "remoteInfo" |
  "forgetRemote" | "outputRoute" | "micAllowed" | "requestMic" | "batteryExempt" |
  "requestBatteryExemption" | "exportFolder" | "clearExportFolder" | "pickLibraryFolder" |
  "pickBackupFile" | "saveBackupFile" | "saveTextFile" | "pickFolder";

export const androidPort = (host: AndroidHost = globalThis as AndroidHost) =>
  typeof host.BurrataAndroid?.postMessage === "function" ? host.BurrataAndroid : undefined;

let nextId = 0;
const pending = new WeakMap<AndroidPort, Map<number, (result: unknown) => void>>();

// Remote Android pages use HTTPS. Native dispatch remains authoritative.
export const localAndroidControls = () => globalThis.location?.protocol !== "https:";

export function checkAndroidResult(value: unknown) {
  if (value && typeof value === "object" && "error" in value && value.error) {
    throw new Error(String(value.error));
  }
}

// A single reply carries the final result, including cancellation or refusal.
export async function androidCall(method: Method, args: (string | boolean)[] = [], port = androidPort(), timeoutMs = 5000): Promise<unknown> {
  if (!port) return undefined;
  let calls = pending.get(port);
  if (!calls) {
    const requests = new Map<number, (result: unknown) => void>();
    port.onmessage = ({ data }) => {
      try {
        const { id, result } = JSON.parse(data);
        requests.get(id)?.(result);
      } catch { /* Ignore malformed replies. */ }
    };
    pending.set(port, requests);
    calls = requests;
  }
  const id = ++nextId;
  return new Promise((resolve) => {
    const finish = (result?: unknown) => {
      clearTimeout(timer);
      calls.delete(id);
      resolve(result);
    };
    const timer = setTimeout(finish, timeoutMs);
    calls.set(id, finish);
    try { port.postMessage(JSON.stringify({ id, method, args })); }
    catch { finish(); }
  });
}

// Readiness is a hint only. Native checks the current certificate on every call.
type DisplayMethod = "setBarsLight" | "keepScreenOn";
const display = new Map<DisplayMethod, boolean>();
export function setAndroidDisplay(method: DisplayMethod, enabled: boolean) {
  if (!androidPort()) return;
  if (!display.size && typeof window !== "undefined") {
    window.addEventListener("bridge-ready", () => {
      for (const [name, value] of display) void androidCall(name, [value]);
    });
  }
  display.set(method, enabled);
  void androidCall(method, [enabled]);
}
