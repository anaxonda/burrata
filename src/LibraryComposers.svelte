<script lang="ts">
  import { heroRow } from "./lib/hero-row";
  import PageError from "./PageError.svelte";
  import EmptyState from "./EmptyState.svelte";
  import MenuIcon from "./MenuIcon.svelte";
  import { isPhone } from "./lib/phone.svelte";
  const phone = $derived(isPhone());
import { compareTrackText } from "./lib/track-sort";
  import { onMount, untrack, type ComponentProps, type Snippet } from "svelte";
  import LibrarySourcePicker from "./LibrarySourcePicker.svelte";
  import TrackList from "./TrackList.svelte";
  import ArtistBanner from "./ArtistBanner.svelte";
  import MusicBrainzWorks from "./MusicBrainzWorks.svelte";
  import ArtworkImage from "./ArtworkImage.svelte";
  import ActionMenu from "./ActionMenu.svelte";
  import TrackMenu from "./TrackMenu.svelte";
  import ListHeader from "./ListHeader.svelte";
  import { gridCardPrefs } from "./lib/grid-card-prefs.svelte";
  import EntityCard from "./EntityCard.svelte";
  import ListStatusLine from "./ListStatusLine.svelte";
  import ListCount from "./ListCount.svelte";
  import { defaultState, type ListFilterSpec, type ListFilterState } from "./lib/list-filters";
  import { restoreSavedOnce } from "./lib/list-filter-bridge";
  import NoteCard from "./NoteCard.svelte";
  import { openNoteEditor } from "./lib/note-editor";
  import { NOTES_CHANGED_EVENT, notedTargetKeys } from "./lib/notes";
  import ListGridToggle from "./ListGridToggle.svelte";
  import type { ArtworkLookup } from "./lib/visible-artwork";
  import {
    buildClassicalIndex, cachedClassicalLibrary, classicalTextMatches, compareWorksByCatalogue, enrichClassicalComposerLinks, invalidateClassicalLibrary,
    isLocalTrack, loadClassicalLibrary, loadClassicalSavedTrackIds, movementLabel, resolveClassicalComposerKey, resolveClassicalWorkKey, CLASSICAL_MAX_TRACKS,
    type ClassicalLibrarySnapshot, type ClassicalRecording, type ComposerArtistTarget, type LibraryComposer, type LibraryWork,
  } from "./lib/classical-library";
  import { LIBRARY_ORIGIN_OPTIONS, libraryCopySourceSelection, libraryOriginLabel, saveLibraryEntityLayouts, type LibraryBrowserState } from "./lib/library";
  import type { Track } from "./lib/types";

  type TrackActions = Pick<ComponentProps<typeof TrackList>,
    "onPlay" | "onQueue" | "onNext" | "onDownload" | "onFavorite" | "onArtist" | "onAlbum" | "onPlaylist" | "onContext"
    | "onAddSelectedToPlaylist" | "playingTrack" | "bufferingTrack" | "bufferingTrackId" | "playbackFailed" | "paused" | "showProviderCounts">;
  let { call, browserState, libraryServers = { jellyfin: false, subsonic: false }, showCatalogProviderFilter = false, onStateChange, onNavigate, trackActions, onOpenComposerArtist, onQueueRecordings, onDownloadTracks, mobileListActions, mobileBack }: {
    mobileListActions?: Snippet;
    mobileBack?: Snippet;
    call: <T = unknown>(command: string, args?: Record<string, unknown>) => Promise<T>;
    browserState: LibraryBrowserState;
    libraryServers?: { jellyfin: boolean; subsonic: boolean };
    showCatalogProviderFilter?: boolean;
    /** Filter and sort changes (no history entry). */
    onStateChange: (next: LibraryBrowserState) => void;
    /** Opening a composer or work (adds a history entry). */
    onNavigate: (next: LibraryBrowserState) => void;
    trackActions: TrackActions;
    onQueueRecordings?: (tracks: Track[], mode: "append" | "next") => void | Promise<void>;
    /** Download options for a group of tracks (a recording or a work). */
    onDownloadTracks?: (tracks: Track[]) => void;
    onOpenComposerArtist?: (name: string, target: ComposerArtistTarget, ids: { musicbrainz?: string | null; spotify?: string | null }) => void | Promise<void>;
  } = $props();

  // A cached index (from an earlier visit) renders at once; no library read runs for it.
  let snapshot = $state.raw<ClassicalLibrarySnapshot | null>(untrack(() => cachedClassicalLibrary(call)));
  let loading = $state(untrack(() => !snapshot));
  let loadFailed = $state(false);
  let playbackError = $state("");
  let refreshing = $state(false);
  let membershipIds = $state.raw<ReadonlySet<string> | null>(null);
  let membershipFailed = $state(false);
  let membershipRetry = $state(0);
  let recordingFilter = $state("");
  type ClassicalAction = {
    title: string;
    tracks: () => Track[];
    kind: "composer" | "work" | "recording";
    composer?: LibraryComposer;
    /** The note this group carries ("Add note…"); movements use their own track notes. */
    note?: { kind: "work" | "work_recording"; label: string; args: Record<string, unknown> };
  };
  const RECORDING_KEY_SEPARATOR = "\u001f";
  let notedWorks = $state<ReadonlySet<string>>(new Set());
  let notedRecordings = $state<ReadonlySet<string>>(new Set());
  onMount(() => {
    let current = true;
    const refresh = () => {
      void notedTargetKeys("work").then(keys => { if (current) notedWorks = keys; }).catch(() => {});
      void notedTargetKeys("work_recording").then(keys => { if (current) notedRecordings = keys; }).catch(() => {});
    };
    refresh();
    window.addEventListener(NOTES_CHANGED_EVENT, refresh);
    return () => { current = false; window.removeEventListener(NOTES_CHANGED_EVENT, refresh); };
  });
  const recordingNoteKey = (entry: LibraryWork, recording: ClassicalRecording) => `${entry.key}${RECORDING_KEY_SEPARATOR}${recording.key}`;
  /** A stand-in track for the shared TrackMenu: it carries the group's name; actions apply to every track. */
  const groupTrack = (action: ClassicalAction, tracks: Track[]): Track => ({
    ...tracks[0]!, title: action.title, artist: count(tracks.length, "track"), favorite: false, localPath: undefined, localAvailability: undefined,
  });
  let menu = $state<{ action: ClassicalAction; anchor: { x: number; y: number }; pending?: { tracks: Track[]; mode: "append" | "next" } } | null>(null);
  let generation = 0;
  let composerResolution: AbortController | null = null;

  const sourceLabel = (provider: string) => libraryOriginLabel(provider);

  function trackOrigin(track: Track) {
    const origin = (track.provenance as { catalogProvider?: unknown } | null)?.catalogProvider;
    return typeof origin === "string" && origin !== "" ? origin.toLowerCase()
      : track.provider === "catalog" ? "__metadata__" : track.provider.toLowerCase();
  }

  const availability = $derived(browserState.availability === "local" || browserState.availability === "not-local" ? browserState.availability : "all");
  const origin = $derived(showCatalogProviderFilter ? browserState.entityAddedFrom
    ?? LIBRARY_ORIGIN_OPTIONS.find(option => option.id === browserState.classicalSource)?.id ?? "" : "");
  const locations = $derived(libraryCopySourceSelection(browserState.entitySource));
  const needsMembership = $derived(Boolean(locations?.includes("saved") && snapshot?.entries.some(({ track }) =>
    (track.provider === "jellyfin" || track.provider === "subsonic") && !locations.includes(track.provider))));
  const membershipUnavailable = $derived(needsMembership && (refreshing || membershipIds === null));

  $effect(() => {
    membershipRetry;
    const canLoad = needsMembership && !refreshing && !loadFailed;
    membershipIds = null;
    membershipFailed = false;
    if (!canLoad) return;
    const controller = new AbortController();
    void loadClassicalSavedTrackIds(call, controller.signal).then(ids => {
      if (!controller.signal.aborted) membershipIds = ids;
    }).catch(() => {
      if (!controller.signal.aborted) membershipFailed = true;
    });
    return () => controller.abort();
  });

  // Filters narrow recordings, so composers and works recount from the matching tracks.
  const index = $derived.by(() => {
    if (!snapshot || membershipUnavailable) return null;
    if (availability === "all" && !origin && locations === null) return snapshot.index;
    return buildClassicalIndex(snapshot.entries.filter(({ track }) =>
      (availability === "all" || isLocalTrack(track) === (availability === "local"))
      && (locations === null || locations.some(location => location === "saved"
        ? (track.provider !== "jellyfin" && track.provider !== "subsonic") || membershipIds?.has(track.id)
        : track.provider === location))
      && (!origin || trackOrigin(track) === origin)), snapshot.index.grouping);
  });
  const workKey = $derived(browserState.workKey ?? null);
  const composerKey = $derived(browserState.composerKey ?? null);
  const work = $derived(workKey && index ? index.works.get(resolveClassicalWorkKey(index, workKey)) ?? null : null);
  const composer = $derived.by(() => {
    const key = work ? work.composerKey : composerKey;
    if (key === null || !index) return null;
    const resolvedKey = resolveClassicalComposerKey(index, key);
    return index.composers.find(entry => entry.key === resolvedKey) ?? null;
  });
  const descending = $derived(browserState.entityDescending);
  const direction = $derived(descending ? -1 : 1);

  const listSort = $derived(["works", "recordings"].includes(browserState.classicalSort ?? "") ? browserState.classicalSort! : "name");
  const visibleComposers = $derived.by(() => {
    const query = browserState.query;
    const rows = (index?.composers ?? []).filter(entry => classicalTextMatches(query, entry.name, ...entry.aliases)
      || entry.works.some(work => classicalTextMatches(query, entry.name, work.title, work.catalogue)));
    const byName = (a: LibraryComposer, b: LibraryComposer) => Number(!a.key) - Number(!b.key) || compareTrackText(a.name, b.name);
    return [...rows].sort((a, b) => direction * (listSort === "works" ? a.works.length - b.works.length
      : listSort === "recordings" ? a.recordingCount - b.recordingCount : 0) || direction * byName(a, b));
  });

  const pageSort = $derived(["title", "recordings"].includes(browserState.classicalSort ?? "") ? browserState.classicalSort! : "catalogue");
  const form = $derived(browserState.classicalForm ?? "");
  const forms = $derived([...new Set((composer?.works ?? []).map(work => work.form).filter((value): value is string => Boolean(value)))].sort());
  const visibleWorks = $derived.by(() => {
    const rows = (composer?.works ?? []).filter(work => (!form || work.form === form)
      && classicalTextMatches(browserState.query, work.title, work.catalogue, work.form, work.musicalKey));
    return [...rows].sort((a, b) => direction * (pageSort === "title" ? compareTrackText(a.title, b.title)
      : pageSort === "recordings" ? a.recordings.length - b.recordings.length || compareWorksByCatalogue(a, b) : compareWorksByCatalogue(a, b)));
  });
  const visibleRecordings = $derived((work?.recordings ?? []).filter(recording =>
    classicalTextMatches(recordingFilter, ...recording.performers, recording.album, recording.year, ...recording.providers.map(sourceLabel))));
  const layout = $derived(browserState.artistLayout);
  // Sort & filter panel: the page keeps its own variables; the panel reads and writes them here.
  const addedFromExtra = $derived(showCatalogProviderFilter ? [{ id: "addedFrom", label: "Added from", section: "source" as const, none: "", choices: [{ id: "", label: "All origins" }, ...LIBRARY_ORIGIN_OPTIONS.map(option => ({ id: option.id, label: option.label }))] }] : []);
  const composerSpec: ListFilterSpec = $derived({ id: "library-composers", sorts: [{ id: "name", label: "Name" }, { id: "works", label: "Works" }, { id: "recordings", label: "Recordings" }], defaultSort: "name", defaultDir: "asc",
    show: ["downloaded", "not-downloaded"], views: ["grid", "list"], defaultView: "grid", gridCards: true, extras: addedFromExtra });
  const workSpec: ListFilterSpec = $derived({ id: "library-works", sorts: [{ id: "catalogue", label: "Catalogue number" }, { id: "title", label: "Title" }, { id: "recordings", label: "Recordings" }], defaultSort: "catalogue", defaultDir: "asc",
    show: ["downloaded", "not-downloaded"], extras: [...addedFromExtra, ...(forms.length > 1 ? [{ id: "form", label: "Form", section: "type" as const, none: "", chips: true, transient: true, ariaLabel: "Filter by form", choices: [{ id: "", label: "All forms" }, ...forms.map(value => ({ id: value, label: value }))] }] : [])] });
  const recordingSpec: ListFilterSpec = $derived({ id: "library-recordings", show: ["downloaded", "not-downloaded"], extras: addedFromExtra });
  const panelShow: ListFilterState["show"] = $derived(availability === "local" ? ["downloaded"] : availability === "not-local" ? ["not-downloaded"] : []);
  const composerView: ListFilterState = $derived({ ...defaultState(composerSpec), sort: listSort, dir: descending ? "desc" : "asc", show: panelShow, view: layout, extras: { addedFrom: origin } });
  const workView: ListFilterState = $derived({ ...defaultState(workSpec), sort: pageSort, dir: descending ? "desc" : "asc", show: panelShow, extras: { addedFrom: origin, form } });
  function setPanelView(next: ListFilterState) {
    change({ classicalSort: next.sort, entityDescending: next.dir === "desc", ...("form" in next.extras ? { classicalForm: next.extras.form } : {}), availability: next.show.includes("downloaded") ? "local" : next.show.includes("not-downloaded") ? "not-local" : "all",
      ...(showCatalogProviderFilter && (next.extras.addedFrom ?? "") !== origin ? { entityAddedFrom: next.extras.addedFrom ?? "", classicalSource: undefined } : {}) });
    if (next.view && next.view !== layout && composerKey === null) setLayout(next.view === "list" ? "list" : "grid");
  }
  $effect(() => { const spec = composerKey === null ? composerSpec : workSpec; untrack(() => restoreSavedOnce(spec, setPanelView)); });

  $effect(() => { workKey; composerKey; playbackError = ""; recordingFilter = ""; menu = null; });

  async function load() {
    const request = ++generation;
    composerResolution?.abort();
    if (!snapshot) loading = true;
    refreshing = true;
    loadFailed = false;
    try {
      const next = await loadClassicalLibrary(call);
      if (request === generation) {
        snapshot = next;
        composerResolution = new AbortController();
        void enrichClassicalComposerLinks(call, next, composerResolution.signal, enriched => {
          if (request === generation) snapshot = enriched;
        });
      }
    } catch {
      if (request === generation) loadFailed = true;
    } finally {
      if (request === generation) { loading = false; refreshing = false; }
    }
  }
  onMount(() => {
    const refresh = () => { invalidateClassicalLibrary(); void load(); };
    void load();
    window.addEventListener("library-changed", refresh);
    window.addEventListener("library-entities-refreshed", refresh);
    return () => {
      generation++;
      composerResolution?.abort();
      window.removeEventListener("library-changed", refresh);
      window.removeEventListener("library-entities-refreshed", refresh);
    };
  });

  function change(patch: Partial<LibraryBrowserState>) { onStateChange({ ...browserState, ...patch, scroll: 0 }); }
  function openComposer(key: string) {
    onNavigate({ ...browserState, composerKey: key, workKey: null, query: "", classicalSort: "catalogue", classicalForm: "", entityDescending: false, scroll: 0 });
  }
  function openWork(key: string) { onNavigate({ ...browserState, workKey: key, scroll: 0 }); }
  function setLayout(next: "grid" | "list") {
    saveLibraryEntityLayouts({ artistLayout: next, albumLayout: browserState.albumLayout });
    onStateChange({ ...browserState, artistLayout: next });
  }
  function count(value: number, singular: string, plural = `${singular}s`) { return `${value} ${value === 1 ? singular : plural}`; }
  function composerArtwork(entry: LibraryComposer): ArtworkLookup | undefined {
    const id = entry.musicbrainzId;
    if (!id) return undefined;
    return {
      key: `artist:musicbrainz:${id}`,
      load: async () => (await call<{ imageUrl?: string | null }>("get_artist_artwork", { artist: { provider: "musicbrainz", id } }))?.imageUrl ?? null,
    };
  }
  /** Up to two initials of the surname-first-friendly display name ("J S Bach" → "JB"). */
  function initials(name: string) {
    const words = name.trim().split(/\s+/).filter(word => /\p{L}/u.test(word));
    // "Johann Strauss II" and "Sammy Davis Jr." take their surname's initial, not the suffix's.
    while (words.length > 1 && /^(?:[JS]n?r\.?|[IVX]+|\d+(?:st|nd|rd|th))$/iu.test(words[words.length - 1]!)) words.pop();
    if (!words.length) return "?";
    const first = words[0]!, last = words[words.length - 1]!;
    return (words.length > 1 ? `${[...first][0]}${[...last][0]}` : [...first][0]!).toLocaleUpperCase();
  }
  function performersLabel(recording: ClassicalRecording) { return recording.performers.join(" · ") || "Unknown performers"; }
  function completeness(recording: ClassicalRecording, entry: LibraryWork) {
    if (recording.complete) return "Complete";
    const total = recording.movementTotal ?? (entry.movements.length > 1 ? entry.movements.length : null);
    if (total && recording.movementCount < total) return `${recording.movementCount} of ${total} movements`;
    return count(recording.movementCount, "movement");
  }
  function workSummary(entry: LibraryWork) {
    return [entry.catalogue, entry.form, entry.musicalKey].filter(Boolean).join(" · ");
  }
  function showActions(event: MouseEvent | KeyboardEvent, action: ClassicalAction) {
    if (event instanceof KeyboardEvent && event.key !== "ContextMenu" && !(event.shiftKey && event.key === "F10")) return;
    const trigger = event.currentTarget;
    if (!(trigger instanceof HTMLElement)) return;
    const bounds = trigger.getBoundingClientRect();
    event.preventDefault();
    menu = { action, anchor: event instanceof MouseEvent && event.type === "contextmenu"
      ? { x: event.clientX, y: event.clientY } : { x: bounds.left, y: bounds.bottom } };
  }
  function composerActions(entry: LibraryComposer, works: readonly LibraryWork[]): ClassicalAction {
    return { title: entry.name || "Unknown composer", kind: "composer", composer: entry,
      tracks: () => works.flatMap(work => work.recordings.flatMap(recording => recording.tracks)) };
  }
  function workActions(entry: LibraryWork, recordings: readonly ClassicalRecording[]): ClassicalAction {
    return { title: entry.title, kind: "work", tracks: () => recordings.flatMap(recording => recording.tracks),
      note: { kind: "work", label: entry.title, args: { workKey: entry.key, label: entry.title } } };
  }
  async function queueAction(tracks: Track[], mode: "append" | "next", confirmed = false) {
    if (!tracks.length || !onQueueRecordings) return;
    if (tracks.length > 100 && !confirmed && menu) {
      menu = { ...menu, pending: { tracks, mode } };
      return;
    }
    menu = null;
    try { await onQueueRecordings(tracks, mode); }
    catch (failure) { playbackError = failure instanceof Error ? failure.message : String(failure); }
  }
  async function play(tracks: Track[], index = 0) {
    const key = workKey;
    playbackError = "";
    try {
      if (tracks[index]) await trackActions.onPlay?.(tracks[index]!, tracks, index);
    } catch (failure) {
      if (key === workKey) playbackError = failure instanceof Error ? failure.message : String(failure);
    }
  }
