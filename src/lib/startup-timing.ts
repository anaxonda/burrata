/**
 * Lightweight startup timing. Values are milliseconds since the WebView's
 * navigation start (`performance.now()`), or durations for `*.ms` steps.
 * Only fixed step names and IPC command names are recorded: no user data.
 */
const marks: Record<string, number> = {};
const ipcSlowest = new Map<string, number>();
let ipcCount = 0;
let collecting = true;
let reported = false;

const now = () => (typeof performance !== "undefined" && typeof performance.now === "function" ? performance.now() : Date.now());

function perfMark(name: string) {
  try { performance.mark(`burrata:${name}`); } catch { /* Timing is diagnostic only. */ }
}

/** Record the first time a named startup point is reached. */
export function startupMark(name: string): void {
  if (!collecting || name in marks) return;
  marks[name] = Math.round(now());
  perfMark(name);
}

/** Time one startup step; records `<name>.ms` (duration) and the begin/end marks. */
export async function timeStartupStep<T>(name: string, work: () => Promise<T>): Promise<T> {
  if (!collecting) return work();
  const started = now();
  perfMark(`${name}.begin`);
  try {
    return await work();
  } finally {
    if (collecting && !(`${name}.ms` in marks)) {
      marks[`${name}.ms`] = Math.round(now() - started);
      perfMark(`${name}.end`);
      try { performance.measure(`burrata:${name}`, `burrata:${name}.begin`, `burrata:${name}.end`); } catch { /* Diagnostic only. */ }
    }
  }
}

export type StartupReadinessPhase =
  "shell.mounted" |
  "hydration" |
  "hydration.preferences" |
  "hydration.playbackRead" |
  "hydration.playbackApply" |
  "lifecycle.begin" |
  "playback.migrate" |
  "playback.nativeInit" |
  "listener.layout" |
  "listener.queue" |
  "listener.queueCancel" |
  "listener.search" |
  "listener.panel" |
  "listener.navigation" |
  "listener.identify" |
  "listener.identifyCancel" |
  "ready.ipc";
type ReadinessStatus = "started" | "passed" | "refused";

export function reportStartupReadiness(phase: StartupReadinessPhase, status: ReadinessStatus): void {
  if (!(globalThis as { __BURRATA_READINESS_DIAGNOSTIC__?: boolean }).__BURRATA_READINESS_DIAGNOSTIC__) return;
  try {
    void window.__TAURI__?.core.invoke("record_startup_readiness_phase", { phase, status }).catch(() => {});
  } catch { /* Diagnostics do not change startup outcomes. */ }
}

/** Observe the existing promise without adding a dependency to the startup path. */
export function observeStartupReadiness<T>(
  phase: StartupReadinessPhase, pending: Promise<T>, passed: (value: T) => boolean = () => true,
): Promise<T> {
  if (!(globalThis as { __BURRATA_READINESS_DIAGNOSTIC__?: boolean }).__BURRATA_READINESS_DIAGNOSTIC__) return pending;
  reportStartupReadiness(phase, "started");
  void pending.then(value => reportStartupReadiness(phase, passed(value) ? "passed" : "refused"),
                    () => reportStartupReadiness(phase, "refused"));
  return pending;
}

/** Count IPC calls issued before the shell is interactive and keep the slowest commands. */
export function trackStartupIpc<T>(command: string, pending: Promise<T>): Promise<T> {
  if (!collecting) return pending;
  ipcCount += 1;
  const started = now();
  const done = () => {
    const elapsed = now() - started;
    if (elapsed > (ipcSlowest.get(command) ?? -1)) ipcSlowest.set(command, elapsed);
  };
  pending.then(done, done);
  return pending;
}

/** Stop collecting and return a compact flat summary (name -> ms). */
export function finishStartupTimings(): Record<string, number> {
  startupMark("shell.interactive");
  collecting = false;
  const summary: Record<string, number> = { ...marks, "ipc.count": ipcCount };
  try {
    const navigation = performance.getEntriesByType?.("navigation")?.[0] as PerformanceNavigationTiming | undefined;
    if (navigation) {
      summary["nav.responseEnd"] = Math.round(navigation.responseEnd);
      summary["nav.domInteractive"] = Math.round(navigation.domInteractive);
    }
  } catch { /* Navigation timing is optional. */ }
  [...ipcSlowest].sort((a, b) => b[1] - a[1]).slice(0, 8)
    .forEach(([command, ms]) => { summary[`ipc.slow.${command}`] = Math.round(ms); });
  return summary;
}

/** The startup summary once, for the first frontend-ready report of this page. */
export function takeStartupTimingReport(): { startupTimings: Record<string, number>; timeOriginMs: number } | null {
  if (reported) return null;
  reported = true;
  const startupTimings = finishStartupTimings();
  try { console.info(`[startup] ${JSON.stringify(startupTimings)}`); } catch { /* Diagnostic only. */ }
  const timeOriginMs = typeof performance !== "undefined" && Number.isFinite(performance.timeOrigin) ? performance.timeOrigin : Date.now() - now();
  return { startupTimings, timeOriginMs };
}
