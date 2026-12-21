/**
 * Fold state of playlist folders / sections / source groups, persisted per key so it survives navigation and restarts.
 * Shared by the phone Playlists page and the desktop sidebar. Use `use:foldState={key}` on a <details>.
 */
const STORAGE_KEY = "burrata.playlist-fold.v1";

function load(): Record<string, boolean> {
  try {
    const parsed = JSON.parse(globalThis.localStorage?.getItem(STORAGE_KEY) ?? "{}");
    return parsed && typeof parsed === "object" ? parsed as Record<string, boolean> : {};
  } catch { return {}; }
}
function save(state: Record<string, boolean>) {
  try { globalThis.localStorage?.setItem(STORAGE_KEY, JSON.stringify(state)); } catch { /* storage unavailable: the fold just is not remembered */ }
}

export function foldOpen(key: string): boolean | undefined { return load()[key]; }
export function setFold(key: string, open: boolean) { const state = load(); state[key] = open; save(state); }

/** Svelte action: restores the saved open state and records changes. Without a saved state the element keeps its own default. */
export function foldState(node: HTMLDetailsElement, key: string) {
  let current = key;
  const saved = foldOpen(current);
  if (saved !== undefined) node.open = saved;
  const record = () => setFold(current, node.open);
  node.addEventListener("toggle", record);
  return { update(next: string) { current = next; }, destroy() { node.removeEventListener("toggle", record); } };
}

/** Collapse or expand every fold under `root` (all `details[data-fold]`, nested ones included) and persist each. */
export function setAllFolds(root: ParentNode | null | undefined, open: boolean) {
  if (!root) return;
  const state = load();
  root.querySelectorAll<HTMLDetailsElement>("details[data-fold]").forEach(group => {
    group.open = open;
    state[group.dataset.fold!] = open;
  });
  save(state);
}

/** Svelte action for a fold header: a long press (or the context menu) offers the fold-all menu instead of toggling. */
export function foldHold(node: HTMLElement, open: (rect: DOMRect) => void) {
  let handler = open;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let fired = false;
  const cancel = () => { if (timer) clearTimeout(timer); timer = undefined; };
  const show = () => { fired = true; handler(node.getBoundingClientRect()); };
  const down = (event: PointerEvent) => {
    // A press always starts clean: a right-click or long press that was never followed by a click must not swallow the next tap.
    fired = false; cancel();
    if (event.pointerType === "mouse") return;
    timer = setTimeout(show, 500);
  };
  const click = (event: MouseEvent) => { if (fired) { event.preventDefault(); event.stopPropagation(); fired = false; } };
  const context = (event: MouseEvent) => { event.preventDefault(); handler(node.getBoundingClientRect()); };
  node.addEventListener("pointerdown", down);
  node.addEventListener("pointerup", cancel); node.addEventListener("pointercancel", cancel);
  node.addEventListener("click", click, true);
  node.addEventListener("contextmenu", context);
  return {
    update(next: (rect: DOMRect) => void) { handler = next; },
    destroy() {
      cancel();
      node.removeEventListener("pointerdown", down); node.removeEventListener("pointerup", cancel);
      node.removeEventListener("pointercancel", cancel);
      node.removeEventListener("click", click, true); node.removeEventListener("contextmenu", context);
    },
  };
}
