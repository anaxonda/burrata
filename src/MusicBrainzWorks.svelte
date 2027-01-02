<script lang="ts">
  import { onDestroy, tick, untrack } from "svelte";
  import PageError from "./PageError.svelte";
  import { scrollPage } from "./lib/auto-page";
  import ListHeader from "./ListHeader.svelte";
  import { matchesListFilter } from "./lib/list-filter";
  import { webDevice } from "./lib/web-device.svelte";
  import {
    canonicalMusicBrainzId, imslpSearchUrl, musicBrainzPage,
    type WorkBrowserSnapshot, type WorkCredit, type WorkDetails, type WorkPage, type WorkPerformerRole, type WorkRecording, type WorkRef, type WorkSummary,
  } from "./lib/composed-works";
  import { classicalTextMatches, isLocalTrack, type CallFn, type ClassicalRecording, type LibraryWork } from "./lib/classical-library";

  let {
    call, composerName, artistMbid = null, initialWork = null, localWorks = [], showComposerScores = true,
    loadLocalWorks, onOpenLocalWork, onPlayLocalRecording, onOpenArtist, initialState, beforeWorkNavigation, onWorkBack,
  }: {
    call: CallFn;
    composerName: string;
    artistMbid?: string | null;
    initialWork?: { mbid: string | null; title: string } | null;
    localWorks?: readonly LibraryWork[];
    showComposerScores?: boolean;
    loadLocalWorks?: () => Promise<readonly LibraryWork[]>;
    onOpenLocalWork?: (work: LibraryWork) => void;
    onPlayLocalRecording?: (recording: ClassicalRecording) => void | Promise<void>;
    onOpenArtist?: (credit: WorkCredit) => void | Promise<void>;
    initialState?: WorkBrowserSnapshot | null;
    beforeWorkNavigation?: () => void;
    onWorkBack?: () => void;
  } = $props();

  const pageSize = 25;
  const region = $props.id();
  const composerId = $derived(canonicalMusicBrainzId(artistMbid));
  const initialId = $derived(canonicalMusicBrainzId(initialWork?.mbid));
  const canBrowse = $derived(!webDevice.party && (webDevice.active?.guest
    ? webDevice.allowed.search
    : webDevice.hostTool("list_composer_works")));
  const restored = untrack(() => canBrowse ? initialState : null);
  let opened = $state(restored?.opened ?? false);
  let works = $state.raw<WorkSummary[]>(restored?.works ?? []);
  let worksOffset = $state<number | null>(restored?.worksOffset === undefined ? 0 : restored.worksOffset);
  let worksFilter = $state("");
  const shownWorks = $derived(works.filter(work => matchesListFilter(worksFilter, work.title, work.workType, ...work.catalogueNumbers.map(entry => entry.number))));
  let worksBusy = $state(false);
  let worksError = $state(restored?.worksError ?? false);
  let openedWork = $state.raw<Pick<WorkRef, "mbid" | "title"> | null>(restored?.openedWork ?? null);
  let history = $state.raw<Pick<WorkRef, "mbid" | "title">[]>(restored?.history ?? []);
  let detail = $state.raw<WorkDetails | null>(restored?.detail ?? null);
  let detailBusy = $state(false);
  let detailError = $state(restored?.detailError ?? false);
  let recordings = $state.raw<WorkRecording[]>(restored?.recordings ?? []);
  let recordingOffset = $state<number | null>(restored?.recordingOffset === undefined ? 0 : restored.recordingOffset);
  let performerQuery = $state(restored?.performerQuery ?? "");
  let performerRole = $state<WorkPerformerRole | "any">(restored?.performerRole ?? "any");
  const roleLabel = { ensemble: "Ensemble", conductor: "Conductor", performer: "Performer" };
  const visibleRecordings = $derived(recordings.filter(recording => {
    const performers = recording.performers ?? [];
    if (performerRole === "any") {
      return classicalTextMatches(performerQuery, ...recording.artists.map(credit => credit.name),
        ...performers.map(performer => performer.artist.name));
    }
    const matching = performers.filter(performer => performer.role === performerRole);
    return matching.length > 0 && classicalTextMatches(performerQuery, ...matching.map(performer => performer.artist.name));
  }));
  let recordingsBusy = $state(false);
  let recordingsError = $state(restored?.recordingsError ?? false);
  let recordingsOpened = $state(restored?.recordingsOpened ?? false);
  let localResult = $state.raw<readonly LibraryWork[]>([]);
  let localBusy = $state(false);
  let localError = $state(false);
  let externalError = $state(false);
  let trigger: HTMLButtonElement | undefined = $state();
  let workHeading: HTMLElement | undefined = $state();
  let workListHeading: HTMLElement | undefined = $state();
  let panelGeneration = 0;
  let detailGeneration = 0;
  const scoreSearch = $derived(initialWork || showComposerScores || works.length ? imslpSearchUrl(composerName, initialWork?.title) : null);

  const matchingLocal = $derived(openedWork
    ? [...localWorks, ...localResult].find(entry => entry.musicbrainzId === openedWork?.mbid)
    : undefined);
  const ownRecordings = $derived(matchingLocal?.recordings.flatMap(recording => {
    const tracks = recording.tracks.filter(isLocalTrack);
    if (!tracks.length) return [];
    return [{ ...recording, tracks, complete: recording.complete && tracks.length === recording.tracks.length }];
  }) ?? []);

  function resetDetail() {
    ++detailGeneration;
    detail = null;
    detailBusy = false;
    detailError = false;
    recordings = [];
    recordingOffset = 0;
    performerQuery = "";
    performerRole = "any";
    recordingsBusy = false;
    recordingsError = false;
    recordingsOpened = false;
  }

  function close() {
    ++panelGeneration;
    resetDetail();
    opened = false;
    openedWork = null;
    history = [];
    works = [];
    worksOffset = 0;
    worksBusy = false;
    worksError = false;
    localResult = [];
    localBusy = false;
    localError = false;
    externalError = false;
    trigger?.focus();
  }

  onDestroy(() => { ++panelGeneration; ++detailGeneration; });

  $effect(() => {
    if (!canBrowse && opened) close();
  });

  function appendUnique<T extends { mbid: string }>(existing: T[], rows: T[]): T[] {
    const seen = new Set(existing.map(row => row.mbid));
    return [...existing, ...rows.filter(row => {
      const id = canonicalMusicBrainzId(row.mbid);
      if (!id || seen.has(id)) return false;
      seen.add(id);
      return true;
    })];
  }

  function nextOffset<T>(page: WorkPage<T>, offset: number) {
    const next = page.nextOffset;
    return page.hasMore && typeof next === "number" && Number.isInteger(next) && next > offset ? next : null;
  }

  export function captureNavigation(): WorkBrowserSnapshot {
    return { opened, works, worksOffset, worksError: worksError || worksBusy,
      openedWork, history, detail, detailError: detailError || detailBusy, recordings, recordingOffset, recordingsOpened,
      recordingsError: recordingsError || recordingsBusy, performerQuery, performerRole };
  }

  export async function openPanel() {
    if (opened) return close();
    if (!canBrowse || (!composerId && !initialId)) return;
    opened = true;
    const generation = panelGeneration;
    if (loadLocalWorks && !webDevice.active?.guest) {
      localBusy = true;
      void loadLocalWorks().then(rows => {
        if (generation === panelGeneration) localResult = rows;
      }).catch(() => {
        if (generation === panelGeneration) localError = true;
      }).finally(() => {
        if (generation === panelGeneration) localBusy = false;
      });
    }
    if (initialId && initialWork) {
      await openWork({ mbid: initialId, title: initialWork.title });
    } else {
      await loadWorks();
    }
  }

  async function loadWorks() {
    if (!canBrowse || worksBusy || worksOffset === null || !composerId) return;
    const artistMbid = composerId;
    const offset = worksOffset;
    const generation = panelGeneration;
    worksError = false;
    worksBusy = true;
    try {
      const page = await call<WorkPage<WorkSummary>>("list_composer_works", { artistMbid, offset, limit: pageSize });
      if (!canBrowse || generation !== panelGeneration || composerId !== artistMbid) return;
      works = appendUnique(works, page.items);
      worksOffset = nextOffset(page, offset);
    } catch {
      if (generation === panelGeneration) worksError = true;
    } finally {
      if (generation === panelGeneration) worksBusy = false;
    }
  }

  async function openWork(work: Pick<WorkRef, "mbid" | "title">, remember = true) {
    const mbid = canonicalMusicBrainzId(work.mbid);
    if (!mbid || (remember && openedWork?.mbid === mbid)) return;
    if (remember) {
      beforeWorkNavigation?.();
      if (openedWork) history = [...history, openedWork].slice(-24);
    }
    resetDetail();
    const generation = detailGeneration;
    openedWork = { mbid, title: work.title };
    detailBusy = true;
    await tick();
    if (generation !== detailGeneration) return;
    workHeading?.focus();
    try {
      const result = await call<{ work: WorkDetails }>("get_catalog_work", { workMbid: mbid });
      if (generation !== detailGeneration) return;
      if (result.work.mbid !== mbid) throw Error();
      detail = result.work;
    } catch {
      if (generation === detailGeneration) detailError = true;
    } finally {
      if (generation === detailGeneration) detailBusy = false;
    }
  }

  async function backToWorks() {
    const previous = history[history.length - 1];
    history = history.slice(0, -1);
    if (previous) return openWork(previous, false);
    if (initialId) return close();
    resetDetail();
    openedWork = null;
    await tick();
    workListHeading?.focus();
  }

  async function loadRecordings() {
    if (!canBrowse || !detail || recordingsBusy || recordingOffset === null) return;
    const generation = detailGeneration;
    const offset = recordingOffset;
    const mbid = detail.mbid;
    recordingsOpened = true;
    recordingsBusy = true;
    recordingsError = false;
    try {
      const page = await call<WorkPage<WorkRecording>>("list_work_recordings", { workMbid: mbid, offset, limit: pageSize });
      if (!canBrowse || generation !== detailGeneration) return;
      recordings = appendUnique(recordings, page.items);
      recordingOffset = nextOffset(page, offset);
    } catch {
      if (generation === detailGeneration) recordingsError = true;
    } finally {
      if (generation === detailGeneration) recordingsBusy = false;
    }
  }

  async function openUrl(url: string | null) {
    if (!url) return;
    externalError = false;
    try {
      await call("open_external_url", { url });
    } catch {
      externalError = true;
    }
  }

  function openCredit(credit: WorkCredit) {
    const mbid = canonicalMusicBrainzId(credit.mbid);
    if (!mbid) return;
    if (onOpenArtist) void onOpenArtist({ ...credit, mbid });
    else void openUrl(musicBrainzPage("artist", mbid));
  }
