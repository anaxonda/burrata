<script lang="ts">
  import { onMount, type ComponentProps } from "svelte";
  import TrackList from "./TrackList.svelte";
  import {
    classicalTrackListRows, classicalWorkPerformances, classicalWorksByComposer, classicalWorkTracksInAlbumOrder,
    filterClassicalWorks, findClassicalWorks, type WorkPerformance, type WorkProgramme,
  } from "./lib/classical-works";
  import type { Track } from "./lib/types";

  type TrackActions = Pick<ComponentProps<typeof TrackList>,
    "onPlay" | "onQueue" | "onNext" | "onDownload" | "onFavorite" | "onArtist" | "onAlbum" | "onPlaylist" | "onContext"
    | "playingTrack" | "bufferingTrack" | "bufferingTrackId" | "playbackFailed" | "paused" | "showProviderCounts">;
  let { call, query, workKey, onQuery, onOpen, trackActions }: {
    call: <T = unknown>(command: string, args?: Record<string, unknown>) => Promise<T>;
    query: string;
    workKey: string | null;
    onQuery: (value: string) => void;
    onOpen: (key: string | null) => void;
    trackActions: TrackActions;
  } = $props();

  const pageSize = 200;
  const maxTracks = 10_000;
  let tracks = $state<Track[]>([]);
  let loading = $state(true);
  let truncated = $state(false);
  let error = $state("");
  let playbackError = $state("");
  let generation = 0;
  const workIndex = $derived(findClassicalWorks(tracks));
  const matches = $derived(filterClassicalWorks(workIndex, query));
  const work = $derived(workKey ? workIndex.find(entry => entry.key === workKey) : undefined);
  const workTracks = $derived(work ? classicalWorkTracksInAlbumOrder(work.tracks) : []);
  const orderedRows = $derived(classicalTrackListRows(workTracks));
  const performances = $derived(work ? classicalWorkPerformances(work) : []);
  const composerGroups = $derived(classicalWorksByComposer(workIndex));
  let composerFilter = $state<string | null>(null);
  const visibleGroups = $derived(classicalWorksByComposer(matches)
    .filter(group => composerFilter === null || group.key === composerFilter));
  $effect(() => { workKey; playbackError = ""; });

  function movementSummary(performance: WorkPerformance) {
    const count = performance.movementCount;
    const noun = count === 1 && !performance.movementTotal ? "movement" : "movements";
    return performance.movementTotal ? `${count} of ${performance.movementTotal} ${noun}` : `${count} ${noun}`;
  }
  function performersLabel(performance: WorkPerformance) {
    return performance.performers.join(" · ") || "Unknown performers";
  }

  async function load() {
    const request = ++generation;
    loading = true;
    error = "";
    try {
      const result: Track[] = [];
      const seen = new Set<string>();
      let total: number | null = null;
      for (let offset = 0; offset < maxTracks && (total === null || offset < total); offset += pageSize) {
        const page = await call<{ tracks: Track[]; total: number }>("list_tracks_page", { view: "works", limit: pageSize, offset });
        if (request !== generation) return;
        if (!Array.isArray(page.tracks) || !Number.isSafeInteger(page.total) || page.total < 0
            || (total !== null && page.total !== total)
            || page.tracks.length !== Math.min(pageSize, Math.max(0, page.total - offset))) {
          throw new Error("The library changed while loading works. Try again.");
        }
        for (const track of page.tracks) {
          if (seen.has(track.id)) throw new Error("The library changed while loading works. Try again.");
          seen.add(track.id);
          result.push(track);
        }
        total = page.total;
      }
      tracks = result;
      truncated = (total ?? 0) > maxTracks;
    } catch (failure) {
      if (request === generation) error = failure instanceof Error ? failure.message : String(failure);
    } finally {
      if (request === generation) loading = false;
    }
  }
  onMount(() => {
    const refresh = () => void load();
    refresh();
    window.addEventListener("library-changed", refresh);
    return () => { generation++; window.removeEventListener("library-changed", refresh); };
  });

  async function play(items: Track[]) {
    const key = workKey;
    playbackError = "";
    try {
      if (items[0]) await trackActions.onPlay?.(items[0], items, 0);
    } catch (failure) {
      if (key === workKey) playbackError = failure instanceof Error ? failure.message : String(failure);
    }
  }
  function playProgramme(programme: WorkProgramme) { return play(programme.tracks); }
  function playPerformance(performance: WorkPerformance) { return play(performance.tracks); }
</script>

