import { pushLayer } from "./back-stack";
import { topModal } from "./modal-stack";

/**
 * The one dismiss behaviour for every menu, popover, dropdown and non-modal sheet:
 *  - an outside pointerdown closes it, and the click that follows is swallowed so the control underneath does not also fire;
 *  - Escape closes it, and only it (see escapeLayer);
 *  - the Android/browser Back gesture closes it (via the back stack);
 *  - optionally, scrolling the page underneath closes it.
 * Call it while the surface is open and `destroy()` when it closes. Modal `<dialog>` menus get the same
 * outside/Escape behaviour from the browser plus the Back layer wired by ActionMenu / PhoneSheet.
 */
export type DismissOptions = {
  onDismiss: () => void;
  /** Close when something outside the surface scrolls (anchored popovers that would detach). */
  scroll?: boolean;
  /** Gate: handlers act only while this returns true (default always). */
  active?: () => boolean;
  /** Register a Back-gesture layer (default true). */
  back?: boolean;
  /** Element to focus after an Escape dismissal. */
  restoreFocus?: () => HTMLElement | null | undefined;
};

/** What Escape can close, the newest last. */
type EscapeLayer = { node: () => Node | null | undefined; close: () => void; active?: () => boolean; /** Closes it for a press outside; missing when the surface does that itself. */ press?: (target: Node) => void };
const escapeLayers: EscapeLayer[] = [];
/** The surface a key or a press closes: the innermost, else the newest. */
function topLayer(open: EscapeLayer[]): EscapeLayer | undefined {
  let top = open[open.length - 1];
  for (let index = open.length - 2; top && index >= 0; index--) {
    const outer = top.node(), inner = open[index]!.node();
    if (outer && inner && outer !== inner && outer.contains(inner)) top = open[index]!;
  }
  return top;
}
/** What is open and in reach: with a modal dialog on top, only what is inside it. */
function reachable(target: EventTarget | null): EscapeLayer[] {
  const dialog = topModal() ?? (target instanceof Element ? target.closest("dialog[open]") : null);
  return escapeLayers.filter(layer => (!layer.active || layer.active()) && (!dialog || dialog.contains(layer.node() ?? null)));
}
/**
 * Escape closes one level only: of all open surfaces the innermost, else the newest. A surface outside the modal dialog
 * on top is not reachable and waits, also while the focus is on <body>. Fields inside a surface see the key first and may keep it.
 */
function escapeKey(event: KeyboardEvent): void {
  if (event.key !== "Escape" || event.defaultPrevented) return;
  const top = topLayer(reachable(event.target));
  if (!top) return;
  event.preventDefault();
  event.stopPropagation();
  top.close();
}
/** A press outside closes one level only too, by the same rule. */
function pressOutside(event: Event): void {
  const target = event.target;
  if (!(target instanceof Node)) return;
  // Option lists of the app's custom select (rendered outside the menu that owns the select) are part of that menu.
  if (target instanceof Element && target.closest(".native-dropdown-menu, [data-dismiss-ignore]")) return;
  const missed = reachable(target).filter(layer => !layer.node()?.contains(target));
  // A surface with its own outside handling counts only inside one that is closed here: that one then waits for the next press.
  const top = topLayer(missed.filter(layer => layer.press || missed.some(outer => outer.press && outer.node()?.contains(layer.node() ?? null))));
  top?.press?.(target);
}
// Keys dispatched at the window itself (not from an element) never pass through the document.
const windowEscapeKey = (event: KeyboardEvent) => { if (!(event.target instanceof Node)) escapeKey(event); };
/** Registers an open surface for Escape; call the result when it closes. For surfaces that do their own outside handling. */
export function escapeLayer(node: EscapeLayer["node"], close: () => void, active?: () => boolean): () => void {
  return addLayer({ node, close, active });
}
function addLayer(layer: EscapeLayer): () => void {
  if (!escapeLayers.length) {
    document.addEventListener("keydown", escapeKey);
    window.addEventListener("keydown", windowEscapeKey);
    document.addEventListener("pointerdown", pressOutside, true);
  }
  escapeLayers.push(layer);
  return () => {
    const index = escapeLayers.indexOf(layer);
    if (index < 0) return;
    escapeLayers.splice(index, 1);
    if (escapeLayers.length) return;
    document.removeEventListener("keydown", escapeKey);
    window.removeEventListener("keydown", windowEscapeKey);
    document.removeEventListener("pointerdown", pressOutside, true);
  };
}

/** Whether something inside `root` still has to take the next Escape first (for views with an Escape handler of their own). */
export function escapeLayerInside(root: HTMLElement | null | undefined): boolean {
  return Boolean(root) && escapeLayers.some(layer => (!layer.active || layer.active()) && root!.contains(layer.node() ?? null));
}

