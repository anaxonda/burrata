/**
 * Tells the player whether this client shows something that consumes stream look-ahead analysis
 * (playbar waveform, beat grid, beat effects). The host keeps a short lease per client, so we
 * resend while visible and let it lapse when the page is hidden or the client goes away.
 */
export interface WaveformDemandOptions {
  send: (active: boolean, clientId: string) => Promise<unknown> | void;
  clientId: string;
  /** Resend interval while active; must stay well under the host lease (45 s). */
  heartbeatMs?: number;
  /** Settle time before a change is sent, so quick toggles collapse into one call. */
  debounceMs?: number;
  doc?: Pick<Document, "addEventListener" | "removeEventListener" | "hidden">;
}

export interface WaveformDemand {
  /** Whether a waveform or beat view is open; hidden pages report inactive regardless. */
  set(wanted: boolean): void;
  dispose(): void;
}

export function createWaveformDemand(options: WaveformDemandOptions): WaveformDemand {
  const { send, clientId, heartbeatMs = 20_000, debounceMs = 300 } = options;
  const doc = options.doc ?? (typeof document !== "undefined" ? document : undefined);
  let wanted = false, sent = false, disposed = false;
  let debounce: ReturnType<typeof setTimeout> | undefined;
  let heartbeat: ReturnType<typeof setInterval> | undefined;
  const effective = () => wanted && !doc?.hidden;
  const emit = (active: boolean) => {
    sent = active;
    try { void Promise.resolve(send(active, clientId)).catch(() => {}); } catch { /* the lease lapses on its own */ }
  };
  const settle = () => {
    debounce = undefined;
    if (disposed) return;
    const active = effective();
    if (active !== sent) emit(active);
    if (active && !heartbeat) heartbeat = setInterval(() => { if (effective()) emit(true); }, heartbeatMs);
    if (!active && heartbeat) { clearInterval(heartbeat); heartbeat = undefined; }
  };
  const schedule = () => {
    if (disposed) return;
    if (debounce !== undefined) clearTimeout(debounce);
    // Android may freeze timers immediately after visibilitychange.
    if (debounceMs === 0 || doc?.hidden) settle();
    else debounce = setTimeout(settle, debounceMs);
  };
  doc?.addEventListener("visibilitychange", schedule);
  return {
    set(next) { if (next !== wanted) { wanted = next; schedule(); } },
    dispose() {
      if (disposed) return;
      disposed = true;
      if (debounce !== undefined) clearTimeout(debounce);
      if (heartbeat) clearInterval(heartbeat);
      doc?.removeEventListener("visibilitychange", schedule);
      if (sent) emit(false);
    },
  };
}