<section class="classical-works" aria-label="Classical works">
  {#if loading && !tracks.length}
    <p role="status">Loading saved works…</p>
  {:else if error}
    <p role="alert">{error}</p>
    <button type="button" onclick={() => void load()}>Retry</button>
  {:else if workKey}
    <button type="button" class="works-back" onclick={() => onOpen(null)}>← Back to works</button>
    {#if work}
      <header class="work-header">
        <h2>{work.title}</h2>
        {#if work.composers.length}<p class="work-composers">{work.composers.join(" · ")}</p>{/if}
        {#if work.catalogue || work.source === "title"}
          <p class="work-meta">
            {#if work.catalogue}<span class="work-catalogue">{work.catalogue}</span>{/if}
            {#if work.source === "title"}<span class="work-badge" title="Recognised from track titles with a catalogue number">from titles</span>{/if}
          </p>
        {/if}
      </header>
      {#if playbackError}<p role="alert">{playbackError}</p>{/if}
      <section class="work-performances" aria-label="Performances">
        <h3>Performances</h3>
        <ul>
          {#each performances as performance (performance.key)}
            <li class="performance-card">
              <strong>{performersLabel(performance)}</strong>
              {#if performance.album}<span>{performance.album}</span>{/if}
              <span>{movementSummary(performance)}</span>
              <button type="button" aria-label={`Play performance: ${performersLabel(performance)}${performance.album ? ` — ${performance.album}` : ""}`}
                onclick={() => void playPerformance(performance)}>▶ Play performance</button>
            </li>
          {/each}
        </ul>
      </section>
      <h3>Movements</h3>
      <TrackList tracks={workTracks} {orderedRows} {...trackActions} listLabel={`Recordings of ${work.title}`}
        onPlay={track => play([track])} onPlayWork={playProgramme} presentation="playlist" />
    {:else}
      <p>This work is no longer in the saved library.</p>
    {/if}
  {:else}
    <h2>Works</h2>
    <input type="search" aria-label="Search saved works" placeholder="Search by work, composer, or catalog number"
      value={query} oninput={event => onQuery(event.currentTarget.value)} />
    {#if truncated}<p role="status">Showing works from the first {maxTracks.toLocaleString()} candidate recordings.</p>{/if}
    {#if composerGroups.length > 1}
      <div class="composer-chips" role="group" aria-label="Filter by composer">
        <button type="button" aria-pressed={composerFilter === null} onclick={() => composerFilter = null}>All composers</button>
        {#each composerGroups as group (group.key)}
          <button type="button" aria-pressed={composerFilter === group.key} onclick={() => composerFilter = group.key}>
            {group.name || "Unknown composer"}
          </button>
        {/each}
      </div>
    {/if}
    {#if visibleGroups.length}
      {#each visibleGroups as group (group.key)}
        <section class="composer-works" aria-label={group.name || "Unknown composer"}>
          <h3>{group.name || "Unknown composer"}</h3>
          <ul class="work-results">
            {#each group.works as entry (entry.key)}
              <li><button type="button" onclick={() => onOpen(entry.key)}>
                <strong>{entry.title}</strong>
                <span>
                  {#if entry.catalogue}{entry.catalogue} · {/if}{entry.tracks.length} saved {entry.tracks.length === 1 ? "recording" : "recordings"}
                  {#if entry.source === "title"}<span class="work-badge" title="Recognised from track titles with a catalogue number">from titles</span>{/if}
                </span>
              </button></li>
            {/each}
          </ul>
        </section>
      {/each}
    {:else if query.trim() || composerFilter !== null}
      <p>No saved works match that search.</p>
    {:else}
      <p>No classical works are saved yet. Works are recognised from MusicBrainz work data, from work and movement tags in imported files, or from track titles that carry a catalogue number (for example “Cello Suite No. 1 in G Major, BWV 1007: I. Prélude”).</p>
    {/if}
  {/if}
</section>

<style>
  .classical-works{display:grid;align-content:start;gap:.65rem;min-width:0}
  .classical-works h2,.classical-works p{margin:0}
  .classical-works input{width:min(100%,28rem);box-sizing:border-box}
  .works-back{justify-self:start}
  .work-composers,.work-results span{color:var(--muted)}
  .work-results{display:grid;gap:.3rem;list-style:none;margin:0;padding:0}
  .work-results button{display:grid;gap:.2rem;width:100%;text-align:start;overflow-wrap:anywhere}
  .classical-works h3{margin:.4rem 0 0;font-size:1rem}
  .work-header{display:grid;gap:.25rem}
  .work-meta{display:flex;flex-wrap:wrap;gap:.4rem;align-items:center;color:var(--muted)}
  .work-badge{display:inline-block;margin-inline-start:.35rem;padding:0 .4rem;border:1px solid currentColor;border-radius:999px;font-size:.75rem;color:var(--muted)}
  .composer-chips{display:flex;flex-wrap:wrap;gap:.35rem}
  .composer-chips button[aria-pressed="true"]{font-weight:600;outline:2px solid currentColor;outline-offset:-2px}
  .composer-works{display:grid;gap:.3rem}
  .work-performances ul{display:grid;grid-template-columns:repeat(auto-fill,minmax(14rem,1fr));gap:.5rem;list-style:none;margin:0;padding:0}
  .performance-card{display:grid;gap:.2rem;align-content:start;padding:.6rem;border:1px solid var(--border,rgba(127,127,127,.35));border-radius:.5rem;overflow-wrap:anywhere}
  .performance-card span{color:var(--muted)}
  .performance-card button{justify-self:start;margin-top:.25rem}
</style>
