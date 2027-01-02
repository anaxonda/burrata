<script lang="ts">
  import MenuIcon from "./MenuIcon.svelte";
  /**
   * "Tracks in this set": an inline count badge that lives inside a track row's existing subtitle line (so a
   * collapsed row never grows) and opens the merged chapter + detection list in the shared ActionSheet.
   * Click a time to play the set from there; the row's ⋯ opens the canonical track menu for the detected song.
   */
  import { chapterOrigin, type ChapterOrigin } from "./lib/chapter-origin";
  import type { DetectedTrackObservation } from "./lib/playing-track-detection";
  import { getContext, tick } from "svelte";
  import ActionSheet from "./ActionSheet.svelte";
  import TrackMenu from "./TrackMenu.svelte";
  import type { MenuAnchorRect } from "./lib/menu-geometry";
  import { SET_TRACKS, chapterEntry, mergeSetEntries, formatSetTime, isSetLike, setEntryTrack, type SetEntry, type SetTracksContext } from "./lib/set-tracks";
  import type { Track } from "./lib/types";

  let { track, context, short = false, onPlay, origin, observations, onWhole, onSource, onClose }: {
    origin?: ChapterOrigin;
    observations?: readonly DetectedTrackObservation[];
    onWhole?: (video: Track) => void;
    onSource?: (parent: Track, url: string) => void;
    onClose?: () => void;
    track: Track; context?: SetTracksContext; short?: boolean;
    /** The host list's own play path (the queue plays the exact occurrence); defaults to the app's play-set-from-time. */
    onPlay?: (entry: SetEntry) => void;
  } = $props();
  const ambient = getContext<SetTracksContext | undefined>(SET_TRACKS);
  const set = $derived(context ?? ambient);
  const child = $derived(Boolean(chapterOrigin(track)));
  const entries = $derived(child ? [] : origin ? mergeSetEntries(origin.candidate?.chapters ?? [], observations) : set?.entries(track) ?? []);
  const selected = $derived.by(() => {
    if (!origin) return;
    const chapters = origin.candidate?.chapters;
    const occurrence = chapters?.find(ch => ch.id === origin.chapterId) ?? chapters?.find(ch => ch.startTime === origin.start);
    const key = occurrence && chapterEntry(occurrence)?.key;
    return entries.find(entry => entry.key === key);
  });
  function reveal(node: HTMLElement, active: boolean) {
    const scroll = (current: boolean) => {
      if (current) void tick().then(() => node.scrollIntoView?.({ block: "nearest" }));
    };
    scroll(active);
    return { update: scroll };
  }
  let anchorRect = $state<MenuAnchorRect | null>(null);
  let open = $state(false);
  let rowMenu = $state<{ entry: SetEntry; anchor: { x: number; y: number } | null } | null>(null);

  // Lazy: only long rows trigger a lookup, and only while mounted (the list mounts rows that are on screen). The app caches and limits concurrency.
  $effect(() => {
    if (!origin && !child && set && isSetLike(track) && !entries.length) set.request(track);
  });

  function toggle(event: MouseEvent) {
    event.stopPropagation();
    if (open) { open = false; return; }
    anchorRect = (event.currentTarget as HTMLElement).getBoundingClientRect();
    open = true;
  }
  function close() { open = false; rowMenu = null; onClose?.(); }
</script>

