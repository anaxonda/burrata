<script lang="ts">
  import { formatSeekTime } from "./lib/seek-preview";
  import { noteSummary, type NoteAnchor } from "./lib/notes";

  let { anchors, duration, disabled = false, onSeek }: {
    anchors: NoteAnchor[];
    duration: number;
    disabled?: boolean;
    onSeek: (seconds: number) => void;
  } = $props();
  const visible = $derived(Number.isFinite(duration) && duration > 0 ? anchors.filter(anchor => anchor.positionSeconds <= duration + 0.5) : []);
</script>

{#each visible as anchor (anchor.id)}
  <button type="button" class="note-anchor" style={`left:${100 * Math.min(anchor.positionSeconds, duration) / duration}%`}
    aria-label={`Note at ${formatSeekTime(anchor.positionSeconds)}`} title={`${noteSummary(anchor.body, 200)}\nClick to seek to ${formatSeekTime(anchor.positionSeconds)}.`}
    {disabled} onclick={() => onSeek(anchor.positionSeconds)}>✎</button>
{/each}

<style>
  .note-anchor{position:absolute;z-index:2;top:-15px;min-width:0;min-height:0;width:12px;height:12px;margin:0 0 0 -6px;padding:0;border:0;background:transparent;color:var(--note);font-size:11px;line-height:12px;cursor:pointer}
  .note-anchor:hover,.note-anchor:focus-visible{filter:brightness(1.3);outline:none}
  .note-anchor:disabled{cursor:default;opacity:.6}
</style>
