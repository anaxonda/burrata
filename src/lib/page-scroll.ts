/**
 * Page scrolling: in a browser with the phone layout the document itself scrolls, so that Safari puts its address bar
 * and toolbar away. The one switch is `page-scroll` on <html>, installed once (main.ts) and never in the desktop or
 * Android app. page-scroll.css turns the page containers into ordinary blocks; code that reads or writes a list's
 * scroll position asks here, and gets the container's own position wherever it still scrolls by itself (desktop layout,
 * apps, overlays).
 */
import { PHONE_QUERY } from "./phone.svelte";

export const PAGE_SCROLL_CLASS = "page-scroll";
export const PAGE_LOCKED_CLASS = "page-locked";

/** Set while an overlay holds the page: the position it was opened at, and the one it goes back to. */
let lockedY: number | null = null;

const root = () => document.documentElement;
export const pageScrollOn = (): boolean => typeof document !== "undefined" && root().classList.contains(PAGE_SCROLL_CLASS);
export const pageLocked = (): boolean => lockedY !== null;

/** True when this container is laid out in the page, so the document scrolls it. */
export function flowsInPage(element: Element | null | undefined): boolean {
  if (!element || !pageScrollOn() || !element.isConnected) return false;
  const overflow = getComputedStyle(element).overflowY;
  return overflow !== "auto" && overflow !== "scroll";
}

export function pageTop(): number {
  return lockedY ?? window.scrollY;
}

export function pageScrollTo(top: number, behavior: ScrollBehavior = "instant"): void {
  const next = Math.max(0, top);
  if (lockedY !== null) {
    lockedY = next;
    document.body.style.top = `${-next}px`;
  } else window.scrollTo({ top: next, behavior });
}

export function getScrollTop(element: HTMLElement): number {
  return flowsInPage(element) ? pageTop() : element.scrollTop;
}

export function setScrollTop(element: HTMLElement, top: number): void {
  if (flowsInPage(element)) pageScrollTo(top);
  else element.scrollTop = top;
}

/** Height of the window the container's rows are seen through. */
export function viewportHeightOf(element: HTMLElement): number {
  return flowsInPage(element) ? window.innerHeight : element.clientHeight;
}

/** Top edge of that window, in client coordinates. */
export function viewportTopOf(element: HTMLElement): number {
  return flowsInPage(element) ? 0 : element.getBoundingClientRect().top;
}

/** How far the container's own content has gone past the top of its window (virtual lists count rows from here). */
export function offsetWithin(element: HTMLElement): number {
  return flowsInPage(element) ? Math.max(0, -element.getBoundingClientRect().top) : element.scrollTop;
}

/** Scroll so that `offset` px into the container's content sits at the top of its window. */
export function setOffsetWithin(element: HTMLElement, offset: number): void {
  if (flowsInPage(element)) pageScrollTo(pageTop() + element.getBoundingClientRect().top + offset);
  else element.scrollTop = offset;
}

/** Room the fixed bars and the home indicator take at the bottom of the page (page-scroll.css keeps it in
    scroll-padding, so that scrollIntoView and keyboard focus stop above them too). */
export function coveredBottom(element: Element): number {
  return flowsInPage(element) ? parseFloat(getComputedStyle(root()).scrollPaddingBottom) || 0 : 0;
}

export const shown = (element: Element): boolean => element.checkVisibility?.({ visibilityProperty: true }) ?? true;

/** Svelte action: the document scrolled (or the window changed) while this container flows in the page. Its own
    `onscroll` covers the rest. */
export function onPageScroll(node: HTMLElement, handler: (top: number) => void) {
  let current = handler;
  // A view kept mounted but hidden must not take another page's position as its own.
  const listen = () => { if (lockedY === null && flowsInPage(node) && shown(node)) current(window.scrollY); };
  window.addEventListener("scroll", listen, { passive: true });
  window.addEventListener("resize", listen);
  return {
    update(next: (top: number) => void) { current = next; },
    destroy() { window.removeEventListener("scroll", listen); window.removeEventListener("resize", listen); },
  };
}

/* ---- Locking the page behind an overlay ----------------------------------------------------------------------- */

/** Everything that covers the page. Dialogs, sheets and menus are found by their role; the rest by their own class. */
export const OVERLAY_SELECTOR = [
  "dialog[open]",
  '[aria-modal="true"]:not(dialog)',
  ".app-shell.phone-np",
  ".app-shell.phone .player-panel-host",
  ".app-shell.phone .phone-sheet-scrim",
  ".app-shell.phone .library-sidebar.drawer-open .library-scroll",
  ".app-shell.phone .table-tools.phone-sheet-open",
  ".app-shell.phone .search-toolbar.phone-sheet-open",
  ".lyrics-panel.fullscreen",
].join(",");

