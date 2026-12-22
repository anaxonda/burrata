<script lang="ts">
  import EmptyState from "./EmptyState.svelte";
  import { onMount } from "svelte";
  import NoteBody from "./NoteBody.svelte";
  import { openNoteEditor } from "./lib/note-editor";
  import { webDevice } from "./lib/web-device.svelte";
  import { formatSeekTime } from "./lib/seek-preview";
  import { NOTES_CHANGED_EVENT, noteStack, type Note } from "./lib/notes";
  import type { Track } from "./lib/types";

  let { track, playlistId = null, position = null, occurrenceId = null, currentPosition, onSeek }: {
    track: Track;
    /** Saved playlist the track is playing from, with its 0-based entry position, when known. */
    playlistId?: string | null;
    position?: number | null;
    /** Entry occurrence the track was started from; wins over `position`. */
    occurrenceId?: string | null;
    currentPosition?: number;
    onSeek?: (seconds: number) => void;
  } = $props();

  let notes = $state<Note[]>([]);
  let revision = $state(0);
  onMount(() => {
    const refresh = () => revision++;
    window.addEventListener(NOTES_CHANGED_EVENT, refresh);
    return () => window.removeEventListener(NOTES_CHANGED_EVENT, refresh);
  });
  $effect(() => {
    void revision;
    const args: Record<string, unknown> = { trackId: track.id };
    if (playlistId) { args.playlistId = playlistId; if (occurrenceId) args.occurrenceId = occurrenceId; else if (position !== null && position >= 0) args.position = position; }
    let current = true;
    void noteStack(args).then(result => { if (current) notes = result?.notes ?? []; }).catch(() => { if (current) notes = []; });
    return () => { current = false; };
  });
</script>

<article class="now-playing-notes" aria-label="Notes">
  <div class="card-heading"><h2>Notes</h2>{#if !webDevice.active?.guest}<button class="subtle" type="button" onclick={() => openNoteEditor({ track, playlistId, position, occurrenceId, ...(currentPosition !== undefined ? { currentPosition } : {}) })}>Add note…</button>{/if}</div>
  {#each notes as note (note.id)}
    <section>
      <small>{note.level}{#if note.positionSeconds !== undefined}{" · "}<button type="button" class="anchor" onclick={() => onSeek?.(note.positionSeconds ?? 0)}>{formatSeekTime(note.positionSeconds)}</button>{/if}</small>
      <NoteBody body={note.body} />
    </section>
  {:else}
    <EmptyState tag="p" title="No notes for this track, album or artist." />
  {/each}
</article>

<style>
  .now-playing-notes section{padding:6px 0;border-top:1px solid var(--line)}
  .now-playing-notes small{display:block;margin-bottom:2px;color:var(--muted)}
  .anchor{padding:0;border:0;background:transparent;color:var(--accent);font-size:inherit;cursor:pointer}
</style>
