/**
 * Delete now, commit later: the item is hidden at once and the real delete runs only when the Undo notice goes
 * away. Undo therefore restores the exact item (same id, position, text, dates) and sync never sees a delete
 * that was taken back. Closing the app before the commit keeps the item, which is the safe direction.
 */
export type Removal = {
  /** What is hidden while the notice shows, e.g. "station:main". */
  key: string;
  message: string;
  commit: () => unknown;
  /** Server delete tools this covers: the second "are you sure" of a remote server is answered for them. */
  tools?: readonly string[];
  onError?: (failure: unknown) => void;
};

export const UNDO_MS = 7000;
export const undoState = $state<{ current: Removal | null; committing: string[]; hosts: number }>({ current: null, committing: [], hosts: 0 });
const approved: string[] = [];
let timer: ReturnType<typeof setTimeout> | undefined;

export function isRemoved(key: string): boolean {
  return undoState.current?.key === key || undoState.committing.includes(key);
}

export function removeWithUndo(removal: Removal) {
  void commitRemoval();
  undoState.current = removal;
  holdRemoval(false);
}

/** Keep the notice up while it is pointed at or focused. */
export function holdRemoval(held: boolean) {
  clearTimeout(timer);
  if (!held && undoState.current) timer = setTimeout(() => void commitRemoval(), UNDO_MS);
}

export function undoRemoval() {
  clearTimeout(timer);
  undoState.current = null;
}

export async function commitRemoval(): Promise<void> {
  clearTimeout(timer);
  const removal = undoState.current;
  if (!removal) return;
  undoState.current = null;
  undoState.committing.push(removal.key);
  try {
    await approveDeletion(removal.tools ?? [], removal.commit);
  } catch (failure) {
    removal.onError?.(failure);
  } finally {
    const at = undoState.committing.indexOf(removal.key);
    if (at >= 0) undoState.committing.splice(at, 1);
  }
}

/** Run a delete the user has already decided on (it can be undone), so a remote server's question is not repeated. */
export async function approveDeletion<T>(tools: readonly string[], run: () => T | Promise<T>): Promise<T> {
  approved.push(...tools);
  try { return await run(); }
  finally { for (const tool of tools) approved.splice(approved.indexOf(tool), 1); }
}

export function isApprovedDeletion(tool: string): boolean { return approved.includes(tool); }

if (typeof window !== "undefined") window.addEventListener("pagehide", () => void commitRemoval());
