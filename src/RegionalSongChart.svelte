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
    <h2>{country} and worldwide · Shazam Top 200</h2>
    <p>Seven days through <time datetime={result.asOf}>{result.asOf}</time>.</p>
    <p>{result.entries.length} rank positions in each chart. {coverage.matched} exact matches · {coverage.unmatched} without an exact match · {coverage.ambiguous} ambiguous.</p>
    {#if countryUrl || worldUrl}
      <div class="sources" aria-label="Original charts" role="group">
        {#if countryUrl}<a href={countryUrl} target="_blank" rel="noopener noreferrer">{country} chart ↗</a>{/if}
        {#if worldUrl}<a href={worldUrl} target="_blank" rel="noopener noreferrer">Worldwide chart ↗</a>{/if}
      </div>
    {/if}
    <label>Chart order
      <select value={chart.sort} onchange={event => chart = { ...chart, sort: event.currentTarget.value as RegionalChartSort, visible: CHART_PAGE_SIZE }}>
        <option value="country">Country rank</option>
        <option value="higher">Higher locally</option>
        <option value="unmatched">No global match</option>
      </select>
    </label>
    <p>Positions are compared within the same week. Matches use artist and full title text. An absent or ambiguous match has no verified worldwide rank.</p>
    {#if chart.sort === "higher"}<p>Ranked by how many places higher a matched song appears in the country chart.</p>{/if}
    {#if rows.length}
      <ul aria-label="Chart songs">
        {#each rows.slice(0, chart.visible) as row (row.rank)}
          {@const gap = regionalRankGap(row)}
          <li>
            <button type="button" class="song" aria-label={`Search for ${row.title} by ${row.artist}`} onclick={() => onOpenSong(row)}>
              <strong>{row.title}</strong>
              <span>{row.artist}</span>
              <small>{country} #{row.rank}
                {#if gap !== null}
                  · World #{row.worldRank} · {gap > 0 ? `+${gap}` : gap < 0 ? `−${Math.abs(gap)}` : "0"} places
                {:else if row.comparison === "ambiguous"}
                  · Ambiguous global match
                {:else}
                  · No exact global text match
                {/if}
              </small>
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
  form, .sources { display: flex; flex-wrap: wrap; align-items: end; gap: .6rem; margin: .5rem 0; }
  label { display: grid; width: fit-content; max-width: 100%; min-width: 0; gap: .3rem; }
  :is(select, button) { min-width: 0; max-width: 100%; min-height: 2.4rem; }
  .sources a { color: var(--accent); }
  ul { margin: .5rem 0; padding: 0; list-style: none; }
  li + li { margin-top: .25rem; }
  .song { display: grid; width: 100%; gap: .16rem; padding: .5rem .65rem; white-space: normal; text-align: start; }
  small { color: var(--muted); }
  :is(button, select, a):focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
  @media (max-width: 600px), (pointer: coarse) {
    :is(select, button) { min-height: 44px; }
  }
</style>
