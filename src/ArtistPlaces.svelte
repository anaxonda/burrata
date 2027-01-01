<script lang="ts">
  import { onDestroy, onMount, tick, untrack } from "svelte";
  import PageError from "./PageError.svelte";
  import { getScrollTop, setScrollTop } from "./lib/page-scroll";
  import {
    areaQualifier, artistPlaceRows, beginPlaceLabel, confirmsArtistPlace, emptyPlacePage, initialArtistPlaces,
    placeEvidence, placePage, PLACE_PAGE, PLACE_QUERY_LIMIT, PLACE_ROWS,
    type ArtistArea, type ArtistPlace, type ArtistPlacesEntry, type ArtistPlacesState,
    type CatalogArtistPlacePage, type LibraryArtistPlacePage, type PlacePage, type PlacePopularity,
    type PlaceRelationship, type PlaceSource, type PlaceSort,
  } from "./lib/artist-places";

  let { call, entry, initialState, allowLibrary, allowPopularity, onBack, onNavigate, onOpenArtist }: {
    call: <T>(command: string, args: Record<string, unknown>) => Promise<T>;
    entry?: ArtistPlacesEntry;
    initialState?: ArtistPlacesState;
    allowLibrary: boolean;
    allowPopularity: boolean;
    onBack: () => void;
    onNavigate: () => void;
    onOpenArtist: (artist: ArtistPlace) => void;
  } = $props();

  let browser = $state.raw(untrack(() => {
    if (!initialState || initialState.source === "library" && !allowLibrary) return initialArtistPlaces(entry, allowLibrary);
    return allowLibrary ? initialState : { ...initialState, library: emptyPlacePage<ArtistPlace>(),
      members: {}, pendingMembership: [], membershipFailed: false };
  }));
  let busy = $state<"" | "areas" | "artists" | "popularity">("");
  let section: HTMLElement | undefined = $state();
  let heading: HTMLElement | undefined = $state();
  let resultHeading: HTMLElement | undefined = $state();
  let placeInput: HTMLInputElement | undefined = $state();
  let sequence = 0;
  const trimmed = $derived(browser.draft.trim());
  const rows = $derived(artistPlaceRows(browser, allowLibrary));
  const hasLibrary = $derived(allowLibrary);
  const hasCatalog = $derived(browser.source === "all");
  const canBrowse = $derived(
    (hasCatalog && browser.catalog.nextOffset !== null) || (hasLibrary && browser.library.nextOffset !== null),
  );
  const moreArtists = $derived(
    (hasCatalog && typeof browser.catalog.nextOffset === "number") || (hasLibrary && typeof browser.library.nextOffset === "number"),
  );
  const artistError = $derived(hasCatalog && browser.catalog.failed || hasLibrary && (browser.library.failed || browser.membershipFailed));
  const libraryArtistIds = $derived(new Set(browser.library.items.map(item => item.artist.id)));
  const startedArtists = $derived(
    (hasCatalog && browser.catalog.nextOffset !== undefined) || (hasLibrary && browser.library.nextOffset !== undefined),
  );

  onMount(() => {
    if (section) setScrollTop(section, browser.scroll);
    (browser.area ? resultHeading : heading)?.focus({ preventScroll: true });
  });
  onDestroy(() => { sequence++; });

  export function captureNavigation(): ArtistPlacesState {
    return { ...browser, scroll: section ? getScrollTop(section) : 0 };
  }

  async function searchPlaces(query: string, more = false) {
    if (busy || Array.from(query).length < 2) return;
    const request = ++sequence;
    const offset = more ? browser.choices.nextOffset ?? 0 : 0;
    browser = {
      ...browser, query, choices: more ? browser.choices : emptyPlacePage(),
      evicted: false,
    };
    busy = "areas";
    try {
      const page = await call<PlacePage<ArtistArea>>("search_artist_areas", { query, offset, limit: PLACE_PAGE });
      if (request === sequence) browser = { ...browser, choices: placePage(browser.choices, page, item => item.mbid, offset) };
    } catch {
      if (request === sequence) browser = { ...browser, choices: { ...browser.choices, failed: true } };
    } finally {
      if (request === sequence) busy = "";
    }
  }

  async function selectArea(area: ArtistArea) {
    if (busy) return;
    onNavigate();
    browser = { ...browser, area, catalog: emptyPlacePage(), library: emptyPlacePage(),
      members: {}, pendingMembership: [], membershipFailed: false,
      popularity: {}, popularityFailed: false, evicted: false, scroll: 0 };
    void browseArtists();
    await tick();
    if (section) setScrollTop(section, 0);
    resultHeading?.focus({ preventScroll: true });
  }

  async function changeArea() {
    onNavigate();
    sequence++;
    busy = "";
    browser = { ...browser, area: null, catalog: emptyPlacePage(), library: emptyPlacePage(),
      members: {}, pendingMembership: [], membershipFailed: false,
      popularity: {}, popularityFailed: false, scroll: 0 };
    await tick();
    if (section) setScrollTop(section, 0);
    placeInput?.focus({ preventScroll: true });
  }

  function nextPage(page: { nextOffset?: number | null; failed?: boolean }, mode: "initial" | "more" | "retry"): boolean {
    if (mode === "retry") return Boolean(page.failed);
    return page.nextOffset === undefined || (mode === "more" && page.nextOffset !== null);
  }

  async function browseArtists(mode: "initial" | "more" | "retry" = "initial") {
    const { area, relationship } = browser;
    if (!area || busy) return;
    const request = ++sequence;
    const catalogDue = browser.source === "all" && nextPage(browser.catalog, mode);
    const libraryDue = allowLibrary && nextPage(browser.library, mode);
    const current = () => request === sequence;
    const match = (item: ArtistPlace) => confirmsArtistPlace(item, area, relationship);
    busy = "artists";
    browser = { ...browser, evicted: false };
    try {
      if (catalogDue) {
        const offset = browser.catalog.nextOffset ?? 0;
        try {
          const result = await call<CatalogArtistPlacePage>("list_artists_by_area",
            { areaMbid: area.mbid, relationship, offset, limit: PLACE_PAGE });
          if (!current()) return;
          if (result.area.mbid !== area.mbid) throw new Error("Unexpected artist area");
          const page = { ...result, items: result.items.filter(match) };
          const catalog = placePage(browser.catalog, page, item => item.artist.id, offset);
          const newIds = allowLibrary ? catalog.items.slice(browser.catalog.items.length).map(item => item.artist.id) : [];
          browser = { ...browser, catalog, pendingMembership: [...browser.pendingMembership, ...newIds] };
        } catch {
          if (current()) browser = { ...browser, catalog: { ...browser.catalog, failed: true } };
        }
      }
      if (current() && allowLibrary && (libraryDue || browser.pendingMembership.length)) {
        const ids = browser.pendingMembership.slice(0, 50);
        const offset = libraryDue ? browser.library.nextOffset ?? 0 : 0;
        try {
          const result = await call<LibraryArtistPlacePage>("library_artists_by_area", {
            areaMbid: area.mbid, ...(area.countryCode && area.type?.toLowerCase() === "country" ? { countryCode: area.countryCode } : {}),
            relationship, offset, limit: libraryDue ? PLACE_PAGE : 1,
            ...(ids.length ? { artistMbids: ids } : {}),
          });
          if (!current() || !allowLibrary) return;
          const page = { ...result, items: result.items.filter(match) };
          const library = libraryDue ? placePage(browser.library, page, item => item.artist.id, offset) : browser.library;
          const members = { ...browser.members };
          const requested = new Set([...ids, ...page.items.map(item => item.artist.id)]);
          for (const member of result.members) {
            if (requested.has(member.mbid)) members[member.mbid] = member.plays ?? null;
          }
          const pendingMembership = browser.pendingMembership.slice(ids.length);
          browser = { ...browser, library, members, pendingMembership, membershipFailed: pendingMembership.length > 0 };
        } catch {
          if (current()) browser = {
            ...browser, library: libraryDue ? { ...browser.library, failed: true } : browser.library,
            membershipFailed: ids.length > 0,
          };
        }
      }
    } finally {
      if (current()) busy = "";
    }
    if (current() && browser.sort === "popular") void loadPopularity();
  }

  function chooseRelationship(relationship: PlaceRelationship) {
    if (busy || relationship === browser.relationship) return;
    onNavigate();
    browser = { ...browser, relationship, catalog: emptyPlacePage(), library: emptyPlacePage(),
      members: {}, pendingMembership: [], membershipFailed: false,
      popularity: {}, popularityFailed: false, sort: "name" };
    void browseArtists();
  }

  function chooseSource(source: PlaceSource) {
    if (!allowLibrary || busy || source === browser.source) return;
    browser = { ...browser, source, sort: source === "library" ? "name" : browser.sort };
    void browseArtists();
  }

  function chooseSort(sort: PlaceSort) {
    if (busy || sort === browser.sort) return;
    browser = { ...browser, sort };
    if (sort === "popular") void loadPopularity();
  }

  async function loadPopularity() {
    if (!allowPopularity || busy || browser.source !== "all") return;
    const ids = browser.catalog.items.map(item => item.artist.id)
      .filter(id => !Object.prototype.hasOwnProperty.call(browser.popularity, id));
    if (!ids.length) return;
    const request = ++sequence;
    busy = "popularity";
    browser = { ...browser, popularityFailed: false };
    try {
      for (let i = 0; i < ids.length; i += 50) {
        const batch = ids.slice(i, i + 50);
        const page = await call<{ items: PlacePopularity[] }>("get_artist_popularity", { artistMbids: batch });
        if (request !== sequence) return;
        const popularity = { ...browser.popularity };
        for (const id of batch) popularity[id] = null;
        for (const item of page.items) if (batch.includes(item.mbid)) popularity[item.mbid] = item.listeners;
        browser = { ...browser, popularity };
      }
    } catch {
      if (request === sequence) browser = { ...browser, popularityFailed: true };
    } finally {
      if (request === sequence) busy = "";
    }
  }
