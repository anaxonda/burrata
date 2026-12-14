/**
 * A server-backed client (browser or the Android app) sends a play queue in one request, and the daemon refuses
 * bodies past about 2 MB. A library of thousands of tracks is far larger, so the queue sent is a window of the list
 * around the chosen track, trimmed until it fits. The desktop app's own IPC has no such limit and sends everything.
 */
export const PLAY_QUEUE_WINDOW = 250;
const MAX_QUEUE_BYTES = 1_200_000;

export function windowPlayQueue<T>(tracks: T[], index: number, max = PLAY_QUEUE_WINDOW): { tracks: T[]; index: number } {
  if (tracks.length <= max) return { tracks, index };
  const at = Math.min(Math.max(index, 0), tracks.length - 1);
  let start = Math.max(0, at - Math.floor(max / 4));
  let end = Math.min(tracks.length, start + max);
  start = Math.max(0, end - max);
  let window = tracks.slice(start, end);
  let offset = at - start;
  // Rows can carry large provenance: drop from the far end until the request is safely under the limit.
  let bytes = JSON.stringify(window).length;
  while (bytes > MAX_QUEUE_BYTES && window.length > 1) {
    const dropFront = offset > window.length - 1 - offset;
    const gone = dropFront ? window[0] : window[window.length - 1];
    bytes -= JSON.stringify(gone).length + 1;
    if (dropFront) { window = window.slice(1); offset -= 1; } else window = window.slice(0, -1);
  }
  return { tracks: window, index: offset };
}
