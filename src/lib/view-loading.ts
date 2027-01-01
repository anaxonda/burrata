/** Share an in-flight view import with any caller waiting for it to mount.
 * A failed import is retried the next time the user opens the view. */
export function onDemand<T>(load: () => Promise<T>): () => Promise<T> {
  let pending: Promise<T> | undefined;
  return () => pending ??= load().catch(error => {
    pending = undefined;
    throw error;
  });
}

/** Warm only Search. Avoid speculative transfers on a constrained connection
 * and leave other views to their normal lazy loaders. */
export function warmPhoneSearch(load: () => Promise<unknown>): () => void {
  const connection = (navigator as Navigator & { connection?: { saveData?: boolean; effectiveType?: string } }).connection;
  let cancelled = false;
  const warm = () => {
    if (cancelled || document.hidden || connection?.saveData || ["slow-2g", "2g"].includes(connection?.effectiveType ?? "")) return;
    void load().catch(() => undefined);
  };
  const idle = typeof window.requestIdleCallback === "function";
  const handle = idle ? window.requestIdleCallback(warm, { timeout: 4000 }) : window.setTimeout(warm, 2500);
  return () => {
    cancelled = true;
    if (idle) window.cancelIdleCallback?.(handle);
    else window.clearTimeout(handle);
  };
}
