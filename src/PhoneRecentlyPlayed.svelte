<script lang="ts">
  /** Compact horizontal "Recently played" row at the top of the phone Library. */
  import ArtworkImage from "./ArtworkImage.svelte";
  import { trackArtworkSources } from "./lib/catalog-artwork";
  import type { Track } from "./lib/types";
  let { tracks, onPlay, onSeeAll, resume }: {
    tracks: Track[];
    resume?: { track: Track; at: string; play: () => void };
    onPlay: (track: Track, index: number) => void;
    onSeeAll: () => void;
  } = $props();
</script>

{#if tracks.length || resume}
  <section class="phone-recent" aria-label="Recently played">
    <div class="phone-recent-head">
      <h2>Recently played</h2>
      <button type="button" class="phone-recent-all" onclick={onSeeAll}>See all</button>
    </div>
    <ul class="phone-recent-row">
      {#if resume}
        <li>
          <button class="phone-recent-card" aria-label={"Continue " + resume.track.title + " at " + resume.at} onclick={resume.play}>
            <span class="phone-recent-art" aria-hidden="true"><ArtworkImage urls={trackArtworkSources(resume.track)} /></span>
            <strong>Continue · {resume.at}</strong>
            <small>{resume.track.title}</small>
          </button>
        </li>
      {/if}
      {#each tracks as track, index (`${track.id}:${index}`)}
        <li>
          <button type="button" class="phone-recent-card" aria-label={`Play ${track.title} by ${track.artist}`} onclick={() => onPlay(track, index)}>
            <span class="phone-recent-art" aria-hidden="true"><ArtworkImage urls={trackArtworkSources(track)} /></span>
            <strong>{track.title}</strong>
            <small>{track.artist}</small>
          </button>
        </li>
      {/each}
    </ul>
  </section>
{/if}

<style>
  .phone-recent { display: none; }
</style>
