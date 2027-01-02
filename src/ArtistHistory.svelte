<script lang="ts" module>
  import type { ArtistHistoryEntry } from "./lib/artist-history";
  // Per-artist scan results kept while the app runs; revalidated against the
  // history total and newest entry each time the tab opens.
  const scanCache = new Map<string, { total: number; newest: string; entries: ArtistHistoryEntry[] }>();
</script>

<script lang="ts">
  import ChapterLink from "./ChapterLink.svelte";
  import { chapterOrigin } from "./lib/chapter-origin";
  import { onDestroy, type Snippet } from "svelte";
  import { call } from "./lib/api";
  import TrackList from "./TrackList.svelte";
  import ListHeader from "./ListHeader.svelte";
  import { heroRow } from "./lib/hero-row";
  import { matchesListFilter } from "./lib/list-filter";
  import type { Track } from "./lib/types";
  import {
    buildArtistHistoryIdentity, filterArtistHistory, groupHistoryByDay, historyPlayedTime, summarizeArtistHistory,
  } from "./lib/artist-history";

  type Page = { items: ArtistHistoryEntry[]; total: number; hasMore: boolean };
  let {
    artistKey, refs, names, showProviderCounts = true, mobileListActions,
    onPlay, onDownload, onFavorite, onQueueTracks, onAddToPlaylist, onAddSelectedToPlaylist, onArtist, onAlbum, onContext,
    playingTrack = null, bufferingTrack = null, playingTrackId = "", bufferingTrackId = "", paused = false,
  }: {
    artistKey: string;
    refs: readonly { provider: string; id: string }[];
    names: readonly string[];
    showProviderCounts?: boolean;
    mobileListActions?: Snippet;
    onPlay?: (track: Track, tracks: Track[], index: number) => void | Promise<void>;
    onDownload?: (track: Track) => void | Promise<void>;
    onFavorite?: (track: Track) => void | Promise<void>;
    onQueueTracks?: (tracks: Track[], mode: "next" | "append") => void | Promise<void>;
    onAddToPlaylist?: (track: Track) => void | Promise<void>;
    onAddSelectedToPlaylist?: (tracks: Track[]) => void | Promise<void>;
    onArtist?: (track: Track) => void | Promise<void>;
    onAlbum?: (track: Track) => void | Promise<void>;
    onContext?: (track: Track, event: MouseEvent) => void;
    playingTrack?: Track | null; bufferingTrack?: Track | null; playingTrackId?: string; bufferingTrackId?: string; paused?: boolean;
  } = $props();

  const PAGE = 500, VISIBLE_STEP = 200;
  let entries = $state<ArtistHistoryEntry[]>([]);
  let scanned = $state(0), historyTotal = $state(0);
  let scanning = $state(false), error = $state(""), loaded = $state(false);
  let visible = $state(VISIBLE_STEP), showMost = $state(true);
  let query = $state("");
  let generation = 0;

  const identity = $derived(buildArtistHistoryIdentity(refs, names));
  const matchingEntries = $derived(query.trim()
    ? entries.filter(({ track }) => matchesListFilter(query, track.title, track.artist, track.album, track.version))
    : entries);
  const summary = $derived(summarizeArtistHistory(matchingEntries));
  const days = $derived(groupHistoryByDay(matchingEntries.slice(0, visible)));
  const dateFormat = (iso: string | null) => iso ? new Date(iso).toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" }) : "—";

  async function scan() {
    const run = ++generation, key = artistKey, id = identity;
    error = ""; scanning = true; visible = VISIBLE_STEP;
    try {
      const head = await call<Page>("search_playback_history", { options: { limit: 1, offset: 0 } });
      if (run !== generation) return;
      historyTotal = head.total;
      const newest = head.items[0]?.sessionId ?? "";
      const cached = scanCache.get(key);
      if (cached && cached.total === head.total && cached.newest === newest) {
        entries = cached.entries; scanned = head.total; loaded = true; scanning = false; return;
      }
      let offset = 0, found: ArtistHistoryEntry[] = [];
      entries = []; scanned = 0; loaded = false;
      for (;;) {
        const page = await call<Page>("search_playback_history", { options: { limit: PAGE, offset, sort: "newest" } });
        if (run !== generation) return;
        found = [...found, ...filterArtistHistory(page.items, id)];
        offset += page.items.length; scanned = offset; entries = found; loaded = true;
        if (!page.hasMore || !page.items.length) break;
      }
      scanCache.set(key, { total: head.total, newest, entries: found });
    } catch (cause) {
      if (run === generation) error = String(cause);
    } finally {
      if (run === generation) scanning = false;
    }
  }

  // Query only once the tab is mounted; rescan when the artist identity changes.
  $effect(() => { artistKey; refs; names; void scan(); });
  onDestroy(() => { generation++; });

  const dayTracks = (day: { entries: ArtistHistoryEntry[] }) => day.entries.map(entry => entry.track);
</script>

