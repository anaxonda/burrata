import type { Track } from "./types";

type RadioPlayback = { failed?: boolean };

/** True when the last attempt to play this saved radio song found no source. */
export function radioSongPlayFailed(track: Pick<Track, "provenance">): boolean {
  return (track.provenance as { radioPlayback?: RadioPlayback } | null)?.radioPlayback?.failed === true;
}

/** A radio song is marked "Needs a source" only when it genuinely cannot play: not matched to a confirmed
 *  catalog recording and the last play attempt failed. Unconfirmed-but-playable songs show nothing. */
export function radioSongNeedsSource(track: Pick<Track, "provider" | "provenance">): boolean {
  if (track.provider !== "radio_song") return false;
  if ((track.provenance as { catalog?: { verified?: boolean } } | null)?.catalog?.verified === true) return false;
  return radioSongPlayFailed(track);
}
