<script lang="ts">
  import ChapterLink from "./ChapterLink.svelte";
  import { chapterOrigin } from "./lib/chapter-origin";
  import type { Track } from "./lib/types";
  import { displayAlbum, trackDisplayVersion } from "./lib/track-display";
  import type { Snippet } from "svelte";
  import { playable } from "./lib/api";
  import { getContext } from "svelte";
  import { PLAYING_ARTWORK, type PlayingArtwork } from "./lib/playing-cover";
  import ArtworkImage from "./ArtworkImage.svelte";
  import { partyArtworkSources, queueArtworkLookup, trackArtworkSources } from "./lib/catalog-artwork";
  import type { PartyTrack } from "./lib/party";
  let { readOnly = false, track, playback, phoneRow = false, addedBy = null, own = false, current = false, actions, testId, onSelect, selectLabel, selectTestId }: {
    readOnly?: boolean;
    track: PartyTrack | Track;
    /** Phone queue row: artwork instead of a track number. */
    phoneRow?: boolean;
    playback?: { index: number; paused: boolean; buffering: boolean; onKey: (event: KeyboardEvent) => void; onClick: (event: MouseEvent) => void };
    addedBy?: string | null;
    /** Added by the person looking at the list: highlighted. */
    own?: boolean;
    current?: boolean;
    actions?: Snippet;
    testId?: string;
    /** The whole row is one button (the host's party screen: jump to this entry). */
    onSelect?: () => void;
    selectLabel?: string;
    selectTestId?: string;
  } = $props();
  const playingArtwork = getContext<PlayingArtwork | undefined>(PLAYING_ARTWORK);
  const origin = $derived(playback && "providerId" in track ? chapterOrigin(track) : null);
</script>

