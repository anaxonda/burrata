<script lang="ts">
  import { getContext, onDestroy, untrack } from "svelte";
  import InfoPopover from "./InfoPopover.svelte";
  import PageError from "./PageError.svelte";
  import TrackList from "./TrackList.svelte";
  import { autoPage } from "./lib/auto-page";
  import { CHART_TRACK_ACTIONS, type ChartTrackActions } from "./lib/chart-track-actions";
  import {
    applyChartFilter, chartFilterState, chartRankText, chartSongTrack, chartSourceUrl, hasRegionalChart, isRegionalChart,
    regionalChartCountries, sortRegionalChart,
  } from "./lib/regional-song-chart";
  import { CHART_PAGE_SIZE, type RegionalChart, type RegionalChartEntry, type RegionalChartSort, type RegionalChartState } from "./lib/regional-song-chart-types";
  import { territoryLabel } from "./lib/territory-label";

  let { call, selectedCountries, state: chart = $bindable(), externalFilters = false }: {
    call: <T>(command: string, args: Record<string, unknown>) => Promise<T>;
    selectedCountries: readonly string[];
    state: RegionalChartState;
    /** The page offers country and order in its filter window (`chartFilterSpec`). */
    externalFilters?: boolean;
    /** No longer used: a row plays, and its menu searches. */
    onOpenSong?: (row: RegionalChartEntry) => void;
  } = $props();

  const readActions = getContext<(() => ChartTrackActions) | undefined>(CHART_TRACK_ACTIONS);
  const actions = $derived(readActions?.() ?? {});

  // The page's countries, when it has some, are the choice: it shows the control for them.
  $effect(() => {
    const chosen = selectedCountries;
    untrack(() => {
      if (!chosen.length || chosen.includes(chart.countryCode) && hasRegionalChart(chart.countryCode)) return;
      const countryCode = chosen.find(hasRegionalChart) ?? "";
      if (countryCode !== chart.countryCode) chart = { ...chart, countryCode, result: null, failed: false, evicted: false, visible: CHART_PAGE_SIZE };
    });
  });

  let loading = $state("");
  let sequence = 0;
  const busy = $derived(loading !== "" && loading === chart.countryCode);
  const result = $derived(chart.result);
  const country = $derived(territoryLabel(chart.countryCode));
  const countryUrl = $derived(result ? chartSourceUrl(result.countryUrl, result.countryCode) : undefined);
  const worldUrl = $derived(result ? chartSourceUrl(result.worldUrl, "world") : undefined);
  const rows = $derived(result ? sortRegionalChart(result.entries, chart.sort) : []);
  // The whole chart in the shown order: what Play queues, also past the rows loaded so far.
  const tracks = $derived(result ? rows.map(row => chartSongTrack(row, result.countryCode)) : []);
  const shown = $derived(tracks.slice(0, chart.visible));
  const coverage = $derived(result?.entries.reduce((counts, row) => {
    counts[row.comparison]++;
    return counts;
  }, { matched: 0, unmatched: 0, ambiguous: 0 }));
  onDestroy(() => { sequence++; });

  function choose(change: { country?: string; sort?: string }) {
    const current = chartFilterState(chart);
    chart = applyChartFilter(chart, { ...current, sort: change.sort ?? current.sort, extras: { country: change.country ?? chart.countryCode } });
  }
  const more = () => { chart = { ...chart, visible: chart.visible + CHART_PAGE_SIZE }; };

  async function compare() {
    const { countryCode } = chart;
    if (!hasRegionalChart(countryCode) || busy) return;
    const request = ++sequence;
    chart = { ...chart, failed: false, evicted: false };
    loading = countryCode;
    const current = () => request === sequence && chart.countryCode === countryCode;
    try {
      const data = await call<RegionalChart>("get_regional_song_chart", { countryCode });
      if (!current()) return;
      if (!isRegionalChart(data, countryCode)) throw new Error("Chart snapshot incomplete");
      chart = { ...chart, result: data, visible: CHART_PAGE_SIZE };
    } catch {
      if (current()) chart = { ...chart, failed: true };
    } finally {
      if (request === sequence) loading = "";
    }
  }
</script>

