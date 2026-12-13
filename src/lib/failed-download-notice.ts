/**
 * Show-once policy for the "N downloads failed" notice: a failure is announced one time (briefly), then
 * remembered as seen so it never comes back; only the count badge on Downloaded remains while it is unresolved.
 */
export const FAILED_NOTICE_MS = 6000;
const KEY = "burrata.failedDownloadsSeen.v1";
const MAX_REMEMBERED = 500;

export function loadSeenFailures(storage: Pick<Storage, "getItem"> | null = safeStorage()): Set<string> {
  try {
    const parsed = JSON.parse(storage?.getItem(KEY) ?? "[]");
    return new Set(Array.isArray(parsed) ? parsed.filter((id): id is string => typeof id === "string") : []);
  } catch { return new Set(); }
}

export function saveSeenFailures(seen: Set<string>, storage: Pick<Storage, "setItem"> | null = safeStorage()): void {
  try { storage?.setItem(KEY, JSON.stringify([...seen].slice(-MAX_REMEMBERED))); } catch { /* private mode */ }
}

/** Ids of failures the user has not been told about yet. */
export function unseenFailures(ids: readonly string[], seen: ReadonlySet<string>): string[] {
  return ids.filter((id) => !seen.has(id));
}

/** Count shown on Library -> Downloaded while failures exist (seen or not). */
export function failedBadgeCount(ids: readonly string[]): number { return ids.length; }

function safeStorage(): Storage | null { try { return globalThis.localStorage ?? null; } catch { return null; } }