</script>

{#snippet credits(rows: WorkCredit[])}
  {#each rows as credit, index (`${credit.mbid}:${index}`)}
    <button type="button" class="text-action" onclick={() => openCredit(credit)}>{credit.name}</button>{credit.joinPhrase}{#if !credit.joinPhrase && index + 1 < rows.length}{", "}{/if}
  {/each}
{/snippet}

<section class="composed-works" aria-label={initialWork ? "Work references" : "Works"}>
  <div class="actions">
    {#if canBrowse && (composerId || initialId)}
      <button type="button" bind:this={trigger} aria-expanded={opened} aria-controls={region}
        onclick={() => void openPanel()}>{opened ? "Close MusicBrainz works" : initialId ? "Explore on MusicBrainz" : "Browse MusicBrainz works"}</button>
    {/if}
    {#if scoreSearch && (!openedWork || !detail)}
      <button type="button" onclick={() => void openUrl(scoreSearch)}>Search IMSLP for {initialWork ? "this work" : "this composer"}</button>
    {/if}
  </div>
  {#if externalError}<PageError message="Could not open the external page." />{/if}
  <div class:work-panel={opened} id={region} hidden={!opened} aria-busy={worksBusy || detailBusy}>
    {#if opened}
      {#if openedWork}
        <button type="button" onclick={() => onWorkBack ? onWorkBack() : void backToWorks()}>{history.length ? "Back to previous work" : initialId ? "Close work" : "Back to works"}</button>
        <h2 bind:this={workHeading} tabindex="-1">{detail?.title ?? openedWork.title}</h2>
        {#if detailBusy}<p role="status">Loading work…</p>{/if}
        {#if detailError}
          <PageError message="Could not load this MusicBrainz work." />
          <button type="button" onclick={() => openedWork && void openWork(openedWork, false)}>Retry work</button>
        {/if}
        {#if detail}
          {#if detail.disambiguation || detail.workType}<p>{[detail.workType, detail.disambiguation].filter(Boolean).join(" · ")}</p>{/if}
          {#if detail.composers.length}<p>Composed by {@render credits(detail.composers)}</p>{/if}
          {#if detail.catalogueNumbers.length}<p>{detail.catalogueNumbers.map(row => row.number).join(" · ")}</p>{/if}
          <div class="actions">
            <button type="button" onclick={() => void openUrl(musicBrainzPage("work", detail!.mbid))}>Open work on MusicBrainz</button>
            {#if imslpSearchUrl(detail.composers[0]?.name ?? composerName, detail.title)}
              <button type="button" onclick={() => void openUrl(imslpSearchUrl(detail!.composers[0]?.name ?? composerName, detail!.title))}>Find this work on IMSLP</button>
            {/if}
          </div>
          {#if detail.parents.length}
            <h3>Part of</h3>
            <ul>{#each detail.parents as parent, index (`${parent.work.mbid}:${index}`)}
              <li><button type="button" class="text-action" onclick={() => void openWork(parent.work)}>{parent.work.title}</button></li>
            {/each}</ul>
          {/if}
          {#if detail.parts.length}
            <h3>Parts</h3>
            <ol>{#each detail.parts as part, index (`${part.work.mbid}:${index}`)}
              <li><button type="button" class="text-action" onclick={() => void openWork(part.work)}>{part.work.title}</button></li>
            {/each}</ol>
          {/if}
          {#if detail.relationsTruncated}<p>MusicBrainz relationships are partially shown for this work.</p>{/if}
          {#if localBusy}<p role="status">Checking saved performances…</p>{/if}
          {#if localError}<p role="status">Saved performances are temporarily unavailable.</p>{/if}
          {#if matchingLocal && ownRecordings.length}
            <h3>Available locally</h3>
            <ul>{#each ownRecordings as recording (recording.key)}
              {@const label = recording.performers.join(", ") || recording.album || "Saved performance"}
              <li>
                {#if onPlayLocalRecording}
                  <button type="button" class="text-action" onclick={() => void onPlayLocalRecording?.(recording)}>Play {label}</button>
                {:else}{label}{/if}
                {#if !recording.complete}<small> · Partial performance</small>{/if}
              </li>
            {/each}</ul>
            {#if onOpenLocalWork}<button type="button" onclick={() => matchingLocal && onOpenLocalWork?.(matchingLocal)}>Open saved work</button>{/if}
          {:else if !localBusy && !localError}
            <p>Local availability has not been confirmed for this work.</p>
          {/if}
          <h3>Recordings</h3>
          <p>MusicBrainz lists recordings linked to this work. Coverage varies by work.</p>
          {#if recordingsBusy}<p role="status">Loading recordings…</p>{/if}
          {#if recordingsError}<PageError message="Could not load MusicBrainz recordings." />{/if}
          {#if recordings.length}
            <div class="performer-filters">
              <label>Performer name <input type="search" maxlength="120" bind:value={performerQuery} /></label>
              <label>Role <select bind:value={performerRole}>
                <option value="any">Any credit</option>
                <option value="ensemble">Ensemble</option>
                <option value="conductor">Conductor</option>
                <option value="performer">Performer</option>
              </select></label>
            </div>
            <p role="status">Showing {visibleRecordings.length} of {recordings.length} loaded recordings.{recordingOffset === null ? "" : " More pages are available."}</p>
            {#if performerRole !== "any" && !recordings.some(row => row.performers?.some(credit => credit.role === performerRole))}
              <p>MusicBrainz lists no credits for this role in the loaded recordings.</p>
            {/if}
            <ul>
              {#each visibleRecordings as recording (recording.mbid)}
                <li>
                  <button type="button" class="text-action" onclick={() => void openUrl(musicBrainzPage("recording", recording.mbid))}>{recording.title}</button>
                  {#if recording.artists.length}<div class="credits">{@render credits(recording.artists)}</div>{/if}
                  {#each recording.performers ?? [] as performer (`${performer.artist.mbid}:${performer.role}`)}
                    <div class="credits"><small class="role-label">{roleLabel[performer.role]}</small> {@render credits([performer.artist])}</div>
                  {/each}
                  {#if recording.firstReleaseDate || recording.disambiguation || recording.performances.some(link => link.attributes.length)}
                    <small>{[recording.firstReleaseDate, recording.disambiguation, ...new Set(recording.performances.flatMap(link => link.attributes))].filter(Boolean).join(" · ")}</small>
                  {/if}
                </li>
              {/each}
            </ul>
          {:else if recordingsOpened && !recordingsBusy && !recordingsError}
            <p>{recordingOffset === null ? "MusicBrainz lists no recordings for this work." : "This page has no performance links."}</p>
          {/if}
          {#if recordingOffset !== null}
            <button type="button" use:scrollPage={{ key: `${detail.mbid}:${visibleRecordings.length}`,
              enabled: canBrowse && recordingsOpened && visibleRecordings.length > 0 && !recordingsBusy && !recordingsError, onMore: loadRecordings }}
              disabled={recordingsBusy} onclick={() => void loadRecordings()}>{recordingsError ? "Retry recordings" : recordingsOpened ? "Load more recordings" : "Show linked recordings"}</button>
          {/if}
        {/if}
      {:else}
        <h2 bind:this={workListHeading} tabindex="-1">Works</h2>
        <p class="works-coverage" class:behind-filter={works.length > 0}>Compositions credited to this artist in MusicBrainz. The list reflects MusicBrainz coverage.</p>
        {#if works.length}
          <ListHeader bind:value={worksFilter} ariaLabel="Filter loaded works" listName="loaded works" resultCount={shownWorks.length} totalCount={works.length} noun="work" />
          {#if worksOffset !== null && worksFilter.trim()}<p>Covers only the {works.length} loaded; more exist.</p>{/if}
          {#if !shownWorks.length}<p role="status">No loaded works match.</p>{/if}
        {/if}
        {#if worksBusy}<p role="status">Loading works…</p>{/if}
        {#if worksError}<PageError message="Could not load MusicBrainz works." />{/if}
        {#if works.length}
          <ul>
            {#each shownWorks as work (work.mbid)}
              <li>
                <button type="button" class="text-action" onclick={() => void openWork(work)}>{work.title}</button>
                {#if work.workType || work.catalogueNumbers.length}
                  <small>{[work.workType, ...work.catalogueNumbers.map(entry => entry.number)].filter(Boolean).join(" · ")}</small>
                {/if}
              </li>
            {/each}
          </ul>
        {:else if !worksBusy && !worksError}
          <p>{worksOffset === null ? "MusicBrainz lists no composed works for this artist." : "No composer credits matched on this page."}</p>
        {/if}
        {#if worksOffset !== null}
          <button type="button" use:scrollPage={{ key: `${composerId}:${works.length}`,
            enabled: canBrowse && works.length > 0 && !worksBusy && !worksError, onMore: loadWorks }}
            disabled={worksBusy} onclick={() => void loadWorks()}>{worksError ? "Retry works" : "Load more works"}</button>
        {/if}
      {/if}
    {/if}
  </div>
</section>

<style>
  /* On a phone the filter field takes this sentence's place; screen readers still hear it. */
  :global(.app-shell.phone) .works-coverage.behind-filter { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
  .composed-works { margin: .9rem 0; min-width: 0; }
  .actions { display: flex; gap: .5rem; flex-wrap: wrap; }
  .work-panel { margin-top: .65rem; padding: .8rem; border: 1px solid var(--border); border-radius: var(--preset-corner, 8px); overflow-wrap: anywhere; }
  h2, h3 { margin: .75rem 0 .35rem; }
  h2 { font-size: 1.1rem; }
  h3 { font-size: .95rem; }
  p { margin: .35rem 0 .6rem; }
  ul, ol { padding-inline-start: 1.2rem; }
  li { padding: .14rem 0; }
  small { display: block; color: var(--muted); }
  button { min-height: 2.35rem; max-width: 100%; text-align: start; white-space: normal; }
  button:focus-visible, h2:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
  .text-action { padding-inline: .1rem; color: var(--accent); border-color: transparent; background: transparent; text-decoration: underline; }
  .credits { margin-inline-start: .15rem; }
  .role-label { display: inline; }
  .performer-filters { display: flex; gap: .5rem; flex-wrap: wrap; }
  .performer-filters label { display: grid; gap: .2rem; max-width: 100%; }
  .performer-filters :is(input, select) { min-height: 2.35rem; max-width: 100%; }
  @media (max-width: 600px), (pointer: coarse) {
    button, .performer-filters :is(input, select) { min-height: 44px; }
    .work-panel { padding: .6rem; }
  }
</style>
