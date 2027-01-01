<script lang="ts">
  import ReleaseView from "./ReleaseView.svelte";
  import type { ArtistReleaseRef } from "./lib/artist-types";
  import type { LoadDiscogsHistory } from "./lib/discogs-release-history";
  import type { Track } from "./lib/types";
  let { release, tracks, onSaveToLibrary, onSaveCompleteAlbum, loadDiscogsHistory }: { release: ArtistReleaseRef; tracks: Track[]; loadDiscogsHistory?: LoadDiscogsHistory; onSaveToLibrary?: (tracks: Track[]) => Promise<void>; onSaveCompleteAlbum?: (tracks: Track[], release: ArtistReleaseRef) => Promise<void> } = $props();
  let activeRelease = $state<ArtistReleaseRef>();
  $effect(() => { if (!activeRelease) activeRelease = release; });
  export function setRelease(next: ArtistReleaseRef) { activeRelease = next; }
</script>
{#if activeRelease}<ReleaseView release={activeRelease} {tracks} {onSaveToLibrary} {onSaveCompleteAlbum} {loadDiscogsHistory} />{/if}
