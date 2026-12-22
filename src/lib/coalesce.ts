/**
 * Wraps a refresh that answers server events. It runs at most once at a time, then rests for `gapMs`;
 * any number of calls made meanwhile become one more run. An event flood therefore costs one request
 * set per gap instead of one per event.
 */
export function coalesce(task: () => Promise<unknown>, gapMs: number): () => void {
  let running = false;
  let again = false;
  const run = async () => {
    running = true;
    do {
      again = false;
      try { await task(); } catch { /* the next event tries again */ }
      await new Promise((resolve) => setTimeout(resolve, gapMs));
    } while (again);
    running = false;
  };
  return () => {
    if (running) again = true;
    else void run();
  };
}
