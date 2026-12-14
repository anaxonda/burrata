import type { Track } from "./types";

/** Provided once by the app: lets any track menu or the Track info panel show "Bookmarks (N)" and open the list. */
export const TRACK_BOOKMARKS = Symbol("track-bookmarks");
export type TrackBookmarksContext = {
  count: (track: Track) => Promise<number>;
  open: (track: Track) => void;
};
