<script lang="ts">
  import { onDestroy } from "svelte";
  import {
    discogsHistoryFailure, readDiscogsHistoryPage, summarizeDiscogsHistory,
    type DiscogsHistoryMaster, type DiscogsHistoryPage, type DiscogsHistoryVersion, type LoadDiscogsHistory,
  } from "./lib/discogs-release-history";

  let { master, loadPage }: { master: DiscogsHistoryMaster; loadPage: LoadDiscogsHistory } = $props();
  const id = $props.id();
  const panelId = `${id}-release-history`;
  const pageLimit = 10;
  const versionListStep = 20;
  let open = $state(false);
  let loading = $state(false);
  let error = $state<ReturnType<typeof discogsHistoryFailure>>(null);
  let loaded = $state.raw<DiscogsHistoryPage | null>(null);
  let visibleVersions = $state(versionListStep);
  let showVersions = $state(false);
  let request: AbortController | null = null;
  let pageCount = $state(0);
  const cursors = new Set<string>();

  const summary = $derived(loaded ? summarizeDiscogsHistory(loaded.items) : null);
  const maxGroups = $derived(Math.max(1, ...(summary?.decades.map(decade => decade.groups) ?? [])));
  onDestroy(() => request?.abort());

  async function load() {
    if (request || error === "unsupported" || error === "denied" || (loaded && !loaded.nextCursor)) return;
    const controller = new AbortController();
    const cursor = loaded?.nextCursor ?? null;
    request = controller;
    loading = true;
    error = null;
    try {
      const page = readDiscogsHistoryPage(await loadPage(master, cursor, controller.signal));
      if (request !== controller || controller.signal.aborted) return;
      const unique = new Map<string, DiscogsHistoryVersion>(loaded?.items.map(row => [row.id, row]));
      for (const item of page.items) if (!unique.has(item.id)) unique.set(item.id, item);
      pageCount++;
      const stopped = Boolean(page.nextCursor && (pageCount >= pageLimit || cursors.has(page.nextCursor)));
      if (page.nextCursor) cursors.add(page.nextCursor);
      const total = page.total ?? loaded?.total ?? null;
      const reportedTotalChanged = loaded?.total != null && page.total != null && loaded.total !== page.total;
      loaded = {
        items: [...unique.values()],
        nextCursor: stopped ? null : page.nextCursor,
        total,
        partial: Boolean(loaded?.partial || page.partial || stopped || reportedTotalChanged
          || total != null && !page.nextCursor && unique.size !== total),
      };
    } catch (failure) {
      if (!controller.signal.aborted) {
        error = discogsHistoryFailure(failure);
        if (error === "denied" || error === "unsupported") loaded = null;
      }
    } finally {
      if (request === controller && !controller.signal.aborted) {
        request = null;
        loading = false;
      }
    }
  }

  function toggle() {
    open = !open;
    if (open && !loaded && !error) void load();
  }
  function marketNames(markets: readonly string[], limit = 4): string {
    const shown = markets.slice(0, limit).join(", ");
    return markets.length > limit ? `${shown} · ${markets.length - limit} more` : shown;
  }
</script>

