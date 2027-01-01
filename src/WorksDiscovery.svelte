<script lang="ts">
  import { onDestroy, onMount, tick, untrack } from "svelte";
  import MusicBrainzWorks from "./MusicBrainzWorks.svelte";
  import PageError from "./PageError.svelte";
  import { cachedClassicalLibrary, loadClassicalLibrary, type CallFn } from "./lib/classical-library";
  import type { ArtistSearchResult } from "./lib/artist-types";
  import { getScrollTop, setScrollTop } from "./lib/page-scroll";
  import {
    initialWorksDiscovery, MAX_WORKS_QUERY, publicComposerChoices, savedWorkChoices, WORKS_DISPLAY_PAGE, worksDraft,
    type ComposerChoice, type SavedWorkChoice, type WorksDiscoveryState, type WorksSource,
  } from "./lib/works-discovery";

  let { call, initialDraft = "", initialState, allowLibrary, allowPublic, searchComposers, onNavigate, onBack, onOpenSaved }: {
    call: CallFn;
    initialDraft?: string;
    initialState?: WorksDiscoveryState;
    allowLibrary: boolean;
    allowPublic: boolean;
    searchComposers: (query: string, signal: AbortSignal) => Promise<ArtistSearchResult[]>;
    onNavigate?: () => void;
    onBack?: () => void;
    onOpenSaved?: (composerKey: string, workKey: string) => void;
  } = $props();

  const restored = untrack(() => initialState && sourceAllowed(initialState.source) ? initialState : initialWorksDiscovery(initialDraft, allowLibrary));
  let state = $state.raw(restored);
  let busy = $state(false);
  let controller: AbortController | null = null;
  let element: HTMLElement | undefined = $state();
  let heading: HTMLElement | undefined = $state();
  let composerHeading: HTMLElement | undefined = $state();
  let browser: ReturnType<typeof MusicBrainzWorks> | undefined = $state();
  const localQuery = $derived(state.source === "library");
  const validDraft = $derived(/[\p{L}\p{N}]/u.test(state.draft));
  let localWorks = $derived(allowLibrary && state.composer
    ? (cachedClassicalLibrary(call)?.index.composers.filter(composer => composer.musicbrainzId === state.composer?.mbid).flatMap(composer => composer.works) ?? [])
    : []);

  function sourceAllowed(source: WorksSource) {
    return source === "library" ? allowLibrary : allowPublic;
  }

  onMount(() => {
    if (element) setScrollTop(element, restored.scroll);
    if (state.composer) composerHeading?.focus({ preventScroll: true });
    else heading?.focus({ preventScroll: true });
  });

  onDestroy(() => controller?.abort());

  export function captureNavigation(): WorksDiscoveryState {
    return { ...state, browser: browser?.captureNavigation() ?? state.browser, scroll: element ? getScrollTop(element) : state.scroll,
      error: state.error || busy };
  }

  export function draft(): string { return state.draft; }

  function chooseSource(source: WorksSource) {
    if (!sourceAllowed(source) || state.source === source) return;
    controller?.abort();
    busy = false;
    state = { ...initialWorksDiscovery(state.draft, allowLibrary), source };
  }

  async function search(value: string) {
    const query = value.trim(), source = state.source;
    if (!sourceAllowed(source) || !/[\p{L}\p{N}]/u.test(query)) return;
    controller?.abort();
    const request = new AbortController();
    controller = request;
    const current = () => !request.signal.aborted && sourceAllowed(source);
    state = { ...state, submitted: query, results: null, error: false, evicted: false, visible: WORKS_DISPLAY_PAGE };
    busy = true;
    try {
      const results = source === "library"
        ? savedWorkChoices(await loadClassicalLibrary(call), query)
        : { source, items: publicComposerChoices(await searchComposers(query, request.signal)) } as const;
      if (current()) state = { ...state, results };
    } catch {
      if (current()) state = { ...state, error: true };
    } finally {
      if (!request.signal.aborted) busy = false;
    }
  }

  async function openComposer(composer: ComposerChoice) {
    if (!allowPublic) return;
    onNavigate?.();
    state = { ...state, composer, browser: null, evicted: false };
    await tick();
    composerHeading?.focus({ preventScroll: true });
    if (element) setScrollTop(element, 0);
    await browser?.openPanel();
  }

  function openSaved(work: SavedWorkChoice) {
    if (allowLibrary) onOpenSaved?.(work.composerKey, work.workKey);
  }
</script>

