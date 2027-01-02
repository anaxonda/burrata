import type { Track } from "./types";

/** The whole queue as the player holds it. */
export interface QueueView { revision: number; entries: string[]; ids: string[]; index: number }

/** The running queue a played list is followed into. */
export interface QueueHandle {
  /** "wait" while paused or another song has come first; "replaced" once the queue is gone. */
  state: (queued: ReadonlySet<string>) => "playing" | "wait" | "replaced";
  /** Resolves at the next change of that state. */
  changed: () => Promise<unknown>;
  /** Null when not all of the queue is at hand. */
  view: () => QueueView | null;
  /** Adds at the end. The queue it made, or null when nothing was added. */
  append: (tracks: Track[]) => Promise<QueueView | null>;
  /** False, removing nothing, when the queue is no longer at this revision. */
  remove: (positions: number[], revision: number) => Promise<boolean>;
}

const occurrence = (track: Track) => (track.provenance as { remoteEntryId?: string } | null)?.remoteEntryId || null;
const same = (a: readonly string[], b: readonly string[]) => a.length === b.length && a.every((value, at) => value === b[at]);
const positions = (view: QueueView, entries: ReadonlySet<string>) =>
  view.entries.flatMap((entry, at) => at > view.index && entries.has(entry) ? [at] : []);

let latest = 0;

/** A row plays its whole list: pages the list had not loaded join that queue as they arrive.
 * Nothing is asked for while playback waits, and everything ends once the queue is replaced. */
export async function queueRest({ queued, loaded, cursor, nextPage, arrange, reorder, queue, append }: {
  /** The rows already in the queue, as queued. */
  queued: readonly Track[];
  /** Every loaded row, filtered out or not: a later page may repeat one. */
  loaded: readonly Track[];
  cursor: string;
  nextPage: (cursor: string) => Promise<{ tracks?: Track[]; nextCursor?: string | null }>;
  /** The list's filters and order, applied to one page. */
  arrange: (page: Track[]) => Track[];
  /** For a shuffle or a sort, where later songs belong among the earlier ones: the order of what is to follow,
   * from every song of the list and those already played. Without it pages are appended as they come. */
  reorder?: (all: Track[], played: readonly Track[]) => Track[];
  queue: QueueHandle;
  append: (tracks: Track[]) => unknown;
}): Promise<void> {
  const ids = new Set(queued.map(track => track.id));
  const entries = new Set(loaded.map(occurrence).filter(Boolean));
  const cursors = new Set<string>();
  // A later press takes over: one list is followed at a time.
  const mine = ++latest;
  const gone = () => mine !== latest || queue.state(ids) === "replaced";
  /** Paused, or another song first: nothing happens until that changes. */
  async function playing() {
    while (!gone() && queue.state(ids) === "wait") await queue.changed();
    return !gone();
  }
  const later: Track[] = [];
  /** The queue before anyone could have touched it, and how many of the list's rows end it. */
  let start: { entries: string[]; tail: number } | null = null;
  let seen = false;
  let next: string | null | undefined = cursor;
  while (next && !cursors.has(next)) {
    if (!await playing()) return;
    if (reorder && !seen) {
      seen = true;
      const now = queue.view();
      const at = now ? queued.findIndex(track => track.id === now.ids[now.index]) : -1;
      const rest = queued.slice(at + 1).map(track => track.id);
      if (now && at >= 0 && same(now.ids.slice(now.ids.length - rest.length), rest)) start = { entries: now.entries, tail: rest.length };
    }
    cursors.add(next);
    let page;
    try { page = await nextPage(next); } catch { break; }
    if (gone()) return;
    const fresh = arrange((page.tracks ?? []).filter(track => {
      const entry = occurrence(track);
      if (!entry) return true;
      if (entries.has(entry)) return false;
      entries.add(entry);
      return true;
    }));
    for (const track of fresh) ids.add(track.id);
    if (reorder) later.push(...fresh);
    else if (fresh.length) await append(fresh);
    next = page.nextCursor;
  }
  if (!reorder || !later.length || !await playing()) return;
  const now = queue.view();
  if (!now || !start || !same(now.entries, start.entries)) { await append(later); return; }
  const pending = Math.min(start.tail, now.entries.length - 1 - now.index);
  const old = new Set(now.entries.slice(now.entries.length - pending));
  // The new order goes in first, so a song always follows the current one.
  const after = await queue.append(reorder([...queued, ...later], queued.slice(0, queued.length - pending)));
  if (!after) { if (!gone()) await append(later); return; }
  // The current song may have moved on since: an old row that has started playing stays.
  const drop = positions({ ...after, index: queue.view()?.index ?? after.index }, old);
  if (!drop.length || await queue.remove(drop, after.revision)) return;
  // The queue changed in between: take the new rows out again, and only add what is missing.
  const before = new Set(now.entries);
  const added = new Set(after.entries.filter(entry => !before.has(entry)));
  const current = queue.view();
  if (gone() || !current || !await queue.remove(positions(current, added), current.revision)) return;
  await append(later);
}
