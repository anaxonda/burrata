<script lang="ts">
  import { onDestroy, onMount } from "svelte";
  import PageError from "./PageError.svelte";
  import {
    chartSourceUrl, hasRegionalChart, isRegionalChart, regionalChartCountries, regionalRankGap, sortRegionalChart,
  } from "./lib/regional-song-chart";
  import { CHART_PAGE_SIZE, type RegionalChart, type RegionalChartEntry, type RegionalChartSort, type RegionalChartState } from "./lib/regional-song-chart-types";
  import { territoryLabel } from "./lib/territory-label";

  let { call, selectedCountries, state: chart = $bindable(), onOpenSong }: {
    call: <T>(command: string, args: Record<string, unknown>) => Promise<T>;
    selectedCountries: readonly string[];
    state: RegionalChartState;
    onOpenSong: (row: RegionalChartEntry) => void;
  } = $props();

  onMount(() => {
    if (!hasRegionalChart(chart.countryCode)) {
      const countryCode = selectedCountries.find(hasRegionalChart) ?? "";
      if (countryCode !== chart.countryCode) chart = { ...chart, countryCode };
    }
  });

  const chartId = $props.id();
  let busy = $state(false);
  let sequence = 0;
  const result = $derived(chart.result);
  const country = $derived(territoryLabel(chart.countryCode));
  const countryUrl = $derived(result ? chartSourceUrl(result.countryUrl, result.countryCode) : undefined);
  const worldUrl = $derived(result ? chartSourceUrl(result.worldUrl, "world") : undefined);
  const rows = $derived(result ? sortRegionalChart(result.entries, chart.sort) : []);
  const coverage = $derived(result?.entries.reduce((counts, row) => {
    counts[row.comparison]++;
    return counts;
  }, { matched: 0, unmatched: 0, ambiguous: 0 }));
  onDestroy(() => { sequence++; });

  function rankLabel(row: RegionalChartEntry) {
    const gap = regionalRankGap(row);
    if (gap === null) return row.comparison === "ambiguous" ? "Ambiguous global match" : "No exact global text match";
    const signed = gap > 0 ? `+${gap}` : gap < 0 ? `−${Math.abs(gap)}` : "0";
    return `World #${row.worldRank} · ${signed} ${Math.abs(gap) === 1 ? "place" : "places"}`;
  }

  function selectCountry(countryCode: string) {
    if (countryCode === chart.countryCode || countryCode && !hasRegionalChart(countryCode)) return;
    sequence++;
    busy = false;
    chart = { countryCode, result: null, sort: chart.sort, visible: CHART_PAGE_SIZE };
  }

  async function compare() {
    const { countryCode } = chart;
    if (!hasRegionalChart(countryCode) || busy) return;
    const request = ++sequence;
    chart = { ...chart, failed: false, evicted: false };
    busy = true;
    try {
      const data = await call<RegionalChart>("get_regional_song_chart", { countryCode });
      if (request !== sequence) return;
      if (!isRegionalChart(data, countryCode)) throw new Error("Chart snapshot incomplete");
      chart = { ...chart, result: data, visible: CHART_PAGE_SIZE };
    } catch {
      if (request === sequence) chart = { ...chart, failed: true };
    } finally {
      if (request === sequence) busy = false;
    }
  }
</script>

