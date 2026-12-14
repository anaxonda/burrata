import type { Track } from "./types";

/**
 * A Soulseek search result is a file on someone else's machine: it cannot be
 * played until it has been downloaded, so its row offers Download (and no Play).
 */
export function isUndownloadedSoulseek(track: Pick<Track, "provider" | "localPath" | "localAvailability">, sourceId?: string): boolean {
  if (track.provider !== "slskd" && sourceId !== "soulseek") return false;
  return !track.localPath && track.localAvailability !== "available";
}