</script>

<section class="places" aria-label="Artists by place" bind:this={section}>
  <div class="content">
    <div class="heading"><h1 tabindex="-1" bind:this={heading}>Artists by place</h1><button type="button" onclick={onBack}>Back</button></div>
    {#if allowLibrary && !browser.area}
      <label>Artist source
        <select value={browser.source} onchange={event => chooseSource(event.currentTarget.value as PlaceSource)} disabled={Boolean(busy)}>
          <option value="all">All matches</option><option value="library">In my library</option>
        </select>
      </label>
    {/if}
    {#if !browser.area}
      <form onsubmit={event => { event.preventDefault(); void searchPlaces(trimmed); }}>
        <label class="place-query">Place name or country code
          <input type="search" maxlength={PLACE_QUERY_LIMIT} placeholder="City, region, or country" bind:this={placeInput}
            value={browser.draft} oninput={event => browser = { ...browser, draft: event.currentTarget.value }} />
        </label>
        <button type="submit" class="primary" disabled={Boolean(busy) || Array.from(trimmed).length < 2}>Find places</button>
      </form>
      {#if busy === "areas"}<p role="status">Finding places on MusicBrainz…</p>{/if}
      {#if browser.choices.failed}
        <PageError message="Could not find places on MusicBrainz." onRetry={() => void searchPlaces(browser.query, browser.choices.nextOffset !== undefined)} />
      {:else if browser.evicted}
        <p>Previous results were cleared from memory. Search again to reload them.</p>
      {:else if browser.query && !busy && !browser.choices.items.length}
        <p role="status">{browser.choices.nextOffset === undefined ? "Find places to resume this search." : `No places found for “${browser.query}” on this page.`}</p>
      {/if}
      {#if browser.choices.items.length}
        <ul aria-label="Matching places">
          {#each browser.choices.items as area (area.mbid)}
            {@const qualifier = areaQualifier(area)}
            {@const collides = browser.choices.items.some(other => other.mbid !== area.mbid && other.name === area.name && areaQualifier(other) === qualifier)}
            <li><button type="button" class="result" disabled={Boolean(busy)} onclick={() => void selectArea(area)}>
              <strong>{area.name}</strong>
              {#if qualifier || collides}<small>{qualifier}{collides ? `${qualifier ? " · " : ""}MusicBrainz ${area.mbid}` : ""}</small>{/if}
            </button></li>
          {/each}
        </ul>
      {/if}
      {#if !browser.choices.failed && typeof browser.choices.nextOffset === "number"}
        <button type="button" disabled={Boolean(busy)} onclick={() => void searchPlaces(browser.query, true)}>Show more places</button>
      {:else if browser.choices.items.length === PLACE_ROWS}<p>Refine the place name to see other matches.</p>{/if}
    {:else}
      {@const area = browser.area}
      <div class="heading">
        <h2 tabindex="-1" bind:this={resultHeading}>{area.name}{#if areaQualifier(area)}<small>{areaQualifier(area)}</small>{/if}</h2>
        <button type="button" onclick={() => void changeArea()}>Change place</button>
      </div>
      <div class="controls">
        <label>Place relationship
          <select value={browser.relationship} onchange={event => chooseRelationship(event.currentTarget.value as PlaceRelationship)} disabled={Boolean(busy)}>
            <option value="any">Any relationship</option>
            <option value="begin">Birth or formation</option>
            <option value="associated">Main association</option>
          </select>
        </label>
        {#if allowLibrary}
          <label>Artist source
            <select value={browser.source} onchange={event => chooseSource(event.currentTarget.value as PlaceSource)} disabled={Boolean(busy)}>
              <option value="all">All matches</option><option value="library">In my library</option>
            </select>
          </label>
        {/if}
        {#if hasCatalog && allowPopularity}
          <label>Sort
            <select value={browser.sort} onchange={event => chooseSort(event.currentTarget.value as PlaceSort)} disabled={Boolean(busy) || !browser.catalog.items.length}>
              <option value="name">A–Z</option><option value="popular">Popular</option>
            </select>
          </label>
        {/if}
      </div>
      <p>Matches use exact MusicBrainz areas and recorded country associations. Artists linked to nearby or subordinate places may be missing.</p>
      {#if allowLibrary}<p>Your library results cover artists with known locations or exact matches among the loaded MusicBrainz artists.</p>{/if}
      {#if browser.sort === "popular"}<p>Popularity sorts loaded MusicBrainz matches by ListenBrainz listeners.</p>{/if}
      {#if busy === "artists"}<p role="status">Looking up artists…</p>{/if}
      {#if busy === "popularity"}<p role="status">Looking up listener counts…</p>{/if}
      {#if artistError}
        <PageError message={hasCatalog && browser.catalog.failed ? "MusicBrainz artist matches are unavailable." : "Library artist matches are unavailable."}
          onRetry={() => void browseArtists("retry")} />
      {/if}
      {#if browser.popularityFailed && browser.sort === "popular"}
        <PageError message="Some listener counts are unavailable." onRetry={() => void loadPopularity()} />
      {/if}
      {#if browser.evicted}
        <p>Previous results were cleared from memory.</p>
      {:else if startedArtists && !busy}
        <p role="status">{rows.length ? `${rows.length} ${rows.length === 1 ? "artist" : "artists"} loaded` : "No exact artist matches on the loaded pages."}</p>
      {/if}
      {#if rows.length}
        <ul aria-label="Artists matching the selected place">
          {#each rows as item (item.artist.id)}
            {@const countryMatch = placeEvidence(item, area).countryAssociation}
            {@const membership = allowLibrary && (Object.prototype.hasOwnProperty.call(browser.members, item.artist.id) || libraryArtistIds.has(item.artist.id))}
            <li><button type="button" class="result" onclick={() => onOpenArtist(item)}>
              <strong>{item.name}</strong>
              {#if item.disambiguation}<small>{item.disambiguation}</small>{/if}
              {#if item.beginArea}<small>{beginPlaceLabel(item.artistType)} {item.beginArea.name}</small>{/if}
              {#if item.associatedArea}<small>Main association · {item.associatedArea.name}</small>{/if}
              {#if item.associatedCountryCode && (countryMatch && item.associatedArea?.mbid !== area.mbid || !item.associatedArea)}
                <small>Recorded country association · {countryMatch ? area.name : item.associatedCountryCode}</small>
              {/if}
              {#if membership}<small>In my library{browser.members[item.artist.id] != null ? ` · ${browser.members[item.artist.id]} plays` : ""}</small>{/if}
              {#if browser.sort === "popular" && browser.popularity[item.artist.id] != null}
                <small>{browser.popularity[item.artist.id]?.toLocaleString()} listeners</small>
              {/if}
            </button></li>
          {/each}
        </ul>
      {/if}
      {#if !startedArtists && !artistError && canBrowse && !busy}
        <button type="button" onclick={() => void browseArtists()}>Show artists</button>
      {:else if moreArtists}
        <button type="button" disabled={Boolean(busy)} onclick={() => void browseArtists("more")}>Show more artists</button>
      {/if}
      {#if browser.catalog.items.length === PLACE_ROWS || browser.library.items.length === PLACE_ROWS}
        <p>Showing up to {PLACE_ROWS} matches per source. Choose another relationship or place to narrow the results.</p>
      {/if}
    {/if}
  </div>
</section>

<style>
  .places { flex: 1; min-height: 0; min-width: 0; overflow-y: auto; padding: .8rem 1rem 1.5rem; }
  .content { max-width: 60rem; margin-inline: auto; overflow-wrap: anywhere; }
  .heading, form, .controls { display: flex; flex-wrap: wrap; gap: .6rem; align-items: end; }
  .heading { justify-content: space-between; align-items: center; margin-bottom: .7rem; }
  h1, h2 { margin: .3rem 0; font-size: 1.4rem; }
  h2 small { display: block; font-size: .9rem; font-weight: 400; }
  label { display: grid; width: fit-content; max-width: 100%; min-width: 0; gap: .3rem; }
  form { margin-block: .65rem; }
  .place-query { flex: 1 1 14rem; }
  input, select, button { min-width: 0; max-width: 100%; min-height: 2.4rem; }
  ul { margin: .6rem 0; padding: 0; list-style: none; }
  li + li { margin-top: .25rem; }
  .result { display: grid; width: 100%; gap: .18rem; padding: .5rem .65rem; white-space: normal; text-align: start; }
  small { color: var(--muted); }
  :is(button, input, select, h1, h2):focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
  @media (max-width: 600px), (pointer: coarse) {
    :is(input, select, button) { min-height: 44px; }
  }
  :global(html.page-scroll) .places { overflow: visible; }
</style>
