import { isCatalogSelection } from "./source-lock";
import type { LocalAsset, Track } from "./types";

type Presence = "present" | "missing" | "unverified";

export function filePresence(file: LocalAsset | Track): Presence {
  // Web clients and the phone get file records without their path, so a reported presence counts on its own.
  const presence = (file as { presence?: Presence }).presence;
  if (presence) return presence;
  if ("path" in file) return "unverified";
  return file.localAvailability === "available" ? "present"
    : file.localAvailability === "missing" ? "missing" : "unverified";
}

export const MARK_MISSING_DOWNLOADS = Symbol("mark-missing-downloads");

function canPlayOnline(track: Track): boolean {
  const online = (url: unknown) => typeof url === "string" && /^https?:\/\//i.test(url);
  if (online(track.sourceUrl) || online(track.playbackRange?.sourceUrl)) return true;
  // Catalog recordings can be matched even without a saved playback URL.
  if (isCatalogSelection(track) || ["youtube", "youtube-music", "youtube_music", "radio_song", "soundcloud", "bandcamp", "jellyfin", "subsonic", "deezer", "itunes", "applemusic", "tidal", "lastfm"].includes(track.provider)) return true;
  const data = track.provenance as { sourceUrl?: string; audioCandidate?: { url?: string }; portablePlaybackSource?: { sourceId?: string }; sources?: unknown[] } | null;
  return online(data?.sourceUrl) || online(data?.audioCandidate?.url) || Boolean(data?.portablePlaybackSource?.sourceId)
    || (Array.isArray(data?.sources) && data.sources.some(source => {
      const item = source as { url?: string; sourceUrl?: string } | null;
      return online(source) || online(item?.url) || online(item?.sourceUrl);
    }));
}

export function trackAvailabilityLabel(track: Track, markMissing = false, knownOnline = false): string | null {
  const presence = filePresence(track);
  if (presence === "present") return "Downloaded";
  if (presence !== "missing") return null;
  if (!knownOnline && !canPlayOnline(track)) return "File missing";
  return markMissing ? "File missing · streams" : null;
}

export function deduplicateTrackFiles(assets: readonly LocalAsset[]): LocalAsset[] {
  const groups = new Map<string, LocalAsset>();
  for (const asset of assets) {
    // Without a path two records of the same content may be separate copies: keep both.
    const path = (asset.path ?? "").replace(/\\/g, "/");
    const family = path.replace(/(?: \(\d+\)|-\d+)(?=\.[^.\/]+$)/, "");
    const key = asset.hash && path ? JSON.stringify([asset.hash, family]) : asset.id;
    const existing = groups.get(key);
    if (!existing || filePresence(asset) === "present" && filePresence(existing) !== "present") {
      groups.set(key, asset);
    }
  }
  return [...groups.values()];
}
