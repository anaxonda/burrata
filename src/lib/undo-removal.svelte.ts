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
  /** What the default failure message calls the item: "Could not remove X. It was kept." */
  name: string;
  /** The server delete this makes, so that a remote server's second "are you sure" is not repeated for it. */
  approval?: Approval;
  onError?: (failure: unknown) => void;
};

/**
 * One delete call the person has already decided on: one of `tools`, for this `target` (an id, or the fields that
 * name the item). It answers one question about exactly that item, never one about another.
 */
export type Approval = { tools: readonly string[]; target: string | number | Record<string, unknown> };

export const UNDO_MS = 7000;
export const undoState = $state<{ current: Removal | null; committing: string[]; hosts: number; failure: string }>({ current: null, committing: [], hosts: 0, failure: "" });
const approved = new Set<Approval>();
let timer: ReturnType<typeof setTimeout> | undefined;

export function isRemoved(key: string): boolean {
  return undoState.current?.key === key || undoState.committing.includes(key);
}

export function removeWithUndo(removal: Removal) {
  void commitRemoval();
  undoState.failure = "";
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
    await (removal.approval ? approveDeletion(removal.approval, removal.commit) : removal.commit());
  } catch (failure) {
    if (removal.onError) removal.onError(failure);
    else undoState.failure = `Could not remove ${removal.name}. It was kept.`;
  } finally {
    const at = undoState.committing.indexOf(removal.key);
    if (at >= 0) undoState.committing.splice(at, 1);
  }
}

/** Run a delete the user has already decided on, so that a remote server's question is not repeated. */
export async function approveDeletion<T>(approval: Approval, run: () => T | Promise<T>): Promise<T> {
  // A copy: two deletes of the same item each get their own answer.
  const own = { ...approval };
  approved.add(own);
  try { return await run(); }
  finally { approved.delete(own); }
}

/** Whether `args` name the target, however deep the transport has put it. */
function names(args: unknown, target: Approval["target"]): boolean {
  if (args === target) return true;
  if (!args || typeof args !== "object") return false;
  const record = args as Record<string, unknown>;
  if (typeof target === "object" && Object.entries(target).every(([key, value]) => record[key] === value)) return true;
  return Object.values(record).some(value => names(value, target));
}

/** Use up the approval for this exact delete, if there is one. */
export function takeApproval(tool: string, args: unknown): boolean {
  for (const approval of approved) {
    if (!approval.tools.includes(tool) || !names(args, approval.target)) continue;
    approved.delete(approval);
    return true;
  }
  return false;
}

if (typeof window !== "undefined") window.addEventListener("pagehide", () => void commitRemoval());
