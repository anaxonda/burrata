<script lang="ts">
  /** For tests: lyrics whose place in the song moves. */
  import LyricsPanel from "./LyricsPanel.svelte";
  import type { Track } from "./lib/types";
  let { track, lines }: { track: Track; lines: { id: string; timeSeconds: number; text: string }[] } = $props();
  let at = $state(0);
</script>
{#each [12, 22] as second}<button data-at={second} onclick={() => { at = second; }}>{second}</button>{/each}
<LyricsPanel {track} absolutePosition={at} pinned wordLookup={{ manage: true, translate: true }} loadLyrics={async () => ({ status: "synced", provider: "lrclib", sourceHash: "h", lines })} />
