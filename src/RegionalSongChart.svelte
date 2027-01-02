<script lang="ts">
  /** The rows of a country's song chart. The page owns the controls: country, order and the chart's information. */
  import { getContext, onDestroy, untrack } from "svelte";
  import PageError from "./PageError.svelte";
  import TrackList from "./TrackList.svelte";
  import { autoPage } from "./lib/auto-page";
  import { CHART_TRACK_ACTIONS, type ChartTrackActions } from "./lib/chart-track-actions";
  import { chartRankText, chartSongTrack, hasRegionalChart, isRegionalChart, sortRegionalChart } from "./lib/regional-song-chart";
  import { CHART_PAGE_SIZE, type RegionalChart, type RegionalChartState } from "./lib/regional-song-chart-types";
  import { territoryLabel } from "./lib/territory-label";

  let { call, selectedCountries, state: chart = $bindable() }: {
    call: <T>(command: string, args: Record<string, unknown>) => Promise<T>;
    selectedCountries: readonly string[];
    state: RegionalChartState;
  } = $props();

  const readActions = getContext<(() => ChartTrackActions) | undefined>(CHART_TRACK_ACTIONS);
  const actions = $derived(readActions?.() ?? {});

  // A changed choice of countries on the page moves the chart; a country picked since then stays.
  $effect(() => {
    const chosen = selectedCountries, from = chosen.join();
    untrack(() => {
      if (!from || chart.from === from) return;
      const countryCode = chosen.includes(chart.countryCode) && hasRegionalChart(chart.countryCode) ? chart.countryCode : chosen.find(hasRegionalChart) ?? "";
      chart = countryCode === chart.countryCode ? { ...chart, from }
        : { ...chart, from, countryCode, result: null, failed: false, ranksPending: false, visible: CHART_PAGE_SIZE };
    });
  });

  let loading = $state("");
  let sequence = 0;
  const busy = $derived(loading !== "" && loading === chart.countryCode);
  const result = $derived(chart.result);
  const country = $derived(territoryLabel(chart.countryCode));
  // The other orders compare with the worldwide chart, so they wait for its ranks.
  const unranked = $derived(chart.sort !== "country" && result?.worldAvailable === false);
  const rows = $derived(result && !unranked ? sortRegionalChart(result.entries, chart.sort) : []);
  // The whole chart in the shown order: what Play queues, also past the rows loaded so far.
  const tracks = $derived(result ? rows.map(row => chartSongTrack(row, result.countryCode)) : []);
  const shown = $derived(tracks.slice(0, chart.visible));
  // The list loads when it is shown, and again after it was dropped from memory.
  $effect(() => {
    const wanted = hasRegionalChart(chart.countryCode) && (!chart.result || chart.ranksPending) && !chart.failed;
    untrack(() => { if (wanted) void load(); });
  });
  onDestroy(() => { sequence++; });

  const more = () => { chart = { ...chart, visible: chart.visible + CHART_PAGE_SIZE }; };

  async function load() {
    const { countryCode } = chart;
    if (!hasRegionalChart(countryCode) || loading === countryCode) return;
    const request = ++sequence;
    loading = countryCode;
    chart = { ...chart, failed: false, evicted: false };
    const current = () => request === sequence && chart.countryCode === countryCode;
    const ask = async (args: Record<string, unknown>) => {
      const data = await call<RegionalChart>("get_regional_song_chart", { countryCode, ...args });
      if (!isRegionalChart(data, countryCode)) throw new Error("Chart snapshot incomplete");
      return data;
    };
    // Two requests: the country's list shows as soon as it is there, the worldwide ranks join its rows later.
    let ranked = false;
    const [, full] = await Promise.allSettled([
      ask({ worldRanks: false }).then(data => { if (!ranked && current() && !chart.result) chart = { ...chart, result: data, ranksPending: true }; }),
      ask({}).then(data => { ranked = true; if (current()) chart = { ...chart, result: data, ranksPending: false }; }),
    ]);
    if (current()) {
      if (!chart.result) chart = { ...chart, failed: true };
      else if (full.status === "rejected") chart = { ...chart, ranksPending: false };
    }
    if (request === sequence) loading = "";
  }
</script>

<div class="song-chart">
  {#if selectedCountries.length && !chart.countryCode}<p>Shazam has no chart for this country.</p>
  {:else if !chart.countryCode}<p>Choose a country.</p>
  {/if}
  {#if busy && !result}<p role="status">Loading the chart for {country}…</p>{/if}
  {#if chart.failed}
    <PageError message="Could not load the Shazam chart." onRetry={() => void load()} />
  {/if}
  {#if result}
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
    {:else if unranked}<p role={chart.ranksPending ? "status" : undefined}>{chart.ranksPending ? "Loading worldwide ranks…" : "The worldwide chart is not available right now."}</p>
    {:else}<p>No songs meet this comparison.</p>{/if}
  {/if}
</div>

<style>
  .song-chart { min-width: 0; }
  p { font-size: .8rem; color: var(--muted); margin: .3rem 0; }
  button { min-width: 0; max-width: 100%; min-height: 34px; }
  button:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
  /* Charts keep the position on a phone too, in a narrow column before the cover. */
  :global(.app-shell.phone) .song-chart :global(.track-list-viewport li .position-slot) { display: flex; flex: 0 0 22px; justify-content: flex-end; }
  :global(.app-shell.phone) .song-chart :global(.track-list-viewport li .position-slot .track-position) { display: block; flex: 0 0 auto; max-width: 24px; margin: 0; font-size: 12px; }
  /* The worldwide rank gives way before the artist does. */
  .song-chart :global(.shared-track-list li .track-copy .track-subtitle > :is(.row-artist, .artist-link, .credits)) { flex: 0 0 auto; max-width: 100%; }
  .song-chart :global(.shared-track-list li .track-copy .track-subtitle > .row-meta-tail.row-meta-tail) { flex: 0 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; }
</style>