<div class="release-history">
  <button type="button" class="history-toggle entity-link" aria-expanded={open} aria-controls={open ? panelId : undefined} onclick={toggle}>Release history</button>
  {#if open}
    <section class="history-panel" id={panelId} aria-label="Discogs release history">
      <p class="source">
        Source: <a href={master.sourceUrl} target="_blank" rel="noopener noreferrer">Discogs master</a>.
        Dates and markets describe listed editions.
      </p>
      {#if loaded && summary}
        {@const terminalEmpty = !loaded.items.length && !loaded.nextCursor}
        {@const confirmedEmpty = terminalEmpty && !loaded.partial && loaded.total === 0}
        <p class="coverage" role="status">
          {#if confirmedEmpty}
            No versions available in Discogs for this master.
          {:else if terminalEmpty}
            No usable versions were loaded.
            {#if loaded.partial}Coverage is incomplete.{:else}The total number of versions is unknown.{/if}
          {:else}
            {loaded.items.length} unique {loaded.items.length === 1 ? "version" : "versions"} loaded ·
            {summary.markets.length} reported {summary.markets.length === 1 ? "market" : "markets"}.
          {/if}
          {#if loaded.total != null && !confirmedEmpty}
            Discogs reports {loaded.total.toLocaleString()} {loaded.total === 1 ? "version" : "versions"}.
          {/if}
        </p>
        {#if !terminalEmpty && (loaded.partial || loaded.nextCursor)}<p class="muted">Some versions may be missing from this summary.</p>{/if}
        {#if summary.firstYear !== null}
          <p><strong>Earliest listed year in loaded versions</strong> {summary.firstYear} · {summary.firstMarkets.length ? marketNames(summary.firstMarkets) : "Market not reported"}</p>
        {:else if loaded.items.length}
          <p>No usable years in the loaded versions.</p>
        {/if}
        {#if summary.decades.length}
          <h2>Edition activity by decade</h2>
          <p class="muted">Versions sharing a year, market, label and catalog number are grouped when all four are known.</p>
          <ol class="decades">
            {#each summary.decades as decade (decade.year)}
              <li>
                <span>{decade.year}s</span>
                <span class="activity-bar" aria-hidden="true" style:--bar-width={`${100 * decade.groups / maxGroups}%`}></span>
                <span class="group-count">{decade.groups} {decade.groups === 1 ? "edition group" : "edition groups"}</span>
                {#if decade.markets.length}<small class="muted">{marketNames(decade.markets)}</small>{/if}
              </li>
            {/each}
          </ol>
        {/if}
        {#if loaded.items.length}
          <p class="muted">Versions without a year: {summary.undated}. Versions without a market: {summary.unknownMarket}.</p>
          <details class="versions" bind:open={showVersions}>
            <summary>Inspect loaded versions</summary>
            {#if showVersions}
              <ul>
                {#each loaded.items.slice(0, visibleVersions) as edition (edition.id)}
                  <li>
                    <a href={edition.sourceUrl} target="_blank" rel="noopener noreferrer">{edition.title}</a>
                    <small class="muted">{[edition.year ?? "Year unknown", edition.market ?? "Market unknown", edition.label, edition.catalogNumber, edition.format].filter(Boolean).join(" · ")}</small>
                  </li>
                {/each}
              </ul>
              {#if visibleVersions < loaded.items.length}<button type="button" onclick={() => visibleVersions += versionListStep}>Show more loaded versions</button>{/if}
            {/if}
          </details>
        {/if}
      {/if}
      {#if loading}<p class="muted" role="status">Loading Discogs versions…</p>{/if}
      {#if error === "unsupported"}
        <p role="status">Release history is unavailable on this server. You can view versions on Discogs.</p>
      {:else if error === "denied"}
        <p role="status">Release history is unavailable to this device. You can view versions on Discogs.</p>
      {:else if error}
        <p class="history-error" role="alert">Could not load Discogs versions.</p>
        {#if !loaded}<button type="button" onclick={() => void load()}>Retry</button>{/if}
      {/if}
      {#if loaded && error !== "unsupported" && error !== "denied" && (loaded.nextCursor || pageCount > 1)}
        <button type="button" aria-disabled={loading || !loaded.nextCursor} onclick={() => void load()}>
          {error === "retry" ? "Retry loading more versions" : loaded.nextCursor ? "Load more versions" : "All versions shown"}
        </button>
      {/if}
    </section>
  {/if}
</div>

<style>
  .release-history { min-width: 0; padding-inline: var(--album-padding-inline, .7rem); font-size: .85rem; }
  .history-toggle { padding-inline: 0; font: inherit; font-weight: 650; text-align: start; }
  .history-panel { display: grid; justify-items: start; gap: .55rem; min-width: 0; padding: .7rem .8rem; border: 1px solid var(--line); border-radius: var(--preset-corner, 8px); background: var(--surface); }
  p, h2, ol, ul { margin: 0; }
  h2 { font-size: .95rem; }
  p, a, small, summary { overflow-wrap: anywhere; }
  .muted, .source { color: var(--muted); }
  .history-error { color: var(--danger); }
  button[aria-disabled="true"] { opacity: .6; cursor: default; }
  a { color: var(--accent); text-decoration: underline; }
  .decades { display: grid; gap: .35rem; width: 100%; max-width: 46rem; padding: 0; list-style: none; }
  .decades li { display: grid; grid-template-columns: 4rem minmax(1.5rem, 1fr) minmax(0, auto); align-items: center; gap: .2rem .55rem; }
  .group-count { overflow-wrap: anywhere; }
  .decades small { grid-column: 2 / -1; }
  .activity-bar { height: .38rem; background: var(--raised); }
  .activity-bar::before { content: ""; display: block; width: var(--bar-width); height: 100%; background: var(--accent); color: var(--accent-ink); }
  .versions { min-width: 0; max-width: 100%; margin: 0; }
  .versions summary { cursor: pointer; width: fit-content; padding-block: .3rem; }
  .versions ul { display: grid; gap: .5rem; padding: .25rem 0; list-style: none; }
  .versions small { display: block; }
</style>
