/** Tracks whether the Burrata server answers. While it does not, probes with growing delays until it does. */
export const REACHABILITY_EVENT = "burrata:server-reachability";
export const DEFAULT_RETRY_DELAYS_MS = [2000, 4000, 8000, 15000, 30000];

export type ReachabilityOptions = {
  probe: () => Promise<unknown>;
  onChange: (reachable: boolean) => void;
  delaysMs?: readonly number[];
  setTimer?: (fn: () => void, ms: number) => unknown;
  clearTimer?: (id: unknown) => void;
};

export function createReachabilityMonitor(options: ReachabilityOptions) {
  const delays = options.delaysMs?.length ? options.delaysMs : DEFAULT_RETRY_DELAYS_MS;
  const setTimer = options.setTimer ?? ((fn, ms) => setTimeout(fn, ms));
  const clearTimer = options.clearTimer ?? (id => clearTimeout(id as ReturnType<typeof setTimeout>));
  let reachable = true;
  let attempt = 0;
  let timer: unknown = null;
  let stopped = false;

  const recover = () => {
    if (timer !== null) { clearTimer(timer); timer = null; }
    attempt = 0;
    if (!reachable) { reachable = true; options.onChange(true); }
  };
  const schedule = () => {
    if (stopped) return;
    const delay = delays[Math.min(attempt, delays.length - 1)]!;
    attempt += 1;
    timer = setTimer(async () => {
      timer = null;
      try { await options.probe(); recover(); } catch { schedule(); }
    }, delay);
  };
  return {
    /** A request or the event stream failed (`false`) or worked (`true`). */
    report(ok: boolean) {
      if (stopped) return;
      if (ok) { if (!reachable) recover(); return; }
      if (!reachable) return;
      reachable = false;
      options.onChange(false);
      schedule();
    },
    get reachable() { return reachable; },
    stop() { stopped = true; if (timer !== null) clearTimer(timer); timer = null; },
  };
}
