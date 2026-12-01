export function createOwnershipVisibility() {
  let seen = $state(new Set<string>());
  const waiting = new Map<Element, string>();
  let observer: IntersectionObserver | undefined;

  function mark(key: string) {
    if (!seen.has(key)) seen = new Set(seen).add(key);
  }

  function unobserve(node: Element) {
    waiting.delete(node);
    observer?.unobserve(node);
    if (!waiting.size) {
      observer?.disconnect();
      observer = undefined;
    }
  }

  return {
    mark,
    has: (key: string) => seen.has(key),
    observe(node: HTMLElement, key: string) {
      if (!key || typeof IntersectionObserver !== "function" || seen.has(key)) return () => {};
      observer ??= new IntersectionObserver(entries => {
        for (const entry of entries) {
          const visibleKey = waiting.get(entry.target);
          if (!entry.isIntersecting || !visibleKey) continue;
          mark(visibleKey);
          unobserve(entry.target);
        }
      });
      waiting.set(node, key);
      observer.observe(node);
      return () => unobserve(node);
    },
  };
}

export interface OwnershipVisibilityTarget {
  key: string;
  observe: ReturnType<typeof createOwnershipVisibility>["observe"];
}

export function observeOwnershipCard(node: HTMLElement, target?: OwnershipVisibilityTarget) {
  let current: OwnershipVisibilityTarget | undefined;
  let stop: (() => void) | undefined;
  function update(next?: OwnershipVisibilityTarget) {
    if (next?.key === current?.key && next?.observe === current?.observe) return;
    stop?.();
    current = next;
    stop = next?.observe(node, next.key);
  }
  update(target);
  return { update, destroy: () => stop?.() };
}
