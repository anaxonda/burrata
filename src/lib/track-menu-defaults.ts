import type { Track } from "./types";

/**
 * Provided once by the app: the shared handlers every track menu falls back to, so any context offers the full
 * canonical set (Add to playlist, Track information, Go to artist/album, Like, Download, radio, YouTube search, notes)
 * without each call site passing them. A call site's own prop still wins (for example a playlist's note position).
 */
export const TRACK_MENU_DEFAULTS = Symbol("track-menu-defaults");
export type TrackMenuDefaults = {
  copyYouTube?: (track: Track) => void;
  play?: (track: Track) => void;
  playlist?: (track: Track) => void;
  details?: (track: Track) => void;
  artist?: (track: Track) => void;
  /** Returns a handler, or undefined when the track has no album target. */
  album?: (track: Track) => (() => void) | undefined;
  favorite?: (track: Track) => void;
  download?: (track: Track) => void;
  radio?: (track: Track) => void;
  searchYouTube?: (track: Track) => void;
  note?: (track: Track) => void;
  next?: (track: Track) => void;
  queue?: (track: Track) => void;
};
