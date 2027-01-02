import type { Track } from "./types";

/** Whether the queue a list started can take more: "wait" while paused or another song has come first. */
export type QueueFollow = (queued: ReadonlySet<string>) => "playing" | "wait" | "replaced";

const occurrence = (track: Track) => (track.provenance as { remoteEntryId?: string } | null)?.remoteEntryId || null;

let latest = 0;

/** A row plays its whole list: pages the list had not loaded go to the end of that queue as they arrive.
 * Nothing is asked for while playback waits, and everything ends once the queue is replaced. */
export async function queueRest({ queued, loaded, cursor, nextPage, arrange, follow, append, wait = () => new Promise(done => setTimeout(done, 1000)) }: {
  /** The rows already in the queue. */
  queued: readonly Track[];
  /** Every loaded row, filtered out or not: a later page may repeat one. */
  loaded: readonly Track[];
  cursor: string;
  nextPage: (cursor: string) => Promise<{ tracks?: Track[]; nextCursor?: string | null }>;
  /** The list's filters and order, applied to one page. */
  arrange: (page: Track[]) => Track[];
  follow: QueueFollow;
  append: (tracks: Track[]) => unknown;
  wait?: () => Promise<unknown>;
}): Promise<void> {
  const ids = new Set(queued.map(track => track.id));
  const entries = new Set(loaded.map(occurrence).filter(Boolean));
  const cursors = new Set<string>();
  // A later press takes over: one list is followed at a time.
  const mine = ++latest;
  let next: string | null | undefined = cursor;
  while (next && !cursors.has(next) && mine === latest) {
    const state = follow(ids);
    if (state === "replaced") return;
    if (state === "wait") { await wait(); continue; }
    cursors.add(next);
    let page;
    try { page = await nextPage(next); } catch { return; }
    if (follow(ids) === "replaced" || mine !== latest) return;
    const fresh = arrange((page.tracks ?? []).filter(track => {
      const entry = occurrence(track);
      if (!entry) return true;
      if (entries.has(entry)) return false;
      entries.add(entry);
      return true;
    }));
    for (const track of fresh) ids.add(track.id);
    if (fresh.length) await append(fresh);
    next = page.nextCursor;
  }
}
