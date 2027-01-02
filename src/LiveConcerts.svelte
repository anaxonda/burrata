<script lang="ts">
  import ConcertYoutubeLinks from "./ConcertYoutubeLinks.svelte";
  import type { ConcertYoutubeRead } from "./lib/concert-youtube";
  import { onDestroy, onMount, tick, untrack } from "svelte";
  import { scrollPage } from "./lib/auto-page";
  import { getScrollTop, onPageScroll, setScrollTop } from "./lib/page-scroll";
  import ListHeader from "./ListHeader.svelte";
  import ListStatusLine from "./ListStatusLine.svelte";
  import Tabs from "./Tabs.svelte";
  import InfoPopover from "./InfoPopover.svelte";
  import PhoneSheet from "./PhoneSheet.svelte";
  import { matchesListFilter } from "./lib/list-filter";
  import PhoneSearchHeader, { type PhoneSearchNav } from "./PhoneSearchHeader.svelte";
  import {
    initialLiveConcertsState, liveConcertCall, liveDuration, liveQueryFits, MAX_LIVE_QUERY_LENGTH, relistenLink,
    rememberViewedShow, verifiedLiveArtist, viewedShowsForArtist, withoutConcertYoutube,
    type LiveArtist, type LiveConcertCall, type LiveConcertsEntry, type LiveConcertsState,
    type LivePage, type LiveShow, type LiveVenue,
  } from "./lib/live-concerts";

  let { phoneNav, entry = {}, allowed, youtubeAllowed = false, youtubeRequest, initialState, onStateChange, onNavigate, request = liveConcertCall }: {
    /** Phone: this page draws the one top row, with the field of the shown list in it. */
    phoneNav?: PhoneSearchNav;
    entry?: LiveConcertsEntry;
    allowed: boolean;
    youtubeAllowed?: boolean;
    youtubeRequest?: ConcertYoutubeRead;
    initialState?: LiveConcertsState;
    onStateChange?: (state: LiveConcertsState) => void;
    onNavigate?: () => void;
    request?: LiveConcertCall;
  } = $props();

  const pageSize = 20;
  const maxRows = 100;
  const historyLimit = 12;
  let navigation = $state.raw<LiveConcertsState>(untrack(() => allowed && initialState ? initialState : initialLiveConcertsState(entry)));
  let page = $derived(navigation.current.page);
  let heading = $state<HTMLElement>();
  let element = $state<HTMLElement>();
  let controller: AbortController | null = null;
  let loading = $state("");
  let error = $state("");
  let retry = $state.raw<(() => void) | null>(null);
  let filtersOpen = $state(false);
  // Narrows the loaded rows of the current page; it never asks Relisten again.
  let loadedFilter = $state("");
  const matchesShow = (show: LiveShow) => matchesListFilter(loadedFilter, show.date, show.venue?.name, show.venue?.location);
  const loaded = $derived.by(() => {
    const current = navigation.current.page;
    if (current.kind === "show" || !current.results) return { total: 0, shown: 0, more: false, noun: "show" };
    switch (current.kind) {
      case "artists": return { total: current.results.artists.length, shown: current.results.artists.filter(row => matchesListFilter(loadedFilter, row.name)).length, more: current.results.truncated, noun: "artist" };
      case "venues": return { total: current.results.venues.length, shown: current.results.venues.filter(row => matchesListFilter(loadedFilter, row.name, row.location)).length, more: current.results.truncated || current.results.nextOffset !== null, noun: "venue" };
      case "songs": return { total: current.results.songs.length, shown: current.results.songs.filter(row => matchesListFilter(loadedFilter, row.title)).length, more: Boolean(current.results.truncated), noun: "song" };
      default: return { total: current.results.shows.length, shown: current.results.shows.filter(matchesShow).length, more: current.results.truncated || Boolean(current.results.nextCursor) || current.results.nextOffset !== null, noun: "show" };
    }
  });
  let viewport: HTMLElement | null = null;
  let positionRevision = 0;
  let pagingScope = $state(0);

  function save(next: LiveConcertsState) {
    navigation = next;
    onStateChange?.(next);
  }

  function updatePage(next: LivePage) {
    save({ ...navigation, current: { ...navigation.current, page: next } });
  }

  function stop() {
    controller?.abort();
    controller = null;
    loading = "";
    error = "";
    retry = null;
  }

  $effect(() => {
    if (allowed) return;
    untrack(() => {
      stop();
      save(initialLiveConcertsState(entry));
    });
  });

  $effect(() => {
    if (youtubeAllowed || !allowed) return;
    untrack(() => {
      const clean = withoutConcertYoutube(navigation);
      if (clean !== navigation) save(clean);
    });
  });

  onMount(() => {
    viewport = element ?? null;
    if (!viewport) return;
    const scrollOwner = viewport;
    setScrollTop(scrollOwner, navigation.current.scroll);
    heading?.focus({ preventScroll: true });
    function recordScroll() {
      const scroll = getScrollTop(scrollOwner);
      if (scroll !== navigation.current.scroll) save({ ...navigation, current: { ...navigation.current, scroll } });
    }
    const pageScroll = onPageScroll(scrollOwner, recordScroll);
    // Opened for a named artist (artist page, "Find live versions"): search at once. A page returned to by Back
    // already holds its results, so it is not read again and keeps its place.
    const first = navigation.current.page;
    if (entry.artist && !navigation.history.length && first.kind === "artists" && !first.results && first.query === entry.artist.name.trim()) searchArtists(first);
    scrollOwner.addEventListener("scroll", recordScroll, { passive: true });
    return () => {
      pageScroll.destroy();
      scrollOwner.removeEventListener("scroll", recordScroll);
    };
  });

  onDestroy(() => { positionRevision++; controller?.abort(); });

  async function restorePosition(scroll: number) {
    const revision = ++positionRevision;
    await tick();
    if (revision !== positionRevision || !allowed) return;
    heading?.focus({ preventScroll: true });
    if (viewport) setScrollTop(viewport, scroll);
  }

  /** `step` is a page Back returns from. Switching a tab or a filter replaces the page instead. */
  const filterable = $derived(Boolean(loaded.total) || navigation.current.page.kind === "shows" && navigation.current.page.years.length > 0 && !navigation.current.page.venue);
  const activeFilters = $derived(Number(Boolean(loadedFilter.trim())) + Number(navigation.current.page.kind === "shows" && Boolean(navigation.current.page.year || navigation.current.page.venue)));
  let rowMenu = $state<{ title: string; url: string } | null>(null);
  const resettable = $derived(Boolean(loadedFilter.trim()) || navigation.current.page.kind === "shows" && Boolean(navigation.current.page.year || navigation.current.page.venue));
  function resetFilters() {
    loadedFilter = "";
    const current = navigation.current.page;
    if (current.kind === "shows" && (current.year || current.venue)) openShows(current.artist, undefined, false);
  }
  /** Shows, Venues and Live songs are pages of one artist: the phone chooses them in the type button. */
  const concertPages = $derived.by(() => {
    const current = navigation.current.page;
    if (current.kind === "artists") return undefined;
    return { title: "Concerts", value: current.kind === "show" ? "shows" : current.kind,
      items: [{ id: "shows", label: "Shows" }, { id: "venues", label: "Venues" }, { id: "songs", label: "Live songs" }],
      onPage: (id: string) => {
        if (id === "shows") openShows(current.artist, undefined, false);
        else if (id === "venues") openVenues(current.artist, false);
        else openSongs(current.artist, "", false);
      } };
  });

  function navigate(next: LivePage, step = true) {
    stop();
    pagingScope++;
    loadedFilter = "";
    const current = { ...navigation.current, scroll: viewport ? getScrollTop(viewport) : navigation.current.scroll };
    if (onNavigate && step) {
      save({ ...navigation, current });
      onNavigate();
    }
    save({
      ...navigation,
      current: { page: next, scroll: 0 },
      history: onNavigate ? [] : step ? [...navigation.history, current].slice(-historyLimit) : navigation.history,
      future: [],
    });
    void restorePosition(0);
  }

  export function back(): boolean {
    const previous = navigation.history[navigation.history.length - 1];
    if (!allowed || !previous) return false;
    stop();
    pagingScope++;
    save({ ...navigation, current: previous, history: navigation.history.slice(0, -1), future: [navigation.current, ...navigation.future] });
    void restorePosition(previous.scroll);
    return true;
  }

  export function forward(): boolean {
    const next = navigation.future[0];
    if (!allowed || !next) return false;
    stop();
    pagingScope++;
    save({ ...navigation, current: next, history: [...navigation.history, navigation.current], future: navigation.future.slice(1) });
    void restorePosition(next.scroll);
    return true;
  }

  async function load<T>(label: string, read: (signal: AbortSignal) => Promise<T>, apply: (result: T) => void) {
    if (!allowed) return;
    stop();
    const active = controller = new AbortController();
    loading = label;
    try {
      const result = await read(active.signal);
      if (allowed && controller === active && !active.signal.aborted) apply(result);
    } catch {
      if (allowed && controller === active && !active.signal.aborted) {
        error = `Could not load ${label.toLowerCase()}.`;
        retry = () => void load(label, read, apply);
      }
    } finally {
      if (controller === active) {
        controller = null;
        loading = "";
      }
    }
  }

  function edit(next: LivePage) {
    stop();
    pagingScope++;
    updatePage(next);
  }

  function searchArtists(current: Extract<LivePage, { kind: "artists" }>) {
    const query = current.query.trim();
    if (!query || !liveQueryFits(query)) return;
    void load("Artists", signal => request("search_live_artists", { query, limit: pageSize }, signal), result => {
      updatePage({ ...current, results: result });
      if (query === entry.artist?.name.trim()) {
        const verified = verifiedLiveArtist(result.artists, entry.artist.musicbrainzId);
        if (verified) selectArtist(verified);
      }
    });
  }

  function selectArtist(artist: LiveArtist) {
    if (entry.mode === "venues") {
      openVenues(artist);
    } else if (entry.song?.trim()) {
      openSongs(artist, entry.song.trim());
    } else {
      openShows(artist);
    }
  }

  function openShows(artist: LiveArtist, venue?: LiveVenue, step = true) {
    const next: Extract<LivePage, { kind: "shows" }> = { kind: "shows", artist, venue, year: "", years: [], results: null };
    navigate(next, step);
    searchShows(next);
  }

  function searchShows(current: Extract<LivePage, { kind: "shows" }>, more = false) {
    if (more && (loading || page !== current)) return;
    const cursor = more ? current.results?.nextCursor : null;
    const offset = more ? current.results?.nextOffset : null;
    const prior = more ? current.results?.shows ?? [] : [];
    const limit = Math.min(pageSize, maxRows - prior.length);
    if (limit <= 0 || (more && !cursor && offset == null)) return;
    void load("Shows", signal => request("list_live_shows", {
      artistId: current.artist.id,
      ...(current.venue?.id ? { venueId: current.venue.id } : {}),
      ...(current.year ? { year: Number(current.year) } : {}),
      ...(cursor ? { cursor } : offset != null ? { offset } : {}),
      limit,
    }, signal), result => updatePage({
      ...current,
      years: result.years.length ? result.years : current.years,
      results: {
        ...result,
        shows: [...new Map([...prior, ...result.shows].map(show => [`${show.id}:${show.date}`, show])).values()].slice(0, maxRows),
        nextCursor: result.nextCursor === cursor ? null : result.nextCursor,
        nextOffset: forwardOffset(result.nextOffset, offset),
      },
    }));
  }

  function selectYear(current: Extract<LivePage, { kind: "shows" }>, year: string) {
    pagingScope++;
    const next = { ...current, year, results: null };
    updatePage(next);
    searchShows(next);
  }

  function openVenues(artist: LiveArtist, step = true) {
    const next = { kind: "venues", artist, query: "", results: null } as const;
    navigate(next, step);
    searchVenues(next);
  }

  function searchVenues(current: Extract<LivePage, { kind: "venues" }>, more = false) {
    if (more && (loading || page !== current)) return;
    if (!more) pagingScope++;
    const offset = more ? current.results?.nextOffset : null;
    const prior = more ? current.results?.venues ?? [] : [];
    const limit = Math.min(pageSize, maxRows - prior.length);
    const query = current.query.trim();
    if (!liveQueryFits(query) || limit <= 0 || (more && offset == null)) return;
    void load("Venues", signal => request("list_live_venues", {
      artistId: current.artist.id, limit,
      ...(query ? { query } : {}),
      ...(offset == null ? {} : { offset }),
    }, signal), result => updatePage({
      ...current,
      results: {
        ...result,
        venues: [...new Map([...prior, ...result.venues].map(venue => [venueKey(venue), venue])).values()].slice(0, maxRows),
        nextOffset: forwardOffset(result.nextOffset, offset),
      },
    }));
  }

  function forwardOffset(next: number | null, current: number | null | undefined): number | null {
    return next !== null && Number.isSafeInteger(next) && next > (current ?? 0) ? next : null;
  }

  function venueKey(venue: LiveVenue): string {
    return venue.id ?? JSON.stringify([venue.name, venue.location]);
  }

  function openSongs(artist: LiveArtist, query = "", step = true) {
    const next = { kind: "songs", artist, query, results: null } as const;
    navigate(next, step);
    if (query) searchSongs(next);
  }

  function searchSongs(current: Extract<LivePage, { kind: "songs" }>) {
    const query = current.query.trim();
    if (!query || !liveQueryFits(query)) return;
    const viewedShows = viewedShowsForArtist(navigation.viewed, current.artist.id);
    void load("Live songs", signal => request("search_live_songs", {
      artistId: current.artist.id, query, ...(viewedShows.length ? { viewedShows } : {}),
    }, signal), result => updatePage({ ...current, results: result }));
  }

  function openShow(artist: LiveArtist, show: LiveShow, song?: string) {
    const next = { kind: "show", artist, show, song, details: null, sourceId: null } as const;
    navigate(next);
    loadShow(next);
  }

  function loadShow(current: Extract<LivePage, { kind: "show" }>) {
    void load("Recording sources", signal => request("get_live_show", {
      artistId: current.artist.id, date: current.show.date, showId: current.show.id,
    }, signal), result => {
      if (result.show.id !== current.show.id || result.show.date !== current.show.date) throw new Error("Show identity changed");
      const shown = page;
      if (shown.kind !== "show" || shown.artist.id !== current.artist.id || shown.show.id !== current.show.id ||
          shown.show.date !== current.show.date) return;
      const sourceId = result.sources.find(source => source.id === shown.sourceId)?.id ?? result.sources[0]?.id ?? null;
      save({
        ...navigation,
        current: { ...navigation.current, page: { ...shown, details: result, sourceId,
          youtube: sourceId === shown.sourceId ? shown.youtube : undefined } },
        viewed: rememberViewedShow(navigation.viewed, current.artist.id, current.show),
      });
    });
  }