/** The scroll events that locking and unlocking cause are not the person scrolling: menus must not close on them. */
let swallow = 0;
function swallowOwnScroll(): void {
  swallow++;
  requestAnimationFrame(() => requestAnimationFrame(() => { swallow--; }));
}

export function lockPage(): void {
  if (lockedY !== null) return;
  lockedY = window.scrollY;
  if (lockedY) swallowOwnScroll();
  document.body.style.top = `${-lockedY}px`;
  root().classList.add(PAGE_LOCKED_CLASS);
}

export function unlockPage(): void {
  if (lockedY === null) return;
  const top = lockedY;
  lockedY = null;
  root().classList.remove(PAGE_LOCKED_CLASS);
  document.body.style.top = "";
  if (top) swallowOwnScroll();
  window.scrollTo({ top, behavior: "instant" });
}

function covered(): boolean {
  for (const element of document.querySelectorAll(OVERLAY_SELECTOR)) if (element.getClientRects().length) return true;
  return false;
}

/** Lock while any overlay is on screen. One observer instead of a call in every dialog, sheet and menu. */
function watchOverlays(): () => void {
  let queued = false;
  let stopped = false;
  const check = () => {
    queued = false;
    if (stopped) return;
    if (pageScrollOn() && covered()) lockPage();
    else unlockPage();
  };
  const observer = new MutationObserver(() => {
    if (queued) return;
    queued = true;
    queueMicrotask(check);
  });
  observer.observe(document.body, { subtree: true, childList: true, attributes: true, attributeFilter: ["class", "open", "hidden", "aria-modal"] });
  check();
  return () => { stopped = true; observer.disconnect(); unlockPage(); };
}

/**
 * Turn page scrolling on for the phone layout, and off again when the window grows into the desktop layout.
 * Call once, before the app mounts, and only for a web browser. Returns the remover.
 */
export function installPageScroll(win: Window = window): () => void {
  if (typeof win.matchMedia !== "function") return () => {};
  const phone = win.matchMedia(PHONE_QUERY);
  const onScroll = (event: Event) => { if (swallow && event.target === win.document) event.stopImmediatePropagation(); };
  win.addEventListener("scroll", onScroll, true);
  // The app puts its pages where they belong; the browser must not move them again on Back or reload.
  const restoration = win.history.scrollRestoration;
  const apply = () => {
    win.history.scrollRestoration = phone.matches ? "manual" : restoration ?? "auto";
    root().classList.toggle(PAGE_SCROLL_CLASS, phone.matches);
    if (!phone.matches) unlockPage();
  };
  apply();
  phone.addEventListener?.("change", apply);
  const stopWatching = watchOverlays();
  /* The keyboard, a rotation or a shorter list can leave the page past its end or sideways: bring it back in range. */
  let timer: number | undefined;
  const settle = () => {
    win.clearTimeout(timer);
    timer = win.setTimeout(() => {
      if (!pageScrollOn() || lockedY !== null || editing(win)) return;
      const max = Math.max(0, root().scrollHeight - win.innerHeight);
      if (win.scrollX || win.scrollY > max + 1) win.scrollTo({ top: Math.min(win.scrollY, max), left: 0, behavior: "instant" });
    }, 150);
  };
  const targets: [EventTarget | null | undefined, string][] = [
    [win, "resize"], [win, "orientationchange"], [win.visualViewport, "resize"], [win.document, "focusout"],
  ];
  for (const [target, type] of targets) target?.addEventListener(type, settle);
  return () => {
    win.clearTimeout(timer);
    for (const [target, type] of targets) target?.removeEventListener(type, settle);
    stopWatching();
    win.removeEventListener("scroll", onScroll, true);
    phone.removeEventListener?.("change", apply);
    root().classList.remove(PAGE_SCROLL_CLASS);
    win.history.scrollRestoration = restoration ?? "auto";
  };
}

/** A text field is being edited: the keyboard moves the page on purpose. */
export function editing(win: Window = window): boolean {
  return Boolean(win.document.activeElement?.matches(
    'textarea, select, [contenteditable=""], [contenteditable="true"], input:not([type="range"], [type="checkbox"], [type="radio"])'));
}
