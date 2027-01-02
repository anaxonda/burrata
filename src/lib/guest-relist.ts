import { GUEST_SEARCH_SOURCES } from "./guest-search";
import type { Track } from "./types";

type Call = (tool: string, args: Record<string, unknown>, signal: AbortSignal) => Promise<unknown>;

/** A lookup that found nothing is tried again after this long. */
export const GUEST_RELIST_RETRY_MS = 10 * 60_000;

type Concert = { artistId?: string; showId?: string; date?: string };

/** The request a guest makes anyway that lists this song again: the concert, the album page or a search. */
function lookup(track: Track): [string, Record<string, unknown>] | null {
  const provenance = (track.provenance ?? {}) as Record<string, unknown>;
  if (track.provider === "relisten") {
    const { artistId, showId, date } = (provenance.concert ?? {}) as Concert;
    return artistId && showId && date ? ["get_live_show", { artistId, showId, date }] : null;
  }
  if (track.provider === "catalog") {
    const provider = provenance.catalogProvider;
    const sourceUrl = String(provenance.requestedReleaseSourceUrl ?? provenance.sourceUrl ?? "");
    const id = provider === "monochrome" ? String(provenance.releaseId ?? "") : (sourceUrl.split("/").pop() ?? "");
    if (!id || !["monochrome", "musicbrainz", "discogs"].includes(String(provider))) return null;
    return ["get_release_tracks", {
      release: { release: { provider, id }, title: track.album ?? track.title, sourceUrl, credits: [] },
      ...(provider === "monochrome" ? { artist: provenance.catalogArtist } : {}),
    }];
  }
  if (!track.title || !GUEST_SEARCH_SOURCES.some((source) => source.id === track.provider)) return null;
  return ["search_source", { query: `${track.artist} ${track.title}`.trim(), sourceIds: [track.provider], kinds: ["track"] }];
}

/** Whether the answer holds this very song, wherever the tool puts its rows. */
function names(answer: unknown, id: string, depth = 0): boolean {
  if (!answer || typeof answer !== "object" || depth > 6) return false;
  if ((answer as { id?: unknown }).id === id) return true;
  return Object.values(answer).some((value) => names(value, id, depth + 1));
}

/**
 * An old like or history entry the host no longer lists for guests: the guest's normal request is repeated,
 * which lists the song again. True only when the same song comes back. One request at a time per song, none
 * for ten minutes after one that failed, and none where the guest may not look.
 */
export function guestRelist(call: Call, now: () => number = Date.now): (track: Track, signal: AbortSignal) => Promise<boolean> {
  const asked = new Map<string, { found: Promise<boolean>; failedAt?: number }>();
  return (track, signal) => {
    const earlier = asked.get(track.id);
    if (earlier && (earlier.failedAt === undefined || now() - earlier.failedAt < GUEST_RELIST_RETRY_MS)) return earlier.found;
    const request = lookup(track);
    if (!request) return Promise.resolve(false);
    const entry: { found: Promise<boolean>; failedAt?: number } = {
      found: call(request[0], request[1], signal).then((answer) => names(answer, track.id), () => false),
    };
    entry.found = entry.found.then((found) => {
      // A later refusal of a song listed again may ask again: its listing can have gone since.
      if (found) asked.delete(track.id);
      else entry.failedAt = now();
      return found;
    });
    asked.set(track.id, entry);
    return entry.found;
  };
}