<div class="song-chart">
  <form onsubmit={event => { event.preventDefault(); void compare(); }}>
    <label>Chart country
      <select value={chart.countryCode} onchange={event => selectCountry(event.currentTarget.value)}>
        <option value="">Choose a country</option>
        {#each regionalChartCountries as option (option.code)}<option value={option.code}>{option.label}</option>{/each}
      </select>
    </label>
    <button type="submit" class="primary" disabled={!chart.countryCode || busy}>Compare with world</button>
  </form>
  {#if busy}<p role="status">Comparing Shazam charts for {country}…</p>{/if}
  {#if chart.failed}
    <PageError message="Could not compare complete Shazam charts from the same week." onRetry={() => void compare()} />
  {:else if chart.evicted}
    <p>Previous chart results were cleared from memory. Compare again to reload them.</p>
  {/if}
  {#if result && coverage}
    <div class="chart-header">
      <div>
        <h2>{country} and worldwide · Shazam Top 200</h2>
        <p>Seven days through <time datetime={result.asOf}>{result.asOf}</time> · {coverage.matched} exact matches</p>
      </div>
      <label>Chart order
        <select value={chart.sort} onchange={event => chart = { ...chart, sort: event.currentTarget.value as RegionalChartSort, visible: CHART_PAGE_SIZE }}>
          <option value="country">Country rank</option>
          <option value="higher">Higher locally</option>
          <option value="unmatched">No exact match</option>
        </select>
      </label>
      <details>
        <summary>How ranks compare</summary>
        <p>{result.entries.length} rank positions in each chart. {coverage.matched} exact matches · {coverage.unmatched} without an exact match · {coverage.ambiguous} ambiguous.</p>
        <p>Matches use the artist and full title for the same week. A missing or ambiguous match has no verified worldwide rank.</p>
        <p>Higher locally sorts by the gap in chart positions. Shazam counts song identifications, so these ranks cannot tell us the share of listeners in a country.</p>
        {#if countryUrl || worldUrl}
          <div class="sources" aria-label="Original charts" role="group">
            {#if countryUrl}<a href={countryUrl} target="_blank" rel="noopener noreferrer">{country} chart ↗</a>{/if}
            {#if worldUrl}<a href={worldUrl} target="_blank" rel="noopener noreferrer">Worldwide chart ↗</a>{/if}
          </div>
        {/if}
      </details>
    </div>
    {#if rows.length}
      <ul aria-label="Chart songs">
        {#each rows.slice(0, chart.visible) as row (row.rank)}
          {@const rankId = `${chartId}-rank-${row.rank}`}
          <li>
            <button type="button" class="song" aria-label={`Search for ${row.title} by ${row.artist}`} aria-describedby={rankId} onclick={() => onOpenSong(row)}>
              <strong>{row.title}</strong>
              <span>{row.artist}</span>
              <small id={rankId}>{country} #{row.rank} · {rankLabel(row)}</small>
            </button>
          </li>
        {/each}
      </ul>
      {#if rows.length > chart.visible}
        <button type="button" onclick={() => chart = { ...chart, visible: chart.visible + CHART_PAGE_SIZE }}>Show more songs</button>
      {/if}
    {:else}<p>No songs meet this comparison.</p>{/if}
  {/if}
</div>

<style>
  .song-chart { min-width: 0; }
  form, .chart-header, .sources { display: flex; flex-wrap: wrap; align-items: end; gap: .6rem; margin: .5rem 0; }
  .chart-header { border-top: 1px solid var(--line); padding-top: .6rem; gap: .45rem .9rem; }
  .chart-header > div { flex: 1 1 22rem; }
  h2 { font-size: 1rem; margin: 0; }
  p, details { font-size: .8rem; color: var(--muted); }
  p { margin: .3rem 0; }
  details[open] { flex-basis: 100%; }
  summary { cursor: pointer; color: var(--accent); padding-block: .4rem; }
  label { display: grid; width: fit-content; max-width: 100%; min-width: 0; gap: .2rem; margin: 0; }
  :is(select, button) { min-width: 0; max-width: 100%; min-height: 34px; }
  .sources a { color: var(--accent); }
  ul { margin: .5rem 0; padding: 0; list-style: none; }
  li { border-top: 1px solid var(--line); }
  .song { display: grid; width: 100%; gap: .16rem .8rem; padding: .6rem .35rem; white-space: normal; text-align: start; font-size: .92rem; }
  .song:not(:hover, :active, :focus-visible) { background: transparent; border-color: transparent; }
  span { font-size: .85rem; font-weight: 400; }
  small { color: var(--muted); }
  @container (min-width: 34rem) {
    small { grid-column: 2; grid-row: 1 / 3; justify-self: end; align-self: center; }
  }
  :is(button, select, a):focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
  @media (max-width: 600px), (pointer: coarse) {
    :is(select, button) { min-height: 44px; }
    summary, .sources a { min-height: 44px; line-height: 32px; }
  }
</style>
