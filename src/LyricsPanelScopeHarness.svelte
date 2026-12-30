<script lang="ts">
  import { untrack } from "svelte";
  import LyricsPanel, { type CurrentTrackLyrics, type LyricsSyncResult } from "./LyricsPanel.svelte";
  import type { RadioLyrics } from "./lib/radio-lyrics";
  import type { Track } from "./lib/types";
  let { initialTrack, loadLyrics, chooseLyrics, syncLyrics, initialPosition = 0, initialPlaying = false, outputDelayMs = 0, onSeek, pinned = false, initialRadio, onStation, onRadioLyricsShown }: { initialTrack: Track; chooseLyrics?: () => Promise<CurrentTrackLyrics>; loadLyrics: () => Promise<CurrentTrackLyrics>; syncLyrics?: () => Promise<LyricsSyncResult | null>; initialPosition?:number; initialPlaying?:boolean; outputDelayMs?:number; onSeek?:(seconds:number)=>void; pinned?:boolean; initialRadio?:RadioLyrics|null; onStation?:boolean; onRadioLyricsShown?:()=>void } = $props();
  let track = $state(untrack(()=>initialTrack));
  let position = $state(untrack(()=>initialPosition));
  let playing = $state(untrack(()=>initialPlaying));
  let radio = $state.raw(untrack(()=>initialRadio));
  export function replaceRadio(next: RadioLyrics | null) { radio = next; }
  let playbackIdentity = $state("first");
  export function replacePlaybackIdentity(next: string) { playbackIdentity = next; }
  export function replacePlaying(next:boolean) { playing=next; }
  export function seek(next:number) { position=next; playbackIdentity=`seek-${next}`; }
  export function replaceTrack(next: Track) { track = next; }
  export function replacePosition(next:number) { position=next; }
</script>
<LyricsPanel syncScope={playbackIdentity} {onStation} {radio} {onRadioLyricsShown} {track} {chooseLyrics} absolutePosition={position} {loadLyrics} {syncLyrics} {playing} {playbackIdentity} {outputDelayMs} {onSeek} {pinned} />
