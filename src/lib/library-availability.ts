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

export function trackAvailabilityLabel(track: Track, streamVerified: boolean): string | null {
  const presence = filePresence(track);
  if (presence === "present") return "Downloaded";
  if (presence !== "missing") return null;
  return streamVerified ? "Not on disk · streams" : "Not available";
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
