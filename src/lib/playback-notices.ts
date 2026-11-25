import { shortArtistCredit } from "./track-display";

/** Mirrors playback_failure::YOUTUBE_SUPPORT_OUTDATED in the backend. */
export const YOUTUBE_SUPPORT_OUTDATED =
  "YouTube support may be out of date; update yt-dlp in Settings → Troubleshooting";

export function failureNeedsYtDlpUpdate(reason: unknown): boolean {
  return typeof reason === "string" && reason.trim() === YOUTUBE_SUPPORT_OUTDATED;
}

/**
 * Plain-language skip notice: "Couldn't play {title} by {artist}: {reason}".
 * Long artist credits are shortened; inputs must already be sanitized.
 */
export function plainSkipMessage(title: string, artist: string | null, reason: string): string {
  const shown = artist ? shortArtistCredit(artist).text : "";
  const cleanReason = reason.trim().replace(/\.$/, "");
  return `Couldn't play ${title}${shown ? ` by ${shown}` : ""}: ${cleanReason}.`;
}
