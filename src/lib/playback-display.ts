export type PlaybackTitleMode = "current" | "full";
export type PlaybackArtworkMode = "set" | "detected" | "both";

export interface PlaybackDisplayPreference {
  title: PlaybackTitleMode;
  artwork: PlaybackArtworkMode;
}

export const PLAYBACK_DISPLAY_KEY = "burrata.playback-display.v1";
export function defaultPlaybackDisplay(detectionEnabled: boolean): PlaybackDisplayPreference {
  return detectionEnabled ? { title: "current", artwork: "detected" } : { title: "full", artwork: "set" };
}

export function readPlaybackDisplay(storage: Pick<Storage, "getItem">): PlaybackDisplayPreference | null {
  try {
    const raw = storage.getItem(PLAYBACK_DISPLAY_KEY);
    const value = raw ? JSON.parse(raw) : null;
    if ((value?.title !== "current" && value?.title !== "full")
        || (value.artwork !== "detected" && value.artwork !== "set" && value.artwork !== "both")) return null;
    return { title: value.title, artwork: value.artwork };
  } catch {
    return null;
  }
}

export function displayPlaybackText(
  preference: PlaybackTitleMode,
  full: { title: string; artist: string },
  canDisplayCurrent: boolean,
  detected?: { title: string; artist: string } | null,
  chapter?: { title: string; artist?: string } | null,
): { title: string; artist: string } {
  if (preference !== "current" || !canDisplayCurrent) return full;
  if (detected?.title.trim()) return { title: detected.title, artist: detected.artist.trim() || full.artist };
  if (chapter?.title.trim()) return { title: chapter.title, artist: chapter.artist?.trim() || full.artist };
  return full;
}
