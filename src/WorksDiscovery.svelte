<script lang="ts">
  import { onDestroy, onMount, tick, untrack } from "svelte";
  import MusicBrainzWorks from "./MusicBrainzWorks.svelte";
  import PageError from "./PageError.svelte";
  import ListHeader from "./ListHeader.svelte";
  import PhoneSearchHeader, { type PhoneSearchNav } from "./PhoneSearchHeader.svelte";
  import { isPhone } from "./lib/phone.svelte";
  import { cachedClassicalLibrary, loadClassicalLibrary, type CallFn } from "./lib/classical-library";
  import { scrollPage } from "./lib/auto-page";
  import type { ArtistRef, ArtistSearchResult } from "./lib/artist-types";
  import type { Track } from "./lib/types";
  import { getScrollTop, setScrollTop } from "./lib/page-scroll";
  import {
    initialWorksDiscovery, MAX_WORKS_QUERY, publicComposerChoices, worksDraft,
    type ComposerChoice, type WorksDiscoveryState,
  } from "./lib/works-discovery";

  let { phoneNav, call, initialDraft = "", initialState, allowLibrary, allowPublic, searchComposers, onNavigate, onBack, onOpenLibrary, onPlayTrack, onOpenArtist }: {
    /** Phone: this page draws the one top row, with its composer field in it. */
    phoneNav?: PhoneSearchNav;
    call: CallFn;
    initialDraft?: string;
    initialState?: WorksDiscoveryState;
    allowLibrary: boolean;
    allowPublic: boolean;
    searchComposers: (query: string, signal: AbortSignal) => Promise<ArtistSearchResult[]>;
    onNavigate?: () => void;
    onBack?: () => void;
    /** Library › Works, or one work there. */
    onOpenLibrary?: (composerKey?: string, workKey?: string) => void;
    onPlayTrack?: (track: Track, tracks: Track[], index: number) => void | Promise<void>;
    onOpenArtist?: (artist: ArtistRef, name: string) => void;
  } = $props();

  const restored = untrack(() => initialState ?? initialWorksDiscovery(initialDraft));
  let navigation = $state.raw(restored);
  let busy = $state(false);
  let controller: AbortController | null = null;
  let element: HTMLElement | undefined = $state();
  let heading: HTMLElement | undefined = $state();
  let composerHeading: HTMLElement | undefined = $state();
  let browser: ReturnType<typeof MusicBrainzWorks> | undefined = $state();
  const validDraft = $derived(/[\p{L}\p{N}]/u.test(navigation.draft));
  const composerWorks = (mbid: string, snapshot: Awaited<ReturnType<typeof loadClassicalLibrary>> | null) =>
    snapshot?.index.composers.find(composer => composer.musicbrainzId === mbid)?.works ?? [];
  let localWorks = $derived(allowLibrary && navigation.composer ? composerWorks(navigation.composer.mbid, cachedClassicalLibrary(call)) : []);

  onMount(() => {
    if (element) setScrollTop(element, restored.scroll);
    if (navigation.composer) composerHeading?.focus({ preventScroll: true });
    else heading?.focus({ preventScroll: true });
  });

  onDestroy(() => controller?.abort());

  export function captureNavigation(): WorksDiscoveryState {
    return { ...navigation, browser: browser?.captureNavigation() ?? navigation.browser, scroll: element ? getScrollTop(element) : navigation.scroll,
      error: navigation.error || busy };
  }

  export function draft(): string { return navigation.draft; }

  async function search(value: string) {
    const query = value.trim();
    if (!allowPublic || !/[\p{L}\p{N}]/u.test(query)) return;
    controller?.abort();
    const request = new AbortController();
    controller = request;
    const current = () => !request.signal.aborted && allowPublic;
    navigation = { ...navigation, submitted: query, results: null, error: false, evicted: false };
    busy = true;
    try {
      const results = publicComposerChoices(await searchComposers(query, request.signal));
      if (current()) navigation = { ...navigation, results };
    } catch {
      if (current()) navigation = { ...navigation, error: true };
    } finally {
      if (!request.signal.aborted) busy = false;
    }
  }

  async function openComposer(composer: ComposerChoice) {
    if (!allowPublic) return;
    onNavigate?.();
    navigation = { ...navigation, composer, browser: null, evicted: false };
    await tick();
    composerHeading?.focus({ preventScroll: true });
    if (element) setScrollTop(element, 0);
    await browser?.openPanel();
  }
</script>

