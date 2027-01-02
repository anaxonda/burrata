<script lang="ts">
  /**
   * The marker layer of both seek displays: bookmarks (clustered into one count bubble when closer than a finger on a phone), note anchors and
   * detected-track spans. `interactive` (the playback bar) makes them buttons; the beat grid draws the same markers as passive dots/glyphs because
   * the whole surface is a drag area. Positions are percentages of the duration, or pixels (`pps`) inside the grid's scrolling track.
   */
  import SeekNoteAnchors from "./SeekNoteAnchors.svelte";
  import { isPhone } from "./lib/phone.svelte";
  import { formatSeekTime as timeLabel } from "./lib/seek-preview";
  import { detectionMarkers } from "./lib/detection-markers";
  import type { DetectedTrackObservation } from "./lib/playing-track-detection";
  import type { NoteAnchor } from "./lib/notes";
  import { bookmarkMarkerTitle, clusterBookmarkMarkers, visibleBookmarkMarkers, type SeekBookmarkMarker, type SeekBookmarkRequest } from "./lib/track-bookmarks";

  let { duration, width = 0, pps = 0, disabled = false, interactive = true, bookmarks = [], noteAnchors = [], detections = [], detectionSourceOffset = 0, accent = "", onSeek, onBookmarkRequest }: {
    duration: number; width?: number; pps?: number; disabled?: boolean; interactive?: boolean;
    bookmarks?: SeekBookmarkMarker[]; noteAnchors?: NoteAnchor[]; detections?: DetectedTrackObservation[]; detectionSourceOffset?: number; accent?: string;
    onSeek?: (seconds: number) => void; onBookmarkRequest?: (request: SeekBookmarkRequest) => void;
  } = $props();

  const at = (t: number) => pps > 0 ? `${Math.min(t, duration) * pps}px` : `${100 * Math.min(t, duration) / duration}%`;
  const span = (t: number) => pps > 0 ? `${t * pps}px` : `${100 * t / duration}%`;
  const spans = $derived(detectionMarkers(detections, duration, detectionSourceOffset));
  const visible = $derived(visibleBookmarkMarkers(bookmarks, duration));
  const clusters = $derived(clusterBookmarkMarkers(visible, duration, width, interactive && isPhone() ? 30 : 0));
  const notes = $derived(Number.isFinite(duration) && duration > 0 ? noteAnchors.filter(a => a.positionSeconds <= duration + 0.5) : []);
  function clusterRequest(event: MouseEvent, cluster: { bookmarks: SeekBookmarkMarker[] }) {
    onBookmarkRequest?.({ kind: "cluster", bookmarks: cluster.bookmarks, anchor: { x: event.clientX, y: event.clientY } });
  }
  function bookmarkContextMenu(event: MouseEvent, bookmark: SeekBookmarkMarker) {
    if (!onBookmarkRequest) return;
    event.preventDefault();
    event.stopPropagation();
    onBookmarkRequest({ kind: "bookmark", bookmark, anchor: { x: event.clientX, y: event.clientY } });
  }
</script>

{#if duration > 0}
  <div class="seek-markers" class:passive={!interactive} style:--mk-accent={accent || undefined} data-testid="seek-markers">
    {#each spans as marker, index (`${marker.startSeconds}:${marker.endSeconds}:${index}`)}
      <span class={`detection-marker detection-color-${marker.colorIndex}`} style={`left:${at(marker.startSeconds)};width:${span(marker.endSeconds - marker.startSeconds)}`} title={`Approximate observed span for ${marker.title}`} aria-hidden="true"></span>
    {/each}
    {#if interactive}
      {#each clusters as cluster (cluster.bookmarks[0].id)}
        {#if cluster.bookmarks.length > 1}
          <button type="button" class="bookmark-marker bookmark-cluster" style={`left:${at(cluster.positionSeconds)}`} aria-label={`${cluster.bookmarks.length} bookmarks near ${timeLabel(cluster.positionSeconds)}`} {disabled} onclick={(event) => clusterRequest(event, cluster)}>{cluster.bookmarks.length}</button>
        {:else}
          {@const bookmark = cluster.bookmarks[0]}
          <button type="button" class="bookmark-marker" style={`left:${at(bookmark.positionSeconds)}`} aria-label={`Bookmark ${bookmark.name} at ${timeLabel(bookmark.positionSeconds)}`} title={bookmarkMarkerTitle(bookmark)} {disabled} onclick={() => onSeek?.(bookmark.positionSeconds)} oncontextmenu={(event) => bookmarkContextMenu(event, bookmark)}></button>
        {/if}
      {/each}
      <SeekNoteAnchors anchors={noteAnchors} {duration} {disabled} onSeek={t => onSeek?.(t)} />
    {:else}
      {#each visible as bookmark (bookmark.id)}<i class="mk-dot" style={`left:${at(bookmark.positionSeconds)}`}></i>{/each}
      {#each notes as note (note.id)}<i class="mk-note" style={`left:${at(note.positionSeconds)}`} aria-hidden="true">✎</i>{/each}
    {/if}
  </div>
{/if}

<style>
  /* The layer itself takes no space: markers position against the nearest positioned ancestor (the bar, the grid or its scrolling track). */
  .seek-markers { display: contents; }
  .detection-marker{position:absolute;z-index:1;top:0;height:3px;min-width:2px;opacity:.9;pointer-events:none}
  .bookmark-marker{position:absolute;z-index:3;top:0;bottom:0;width:7px;min-width:0;min-height:0;margin:0 0 0 -3.5px;padding:0;border:0;background:linear-gradient(var(--accent,#71bda2) 0 8px,color-mix(in srgb,var(--accent,#71bda2) 55%,transparent) 8px) center/2px 100% no-repeat;cursor:pointer}
  .bookmark-marker::before{content:"";position:absolute;top:0;left:0;width:7px;height:7px;border-radius:0 0 50% 50%;background:var(--accent,#71bda2)}
  .bookmark-cluster{width:auto;min-width:18px;top:0;bottom:auto;height:16px;padding:0 4px;font-size:.62rem;line-height:16px;color:var(--accent-ink);background:var(--accent,#71bda2);border-radius:var(--preset-corner, 8px)}
  .bookmark-marker:hover::before,.bookmark-marker:focus-visible::before{background:var(--text,#eef5f0)}
  .bookmark-marker:focus-visible{outline:none}
  .bookmark-marker:disabled{cursor:default;opacity:.6}
  .detection-color-0{background:var(--cat-1)}.detection-color-1{background:var(--cat-2)}.detection-color-2{background:var(--cat-3)}.detection-color-3{background:var(--cat-4)}.detection-color-4{background:var(--cat-5)}.detection-color-5{background:var(--cat-6)}
  /* Passive (beat grid): a white dot with an accent core near the bottom edge, a small note glyph at the top. */
  .mk-dot{position:absolute;z-index:2;bottom:2.6px;width:6.8px;height:6.8px;margin-left:-3.4px;border-radius:50%;background:radial-gradient(circle,var(--mk-accent,var(--bg-accent,#71bda2)) 0 2px,rgba(255,255,255,.9) 2.2px);pointer-events:none}
  .mk-note{position:absolute;z-index:2;top:2px;width:12px;margin-left:-6px;color:var(--note);font-size:10px;line-height:12px;font-style:normal;text-align:center;pointer-events:none}
</style>