</script>

{#snippet moreActions(action: ClassicalAction)}
  <button class="icon-action" type="button" aria-label={`More actions for ${action.title}`}
    title="More actions" onclick={event => showActions(event, action)}
    oncontextmenu={event => showActions(event, action)}><MenuIcon name="more" /></button>
{/snippet}

{#snippet sourceControls()}
  <LibrarySourcePicker inline entity value={browserState.entitySource} servers={libraryServers} onchange={entitySource => change({ entitySource })} />
{/snippet}

{#snippet membershipStatus()}
  {#if membershipFailed || loadFailed}
    <PageError message={loadFailed ? "Could not load composers." : "Could not check saved library membership."} onRetry={() => { if (loadFailed) void load(); else membershipRetry++; }} />
  {:else}
    <p role="status">Checking saved library membership…</p>
  {/if}
{/snippet}

<section class="library-composers" aria-label="Composers">
  {#if mobileListActions && ((loading || loadFailed) && !snapshot ||
      membershipUnavailable && (workKey || composerKey !== null) ||
      (workKey ? !work : composerKey !== null && !composer))}
    <div class="mobile-list-prelude">{@render mobileListActions()}</div>
  {/if}
  {#if loading && !snapshot}
    <p role="status">Loading composers…</p>
  {:else if loadFailed && !snapshot}
    <PageError message="Could not load composers." onRetry={() => void load()} />
  {:else if membershipUnavailable && (workKey || composerKey !== null)}
    <div class="controls">{@render sourceControls()}</div>
    {@render membershipStatus()}
  {:else if workKey}
    {#if work}
      <ArtistBanner class="entity-header" name={work.title} label={work.fromTitles ? "Work · recognised from track titles" : "Work"}
        artworkLookup={composer ? composerArtwork(composer) : undefined} back={mobileBack}>
        {#snippet details()}
          <p class="work-details">
            {#if composer}<button type="button" class="composer-link" onclick={() => openComposer(composer.key)}>{composer.name || "Unknown composer"}</button>{/if}
            {#if workSummary(work)}<span class="work-catalogue">{workSummary(work)}</span>{/if}
          </p>
          {#if work.movements.length > 1}
            <ol class="work-movements" aria-label="Movements">
              {#each work.movements as movement, index (`${movement.part}:${movement.title}:${index}`)}<li>{movementLabel(movement.part, movement.title)}</li>{/each}
            </ol>
          {/if}
        {/snippet}
      </ArtistBanner>
      {#key work.key + ":" + (work.musicbrainzId ?? "")}
        <MusicBrainzWorks {call} composerName={composer?.name ?? ""} artistMbid={composer?.musicbrainzId}
          initialWork={{ mbid: work.musicbrainzId, title: work.title }} localWorks={[work]}
          onPlayLocalRecording={recording => play(recording.tracks)}
          onOpenArtist={onOpenComposerArtist ? credit => onOpenComposerArtist?.(credit.name, "musicbrainz", { musicbrainz: credit.mbid }) : undefined} />
      {/key}
      <div class="controls" use:heroRow={Boolean(mobileBack)}>
        <ListHeader dock bind:value={recordingFilter} ariaLabel="Filter recordings" listName="recordings" spec={recordingSpec} bind:filter={() => workView, setPanelView} {sourceControls} resultCount={visibleRecordings.length} noun="recording" trailing={mobileListActions} />
        <small>{count(work.recordings.length, "recording")}{work.hasComplete ? "" : " · no complete recording saved"}</small>
        {@render moreActions(workActions(work, visibleRecordings))}
      </div>
      {#if playbackError}<PageError message={playbackError} />{/if}
      <NoteCard kind="work" label={work.title} args={{ workKey: work.key, label: work.title }} heading="Work note" addLabel="Add work note" showWhenEmpty={false} showEdit={false} />
      <section class="work-recordings" aria-label="Recordings">
        <h3>Recordings</h3>
        <ul class="recording-list">
          {#each visibleRecordings as recording (recording.key)}
            {@const label = `${performersLabel(recording)}${recording.album ? ` — ${recording.album}` : ""}`}
            {@const action = { title: label, kind: "recording" as const, tracks: () => recording.tracks,
              note: { kind: "work_recording" as const, label: `${work.title}: ${label}`, args: { workKey: work.key, recordingKey: recording.key, label: `${work.title}: ${label}` } } }}
            <li class="recording-row" class:complete={recording.complete}>
              <button type="button" class="icon-action play" aria-label={`Play recording: ${label}`} title="Play recording" onclick={() => void play(recording.tracks)}
                oncontextmenu={event => showActions(event, action)} onkeydown={event => showActions(event, action)}>▶︎</button>
              <details>
                <summary oncontextmenu={event => showActions(event, action)} onkeydown={event => showActions(event, action)}>
                  <strong title={performersLabel(recording)}>{performersLabel(recording)}</strong>
                  <span class="recording-meta">{[recording.album, recording.year, recording.providers.map(sourceLabel).join(", ")].filter(Boolean).join(" · ")}</span>
                  <span class="recording-badge" class:complete={recording.complete}>{completeness(recording, work)}</span>
                  {#if notedRecordings.has(recordingNoteKey(work, recording))}<span class="note-marker" role="img" aria-label="Note about this recording" title="Note about this recording">✎</span>{/if}
                </summary>
                <NoteCard kind="work_recording" label={action.note.label} args={action.note.args} heading="Recording note" showWhenEmpty={false} />
                <TrackList tracks={recording.tracks} {...trackActions} showNotes classicalHeading="movement" presentation="playlist"
                  listLabel={`Movements of ${work.title}: ${label}`} position={(_, index) => index + 1}
                  onPlay={(_, tracks, index) => play(tracks, index)} />
              </details>
              {@render moreActions(action)}
            </li>
          {:else}
            <EmptyState tag="li" title="No recordings match this filter." />
          {/each}
        </ul>
      </section>
    {:else}
      <p>This work is no longer in the saved library{availability !== "all" || origin || locations !== null ? " or does not match the current filters" : ""}.</p>
    {/if}
  {:else if composerKey !== null}
    {#if composer}
      {@const entry = composer}
      <ArtistBanner class="entity-header" name={entry.name || "Unknown composer"} label="Composer" artworkLookup={composerArtwork(entry)} back={mobileBack}>
        {#snippet details()}
          <p class="composer-counts">{count(entry.works.length, "work")} · {count(entry.recordingCount, "recording")}{#if entry.aliases.length}<span title={entry.aliases.join("\n")}> · also credited as {entry.aliases.slice(0, 3).join(", ")}{entry.aliases.length > 3 ? "…" : ""}</span>{/if}</p>
        {/snippet}
        {#snippet actions()}
          {#if onOpenComposerArtist && entry.name}
            <button type="button" aria-label={`Open ${entry.name} on MusicBrainz`} onclick={() => void onOpenComposerArtist?.(entry.name, "musicbrainz", { musicbrainz: entry.musicbrainzId })}>MusicBrainz artist</button>
            <button type="button" aria-label={`Open ${entry.name} on Spotify`} onclick={() => void onOpenComposerArtist?.(entry.name, "spotify", { spotify: entry.spotifyId })}>Spotify artist</button>
          {/if}
          <span class="composer-more">{@render moreActions(composerActions(entry, visibleWorks))}</span>
        {/snippet}
      </ArtistBanner>
      <div class="controls" use:heroRow={Boolean(mobileBack)}>
        <ListHeader dock bind:value={() => browserState.query, value => change({ query: value })} ariaLabel="Filter works" listName="works" spec={workSpec} bind:filter={() => workView, setPanelView} {sourceControls} resultCount={visibleWorks.length} noun="work" trailing={mobileListActions} />
        <ListStatusLine spec={workSpec} filter={workView} shown={visibleWorks.length} onReset={setPanelView} hideCount />
      </div>
      {#if playbackError}<PageError message={playbackError} />{/if}
      {#key entry.key + ":" + (entry.musicbrainzId ?? "")}
        <MusicBrainzWorks {call} composerName={entry.name} artistMbid={entry.musicbrainzId} localWorks={entry.works}
          onOpenLocalWork={local => openWork(local.key)} onPlayLocalRecording={recording => play(recording.tracks)}
          onOpenArtist={onOpenComposerArtist ? credit => onOpenComposerArtist?.(credit.name, "musicbrainz", { musicbrainz: credit.mbid }) : undefined} />
      {/key}
      <small>{visibleWorks.length} of {count(entry.works.length, "work")}</small>
      <ul class="work-list">
        {#each visibleWorks as item (item.key)}
          {@const action = workActions(item, item.recordings)}
          <li class="classical-action-row"><button type="button" class="work-row" onclick={() => openWork(item.key)}
            oncontextmenu={event => showActions(event, action)} onkeydown={event => showActions(event, action)}>
            <strong>{item.title}</strong>
            <span class="work-meta">{workSummary(item)}</span>
            <small>{count(item.recordings.length, "recording")}{#if item.hasComplete}<span class="recording-badge complete">Complete</span>{/if}{#if item.fromTitles}<span class="recording-badge" title="Recognised from track titles with a catalogue number">from titles</span>{/if}</small>
          </button>{@render moreActions(action)}</li>
        {:else}
          <EmptyState tag="li" title="No works match this filter." />
        {/each}
      </ul>
    {:else}
      <p>This composer is no longer in the saved library{availability !== "all" || origin || locations !== null ? " or does not match the current filters" : ""}.</p>
    {/if}
  {:else}
    <div class="controls">
      {#snippet composerTrailing()}{@render mobileListActions?.()}{#if !phone}<ListGridToggle value={layout} itemLabel="composers" groupLabel="Library layout" onchange={setLayout} />{/if}{/snippet}
      <ListHeader dock bind:value={() => browserState.query, value => change({ query: value })} ariaLabel="Filter composers" listName="composers" spec={composerSpec} bind:filter={() => composerView, setPanelView} {sourceControls} resultCount={visibleComposers.length} noun="composer" trailing={composerTrailing} />
      <ListStatusLine spec={composerSpec} filter={composerView} shown={visibleComposers.length} onReset={setPanelView} hideCount />
    </div>
    {#if loadFailed && !membershipUnavailable}<PageError message="Could not load composers." />{/if}
    {#if playbackError}<PageError message={playbackError} />{/if}
    {#if snapshot?.truncated}<p role="status">Showing composers from the first {CLASSICAL_MAX_TRACKS.toLocaleString()} candidate recordings.</p>{/if}
    {#if membershipUnavailable}
      {@render membershipStatus()}
    {:else if visibleComposers.length}
      {#if !phone || browserState.query}<ListCount shown={visibleComposers.length} noun="composer" />{/if}
      <div class="entity-grid" style:--grid-card-min={`${gridCardPrefs.minWidth}px`} class:entity-list={layout === "list"}>
        {#each visibleComposers as entry (entry.key)}
          {@const artwork = composerArtwork(entry)}
          {@const matchingWorks = classicalTextMatches(browserState.query, entry.name, ...entry.aliases)
            ? entry.works
            : entry.works.filter(item => classicalTextMatches(browserState.query, entry.name, item.title, item.catalogue))}
          {@const action = composerActions(entry, matchingWorks)}
          <EntityCard class="composer-card" {layout} round={false} title={entry.name || "Unknown composer"} icon={initials(entry.name)}
            meta={`${count(entry.works.length, "work")} · ${count(entry.recordingCount, "recording")}`}
            onOpen={() => openComposer(entry.key)} onmenu={point => { menu = { action, anchor: { x: point.rect ? point.rect.left : point.x, y: point.rect ? point.rect.bottom : point.y } }; }}>
            {#snippet art()}{#if artwork}<ArtworkImage artworkLookup={artwork} />{:else}<span class="monogram" aria-hidden="true">{initials(entry.name)}</span>{/if}{/snippet}
          </EntityCard>
        {/each}
      </div>
    {:else if browserState.query.trim() || availability !== "all" || origin || locations !== null}
      <EmptyState icon="search" title="No composers match these filters" />
    {:else}
      <p>No classical works are saved yet. Composers and works are recognised from MusicBrainz work data, from work and movement tags in imported files, or from track titles that carry a catalogue number (for example “Cello Suite No. 1 in G Major, BWV 1007: I. Prélude”).</p>
    {/if}
  {/if}
</section>

{#if menu && menu.action.kind !== "composer" && !menu.pending && menu.action.tracks().length}
  {@const action = menu.action}
  {@const tracks = action.tracks()}
  {@const queue = onQueueRecordings}
  {@const actions = trackActions}
  <TrackMenu group track={groupTrack(action, tracks)} anchor={menu.anchor} onClose={() => { if (!menu?.pending) menu = null; }}
    onPlay={() => void play(tracks)}
    onNext={queue ? () => void queueAction(tracks, "next") : undefined}
    onQueue={queue ? () => void queueAction(tracks, "append") : undefined}
    onPlaylist={actions.onAddSelectedToPlaylist ? () => actions.onAddSelectedToPlaylist?.(tracks) : undefined}
    onFavorite={actions.onFavorite ? () => { for (const item of tracks) if (!item.favorite) void actions.onFavorite?.(item); } : undefined}
    onDownload={onDownloadTracks ? () => onDownloadTracks(tracks) : undefined}
    onAddNote={action.note ? () => openNoteEditor({ target: action.note! }) : undefined} />
{:else if menu}
  {@const action = menu.action}
  {@const tracks = action.tracks()}
  <ActionMenu label={`Actions for ${action.title}`} title={action.title} anchor={menu.anchor} onClose={() => menu = null}>
    {#if menu.pending}
      {@const pending = menu.pending}
      <p>Queue {count(pending.tracks.length, "track")} from {action.title}?</p>
      <button type="button" onclick={() => void queueAction(pending.tracks, pending.mode, true)}>Confirm queue</button>
      <button type="button" onclick={() => { if (menu) menu = { ...menu, pending: undefined }; }}>Back</button>
    {:else}
    {#if onQueueRecordings && tracks.length}
      {#if action.kind === "recording"}<button type="button" onclick={() => void queueAction(tracks, "next")}>Play next · {count(tracks.length, "track")}</button>{/if}
      <button type="button" onclick={() => void queueAction(tracks, "append")}>{action.kind === "recording" ? "Add to queue" : "Queue all"} · {count(tracks.length, "track")}</button>
    {/if}
    {#if action.composer && onOpenComposerArtist}
      {@const entry = action.composer}
      {#if entry.name}
        <button type="button" onclick={() => { menu = null; void onOpenComposerArtist?.(entry.name, "musicbrainz", { musicbrainz: entry.musicbrainzId }); }}>{entry.musicbrainzId ? "MusicBrainz artist" : "Review composer link"}</button>
        <button type="button" onclick={() => { menu = null; void onOpenComposerArtist?.(entry.name, "spotify", { spotify: entry.spotifyId }); }}>Spotify artist</button>
      {/if}
    {/if}
    {/if}
  </ActionMenu>
{/if}

<style>
  /* Hero links first, ⋯ last and pushed to the trailing edge, so a wrapped row never leaves it floating at the start. */
  .composer-more { margin-inline-start: auto; display: inline-flex; }
  .library-composers :global(.entity-header .artist-actions) { gap: .3rem; }
  .classical-action-row { display: flex; align-items: start; gap: .35rem; min-width: 0; }
  .classical-action-row > :first-child { flex: 1; min-width: 0; }
  .note-marker{color:var(--warning);font-size:.8rem}
  .library-composers{display:flex;flex-direction:column;gap:1rem;min-width:0}
  .library-composers p{margin:0}
  .library-composers h3{margin:0;font-size:1rem}
  /* One row like the Artists/Albums controls: the filter shrinks before the
     selects and the sort-direction button wrap. */
  .controls{display:flex;flex-wrap:wrap;align-items:center;gap:.5rem}
  .controls :global(.list-filter){flex:1 1 9rem;min-width:8rem;max-width:18rem}
  .controls select,.controls button{flex:none;white-space:nowrap}
  /* Entity cards mirror LibraryBrowser's Artists/Albums grid and list. */
  .entity-grid{display:grid;grid-template-columns:repeat(auto-fill,minmax(min(var(--grid-card-min,155px),100%),1fr));gap:1rem}
  .entity-list{display:flex;flex-direction:column;gap:.4rem}
  /* Same row metrics as the Artists list in LibraryBrowser.svelte. */
  .monogram{display:grid;place-items:center;width:100%;height:100%;background:color-mix(in srgb,var(--accent) 16%,var(--raised));color:var(--accent);font-weight:700;font-size:2rem;letter-spacing:.02em}
  .entity-list .monogram{font-size:.85rem}
  .composer-counts,.work-details{color:var(--muted)}
  .work-details{display:flex;flex-wrap:wrap;align-items:baseline;gap:.3rem .6rem}
  .composer-link{padding:0;border:0;background:transparent;color:var(--text);font:inherit;font-weight:600;text-decoration:underline;text-underline-offset:2px;cursor:pointer}
  .work-movements{display:flex;flex-wrap:wrap;gap:.15rem .9rem;margin:.35rem 0 0;padding:0;list-style:none;color:var(--muted);font-size:.8rem}
  .work-list,.recording-list{display:flex;flex-direction:column;list-style:none;margin:0;padding:0;min-width:0}
  .work-list>li,.recording-list>li{border-bottom:1px solid var(--line)}
  .work-row{display:flex;flex-wrap:wrap;align-items:baseline;gap:.2rem .75rem;width:100%;padding:.5rem .4rem;border:0;border-radius:0;background:transparent;color:inherit;text-align:left;white-space:normal}
  .work-row:hover,.recording-row:hover{background:color-mix(in srgb,var(--raised) 72%,transparent)}
  .work-row strong{flex:1 1 16rem;min-width:0;overflow-wrap:anywhere;font-size:13px}
  .work-meta,.work-row small,.recording-meta{color:var(--muted);font-size:12px}
  .recording-row{display:flex;align-items:flex-start;gap:.6rem;padding:.3rem .25rem;min-width:0}
  .recording-row details{flex:1;min-width:0}
  .recording-row summary{display:flex;align-items:center;gap:.6rem;min-height:36px;cursor:pointer;list-style:none;min-width:0}
  .recording-row summary::-webkit-details-marker{display:none}
  .recording-row summary strong{flex:0 1 auto;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;font-size:13px}
  .recording-meta{flex:1 1 0;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
  .icon-action{display:grid;place-items:center;flex:none;width:36px;height:36px;padding:0;border:1px solid var(--line);border-radius:50%;background:transparent;color:var(--accent);font-size:15px;cursor:pointer}
  .icon-action:hover{border-color:var(--accent)}
  .recording-badge{flex:none;margin-inline-start:.4rem;padding:0 .45rem;border:1px solid var(--line);border-radius:var(--preset-corner, 999px);color:var(--muted);font-size:11px;white-space:nowrap}
  .recording-badge.complete{border-color:color-mix(in srgb,var(--accent) 60%,transparent);color:var(--accent)}
</style>