<section class="works-discovery" bind:this={element} aria-label="Works discovery">
  <div class="works-content">
    {#snippet phoneField()}
      {#if allowPublic && navigation.composer}
        <span class="phone-title" aria-hidden="true">{navigation.composer.name}</span>
      {:else}
        <form class="phone-field" onsubmit={event => { event.preventDefault(); void search(navigation.draft); }}>
          <input class="works-query" type="search" aria-label="Composer name" placeholder="Composer name" maxlength={MAX_WORKS_QUERY} value={navigation.draft}
            oninput={event => navigation = { ...navigation, draft: worksDraft(event.currentTarget.value) }} />
          <button type="submit" class="sr-only" disabled={busy || !validDraft || !allowPublic}>Search</button>
        </form>
      {/if}
    {/snippet}
    {#snippet libraryChoice()}
      <button type="button" onclick={() => onOpenLibrary?.()}>Library works</button>
    {/snippet}
    {#if phoneNav}
      <PhoneSearchHeader {...phoneNav} field={phoneField} filters={allowLibrary && onOpenLibrary && !navigation.composer ? libraryChoice : undefined} />
    {/if}
    {#if allowPublic && navigation.composer}
      {@const mbid = navigation.composer.mbid}
      <h1 tabindex="-1" bind:this={composerHeading} class:sr-only={Boolean(phoneNav)}>{navigation.composer.name}</h1>
      {#if navigation.composer.description}<p>{navigation.composer.description}</p>{/if}
      {#if navigation.evicted}<p>Previous work results were cleared from memory. Browse the composer to load them again.</p>{/if}
      <MusicBrainzWorks bind:this={browser} {call} composerName={navigation.composer.name} artistMbid={mbid}
        {localWorks} initialState={navigation.browser} beforeWorkNavigation={onNavigate} onWorkBack={onBack}
        loadLocalWorks={allowLibrary && onPlayTrack ? async () => composerWorks(mbid, await loadClassicalLibrary(call)) : undefined}
        onPlayLocalRecording={allowLibrary && onPlayTrack ? recording => {
          const first = recording.tracks[0];
          if (first) return onPlayTrack?.(first, recording.tracks, 0);
        } : undefined}
        onOpenArtist={onOpenArtist ? credit => onOpenArtist?.({ provider: "musicbrainz", id: credit.mbid }, credit.name) : undefined}
        onOpenLocalWork={allowLibrary ? work => onOpenLibrary?.(work.composerKey, work.key) : undefined} />
    {:else}
      <h1 class="works-title" bind:this={heading} tabindex="-1">Works</h1>
      {#if !phoneNav}
      <div class="search-row">
      <form onsubmit={event => { event.preventDefault(); void search(navigation.draft); }}>
        <input class="works-query" type="search" aria-label="Composer name" placeholder="Composer name" maxlength={MAX_WORKS_QUERY} value={navigation.draft}
          oninput={event => navigation = { ...navigation, draft: worksDraft(event.currentTarget.value) }} />
        <!-- On a phone the keyboard's search key submits; the button stays for screen readers. -->
        <button type="submit" class:sr-only={isPhone()} disabled={busy || !validDraft || !allowPublic}>Search</button>
      </form>
      <!-- Wide layouts: the same filter window as on a phone, behind one button. -->
      {#if allowLibrary && onOpenLibrary && !isPhone()}<ListHeader compact ariaLabel="Filters" listName="works" options={libraryChoice} />{/if}
      </div>
      {/if}
      {#if busy}<p role="status">Searching MusicBrainz…</p>{/if}
      {#if navigation.error}
        <PageError message="Could not search MusicBrainz composers." onRetry={() => void search(navigation.submitted)} />
      {:else if navigation.evicted}
        <p>Previous results were cleared from memory. Search again to reload them.</p>
      {:else if navigation.results && allowPublic}
        <p role="status">{navigation.results.length
          ? "Choose a composer to see their works."
          : `No composers found for “${navigation.submitted}”.`}</p>
        {#if navigation.results.length}
          <ul>
            {#each navigation.results as composer (composer.mbid)}
              <li><button type="button" class="result" onclick={() => void openComposer(composer)}>
                <strong>{composer.name}</strong>{#if composer.description}<small>{composer.description}</small>{/if}
              </button></li>
            {/each}
          </ul>
        {/if}
      {/if}
      {#if !phoneNav && isPhone() && allowLibrary && onOpenLibrary && !busy && !navigation.results?.length}
        <button type="button" class="library-link" onclick={() => onOpenLibrary?.()}>Library works</button>
      {/if}
    {/if}
  </div>
</section>

<style>
  .phone-field { flex: 1; flex-wrap: nowrap; margin: 0; min-width: 0; }
  .phone-field input { flex: 1; width: 100%; }
  .phone-title { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 700; }
  .works-discovery { flex: 1; min-height: 0; min-width: 0; overflow-y: auto; padding: .8rem 1rem 1.5rem; }
  .works-content { overflow-wrap: anywhere; }
  :global(.app-shell:not(.phone)) .works-discovery { padding-inline: .75rem; }
  h1 { margin: .6rem 0 .9rem; font-size: 1.4rem; }
  form { display: flex; gap: .5rem; flex-wrap: wrap; align-items: center; }
  .works-query { flex: 1 1 6rem; }
  .sr-only { position: absolute; width: 1px; height: 1px; min-height: 0; overflow: hidden; clip-path: inset(50%); }
  .library-link { min-height: 44px; padding: 0; border: 0; background: none; box-shadow: none; color: var(--accent); font-size: .85rem; text-decoration: underline; }
  input, button { min-width: 0; min-height: 2.4rem; max-width: 100%; }
  ul { list-style: none; padding: 0; margin: .6rem 0; }
  li + li { margin-top: .25rem; }
  .result { display: grid; gap: .2rem; width: 100%; padding: .55rem .7rem; white-space: normal; text-align: start; }
  small { color: var(--muted); }
  :is(button, input, h1):focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
  @media (max-width: 600px), (pointer: coarse) {
    button:not(.sr-only), input { min-height: 44px; }
    input { font-size: 1rem; }
  }
  /* On a phone the top bar already names the page and holds Back. */
  .works-title { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
  .search-row { display: flex; align-items: center; gap: .5rem; min-width: 0; }
  .search-row form { flex: 1 1 auto; min-width: 0; }
  :global(.app-shell.phone) .works-title { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
  :global(.app-shell.phone) .works-discovery { padding-block-start: .5rem; }
  :global(html.page-scroll) .works-discovery { overflow: visible; }
</style>