{#if !origin && entries.length}
  <button type="button" class="set-tracks-badge" class:short aria-haspopup="dialog" aria-expanded={open} aria-label={`${entries.length} tracks in ${track.title}`} title="Tracks in this set" onclick={toggle}>
    <span aria-hidden="true">♫</span> {entries.length}<span class="word">&nbsp;tracks</span>
  </button>
{/if}
{#if origin || (open && entries.length)}
  {#if rowMenu}
    <TrackMenu track={setEntryTrack(rowMenu.entry)} anchor={rowMenu.anchor} onClose={() => rowMenu = null} />
  {:else}
    <ActionSheet class="set-tracks-menu" label={origin ? "Songs in this video" : `Tracks in ${track.title}`} title={origin ? "Songs in this video" : "Tracks in this set"} subtitle={`${entries.length} ${origin ? "songs" : "tracks"} · ${track.title}`} closeLabel={origin ? "Close songs in this video" : "Close tracks in this set"} {anchorRect} groups={[]} onClose={close}>
      {#snippet extra()}
        {#if origin}
          {@const video = origin.video}
          {#if video}
            <button type="button" class="sheet-row" onclick={() => { onWhole?.(video); close(); }}><MenuIcon name="play"/>Play whole video</button>
          {/if}
          <button type="button" class="sheet-row" disabled={!origin.sourceUrl} onclick={() => { onSource?.(track, origin.sourceUrl); close(); }}><MenuIcon name="external"/>Open on {origin.sourceLabel}</button>
        {/if}
        <ul class="set-tracks-list">
          {#each entries as entry (entry.key)}
            <li class="set-entry" aria-current={entry === selected ? "true" : undefined} use:reveal={entry === selected}>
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
  .set-tracks-badge { pointer-events:auto; display:inline; flex:none; white-space:nowrap; margin:0 0 0 .4em; padding:0 .45em; min-height:0; height:auto; line-height:inherit; font:inherit; font-size:.92em; border:1px solid color-mix(in srgb, var(--accent) 45%, var(--line)); border-radius:var(--preset-corner, 999px); background:transparent; color:var(--accent); cursor:pointer; vertical-align:baseline; }
  .set-tracks-badge:hover, .set-tracks-badge[aria-expanded="true"] { background:color-mix(in srgb, var(--accent) 14%, transparent); }
  :global(.phone) .set-tracks-badge { position:relative; min-width:44px; line-height:1.2; }
  :global(.phone) .set-tracks-badge::after { content:""; position:absolute; inset-inline:0; top:50%; height:44px; transform:translateY(-50%); }
  :global(.phone-sheet:has(.set-tracks-list) .phone-sheet-title) { align-items:flex-start; }
  :global(.phone-sheet:has(.set-tracks-list) .phone-sheet-title h2 small) { display:-webkit-box; -webkit-box-orient:vertical; -webkit-line-clamp:2; overflow:hidden; }
  @container (max-width: 560px) { .set-tracks-badge .word { display:none; } }
  .set-tracks-badge.short .word { display:none; }
  .set-tracks-badge.short { margin:0 4px; align-self:center; }
  .set-tracks-list { list-style:none; margin:0; padding:0; display:grid; grid-template-columns:minmax(0, 1fr); }
  .set-entry[aria-current] { background:var(--row-current-bg, color-mix(in srgb, var(--accent) 12%, transparent)); box-shadow:inset 3px 0 var(--accent); }
  .set-entry { display:grid; grid-template-columns:minmax(0, 1fr) 44px; align-items:center; gap:4px; }
  .set-tracks-list .set-entry > button { margin:0; background:transparent; }
  .set-entry > button:hover { background:var(--row-current-bg, color-mix(in srgb, var(--accent) 12%, transparent)); }
  .set-entry-play { padding-block:4px; min-width:0; display:flex; align-items:center; gap:10px; text-align:left; }
  .set-entry-play time { flex:none; min-width:3.6em; color:var(--muted); font-variant-numeric:tabular-nums; font-size:12px; }
  .set-entry-text { flex:1; min-width:0; display:grid; grid-template-columns:minmax(0, 1fr); }
  .set-entry-text strong, .set-entry-text small { overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }
  .set-entry-text small { color:var(--muted); font-size:11px; }
  .set-entry > .set-entry-more { padding:0; width:100%; min-width:0; min-height:34px; background:transparent; border:0; color:inherit; cursor:pointer; font-size:1.2rem; }
</style>
