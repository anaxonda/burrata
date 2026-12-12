// Automatic paging for long lists: call `onMore` when the sentinel node comes within about one
// screen of the end of its scroll container. The visible "Load more" button stays as the fallback.
export interface AutoPageParams {
  /** Page more rows. Called at most once per distinct `key`, so a failing load falls back to the button. */
  onMore: () => void | Promise<unknown>;
  /** Changes whenever rows were appended (usually the loaded row count); re-arms the observer. */
  key: unknown;
  /** False while a page is loading or paging is unavailable. */
  enabled?: boolean;
  /** Fraction of the scroller height to prefetch ahead. Default 1 (one screen). */
  screens?: number;
}

export function scrollParent(node: HTMLElement): HTMLElement | null {
  for (let el = node.parentElement; el; el = el.parentElement) {
    const overflow = getComputedStyle(el).overflowY;
    if ((overflow === "auto" || overflow === "scroll" || overflow === "overlay") && el.scrollHeight > el.clientHeight - 1) return el;
    if (overflow === "auto" || overflow === "scroll") return el;
  }
  return null;
}

export function autoPage(node: HTMLElement, initial: AutoPageParams) {
  let params = initial;
  let observer: IntersectionObserver | undefined;
  let lastKey: unknown = Symbol("none");
  function arm() {
    observer?.disconnect();
    observer = undefined;
    if (params.enabled === false || typeof IntersectionObserver !== "function") return;
    const root = scrollParent(node);
    const margin = Math.max(200, Math.round((root?.clientHeight ?? (typeof window === "undefined" ? 800 : window.innerHeight)) * (params.screens ?? 1)));
    const current = new IntersectionObserver(entries => {
      if (observer !== current) return;
      if (!entries.some(entry => entry.isIntersecting)) return;
      if (params.enabled === false || Object.is(lastKey, params.key)) return;
      lastKey = params.key;
      void params.onMore();
    }, { root, rootMargin: `0px 0px ${margin}px 0px` });
    observer = current;
    observer.observe(node);
  }
  arm();
  return {
    update(next: AutoPageParams) { params = next; arm(); },
    destroy() { observer?.disconnect(); observer = undefined; },
  };
}

export interface PageSource {
  id: string;
  progress: string;
  load: () => Promise<unknown>;
}

/** One request per intersection. A provider must append rows or drain its
 * buffer before getting another automatic turn, even if its cursor changes. */
export function roundRobinPages() {
  let scope: unknown;
  let last = "";
  const attempted = new Map<string, string>();
  return (owner: unknown, sources: PageSource[], enabled: boolean): AutoPageParams => {
    if (owner !== scope) {
      scope = owner;
      last = "";
      attempted.clear();
    }
    const start = sources.findIndex(source => source.id === last) + 1;
    const next = [...sources.slice(start), ...sources.slice(0, start)]
      .find(source => attempted.get(source.id) !== source.progress);
    return {
      enabled: enabled && Boolean(next),
      key: JSON.stringify([owner, next?.id, next?.progress]),
      onMore() {
        if (!next || scope !== owner || attempted.get(next.id) === next.progress) return;
        last = next.id;
        attempted.set(last, next.progress);
        return next.load();
      },
    };
  };
}
