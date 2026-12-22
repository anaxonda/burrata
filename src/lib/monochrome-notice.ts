// The "Monochrome needs a quick check" notice appears once per expired session. It comes back only after a new
// session was obtained (and later ran out) or lossless was switched on again; Settings keeps a Renew line meanwhile.
const KEY = "burrata.monochrome-check-notified.v1";

/** True the first time a check is needed since the last valid session. */
export function claimMonochromeNotice(): boolean {
  try {
    if (localStorage.getItem(KEY)) return false;
    localStorage.setItem(KEY, "1");
  } catch { /* storage unavailable: show it */ }
  return true;
}

export function resetMonochromeNotice(): void {
  try { localStorage.removeItem(KEY); } catch { /* nothing stored */ }
}
