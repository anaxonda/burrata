import { safeArtworkUrl } from "./artwork-url";

export type ArtworkLookup = {
  key: string;
  load: () => Promise<string | null>;
  validate?: (value: unknown) => string | null;
  /** For long lists: "there is none" is remembered too, and a row scrolled away before its turn is not asked for. */
  keepNone?: boolean;
};

const cache = new Map<string, string>();
const inFlight = new Map<string, Promise<string | null>>();
const waiting = new Set<() => void>();
const maxConcurrent = 2;

export function observeArtwork(node: HTMLElement, request: ArtworkLookup & { apply: (url: string) => void }) {
  let active = true, started = false;
  const apply = (url: string | null) => { if (active && url) request.apply(url); };

  function start() {
    if (!active || started) return;
    started = true;
    observer?.disconnect();
    const cached = cache.get(request.key);
    if (cached !== undefined) {
      apply(cached || null);
      return;
    }
    const existing = inFlight.get(request.key);
    if (existing) {
      void existing.then(apply);
      return;
    }
    let failed = false;
    const pending = Promise.resolve().then(request.load).then(request.validate ?? safeArtworkUrl).catch(() => { failed = true; return null; });
    inFlight.set(request.key, pending);
    void pending.then(url => {
      inFlight.delete(request.key);
      // A failed request is not "none": the row asks again next time.
      if (url || (request.keepNone && !failed)) {
        cache.set(request.key, url ?? "");
        if (cache.size > 400) cache.delete(cache.keys().next().value!);
      }
      apply(url);
      for (const next of waiting) {
        if (inFlight.size >= maxConcurrent) break;
        waiting.delete(next);
        next();
      }
    });
  }

  const schedule = () => {
    if (inFlight.size < maxConcurrent || cache.has(request.key) || inFlight.has(request.key)) start();
    else waiting.add(start);
  };
  const observer = typeof IntersectionObserver === "function" ? new IntersectionObserver(entries => {
    // Entries come oldest first: the last one says where the row is now.
    const visible = request.keepNone ? entries[entries.length - 1]?.isIntersecting : entries.some(entry => entry.isIntersecting);
    if (!visible) { waiting.delete(start); return; }
    if (!request.keepNone) observer?.disconnect();
    schedule();
  }, { rootMargin: "120px" }) : null;
  if (observer) observer.observe(node);
  else schedule();
  return { destroy() { active = false; observer?.disconnect(); waiting.delete(start); } };
}