</script>

{#snippet showRows(artist: LiveArtist, shows: LiveShow[], song?: string)}
  <ul class="results">
    {#each shows as show (`${show.id}:${show.date}`)}
      {@const url = phoneNav ? relistenLink(show.url, artist.slug, show.date) : ""}
      <li class:listing={Boolean(url)}>
        <button class="result" type="button" onclick={() => openShow(artist, show, song)}>
          <span class="result-title"><time datetime={show.date}>{show.date}</time><strong>{show.venue?.name ?? "Venue unknown"}</strong></span>
          {#if show.venue?.location || show.sourceCount !== null}<span class="detail">{[show.venue?.location, show.sourceCount === null ? "" : `${show.sourceCount} ${show.sourceCount === 1 ? "recording" : "recordings"}`].filter(Boolean).join(" · ")}</span>{/if}
        </button>
        {#if url}{@render rowMore(`${show.date} · ${show.venue?.name ?? "Venue unknown"}`, url)}{/if}
      </li>
    {/each}
  </ul>
{/snippet}

{#snippet phoneField()}
  {#if page.kind === "artists" || page.kind === "venues" || page.kind === "songs"}
    {@const current = page}
    {@const name = current.kind === "artists" ? "Artist name" : current.kind === "venues" ? "Venue or location" : "Song title"}
    <form class="phone-field" onsubmit={(event) => {
      event.preventDefault();
      if (current.kind === "artists") searchArtists(current); else if (current.kind === "venues") searchVenues(current); else searchSongs(current);
    }}>
      <input type="search" aria-label={name} placeholder={name} maxlength={MAX_LIVE_QUERY_LENGTH} value={current.query} oninput={(event) => edit({ ...current, query: event.currentTarget.value, results: null })} />
      <button type="submit" class="sr-only" disabled={current.kind !== "venues" && !current.query.trim() || !liveQueryFits(current.query) || Boolean(loading)}>{current.kind === "artists" ? "Find artists" : current.kind === "venues" ? "Find venues" : "Find live songs"}</button>
    </form>
  {:else}
    <span class="phone-title">{page.artist.name}{page.kind === "show" ? ` · ${page.show.date}` : ""}</span>
  {/if}
{/snippet}

{#snippet sections(artist: LiveArtist)}
  {@const clearVenue = page.kind === "shows" && Boolean(page.venue)}
  <Tabs label="Concert discovery" value={page.kind === "show" ? "shows" : page.kind}
    items={[{ id: "shows", label: "Shows" }, { id: "venues", label: "Venues" }, { id: "songs", label: "Live songs" }]}
    onchange={id => { if (id === "shows") openShows(artist, undefined, false); else if (id === "venues") openVenues(artist, false); else openSongs(artist, "", false); }} />
  <!-- A venue narrows Shows, and its tab is already chosen: this goes back to every show. -->
  {#if clearVenue}<button type="button" onclick={() => openShows(artist, undefined, false)}>All shows</button>{/if}
{/snippet}

{#snippet yearFilter()}
  {#if page.kind === "shows" && page.years.length && !page.venue}
    {@const current = page}
    <label class="year-filter">Year
      <select value={current.year} onchange={(event) => selectYear(current, event.currentTarget.value)}>
        <option value="">All years</option>
        {#each current.years as year (year.year)}<option value={String(year.year)}>{year.year} ({year.showCount})</option>{/each}
      </select>
    </label>
  {/if}
{/snippet}

{#snippet narrowLoaded()}
  {#if loaded.total}
    <ListHeader bind:value={loadedFilter} ariaLabel={`Filter loaded ${loaded.noun}s`} listName={`loaded ${loaded.noun}s`} resultCount={loaded.shown} totalCount={loaded.total} noun={loaded.noun} />
    {#if loaded.more}<p class="loaded-only">Covers only the {loaded.total} loaded; more exist.</p>{/if}
  {/if}
{/snippet}

<!-- Directly above the rows it narrows; the fields are in the filter window. No row while nothing is filtered. -->
{#snippet aboveRows()}
  {#if loaded.total}<ListStatusLine active={activeFilters} shown={loaded.shown} total={loaded.total} noun={loaded.noun} onClear={resetFilters} />{/if}
  {#if loaded.total && !loaded.shown}<p class="hint" role="status">No loaded {loaded.noun}s match.</p>{/if}
{/snippet}

{#snippet rowMore(title: string, url: string)}
  <button type="button" class="row-more" aria-label={`More actions for ${title}`} aria-haspopup="dialog" onclick={() => rowMenu = { title, url }}>⋯</button>
{/snippet}

<!-- Wide layouts: the same filter window, behind one button beside the field or the section choice. -->
{#snippet filterButton()}
  {#if !phoneNav && filterable}
    <ListHeader compact ariaLabel="Filters" listName="concerts" options={choices} activeCount={activeFilters} onClear={resettable ? resetFilters : undefined} />
  {/if}
{/snippet}

{#snippet sourceInfo()}
  {#if !phoneNav}<InfoPopover label="About concert listings"><p>Concert listings from Relisten.</p></InfoPopover>{/if}
{/snippet}

<!-- The window's order: text filter, then filters. -->
{#snippet choices()}
  {@render narrowLoaded()}
  {@render yearFilter()}
{/snippet}

<section class="concert-view" class:wide={navigation.current.page.kind !== "show"} bind:this={element} aria-labelledby="live-concerts-heading">
  {#if allowed}
    {#if phoneNav}
      <PhoneSearchHeader {...phoneNav} field={phoneField} pages={concertPages} bind:filtersOpen onReset={resettable ? resetFilters : undefined}
        filters={filterable ? choices : undefined} badge={activeFilters} />
    {/if}
    <header class="page-heading" class:repeats-title={page.kind === "artists" || Boolean(phoneNav)} class:empty={page.kind === "artists" && !navigation.history.length && !navigation.future.length}>
      <div class="heading-text">
        <h1 id="live-concerts-heading" tabindex="-1" bind:this={heading}>
          {#if page.kind === "artists"}Concerts
          {:else if page.kind === "show"}{page.artist.name} · {page.show.date}
          {:else}{page.artist.name}{/if}
        </h1>
        {#if page.kind === "show" && page.show.venue}
          <p>{page.show.venue.name}{page.show.venue.location ? ` · ${page.show.venue.location}` : ""}</p>
        {/if}
      </div>
      {#if page.kind !== "artists" && page.kind !== "show"}{@render sourceInfo()}{/if}
      {#if navigation.history.length || navigation.future.length}
        <div class="actions">
          {#if navigation.history.length}<button type="button" onclick={() => back()}>Back</button>{/if}
          {#if navigation.future.length}<button type="button" onclick={() => forward()}>Forward</button>{/if}
        </div>
      {/if}
    </header>

    {#if page.kind !== "artists" && !phoneNav}
      <div class="choice-row">{@render sections(page.artist)}{#if page.kind === "shows"}{@render filterButton()}{/if}</div>
    {/if}

    {#if loading}<div class="feedback"><p role="status">Loading {loading.toLowerCase()}…</p><button type="button" onclick={stop}>Cancel</button></div>{/if}
    {#if error}<div class="feedback"><p role="alert">{error}</p>{#if retry}<button type="button" onclick={() => retry?.()}>Retry</button>{/if}</div>{/if}

    {#if page.kind === "artists"}
      {@const current = page}
      {#if !phoneNav}
      <div class="search-row">
      <form class="search-form" onsubmit={(event) => { event.preventDefault(); searchArtists(current); }}>
        <input type="search" aria-label="Artist name" placeholder="Artist name" maxlength={MAX_LIVE_QUERY_LENGTH} value={current.query} oninput={(event) => edit({ ...current, query: event.currentTarget.value, results: null })} />
        <button type="submit" class="primary" disabled={!current.query.trim() || !liveQueryFits(current.query) || Boolean(loading)}>Search</button>
      </form>
      {@render filterButton()}{@render sourceInfo()}
      </div>
      {/if}
      {#if !liveQueryFits(current.query)}<p class="hint" role="status">Enter up to {MAX_LIVE_QUERY_LENGTH} characters.</p>{/if}
      {#if current.results}
        {#if current.results.artists.length}
          {@render aboveRows()}
          <ul class="results">
            {#each current.results.artists.filter(row => matchesListFilter(loadedFilter, row.name)) as artist (artist.id)}
              {@const url = relistenLink(artist.url, artist.slug)}
              {@const namesake = current.results.artists.some(other => other.id !== artist.id && other.name === artist.name)}
              <li class="listing">
                <button class="result" type="button" onclick={() => selectArtist(artist)}><strong>{artist.name}</strong>{#if namesake}<span class="detail">relisten.net/{artist.slug}</span>{/if}</button>
                {#if url && phoneNav}{@render rowMore(artist.name, url)}
                {:else if url}<a href={url} target="_blank" rel="noopener noreferrer" aria-label={`Open ${artist.name} on Relisten`}>Relisten ↗</a>{/if}
              </li>
            {/each}
          </ul>
          {#if current.results.truncated}<p class="hint" role="status">More artists may match. Enter a more specific name.</p>{/if}
        {:else}<p class="hint" role="status">Relisten has no matching artists.</p>{/if}
      {/if}
    {:else if page.kind === "shows"}
      {@const current = page}
      {#if current.venue}<p class="filter-label">Venue <strong>{current.venue.name}</strong><button type="button" onclick={() => openShows(current.artist, undefined, false)}>Clear venue</button></p>{/if}
      {#if current.results?.shows.length}
        {@render aboveRows()}
        {@render showRows(current.artist, current.results.shows.filter(matchesShow))}
        {#if current.results.nextCursor || current.results.nextOffset !== null}
          {#if current.results.shows.length < maxRows}
            <button type="button" use:scrollPage={{ key: `${pagingScope}:${current.results.shows.length}`,
              enabled: allowed && !loading && !error && !loadedFilter.trim() && current.results.shows.length > 0, onMore: () => searchShows(current, true) }}
              disabled={Boolean(loading)} onclick={() => searchShows(current, true)}>Load more shows</button>
          {:else}<p class="hint" role="status">Showing the first {maxRows} concerts. Use a year or venue to narrow the list.</p>{/if}
        {:else if current.results.truncated}<p class="hint" role="status">Some shows may be missing from this list.</p>{/if}
      {:else if !loading && !error}
        {#if current.results}<p class="hint" role="status">Relisten has no shows for this selection.</p>
        {:else}<button type="button" class="primary" onclick={() => searchShows(current)}>Load shows</button>{/if}
      {/if}
    {:else if page.kind === "venues"}
      {@const current = page}
      {#if !phoneNav}
      <div class="search-row">
      <form class="search-form" onsubmit={(event) => { event.preventDefault(); searchVenues(current); }}>
        <input type="search" aria-label="Venue or location" placeholder="Venue or location" maxlength={MAX_LIVE_QUERY_LENGTH} value={current.query} oninput={(event) => edit({ ...current, query: event.currentTarget.value, results: null })} />
        <button type="submit" class="primary" disabled={!liveQueryFits(current.query) || Boolean(loading)}>Search</button>
      </form>
      {@render filterButton()}
      </div>
      {/if}
      {#if !liveQueryFits(current.query)}<p class="hint" role="status">Enter up to {MAX_LIVE_QUERY_LENGTH} characters.</p>{/if}
      {#if current.results}
        {#if current.results.venues.length}
          {@render aboveRows()}
          <ul class="results">
            {#each current.results.venues.filter(row => matchesListFilter(loadedFilter, row.name, row.location)) as venue (venueKey(venue))}
              <li>
                {#snippet venueLabel()}
                  <strong>{venue.name}</strong>
                  {#if venue.location}<span class="detail">{venue.location}</span>{/if}
                  {#if venue.showCount !== null}<span class="detail">{venue.showCount} {venue.showCount === 1 ? "show" : "shows"}</span>{/if}
                {/snippet}
                {#if venue.id}<button class="result" type="button" onclick={() => openShows(current.artist, venue)}>{@render venueLabel()}</button>
                {:else}<div class="result">{@render venueLabel()}<span class="detail">Show list unavailable</span></div>{/if}
              </li>
            {/each}
          </ul>
        {/if}
        {#if current.results.nextOffset !== null}
          {#if current.results.venues.length < maxRows}
            <button type="button" use:scrollPage={{ key: `${pagingScope}:${current.results.venues.length}`,
              enabled: allowed && !loading && !error && !loadedFilter.trim() && current.results.venues.length > 0, onMore: () => searchVenues(current, true) }}
              disabled={Boolean(loading)} onclick={() => searchVenues(current, true)}>Load more venues</button>
          {:else}<p class="hint" role="status">Showing the first {maxRows} venues. Enter a more specific venue or location.</p>{/if}
        {:else if current.results.truncated}<p class="hint" role="status">Some venues may be missing from this list.</p>
        {:else if !current.results.venues.length}<p class="hint" role="status">Relisten has no venues for this selection.</p>{/if}
      {/if}
    {:else if page.kind === "songs"}
      {@const current = page}
      {#if !phoneNav}
      <div class="search-row">
      <form class="search-form" onsubmit={(event) => { event.preventDefault(); searchSongs(current); }}>
        <input type="search" aria-label="Song title" placeholder="Song title" maxlength={MAX_LIVE_QUERY_LENGTH} value={current.query} oninput={(event) => edit({ ...current, query: event.currentTarget.value, results: null })} />
        <button type="submit" class="primary" disabled={!current.query.trim() || !liveQueryFits(current.query) || Boolean(loading)}>Search</button>
      </form>
      {@render filterButton()}
      </div>
      {/if}
      {#if !liveQueryFits(current.query)}<p class="hint" role="status">Enter up to {MAX_LIVE_QUERY_LENGTH} characters.</p>{/if}
      {#if current.results}
        {#if current.results.coverage === "viewedShows"}<p class="hint" role="status">Partial results from the shows you’ve viewed here.</p>
        {:else if current.results.coverage === "unavailable"}<p class="hint" role="status">Relisten can’t search this artist’s songs. Open shows to search their tracklists here.</p>{/if}
        {#if current.results.songs.length}
          {@render aboveRows()}
          {#each current.results.songs.filter(row => matchesListFilter(loadedFilter, row.title)) as song (song.id)}
            <section class="song">
              <h2>{song.title}</h2>
              {#if song.performanceCount !== null}<p class="detail">{song.performanceCount} {song.performanceCount === 1 ? "performance" : "performances"}</p>{/if}
              {#if song.shows.length}{@render showRows(current.artist, song.shows, song.title)}
              {:else}<p class="hint">Performance details are unavailable.</p>{/if}
            </section>
          {/each}
          {#if current.results.truncated}<p class="hint" role="status">Some song or performance matches may be missing.</p>{/if}
        {:else if current.results.coverage !== "unavailable"}<p class="hint" role="status">No matching songs in the available tracklists.</p>{/if}
      {/if}
    {:else}
      {@const current = page}
      {@const showLink = relistenLink(current.show.url, current.artist.slug, current.show.date)}
      {@const selected = current.details?.sources.find(source => source.id === current.sourceId)}
      {#if phoneNav && current.show.venue}<p class="hint">{current.show.venue.name}{current.show.venue.location ? ` · ${current.show.venue.location}` : ""}</p>{/if}
      <section class="show-details" aria-label="Recordings and tracklists">
        <div class="actions">
          <h2>Recording sources</h2>
          {#if showLink}<a href={showLink} target="_blank" rel="noopener noreferrer">Show on Relisten ↗</a>{/if}
        </div>
        {#if current.details?.sources.length}
          <label class="source-select">Source
            <select value={current.sourceId ?? ""} onchange={(event) => updatePage({ ...current, sourceId: event.currentTarget.value, youtube: undefined })}>
              {#each current.details.sources as source, index (source.id)}
                <option value={source.id}>{index + 1}. {source.name}</option>
              {/each}
            </select>
          </label>
          {#if selected}
            {@const sourceLink = relistenLink(selected.url, current.artist.slug, current.show.date, selected.id)}
            {#if sourceLink}<a href={sourceLink} target="_blank" rel="noopener noreferrer">This source on Relisten ↗</a>{/if}
            {#if selected.tracks.length}
              <h3>Tracklist</h3>
              <ol class="tracklist">
                {#each selected.tracks as track}
                  {@const duration = liveDuration(track.durationSeconds)}
                  <li><span>{track.title}</span>{#if duration}<span class="detail">{duration}</span>{/if}</li>
                {/each}
              </ol>
            {:else}<p class="hint" role="status">This source has no published tracklist.</p>{/if}
          {/if}
          {#if current.details.truncated}<p class="hint" role="status">Some recording or track details are unavailable.</p>{/if}
        {:else if !loading && !error}
          {#if current.details}<p class="hint" role="status">This show has no published recording sources.</p>
          {:else}<button type="button" class="primary" onclick={() => loadShow(current)}>Load recordings</button>{/if}
        {/if}
      </section>
      {#if youtubeAllowed}
        {#key `${current.artist.id}:${current.show.id}:${current.show.date}:${current.song ?? ""}:${current.sourceId ?? ""}`}
          <ConcertYoutubeLinks artist={current.artist.name} date={current.show.date} initialSong={current.song ?? entry.song}
            trackTitles={selected?.tracks.slice(0, 100).map(track => track.title)} request={youtubeRequest}
            initialState={current.youtube} onStateChange={(youtube) => updatePage({ ...current, youtube })} />
        {/key}
      {/if}
    {/if}
  {:else}
    <h1 id="live-concerts-heading">Concert discovery</h1>
    <p class="hint" role="status">Concert discovery is unavailable for this session.</p>
  {/if}
</section>

{#if rowMenu}
  <PhoneSheet label="Show actions" title={rowMenu.title} closeX onClose={() => rowMenu = null}>
    <a class="sheet-row" href={rowMenu.url} target="_blank" rel="noopener noreferrer" onclick={() => rowMenu = null}>Open on Relisten ↗</a>
  </PhoneSheet>
{/if}

<style>
  .loaded-only { margin: 0; color: var(--muted); font-size: 12px; }
  .phone-field { display: flex; flex: 1; min-width: 0; }
  .phone-title { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 700; }
  .sr-only { position: absolute; width: 1px; height: 1px; min-height: 0; overflow: hidden; clip-path: inset(50%); }
  .concert-view {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    /* Keep the controls at their natural height when the tracklist makes the page scroll. */
    grid-auto-rows: max-content;
    align-content: start;
    gap: 16px;
    flex: 1 1 auto;
    width: 100%;
    box-sizing: border-box;
    max-width: 72rem;
    min-width: 0;
    min-height: 0;
    margin: 0 auto;
    padding: clamp(12px, 3vw, 30px);
    overflow: auto;
    overflow-wrap: anywhere;
  }
  .page-heading, .actions, .feedback, .filter-label, .listing { display: flex; flex-wrap: wrap; align-items: center; gap: 8px 16px; }
  .page-heading { justify-content: space-between; padding: 0; }
  :global(.app-shell:not(.phone)) .page-heading { justify-content: flex-start; gap: 8px; }
  .page-heading h1, .page-heading p, h2, h3, .hint, .detail, .feedback p, .filter-label { margin: 0; }
  .page-heading h1 { font-size: clamp(1.35rem, 4vw, 2rem); }
  /* On a phone the top bar already names the page and holds Back. */
  :global(.app-shell.phone) .page-heading.repeats-title { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
  /* A wide page's header names it beside Back and Forward; this title stays for screen readers and focus. */
  .page-heading.repeats-title .heading-text, .page-heading.empty { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
  .search-row, .choice-row { display: flex; align-items: center; gap: 8px; width: min(100%, 40rem); min-width: 0; }
  .search-row .search-form { flex: 1 1 auto; flex-wrap: nowrap; }
  .search-row .search-form input { flex: 1 1 auto; }
  .search-row .search-form button { flex: none; white-space: nowrap; }
  /* Wide layouts: the list starts where Search's does and takes the same width. */
  :global(.app-shell:not(.phone)) .concert-view.wide { max-width: none; padding: .8rem .75rem 1.5rem; }
  .row-more { flex: none; min-width: 44px; border: 0; background: transparent; box-shadow: none; color: var(--muted); }
  h2 { font-size: 1rem; }
  h3 { font-size: .9rem; }
  .page-heading p, .detail, .hint { font-size: .85rem; color: var(--muted); }
  .search-form { display: flex; flex-wrap: wrap; gap: 8px; align-items: flex-end; width: min(100%, 35rem); }
  label { display: grid; grid-template-columns: minmax(0, 1fr); gap: 6px; margin: 0; color: var(--muted); font-size: .85rem; min-width: 0; }
  .source-select, .year-filter { width: fit-content; max-width: 100%; }
  input, select { width: 100%; min-width: 0; box-sizing: border-box; border: 1px solid var(--line); border-radius: var(--preset-corner, 6px); background: var(--raised); color: var(--text); padding: 7px 10px; font: inherit; font-size: var(--concert-field-size, inherit); }
  select { text-overflow: ellipsis; }
  button, input, select { min-height: var(--concert-control-height, 34px); }
  button { max-width: 100%; white-space: normal; }
  a { display: inline-flex; align-items: center; width: fit-content; max-width: 100%; min-height: var(--concert-control-height, 24px); color: var(--text); text-underline-offset: .18em; }
  .results, .tracklist { margin: 0; border-block: 1px solid var(--line); }
  .results { list-style: none; padding: 0; }
  .tracklist { padding-inline-start: 2.5em; }
  .results > li + li, .tracklist > li + li { border-top: 1px solid var(--line); }
  .result { width: 100%; display: grid; gap: 2px; text-align: left; padding: 8px 10px; color: var(--text); }
  button.result { border: 1px solid transparent; background: transparent; }
  button.result:hover, button.result:focus-visible { background: var(--raised); border-color: var(--line); }
  .result-title { display: flex; align-items: baseline; flex-wrap: wrap; gap: 2px 12px; }
  time, .tracklist > li .detail { font-variant-numeric: tabular-nums; }
  .listing { padding-inline-end: 10px; }
  .listing .result { flex: 1 1 10rem; min-width: 0; }
  .tracklist > li { padding: 6px 10px 6px 0; }
  .tracklist > li .detail { margin-inline-start: 8px; }
  .show-details, .song { display: grid; grid-template-columns: minmax(0, 1fr); gap: 8px; }
  .feedback { border-inline-start: 2px solid var(--line); padding-inline-start: 10px; }
  .feedback [role="alert"] { color: var(--danger); }
  :global(.app-shell.phone) .concert-view {
    --concert-control-height: 44px;
    --concert-field-size: 1rem;
  }
  :global(.app-shell.phone) .section-switcher {
    flex-wrap: wrap;
    overflow: visible;
    padding: 0;
    -webkit-mask-image: none;
    mask-image: none;
  }
  :global(.app-shell.phone) .section-switcher > button { white-space: normal; }
</style>
