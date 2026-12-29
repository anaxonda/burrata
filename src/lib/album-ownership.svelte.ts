import { createOwnershipCache, ownedTrackIds } from "./local-ownership";
import { call } from "./api";
import { webDevice } from "./web-device.svelte";
import type { ArtistReleaseRef } from "./artist-types";
import type { Track } from "./types";

interface AlbumOwnershipInput {
  key: string;
  tracks: readonly Track[];
  total?: number | null;
  partial?: boolean;
  release?: ArtistReleaseRef["release"];
}

export function albumOwnershipCounts(albums: () => readonly AlbumOwnershipInput[], throttleMs = 0) {
  const cache = createOwnershipCache(call);
  const empty = new Set<string>();
  let snapshots = $state<Record<string, { label?: string; ids: ReadonlySet<string> }>>({});
  let revision = $state(0);
  $effect(() => {
    const refresh = () => { cache.clear(); revision++; };
    window.addEventListener("library-changed", refresh);
    window.addEventListener("ownership-changed", refresh);
    const refreshRelease = () => { if (albums().some(item => item.release)) refresh(); };
    window.addEventListener("library-entities-refreshed", refreshRelease);
    return () => {
      window.removeEventListener("library-changed", refresh);
      window.removeEventListener("ownership-changed", refresh);
      window.removeEventListener("library-entities-refreshed", refreshRelease);
    };
  });
  $effect(() => {
    void revision;
    const loaded = webDevice.hostTool("local_ownership") ? albums().filter(item => item.tracks.length) : [];
    let active = true;
    const check = () => void Promise.all([
      cache.read(loaded.flatMap(item => item.tracks)),
      Promise.all(loaded.map(item => {
        if (!item.release || item.tracks.length > 500 || !webDevice.hostTool("list_release_owned_tracks")) return [];
        return call<string[]>("list_release_owned_tracks", {
          provider: item.release.provider, releaseId: item.release.id,
          listingIds: item.tracks.map(track => track.id),
        }).catch(() => []);
      })),
    ]).then(([decisions, linked]) => {
      if (!active) return;
      let offset = 0;
      const counts: typeof snapshots = {};
      for (const [index, item] of loaded.entries()) {
        const total = item.tracks.length;
        const rows = decisions.slice(offset, offset + total);
        offset += total;
        const complete = !item.partial && (item.total == null || item.total === total) && rows.every(row => row !== undefined);
        const confirmed = new Set(Array.isArray(linked[index]) ? linked[index] : []);
        const countsById = new Map<string, number>();
        for (const { id } of item.tracks) countsById.set(id, (countsById.get(id) ?? 0) + 1);
        const ownsLinkedOccurrence = (id: string) => countsById.get(id) === 1 && confirmed.has(id);
        const ids = ownedTrackIds(item.tracks, rows);
        for (const { id } of item.tracks) if (ownsLinkedOccurrence(id)) ids.add(id);
        const ownedCount = item.tracks.filter((track, i) => rows[i]?.status === "owned" || ownsLinkedOccurrence(track.id)).length;
        counts[item.key] = {
          label: complete && ownedCount > 0 ? `${ownedCount} of ${total} owned` : undefined,
          ids,
        };
      }
      snapshots = counts;
    });
    let timer: ReturnType<typeof setTimeout> | undefined;
    if (!loaded.length) snapshots = {};
    else if (throttleMs) timer = setTimeout(check, throttleMs);
    else check();
    return () => { active = false; clearTimeout(timer); };
  });
  return { label: (key: string) => snapshots[key]?.label, ids: (key: string) => snapshots[key]?.ids ?? empty };
}