{#snippet copy()}
  {@const version = playback && "providerId" in track ? trackDisplayVersion(track) : ""}
  {@const album = playback && (origin ? origin.album : displayAlbum(track.album))}
  <span class:track-copy={!!playback} class:copy={!playback}>
    <strong class="bidi" class:bidi-line={!playback} class:line={!playback} dir="auto" title={playback ? undefined : [track.title ?? "Unknown", track.artist].filter(Boolean).join(" · ")}>{track.title ?? "Unknown track"}{version ? " (" + version + ")" : ""}</strong>
    <small class:line={!playback}><bdi>{track.artist || (playback ? "Unknown artist" : "")}</bdi>{#if origin && !origin.album}<ChapterLink {origin} separator />{:else if album}{" · "}<bdi>{album}</bdi>{/if}{#if addedBy && !playback}{track.artist || album ? " · " : ""}<span data-testid="party-added-by" class="by">added by {addedBy}</span>{/if}</small>
    {#if addedBy && playback}<small class="party-added-by">added by {addedBy}</small>{/if}
  </span>
{/snippet}

{#snippet body()}
  {@const covers = partyArtworkSources(track)}
  {#if track.artworkUrl}<img src={playable(track.artworkUrl)} alt="" width="44" height="44" />{:else}<span class="art" aria-hidden="true">{#if covers.length}<ArtworkImage urls={covers} />{:else}♫{/if}</span>{/if}
  {@render copy()}
{/snippet}

{#if playback}
  {@const label = current ? `${playback.buffering ? "Buffering" : playback.paused ? "Paused" : "Playing"} ${track.title}` : readOnly ? track.title : "Play " + track.title}
  {#snippet contents()}
    {#if phoneRow}
      {@const cover = playingArtwork?.(track.id)}
      {#if cover}
        <span class="art row-art"><ArtworkImage urls={[cover.url]} onArtworkError={cover.onError} generated={track as Track} generatedText={false} /></span>
      {:else if track.artworkUrl}
        <img class="row-art" src={playable(track.artworkUrl)} alt="" width="48" height="48" loading="lazy" />
      {:else}
        <span class="art row-art"><ArtworkImage urls={trackArtworkSources(track as Track)} artworkLookup={queueArtworkLookup(track as Track)} /></span>
      {/if}
    {:else}<span class="track-index">{current ? playback.buffering ? "…" : playback.paused ? "♪" : "♫" : String(playback.index + 1).padStart(2, "0")}</span>{/if}
    {@render copy()}
    {@render actions?.()}
  {/snippet}
  {#if origin && !origin.album}
    <div class="track-select chapter-row" class:own class:current>
      <button class="chapter-play" disabled={readOnly} onkeydown={playback.onKey} onclick={playback.onClick} aria-label={label}></button>
      {@render contents()}
    </div>
  {:else}
    <button class="track-select" class:own disabled={readOnly} class:current onkeydown={playback.onKey} onclick={playback.onClick}
      title={[track.title, track.artist].filter(Boolean).join(" · ")} aria-label={label}>{@render contents()}</button>
  {/if}
{:else}
  <li class="queue-row" class:own class:current data-testid={testId}>
    {#if onSelect}
      <button type="button" class="row-select" data-testid={selectTestId} aria-label={selectLabel} onclick={onSelect}>{@render body()}</button>
    {:else}{@render body()}{/if}
    {#if actions}<span class="actions">{@render actions()}</span>{/if}
  </li>
{/if}

<style>
  .chapter-row { position:relative; }
  .chapter-play { position:absolute; inset:0; background:transparent; border:0; }
  .chapter-row .track-copy small { display:flex; align-items:baseline; overflow:visible; gap:4px; min-width:0; }
  .chapter-row small bdi { max-width:50%; overflow:hidden; text-overflow:ellipsis; }
  .track-select:disabled { opacity: 1; cursor: default; }
  .track-select.own .party-added-by { color: var(--party); font-weight: 600; }
  .track-select { display: flex; align-items: center; gap: 10px; flex: 1; min-width: 0; padding: 6px; background: transparent; text-align: left; }
  .track-index { flex: 0 0 27px; color: var(--muted); font-size: 10px; font-variant-numeric: tabular-nums; text-align: center; }
  .track-select.current .track-index { color: var(--accent); }
  .track-copy { display: grid; flex: 1; min-width: 0; gap: 3px; }
  .track-copy strong,.track-copy small { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .track-copy strong { display:-webkit-box;-webkit-box-orient:vertical;-webkit-line-clamp:2;line-clamp:2;white-space:normal;overflow-wrap:anywhere;line-height:1.35;color:var(--text);font-size:12px;font-weight:590; }
  .track-select.current .track-copy strong { color: var(--accent); }
  /* Rows with a cover have no playing glyph of their own; colour alone must not say which song is playing. */
  .track-select.current:not(:has(.track-index)) .track-copy strong::before { content: "♫ "; }
  .track-copy small { color: var(--muted); font-size: 10px; }
  .track-copy .party-added-by { display:block; color:var(--party-ink, var(--party)); font-size:.75em; }
  .queue-row { display: flex; align-items: center; gap: 0.6rem; min-height: 56px; padding: 6px 4px; box-sizing: border-box; border-radius: var(--preset-corner, 8px); }
  .queue-row.own { background: color-mix(in srgb, var(--party, #e879f9) 14%, transparent); box-shadow: inset 3px 0 0 var(--party, #e879f9); }
  .queue-row.current { font-weight: 600; }
  img, .art { flex: none; width: 44px; height: 44px; border-radius: var(--preset-corner, 6px); object-fit: cover; display: grid; place-items: center; background: var(--raised); }
  .copy { flex: 1; min-width: 0; display: grid; }
  .line { display: block; overflow: hidden; white-space: nowrap; -webkit-mask-image: linear-gradient(90deg, #000 calc(100% - 24px), transparent); mask-image: linear-gradient(90deg, #000 calc(100% - 24px), transparent); }
  .copy small { opacity: 0.7; }
  .by { color: var(--party-ink, var(--party)); }
  .row-select { display: flex; align-items: center; gap: 0.6rem; flex: 1; min-width: 0; min-height: 44px; padding: 0; border: 0; border-radius: var(--preset-corner, 8px); background: transparent; color: inherit; font: inherit; text-align: left; text-shadow: inherit; cursor: pointer; }
  .row-select:hover, .row-select:focus-visible { background: color-mix(in srgb, currentColor 14%, transparent); }
  .actions { display: flex; gap: 0.3rem; flex: none; }
</style>
