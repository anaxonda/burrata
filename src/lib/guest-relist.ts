import { GUEST_SEARCH_SOURCES } from "./guest-search";
import type { Track } from "./types";

type Search = (args: Record<string, unknown>, signal: AbortSignal) => Promise<{ results: { track?: Track | null }[] }>;

/**
 * An old like or history entry the host no longer lists for guests: the guest's normal search is repeated with
 * the stored artist and title, which lists the song again. True only when the same song comes back. At most one
 * search per song, and none where the guest may not search.
 */
export function guestRelist(search: Search): (track: Track, signal: AbortSignal) => Promise<boolean> {
  const asked = new Map<string, Promise<boolean>>();
  return (track, signal) => {
    let found = asked.get(track.id);
    if (!found) {
      if (!track.title || !GUEST_SEARCH_SOURCES.some((source) => source.id === track.provider)) return Promise.resolve(false);
      found = search({ query: `${track.artist} ${track.title}`.trim(), sourceIds: [track.provider], kinds: ["track"] }, signal)
        .then((page) => page.results.some((row) => row.track?.id === track.id), () => false);
      asked.set(track.id, found);
    }
    return found;
  };
}
