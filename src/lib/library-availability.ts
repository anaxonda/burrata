import type { LocalAsset, Track } from "./types";

type Presence = "present" | "missing" | "unverified";

export function filePresence(file: LocalAsset | Track): Presence {
  if ("path" in file) {
    const presence = (file as LocalAsset & { presence?: Presence }).presence;
    return presence ?? "unverified";
  }
  return file.localAvailability === "available" ? "present"
    : file.localAvailability === "missing" ? "missing" : "unverified";
}

export function trackAvailabilityLabel(track: Track, streamVerified: boolean): string | null {
  const presence = filePresence(track);
  if (presence === "present") return "Downloaded";
  if (presence !== "missing") return null;
  return streamVerified ? "Not on disk · streams" : "Not available";
}

export function deduplicateTrackFiles(assets: readonly LocalAsset[]): LocalAsset[] {
  const groups = new Map<string, LocalAsset>();
  for (const asset of assets) {
    const path = asset.path.replace(/\\/g, "/");
    const family = path.replace(/(?: \(\d+\)|-\d+)(?=\.[^.\/]+$)/, "");
    const key = asset.hash ? JSON.stringify([asset.hash, family]) : asset.id;
    const existing = groups.get(key);
    if (!existing || filePresence(asset) === "present" && filePresence(existing) !== "present") {
      groups.set(key, asset);
    }
  }
  return [...groups.values()];
}
