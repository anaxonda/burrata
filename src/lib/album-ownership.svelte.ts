import { createOwnershipCache, ownedTrackIds } from "./local-ownership";
import { call } from "./api";
import type { Track } from "./types";

interface AlbumOwnershipInput {
  key: string;
  tracks: readonly Track[];
  total?: number | null;
  partial?: boolean;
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
    return () => {
      window.removeEventListener("library-changed", refresh);
      window.removeEventListener("ownership-changed", refresh);
    };
  });
  $effect(() => {
    void revision;
    const loaded = albums().filter(item => item.tracks.length);
    let active = true;
    const check = () => void cache.read(loaded.flatMap(item => item.tracks)).then(decisions => {
      if (!active) return;
      let offset = 0;
      const counts: typeof snapshots = {};
      for (const item of loaded) {
        const total = item.tracks.length;
        const rows = decisions.slice(offset, offset + total);
        offset += total;
        const complete = !item.partial && (item.total == null || item.total === total) && rows.every(row => row !== undefined);
        counts[item.key] = {
          label: complete ? `${rows.filter(row => row?.status === "owned").length} of ${total} owned` : undefined,
          ids: ownedTrackIds(item.tracks, rows),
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
