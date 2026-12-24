import { pageScrollOn } from "./page-scroll";

/**
 * Phone hero pages: Back lives in the hero (`.hero-back`). The page's sticky filter row takes it over only while the row
 * is pinned to the top and the hero's own Back has scrolled away. Styling: `[data-hero-row]` in phone-layout.css.
 */
export function heroRow(node: HTMLElement, enabled: boolean = true) {
  let stop = () => unmark();
  function unmark() { node.removeAttribute("data-hero-row"); node.removeAttribute("data-pinned"); }
  function start() {
    node.setAttribute("data-hero-row", "");
    let root: HTMLElement | null = node.parentElement;
    while (root && !/(auto|scroll)/.test(getComputedStyle(root).overflowY)) root = root.parentElement;
    // In page-scroll mode no ancestor scrolls: the document does, and the window is the view.
    const page = !root && pageScrollOn();
    if (!root && !page) return;
    const scroller = root ?? document.documentElement;
    const events: HTMLElement | Window = root ?? window;
    let frame = 0;
    const update = () => {
      frame = 0;
      const top = page ? 0 : scroller.getBoundingClientRect().top;
      const stuckAt = (parseFloat(getComputedStyle(node).top) || 0) + (parseFloat(getComputedStyle(scroller).paddingTop) || 0);
      const hero = scroller.querySelector(".hero-back");
      node.toggleAttribute("data-pinned", (page ? window.scrollY : scroller.scrollTop) > 0 && node.getBoundingClientRect().top - top <= stuckAt + 1
        && (!hero || hero.getBoundingClientRect().bottom - top <= stuckAt + 1));
    };
    const schedule = () => { if (!frame) frame = requestAnimationFrame(update); };
    events.addEventListener("scroll", schedule, { passive: true });
    window.addEventListener("resize", schedule);
    schedule();
    stop = () => {
      if (frame) cancelAnimationFrame(frame);
      events.removeEventListener("scroll", schedule);
      window.removeEventListener("resize", schedule);
      unmark();
      stop = unmark;
    };
  }
  if (enabled) start();
  return {
    update(next: boolean = true) { if (next !== node.hasAttribute("data-hero-row")) { if (next) start(); else stop(); } },
    destroy() { stop(); },
  };
}
