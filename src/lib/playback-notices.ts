import { classifyPlaybackFailure } from "./playback-failure";
import { shortArtistCredit } from "./track-display";
import type { NativePlaybackFailure, PlayAnywayOffer } from "./types";

/** Mirrors playback_failure::YOUTUBE_SUPPORT_OUTDATED in the backend. */
export const YOUTUBE_SUPPORT_OUTDATED =
  "YouTube support may be out of date; update yt-dlp in Settings → Troubleshooting";

/** Prefer the backend's structured flag; the fixed message is the legacy fallback. */
export function failureNeedsYtDlpUpdate(failure: unknown): boolean {
  if (typeof failure === "string") return failure.trim() === YOUTUBE_SUPPORT_OUTDATED;
  if (!failure || typeof failure !== "object") return false;
  const row = failure as { needsYtDlpUpdate?: unknown; reason?: unknown };
  if (typeof row.needsYtDlpUpdate === "boolean") return row.needsYtDlpUpdate;
  return typeof row.reason === "string" && row.reason.trim() === YOUTUBE_SUPPORT_OUTDATED;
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

/**
 * A validated "Play anyway" offer from a playback failure. Only an exact
 * YouTube video offered by the resolver for that same track qualifies.
 */
export function playAnywayOffer(failure: NativePlaybackFailure | null | undefined): PlayAnywayOffer | null {
  const offer = failure?.playAnyway;
  if (!failure?.trackId || !offer || typeof offer !== "object") return null;
  if (offer.provider !== "youtube" || typeof offer.candidateId !== "string") return null;
  const id = offer.candidateId.startsWith("youtube:") ? offer.candidateId.slice(8) : "";
  if (!/^[A-Za-z0-9_-]{11}$/.test(id) || offer.url !== `https://www.youtube.com/watch?v=${id}`) return null;
  if (typeof offer.title !== "string" || !offer.title.trim()) return null;
  return offer;
}

/** Timeouts and refused access are worth retrying with a different source. */
export function failureOffersAnotherSource(reason: unknown): boolean {
  if (typeof reason !== "string" || !reason.trim()) return false;
  const { category } = classifyPlaybackFailure(reason);
  return category === "timeout" || category === "source_access" || category === "network"
    || category === "recording_identity_mismatch" || category === "unsupported_audio";
}

function clock(seconds: number): string {
  const total = Math.round(seconds);
  return `${Math.floor(total / 60)}:${String(total % 60).padStart(2, "0")}`;
}

/** Short description of the offered source for the button tooltip. */
export function playAnywayDescription(offer: PlayAnywayOffer): string {
  const parts = [offer.title.trim()];
  if (offer.uploader?.trim()) parts.push(`by ${offer.uploader.trim()}`);
  if (typeof offer.durationSeconds === "number" && Number.isFinite(offer.durationSeconds) && offer.durationSeconds > 0) parts.push(`(${clock(offer.durationSeconds)})`);
  return `Play this unverified source and remember it for this recording: ${parts.join(" ")}`;
}
