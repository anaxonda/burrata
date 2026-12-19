<script lang="ts">
  import MenuIcon from "./MenuIcon.svelte";
  /**
   * "Tracks in this set": an inline count badge that lives inside a track row's existing subtitle line (so a
   * collapsed row never grows) and opens the merged chapter + detection list in the shared ActionSheet.
   * Click a time to play the set from there; the row's ⋯ opens the canonical track menu for the detected song.
   */
  import { getContext } from "svelte";
  import ActionSheet from "./ActionSheet.svelte";
  import TrackMenu from "./TrackMenu.svelte";
  import type { MenuAnchorRect } from "./lib/menu-geometry";
  import { SET_TRACKS, formatSetTime, isSetLike, setEntryTrack, type SetEntry, type SetTracksContext } from "./lib/set-tracks";
  import type { Track } from "./lib/types";

  let { track, context, short = false, onPlay }: {
    track: Track; context?: SetTracksContext; short?: boolean;
    /** The host list's own play path (the queue plays the exact occurrence); defaults to the app's play-set-from-time. */
    onPlay?: (entry: SetEntry) => void;
  } = $props();
  const ambient = getContext<SetTracksContext | undefined>(SET_TRACKS);
  const set = $derived(context ?? ambient);
  const entries = $derived(set?.entries(track) ?? []);
  let anchorRect = $state<MenuAnchorRect | null>(null);
  let open = $state(false);
  let rowMenu = $state<{ entry: SetEntry; anchor: { x: number; y: number } | null } | null>(null);

  // Lazy: only long rows trigger a lookup, and only while mounted (the list mounts rows that are on screen). The app caches and limits concurrency.
  $effect(() => {
    if (set && isSetLike(track) && !entries.length) set.request(track);
  });

  function toggle(event: MouseEvent) {
    event.stopPropagation();
    if (open) { open = false; return; }
    anchorRect = (event.currentTarget as HTMLElement).getBoundingClientRect();
    open = true;
  }
  function close() { open = false; rowMenu = null; }
</script>

{#if entries.length}
  <button type="button" class="set-tracks-badge" class:short aria-haspopup="dialog" aria-expanded={open} aria-label={`${entries.length} tracks in ${track.title}`} title="Tracks in this set" onclick={toggle}>
    <span aria-hidden="true">♫</span> {entries.length}<span class="word"> tracks</span>
  </button>
{/if}
{#if open && entries.length}
  {#if rowMenu}
    <TrackMenu track={setEntryTrack(rowMenu.entry)} anchor={rowMenu.anchor} onClose={() => rowMenu = null} />
  {:else}
    <ActionSheet class="set-tracks-menu" label={`Tracks in ${track.title}`} title="Tracks in this set" subtitle={`${entries.length} tracks · ${track.title}`} closeLabel="Close tracks in this set" {anchorRect} groups={[]} onClose={close}>
      {#snippet extra()}
        <ul class="set-tracks-list">
          {#each entries as entry (entry.key)}
            <li class="set-entry">
              <button type="button" class="set-entry-play sheet-row" aria-label={`Play ${entry.title}${entry.artist ? ` by ${entry.artist}` : ""} from ${formatSetTime(entry.seconds)}`} onclick={() => { if (onPlay) onPlay(entry); else set?.play(track, entry); close(); }}>
                <time>{formatSetTime(entry.seconds)}</time><span class="set-entry-text"><strong>{entry.title}</strong>{#if entry.artist}<small>{entry.artist}</small>{/if}</span>
              </button>
              <button type="button" class="set-entry-more" aria-haspopup="dialog" aria-label={`Actions for ${entry.title}`} title="Track actions" onclick={(event) => { const r = (event.currentTarget as HTMLElement).getBoundingClientRect(); rowMenu = { entry, anchor: { x: r.right, y: r.bottom } }; }}><MenuIcon name="more" /></button>
            </li>
          {/each}
        </ul>
      {/snippet}
    </ActionSheet>
  {/if}
{/if}

<style>
  .set-tracks-badge { display:inline; flex:none; white-space:nowrap; margin:0 0 0 .4em; padding:0 .45em; min-height:0; height:auto; line-height:inherit; font:inherit; font-size:.92em; border:1px solid color-mix(in srgb, var(--accent) 45%, var(--line)); border-radius:999px; background:transparent; color:var(--accent); cursor:pointer; vertical-align:baseline; }
  .set-tracks-badge:hover, .set-tracks-badge[aria-expanded="true"] { background:color-mix(in srgb, var(--accent) 14%, transparent); }
  @container (max-width: 560px) { .set-tracks-badge .word { display:none; } }
  .set-tracks-badge.short .word { display:none; }
  .set-tracks-badge.short { margin:0 4px; align-self:center; }
  .set-tracks-list { list-style:none; margin:0; padding:0; display:grid; }
  .set-entry { display:flex; align-items:center; gap:4px; }
  .set-entry-play { flex:1 1 auto; min-width:0; display:flex; align-items:center; gap:10px; text-align:left; }
  .set-entry-play time { flex:none; min-width:3.6em; color:var(--muted); font-variant-numeric:tabular-nums; font-size:12px; }
  .set-entry-text { min-width:0; display:grid; }
  .set-entry-text strong, .set-entry-text small { overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }
  .set-entry-text small { color:var(--muted); font-size:11px; }
  .set-entry-more { flex:none; min-width:34px; min-height:34px; background:transparent; border:0; color:inherit; cursor:pointer; font-size:1.2rem; }
</style>
