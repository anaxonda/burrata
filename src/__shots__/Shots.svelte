<script lang="ts">
  import TrackList from "../TrackList.svelte";
  import SelectionBar from "../SelectionBar.svelte";
  import ActionSheet from "../ActionSheet.svelte";
  import { buildActionGroups } from "../lib/track-actions";
  import type { Track } from "../lib/types";
  const mode = new URLSearchParams(location.search).get("mode") ?? "mixed";
  const mk = (i: number, extra: Partial<Track> = {}): Track => ({ id: `t${i}`, title: ["Amor en Francia", "Blue Hour", "Night Crossing", "Long Title For A Rather Verbose Recording Name", "Short"][i % 5]!, artist: i % 2 ? "Quantic, Nidia Gongora" : "Example Artist", album: "Fixture Album", durationSeconds: 180 + i * 7, provider: "local", providerId: `p${i}`, favorite: i === 1, ...extra } as Track);
  const tracks: Track[] = [mk(0, { playCount: 999_000_000 } as never), mk(1, { durationSeconds: undefined } as never), mk(2, { playCount: 12 } as never), mk(3), mk(4, { durationSeconds: undefined } as never)];
  const noop = () => {};
  const actions = { play: noop, next: noop, queue: noop, playlist: noop, like: noop, download: noop, selectAll: noop, invert: noop, remove: noop, share: noop, note: noop, bookmark: noop, merge: noop } as never;
  const trackGroups = buildActionGroups("track", { play: noop, next: noop, queue: noop, favorite: noop, playlist: noop, artist: noop, album: noop, details: noop, note: noop, download: noop, share: noop } as never, { contexts: ["playlist"] });
</script>
<main style="padding:12px;min-height:100vh;background:var(--bg,#111)">
  {#if mode === "popover"}<ActionSheet label="Track actions" title="Amor en Francia" subtitle="Quantic, Nidia Gongora" groups={trackGroups} anchor={{ x: 220, y: 90 }} forcePhone={false} onClose={noop} />
  {:else if mode === "sheet"}<ActionSheet label="Track actions" title="Amor en Francia" subtitle="Quantic, Nidia Gongora" groups={trackGroups} forcePhone={true} onClose={noop} />
  {:else if mode === "selection"}
    <TrackList {tracks} selectable selectionMode={true} />
    <SelectionBar count={3} {actions} onCancel={noop} removeLabel="Remove from playlist" />
  {:else}<TrackList {tracks} />{/if}
</main>
