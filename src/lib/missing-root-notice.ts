// Decides whether the "Many downloaded files are missing from <folder>" notice
// should be shown at startup. The backend reports only counts per root (not the
// missing paths), so the fingerprint is the missing count plus root-missing state.
//
// Rules, per folder:
// - no dismissal record: show and remember on display.
// - dismissed: hide while the missing count is <= the dismissed count (a lower
//   count lowers the stored baseline so later regrowth shows again); show when
//   it grows (new files went missing).
// - "Don't remind me for this folder": hide regardless of growth, until the
//   folder is healthy again (no longer flagged), which clears the record so a
//   later recurrence is announced; or until the user re-enables reminders.
// - the missing count stays available in the report; only the notice is gated.

export type MissingRootFingerprint = { missingCount: number; rootMissing: boolean };
export type MissingRootDismissal = { missingCount: number; rootMissing: boolean; dontRemind: boolean };
export type MissingRootDismissals = Record<string, MissingRootDismissal>;

export const MISSING_ROOT_DISMISSALS_KEY = "burrata.missingRootDismissals.v1";

export function shouldShowMissingRootNotice(
  root: string,
  current: MissingRootFingerprint,
  dismissals: MissingRootDismissals,
): boolean {
  const prior = dismissals[root];
  if (!prior) return true;
  if (prior.dontRemind) return false;
  if (current.rootMissing && !prior.rootMissing) return true;
  return current.missingCount > prior.missingCount;
}

/** Only a completed probe of this root can confirm recovery. */
export function reconcileMissingRootDismissals(
  observed: Map<string, MissingRootFingerprint & { triggered?: boolean }>,
  dismissals: MissingRootDismissals,
): MissingRootDismissals {
  const next = { ...dismissals };
  for (const [root, prior] of Object.entries(dismissals)) {
    const current = observed.get(root);
    if (!current) continue;
    if (current.triggered === false) {
      delete next[root];
      continue;
    }
    next[root] = prior.dontRemind
      ? prior
      : { ...prior, rootMissing: prior.rootMissing && current.rootMissing, missingCount: Math.min(prior.missingCount, current.missingCount) };
  }
  return next;
}

export function recordMissingRootDismissal(
  root: string,
  current: MissingRootFingerprint,
  dismissals: MissingRootDismissals,
  dontRemind = false,
): MissingRootDismissals {
  return { ...dismissals, [root]: { missingCount: current.missingCount, rootMissing: current.rootMissing, dontRemind } };
}

export function clearMissingRootDismissal(root: string, dismissals: MissingRootDismissals): MissingRootDismissals {
  const { [root]: _removed, ...rest } = dismissals;
  return rest;
}

export function loadMissingRootDismissals(storage: Pick<Storage, "getItem">): MissingRootDismissals {
  try {
    const parsed = JSON.parse(storage.getItem(MISSING_ROOT_DISMISSALS_KEY) ?? "{}");
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return {};
    const out: MissingRootDismissals = {};
    for (const [root, v] of Object.entries(parsed as Record<string, any>)) {
      if (v && typeof v.missingCount === "number") {
        out[root] = { missingCount: v.missingCount, rootMissing: v.rootMissing === true, dontRemind: v.dontRemind === true };
      }
    }
    return out;
  } catch {
    return {};
  }
}

export function saveMissingRootDismissals(storage: Pick<Storage, "setItem">, value: MissingRootDismissals) {
  try { storage.setItem(MISSING_ROOT_DISMISSALS_KEY, JSON.stringify(value)); } catch {}
}
