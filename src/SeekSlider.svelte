<script lang="ts">
  import { smoothPlaybackPosition } from "./lib/smooth-playback-position.svelte";
  import { seekInteraction } from "./lib/seek-interaction.svelte";
  import { formatSeekTime } from "./lib/seek-preview";
  import { detectionMarkers } from "./lib/detection-markers";
  import type { DetectedTrackObservation } from "./lib/playing-track-detection";
  import SeekNoteAnchors from "./SeekNoteAnchors.svelte";
  import { isPhone } from "./lib/phone.svelte";
  import SeekDragBubble from "./SeekDragBubble.svelte";
  import type { NoteAnchor } from "./lib/notes";
  import { bookmarkMarkerTitle, contextMenuSeekPosition, visibleBookmarkMarkers, clusterBookmarkMarkers, type SeekBookmarkMarker, type SeekBookmarkRequest } from "./lib/track-bookmarks";
  let { position, duration, disabled, onSeek, onSeekActive, detections = [], detectionSourceOffset = 0, playing = false, playbackIdentity = null, seekIdentity, bookmarks = [], noteAnchors = [], onBookmarkRequest }: {onSeekActive?:(active:boolean)=>void;noteAnchors?:NoteAnchor[];position:number;duration:number;disabled:boolean;onSeek:(value:number)=>void;detections?:DetectedTrackObservation[];detectionSourceOffset?:number;playing?:boolean;playbackIdentity?:unknown;seekIdentity?:unknown;bookmarks?:SeekBookmarkMarker[];onBookmarkRequest?:(request:SeekBookmarkRequest)=>void} = $props();
  const animated = smoothPlaybackPosition(() => ({ position, duration, playing, identity: playbackIdentity }));
  const gesture = seekInteraction(() => seekIdentity ?? playbackIdentity, () => disabled, () => duration, value => onSeek(value), active => onSeekActive?.(active));
  const previewPosition = $derived(gesture.preview);
  const markers = $derived(detectionMarkers(detections, duration, detectionSourceOffset));
  const bookmarkMarkers = $derived(visibleBookmarkMarkers(bookmarks, duration));
  let controlWidth = $state(0);
  function measureWidth(node: HTMLElement) {
    const read = () => { controlWidth = node.clientWidth; };
    read();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(read);
    observer.observe(node);
    return { destroy: () => observer.disconnect() };
  }
  // On a phone, marks closer than a finger merge into one count bubble that opens the list.
  const bookmarkClusters = $derived(clusterBookmarkMarkers(bookmarkMarkers, duration, controlWidth, isPhone() ? 30 : 0));
  function clusterRequest(event: MouseEvent, cluster: { bookmarks: SeekBookmarkMarker[] }) {
    onBookmarkRequest?.({ kind: "cluster", bookmarks: cluster.bookmarks, anchor: { x: event.clientX, y: event.clientY } });
  }
  function seekContextMenu(event: MouseEvent & { currentTarget: HTMLInputElement }) {
    if (!onBookmarkRequest || disabled || !(duration > 0)) return;
    event.preventDefault();
    gesture.cancel();
    onBookmarkRequest({ kind: "add", positionSeconds: contextMenuSeekPosition(event, event.currentTarget, duration, position), anchor: { x: event.clientX, y: event.clientY } });
  }
  function bookmarkContextMenu(event: MouseEvent, bookmark: SeekBookmarkMarker) {
    if (!onBookmarkRequest) return;
    event.preventDefault();
    event.stopPropagation();
    onBookmarkRequest({ kind: "bookmark", bookmark, anchor: { x: event.clientX, y: event.clientY } });
  }
