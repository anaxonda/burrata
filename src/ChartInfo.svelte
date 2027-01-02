<script lang="ts">
  /** What the song chart is, for the page's info window: date, source and how the ranks compare. */
  import { chartSourceUrl } from "./lib/regional-song-chart";
  import type { RegionalChart } from "./lib/regional-song-chart-types";
  import { territoryLabel } from "./lib/territory-label";

  let { result }: { result: RegionalChart } = $props();
  const country = $derived(territoryLabel(result.countryCode));
  const countryUrl = $derived(chartSourceUrl(result.countryUrl, result.countryCode));
  const worldUrl = $derived(chartSourceUrl(result.worldUrl, "world"));
  const matched = $derived(result.entries.filter(row => row.comparison === "matched").length);
</script>

<p>Shazam Top 200 for {country}, seven days to <time datetime={result.asOf}>{result.asOf}</time>.</p>
<p>{matched ? `${matched} songs are also in the worldwide chart of the same week, matched by artist and full title.` : "No worldwide ranks for this list."} Shazam counts songs people asked it to name, not listening.</p>
{#if countryUrl || worldUrl}
  <p class="sources">
    {#if countryUrl}<a href={countryUrl} target="_blank" rel="noopener noreferrer">{country} chart ↗</a>{/if}
    {#if worldUrl}<a href={worldUrl} target="_blank" rel="noopener noreferrer">Worldwide chart ↗</a>{/if}
  </p>
{/if}

<style>
  .sources { display: flex; flex-wrap: wrap; gap: .6rem; }
  a { color: var(--accent); }
</style>
