import { prefersReducedMotion } from "./phone-motion";
import { pageScrollOn, pageScrollTo, pageTop } from "./page-scroll";

/** Track scroll owners, not every row in a page. Capture also sees non-bubbling
 * nested scroll events. Weak references never keep an unmounted page alive. */
export function trackTabScroll(root: HTMLElement) {
  const owners = new Set<WeakRef<HTMLElement>>();
  const references = new WeakMap<HTMLElement, WeakRef<HTMLElement>>();
  function prune() {
    for (const reference of owners) {
      const element = reference.deref();
      if (!element || !root.contains(element)) owners.delete(reference);
    }
  }
  function onScroll(event: Event) {
    const element = event.target;
    if (!(element instanceof HTMLElement) || element === root) return;
    let reference = references.get(element);
    if (element.scrollTop <= 0) {
      if (reference) owners.delete(reference);
      return;
    }
    if (!reference) {
      reference = new WeakRef(element);
      references.set(element, reference);
    }
    if (!owners.has(reference)) { prune(); owners.add(reference); }
  }
  root.addEventListener("scroll", onScroll, { capture: true, passive: true });
  return {
    scrollToTop(): boolean {
      prune();
      // Read all candidate geometry before writing scroll positions. Main is
      // always checked, including a programmatic scroll whose event is pending.
      const candidates = [root, ...Array.from(owners, reference => reference.deref()).filter((element): element is HTMLElement => Boolean(element))];
      const scrolled = candidates.filter(element => element.scrollTop > 0 && element.scrollHeight > element.clientHeight);
      const behavior = prefersReducedMotion() ? "instant" : "smooth";
      for (const element of scrolled) element.scrollTo({ top: 0, behavior });
      // In page-scroll mode the page itself is what has scrolled.
      const page = pageScrollOn() && pageTop() > 0;
      if (page) pageScrollTo(0, behavior);
      return page || scrolled.length > 0;
    },
    destroy() {
      root.removeEventListener("scroll", onScroll, true);
      owners.clear();
    },
  };
}