<section class="works-discovery" bind:this={element} aria-label="Works discovery">
  <div class="works-content">
    {#if onBack}<button type="button" onclick={onBack}>Back</button>{/if}
    {#if allowPublic && state.composer}
      <h1 tabindex="-1" bind:this={composerHeading}>{state.composer.name}</h1>
      {#if state.composer.description}<p>{state.composer.description}</p>{/if}
      {#if state.evicted}<p>Previous work results were cleared from memory. Browse the composer to load them again.</p>{/if}
      <MusicBrainzWorks bind:this={browser} {call} composerName={state.composer.name} artistMbid={state.composer.mbid}
        {localWorks} initialState={state.browser} beforeWorkNavigation={onNavigate} onWorkBack={onBack}
        onOpenLocalWork={allowLibrary ? work => onOpenSaved?.(work.composerKey, work.key) : undefined} />
    {:else}
      <h1 bind:this={heading} tabindex="-1">Works</h1>
      <form onsubmit={event => { event.preventDefault(); void search(state.draft); }}>
        {#if allowLibrary && allowPublic}
          <label>Search in
            <select value={state.source} onchange={event => chooseSource(event.currentTarget.value as WorksSource)}>
              <option value="library">Saved works</option>
              <option value="musicbrainz">MusicBrainz composers</option>
            </select>
          </label>
        {/if}
        <label class="works-query">{localQuery ? "Work, composer, or catalogue number" : "Composer name on MusicBrainz"}
          <input type="search" maxlength={MAX_WORKS_QUERY} value={state.draft}
            oninput={event => state = { ...state, draft: worksDraft(event.currentTarget.value) }} />
        </label>
        <button type="submit" disabled={busy || !validDraft || !sourceAllowed(state.source)}>Search</button>
      </form>
      {#if busy}<p role="status">{localQuery ? "Searching saved works…" : "Searching MusicBrainz…"}</p>{/if}
      {#if state.error}
        <PageError message={localQuery ? "Could not search saved works." : "Could not search MusicBrainz composers."} onRetry={() => void search(state.submitted)} />
      {:else if state.evicted}
        <p>Previous results were cleared from memory. Search again to reload them.</p>
      {:else if state.results?.source === "musicbrainz" && allowPublic}
        <p role="status">{state.results.items.length
          ? "Choose a MusicBrainz artist to view their credited compositions."
          : `No MusicBrainz artists found for “${state.submitted}”.`}</p>
        {#if state.results.items.length}
          <ul>
            {#each state.results.items as composer (composer.mbid)}
              <li><button type="button" class="result" onclick={() => void openComposer(composer)}>
                <strong>{composer.name}</strong>{#if composer.description}<small>{composer.description}</small>{/if}
              </button></li>
            {/each}
          </ul>
        {/if}
      {:else if state.results?.source === "library" && allowLibrary}
        {@const results = state.results}
        <p role="status">{results.items.length
          ? `Showing ${Math.min(state.visible, results.items.length)} of ${results.items.length}${results.more ? "+" : ""} saved works for “${state.submitted}”.`
          : `No saved works matched “${state.submitted}”.`}</p>
        {#if results.partialLibrary}<p>Search covered part of the library. Some saved works may be missing.</p>{/if}
        <ul>
          {#each results.items.slice(0, state.visible) as work (work.workKey)}
            <li><button type="button" class="result" onclick={() => openSaved(work)}>
              <strong>{work.title}</strong>
              <small>{work.composer}{work.catalogue ? ` · ${work.catalogue}` : ""} · {work.recordings} {work.recordings === 1 ? "recording" : "recordings"}</small>
            </button></li>
          {/each}
        </ul>
        {#if state.visible < results.items.length}
          <button type="button" onclick={() => state = { ...state, visible: state.visible + WORKS_DISPLAY_PAGE }}>Show more saved works</button>
        {:else if results.more}
          <p>Narrow the search to find more matches.</p>
        {/if}
      {/if}
    {/if}
  </div>
</section>

<style>
  .works-discovery { flex: 1; min-height: 0; min-width: 0; overflow-y: auto; padding: .8rem 1rem 1.5rem; }
  .works-content { max-width: 60rem; margin-inline: auto; overflow-wrap: anywhere; }
  h1 { margin: .6rem 0 .9rem; font-size: 1.4rem; }
  form { display: flex; gap: .6rem; flex-wrap: wrap; align-items: end; }
  label { display: grid; gap: .3rem; min-width: 0; max-width: 100%; }
  .works-query { flex: 1 1 16rem; }
  input, select, button { min-width: 0; min-height: 2.4rem; max-width: 100%; }
  ul { list-style: none; padding: 0; margin: .6rem 0; }
  li + li { margin-top: .25rem; }
  .result { display: grid; gap: .2rem; width: 100%; padding: .55rem .7rem; white-space: normal; text-align: start; }
  small { color: var(--muted); }
  :is(button, input, select, h1):focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
  @media (max-width: 600px), (pointer: coarse) {
    button, input, select { min-height: 44px; }
  }
  :global(html.page-scroll) .works-discovery { overflow: visible; }
</style>