<div class="song-chart">
  {#if !result}
  <form onsubmit={event => { event.preventDefault(); void compare(); }}>
    {#if selectedCountries.length}
      {#if !chart.countryCode}<p>Shazam has no chart for this country.</p>{/if}
    {:else if !externalFilters}
      <label>Chart country
        <select value={chart.countryCode} onchange={event => choose({ country: event.currentTarget.value })}>
          <option value="">Choose a country</option>
          {#each regionalChartCountries as option (option.code)}<option value={option.code}>{option.label}</option>{/each}
        </select>
      </label>
    {:else if !chart.countryCode}<p>Choose a country in Filters.</p>
    {/if}
    {#if !externalFilters || chart.countryCode}<button type="submit" class="primary" disabled={!chart.countryCode || busy}>Compare with world</button>{/if}
  </form>
  {/if}
  {#if busy}<p role="status">Comparing Shazam charts for {country}…</p>{/if}
  {#if chart.failed}
    <PageError message="Could not compare complete Shazam charts from the same week." onRetry={() => void compare()} />
  {:else if chart.evicted}
    <p>Previous chart results were cleared from memory. Compare again to reload them.</p>
  {/if}
  {#if result && coverage}
    <div class="chart-header">
      <h2 class="sr-only">{country} and worldwide · Shazam Top 200</h2>
      <p>Shazam · to <time datetime={result.asOf}>{result.asOf}</time></p>
      {#if !selectedCountries.length && !externalFilters}
        <select aria-label="Chart country" value={chart.countryCode} onchange={event => choose({ country: event.currentTarget.value })}>
          {#each regionalChartCountries as option (option.code)}<option value={option.code}>{option.label}</option>{/each}
        </select>
      {/if}
      {#if !externalFilters}
          <select aria-label="Chart order" value={chart.sort} onchange={event => choose({ sort: event.currentTarget.value as RegionalChartSort })}>
            <option value="country">Country rank</option>
            <option value="higher">Higher locally</option>
            <option value="unmatched">No exact match</option>
          </select>
      {/if}
      <InfoPopover label="How ranks compare">
        <p>{result.entries.length} rank positions in each chart. {coverage.matched} exact matches · {coverage.unmatched} without an exact match · {coverage.ambiguous} ambiguous.</p>
        <p>Matches use the artist and full title for the same week. A missing or ambiguous match has no verified worldwide rank.</p>
        <p>Higher locally sorts by the gap in chart positions. Shazam counts song identifications, so these ranks cannot tell us the share of listeners in a country.</p>
        {#if countryUrl || worldUrl}
          <div class="sources" aria-label="Original charts" role="group">
            {#if countryUrl}<a href={countryUrl} target="_blank" rel="noopener noreferrer">{country} chart ↗</a>{/if}
            {#if worldUrl}<a href={worldUrl} target="_blank" rel="noopener noreferrer">Worldwide chart ↗</a>{/if}
          </div>
        {/if}
      </InfoPopover>
    </div>
    {#if rows.length}
      <TrackList presentation="playlist" listLabel="Chart songs" tracks={shown}
        selectionContext={`regional-chart:${result.countryCode}:${chart.sort}`} selectionTracks={tracks}
        selectionKeys={rows.slice(0, chart.visible).map(row => String(row.rank))} selectionTrackKeys={rows.map(row => String(row.rank))}
        position={(_track, index) => rows[index]?.rank} metaTail={(_track, index) => rows[index] ? chartRankText(rows[index]) : null}
        onPlay={actions.onPlay ? (track, _list, index) => actions.onPlay?.(track, tracks, index) : undefined}
        onQueueSelected={actions.onQueueTracks ? items => void actions.onQueueTracks?.(items, "append") : undefined}
        onQueue={actions.onQueue} onNext={actions.onNext} onDownload={actions.onDownload} onFavorite={actions.onFavorite}
        onPlaylist={actions.onPlaylist} onAddSelectedToPlaylist={actions.onAddSelectedToPlaylist} onArtist={actions.onArtist}
        onAlbum={actions.onAlbum} onInfo={actions.onInfo} onContext={actions.onContext}
        playingTrack={actions.playingTrack} bufferingTrack={actions.bufferingTrack} playingTrackId={actions.playingTrackId}
        bufferingTrackId={actions.bufferingTrackId} paused={actions.paused} />
      {#if rows.length > chart.visible}
        <button type="button" use:autoPage={{ onMore: more, key: chart.visible }} onclick={more}>Show more songs</button>
      {/if}
    {:else}<p>No songs meet this comparison.</p>{/if}
  {/if}
</div>

<style>
  .song-chart { min-width: 0; }
  form, .chart-header, .sources { display: flex; flex-wrap: wrap; align-items: end; gap: .6rem; margin: .5rem 0; }
  .chart-header { align-items: center; flex-wrap: nowrap; gap: .45rem; }
  .chart-header > p { flex: 1 1 auto; min-width: 0; margin: 0; }
  .chart-header select { width: auto; max-width: 45%; min-width: 0; }
  p { font-size: .8rem; color: var(--muted); margin: .3rem 0; }
  label { display: grid; width: fit-content; max-width: 100%; min-width: 0; gap: .2rem; margin: 0; }
  :is(select, button) { min-width: 0; max-width: 100%; min-height: 34px; }
  .sources a { color: var(--accent); }
  :is(button, select, a):focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
  @media (max-width: 600px), (pointer: coarse) {
    :is(select, form > button) { min-height: 44px; }
    .sources a { min-height: 44px; line-height: 32px; }
  }
</style>