<section class="artist-history" aria-label="Artist listening history">
  <div class="artist-history-controls sticky-toolbar" use:heroRow={Boolean(mobileListActions)}>
    <ListHeader dock bind:value={() => query, value => { query = value; visible = VISIBLE_STEP; }}
      ariaLabel="Filter artist history" listName="listening history" trailing={mobileListActions} />
  </div>
  {#if error}<p class="muted" role="alert">Couldn't read listening history · <button type="button" class="secondary" onclick={() => void scan()}>Retry</button></p>{/if}
  {#if scanning && !entries.length}
    <p class="muted" role="status">Reading listening history…</p>
  {:else if loaded && !entries.length && !scanning}
    <p class="muted">You haven't played this artist yet.</p>
  {:else if entries.length && !matchingEntries.length}
    {#if scanning}<p class="muted" role="status">Scanning listening history…</p>
    {:else}<p class="muted">No plays match this search.</p>{/if}
  {:else if matchingEntries.length}
    <div class="history-summary" role="group" aria-label="Playback summary">
      <span><strong>{summary.plays}</strong> {summary.plays === 1 ? "play" : "plays"}</span>
      <span><strong>{summary.distinctTracks}</strong> {summary.distinctTracks === 1 ? "track" : "tracks"}</span>
      <span>First played <strong>{dateFormat(summary.firstPlayed)}</strong></span>
      <span>Last played <strong>{dateFormat(summary.lastPlayed)}</strong></span>
      {#if scanning}<span class="muted" role="status">Scanning… {scanned} of {historyTotal}</span>{/if}
    </div>
    {#if summary.mostPlayed.length > 1 || (summary.mostPlayed[0]?.count ?? 0) > 1}
      <details class="most-played" open={showMost} ontoggle={(event) => (showMost = event.currentTarget.open)}>
        <summary>Most played</summary>
        <ol>
          {#each summary.mostPlayed as row (row.track.id || row.track.title)}
            {@const origin = chapterOrigin(row.track)}
            <li><span class="title">{row.track.title}</span><small>{#if origin && !origin.album}{row.track.artist}<ChapterLink {origin} separator={Boolean(row.track.artist)} />{:else}{row.track.album ?? row.track.artist}{/if}</small><span class="count">{row.count} {row.count === 1 ? "play" : "plays"}</span></li>
          {/each}
        </ol>
      </details>
    {/if}
    {#each days as day (day.key)}
      <h3 class="history-day">{day.label}<small>{day.entries.length} {day.entries.length === 1 ? "play" : "plays"}</small></h3>
      <TrackList {showProviderCounts} showLibraryStatus presentation="playlist" virtualizationThreshold={100000}
        tracks={dayTracks(day)} orderedRows={day.entries.map((entry, index) => ({ kind: "track" as const, key: entry.sessionId, trackIndex: index }))}
        selectionContext={`artist-history:${artistKey}:${day.key}`} selectionKeys={day.entries.map(entry => entry.sessionId)}
        selectionTracks={dayTracks(day)} selectionTrackKeys={day.entries.map(entry => entry.sessionId)}
        listLabel={`Plays on ${day.label}`} timestamp={(_track, index) => historyPlayedTime(day.entries[index]?.playedAt ?? "")}
        {onPlay} {onDownload} {onFavorite} onNext={track => onQueueTracks?.([track], "next")} onQueue={track => onQueueTracks?.([track], "append")}
        onPlaylist={onAddToPlaylist} {onAddSelectedToPlaylist} onQueueSelected={onQueueTracks ? items => onQueueTracks(items, "append") : undefined}
        {onArtist} {onAlbum} {onContext} {playingTrack} {bufferingTrack} {playingTrackId} {bufferingTrackId} {paused} />
    {/each}
    {#if matchingEntries.length > visible}<button class="secondary" onclick={() => (visible += VISIBLE_STEP)}>Show older plays ({matchingEntries.length - visible} more)</button>{/if}
  {/if}
</section>

<style>
  .artist-history { display:flex; flex-direction:column; gap:.75rem; min-width:0; }
  .artist-history-controls > :global(.list-header) { position:static; }
  .history-summary { display:flex; flex-wrap:wrap; gap:.4rem 1.25rem; align-items:baseline; font-size:13px; color:var(--muted,#a3a8ae); }
  .history-summary strong { color:var(--text,inherit); font-weight:600; }
  .most-played { padding:.55rem .8rem; border:1px solid var(--border,#383d43); border-radius:var(--preset-corner, 8px); }
  .most-played > summary { cursor:pointer; font-size:13px; color:var(--muted,#a3a8ae); }
  .most-played ol { list-style:none; margin:.6rem 0 0; padding:0; display:flex; flex-direction:column; gap:.3rem; }
  .most-played li { display:flex; gap:.6rem; align-items:baseline; min-width:0; font-size:13px; }
  .most-played .title { overflow:hidden; text-overflow:ellipsis; white-space:nowrap; min-width:0; }
  .most-played small:has(:global(.chapter-link)) { display:flex; align-items:baseline; gap:4px; overflow:visible; }
  .most-played small { flex:1; min-width:0; overflow:hidden; text-overflow:ellipsis; white-space:nowrap; color:var(--muted,#a3a8ae); }
  .most-played .count { flex:none; color:var(--muted,#a3a8ae); font-variant-numeric:tabular-nums; }
  .history-day { margin:.6rem 0 0; font-size:15px; display:flex; gap:.6rem; align-items:baseline; }
  .history-day small { font-size:12px; font-weight:400; color:var(--muted,#a3a8ae); }
</style>