export function dismissable(node: HTMLElement, options: DismissOptions | (() => void)): { destroy(): void; raise(): void } {
  const opts: DismissOptions = typeof options === "function" ? { onDismiss: options } : options;
  const doc = node.ownerDocument;
  const win = doc.defaultView ?? window;
  let swallowTimer: ReturnType<typeof setTimeout> | undefined;
  let swallow: ((event: Event) => void) | undefined;
  const stopSwallowing = () => {
    clearTimeout(swallowTimer);
    if (swallow) {
      win.removeEventListener("click", swallow, true);
      for (const type of ["pointerdown", "keydown"]) win.removeEventListener(type, stopSwallowing, true);
      for (const type of ["pointerup", "pointercancel"]) win.removeEventListener(type, released, true);
    }
    swallow = undefined;
  };
  // The click comes right after the release, however long the press was held. A drag or scroll that started outside
  // never produces one: stop waiting.
  const released = () => { clearTimeout(swallowTimer); swallowTimer = setTimeout(stopSwallowing, 600); };
  const swallowNextClick = (pressed: Node) => {
    stopSwallowing();
    // A press on the page background has no control underneath to protect.
    if (pressed === doc.body || pressed === doc.documentElement || pressed === doc) return;
    swallow = (event) => {
      // Only the click that completes this very press: a later, unrelated tap must work.
      if (!(event.target instanceof Node) || !(event.target === pressed || pressed.contains(event.target) || event.target.contains(pressed))) return;
      event.preventDefault();
      event.stopPropagation();
      stopSwallowing();
    };
    win.addEventListener("click", swallow, true);
    // A new press or a key belongs to something else, also when this press was never released here.
    for (const type of ["pointerdown", "keydown"]) win.addEventListener(type, stopSwallowing, true);
    for (const type of ["pointerup", "pointercancel"]) win.addEventListener(type, released, true);
  };
  const scrolled = (event: Event) => {
    if (event.target instanceof Node && !node.contains(event.target)) opts.onDismiss();
  };
  const layer: EscapeLayer = {
    node: () => node, active: opts.active,
    close: () => { opts.onDismiss(); opts.restoreFocus?.()?.focus(); },
    press: target => { opts.onDismiss(); swallowNextClick(target); },
  };
  const releaseLayer = addLayer(layer);
  if (opts.scroll) win.addEventListener("scroll", scrolled, true);
  const releaseBack = opts.back === false ? () => {} : pushLayer(() => opts.onDismiss());
  return {
    /** Opened now, although it was registered earlier: the newest. */
    raise() { const at = escapeLayers.indexOf(layer); if (at >= 0) escapeLayers.push(...escapeLayers.splice(at, 1)); },
    destroy() {
      releaseLayer();
      win.removeEventListener("scroll", scrolled, true);
      releaseBack();
      // A click still being waited for stays swallowed: it follows the dismissing pointerdown and lands after destroy.
    },
  };
}

/** `<details>` menus: outside/Escape act while open; the Back layer is registered while open. */
export function dismissDetails(node: HTMLDetailsElement): { destroy(): void } {
  const base = dismissable(node, { onDismiss: () => { node.open = false; }, active: () => node.open, back: false, restoreFocus: () => node.querySelector("summary") });
  let releaseBack: (() => void) | null = null;
  const sync = () => {
    if (node.open) base.raise();
    if (node.open && !releaseBack) releaseBack = pushLayer(() => { node.open = false; });
    else if (!node.open && releaseBack) { releaseBack(); releaseBack = null; }
  };
  node.addEventListener("toggle", sync);
  sync();
  return { destroy() { node.removeEventListener("toggle", sync); releaseBack?.(); releaseBack = null; base.destroy(); } };
}

/** Svelte action for an inline menu that is open only sometimes: `use:dismissWhile={{ open, onDismiss }}`. */
export function dismissWhile(node: HTMLElement, params: { open: boolean; onDismiss: () => void; scroll?: boolean }) {
  let current = params;
  let active: { destroy(): void } | null = null;
  const sync = () => {
    if (current.open && !active) active = dismissable(node, { onDismiss: () => current.onDismiss(), scroll: current.scroll });
    else if (!current.open && active) { active.destroy(); active = null; }
  };
  sync();
  return { update(next: typeof params) { current = next; sync(); }, destroy() { active?.destroy(); active = null; } };
}

/** For a `<details>` menu whose entries are all one-shot actions: choosing one closes the menu. Put it on the content. */
export function closeOnChoice(node: HTMLElement): { destroy(): void } {
  const chosen = (event: Event) => {
    const details = node.closest("details");
    if (!details || !(event.target instanceof Element) || !event.target.closest("button, a[href]")) return;
    // Focus the opener first, so a dialog the entry opens returns focus to something still visible.
    details.querySelector<HTMLElement>(":scope > summary")?.focus({ preventScroll: true });
    details.open = false;
  };
  node.addEventListener("click", chosen);
  return { destroy: () => node.removeEventListener("click", chosen) };
}