</script>
<div class="seek-control" use:measureWidth>
{#each markers as marker, index (`${marker.startSeconds}:${marker.endSeconds}:${index}`)}
  <span class={`detection-marker detection-color-${marker.colorIndex}`} style={`left:${100 * marker.startSeconds / duration}%;width:${100 * (marker.endSeconds - marker.startSeconds) / duration}%`} title={`Approximate observed span for ${marker.title}`} aria-hidden="true"></span>
{/each}
{#each bookmarkClusters as cluster (cluster.bookmarks[0].id)}
  {#if cluster.bookmarks.length > 1}
    <button type="button" class="bookmark-marker bookmark-cluster" style={`left:${100 * Math.min(cluster.positionSeconds, duration) / duration}%`} aria-label={`${cluster.bookmarks.length} bookmarks near ${formatSeekTime(cluster.positionSeconds)}`} disabled={disabled} onclick={(event) => clusterRequest(event, cluster)}>{cluster.bookmarks.length}</button>
  {:else}
    {@const bookmark = cluster.bookmarks[0]}
    <button type="button" class="bookmark-marker" style={`left:${100 * Math.min(bookmark.positionSeconds, duration) / duration}%`} aria-label={`Bookmark ${bookmark.name} at ${formatSeekTime(bookmark.positionSeconds)}`} title={bookmarkMarkerTitle(bookmark)} disabled={disabled} onclick={() => onSeek(bookmark.positionSeconds)} oncontextmenu={(event) => bookmarkContextMenu(event, bookmark)}></button>
  {/if}
{/each}
<SeekNoteAnchors anchors={noteAnchors} {duration} {disabled} {onSeek} />
<input class="seek" type="range" min="0" max={duration || 1} step="0.1"
  style:--seek-pct={`${Math.min(100, Math.max(0, 100 * (gesture.target ?? animated.value) / (duration || 1)))}%`}
  value={gesture.target ?? animated.value} {disabled} aria-label="Playback position"
  aria-valuetext={`${formatSeekTime(gesture.target ?? position)} of ${formatSeekTime(duration)}`}
  title="Click or drag to seek"
  onpointermove={gesture.pointerMove}
  onpointerleave={gesture.pointerLeave}
  onpointerdown={(event) => { if (event.button !== 2) gesture.pointerDown(event); }}
  oncontextmenu={seekContextMenu}
  oninput={gesture.input}
  onkeydown={gesture.keyDown}
  onpointerup={gesture.pointerUp}
  onlostpointercapture={gesture.pointerUp}
  onpointercancel={gesture.pointerCancel}
  onblur={gesture.commit} />
{#if gesture.target !== null && !disabled && duration > 0}
  <SeekDragBubble {position} target={gesture.target} {duration} />
{:else if previewPosition !== null && !disabled && duration > 0}
  <span class="seek-hover-guide" style={`left:${100 * previewPosition / duration}%`} aria-hidden="true"></span>
  <span class="seek-hover-time" style={`left:clamp(32px, ${100 * previewPosition / duration}%, calc(100% - 32px))`} aria-hidden="true">{formatSeekTime(previewPosition)}</span>
{/if}
</div>

<style>
  .seek-control{position:relative;display:flex;align-items:center;flex:1 1 auto;width:100%;min-width:40px;height:4px}
  .seek-control .seek{width:100%;min-width:0;margin:0;cursor:pointer}
  .seek-control .seek:disabled{cursor:default}
  .detection-marker{position:absolute;z-index:1;top:-4px;height:3px;min-width:2px;opacity:.9;pointer-events:none}
  .bookmark-marker{position:absolute;z-index:2;top:-13px;width:9px;height:9px;min-width:0;min-height:0;margin:0 0 0 -4.5px;padding:0;border:1px solid var(--surface,#17191c);border-radius:50% 50% 50% 0;transform:rotate(-45deg);background:var(--accent,#71bda2);cursor:pointer;box-shadow:0 1px 3px #0006}
  .bookmark-cluster{width:auto;min-width:16px;height:16px;top:-17px;padding:0 4px;font-size:.62rem;line-height:14px;color:var(--accent-ink);text-align:center;border-radius:var(--preset-corner, 8px)}
  .bookmark-marker:hover,.bookmark-marker:focus-visible{background:var(--text,#eef5f0);outline:none}
  .bookmark-marker:disabled{cursor:default;opacity:.6}
  .detection-color-0{background:var(--cat-1)}.detection-color-1{background:var(--cat-2)}.detection-color-2{background:var(--cat-3)}.detection-color-3{background:var(--cat-4)}.detection-color-4{background:var(--cat-5)}.detection-color-5{background:var(--cat-6)}
  .seek-hover-guide{position:absolute;top:-6px;bottom:-6px;width:1px;background:var(--text,#eef5f0);opacity:.65;pointer-events:none}
  .seek-hover-time{position:absolute;bottom:14px;transform:translateX(-50%);padding:3px 6px;border-radius:var(--preset-corner, 4px);background:var(--surface,#17191c);color:var(--text,#eef5f0);font-size:10px;line-height:1.2;font-variant-numeric:tabular-nums;pointer-events:none;box-shadow:0 1px 5px #0006;white-space:nowrap}
</style>
