export type AndroidPort = {
  postMessage(message: string): void;
  onmessage?: (event: { data: string }) => void;
};
export type AndroidHost = { BurrataAndroid?: AndroidPort };
type Method = "setBarsLight" | "keepScreenOn" | "connectRemote" | "scanQr" | "remoteInfo" |
  "forgetRemote" | "outputRoute" | "micAllowed" | "requestMic" | "batteryExempt" |
  "requestBatteryExemption" | "exportFolder" | "clearExportFolder" | "pickLibraryFolder" |
  "pickBackupFile" | "saveBackupFile" | "pickFolder";

export const androidPort = (host: AndroidHost = globalThis as AndroidHost) =>
  typeof host.BurrataAndroid?.postMessage === "function" ? host.BurrataAndroid : undefined;

let nextId = 0;
const pending = new WeakMap<AndroidPort, Map<number, (result: unknown) => void>>();

// A reply acknowledges the request. Picker and permission results still arrive via callbacks.
export async function androidCall(method: Method, args: (string | boolean)[] = [], port = androidPort()): Promise<unknown> {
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
    const timer = setTimeout(finish, 5000);
    calls.set(id, finish);
    try { port.postMessage(JSON.stringify({ id, method, args })); }
    catch { finish(); }
  });
}
