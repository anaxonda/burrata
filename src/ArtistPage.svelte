<script module lang="ts">
  import type { LiveArtist, LiveConcertsState, LiveShow } from "./lib/live-concerts";
  /** Whether Relisten lists a MusicBrainz artist, asked once per run. */
  const relistenArtists = new Map<string, Promise<LiveArtist | null>>();
  /** The concert list a concert was opened from, so Back finds the tab and its filters again. */
  let leftForConcert: { mbid: string; state?: LiveConcertsState } | null = null;
</script>

<script lang="ts">
  import { ZIP_LABEL } from "./lib/track-actions";
  import { webDevice } from "./lib/web-device.svelte";
  import { getScrollTop, onPageScroll, setScrollTop } from "./lib/page-scroll";
  import { releaseYear } from "./lib/release-year";
  import { gridCardPrefs } from "./lib/grid-card-prefs.svelte";
  import Notice from "./Notice.svelte";
  import MenuIcon from "./MenuIcon.svelte";
  import ListCount from "./ListCount.svelte";
import { compareTrackText } from "./lib/track-sort";
  import { isPhone, isSmallPhone } from "./lib/phone.svelte";
  import CollectionActions from "./CollectionActions.svelte";
  import { autoPage, roundRobinPages, scrollPage, type PageSource } from "./lib/auto-page";
  import { createOwnershipVisibility } from "./lib/ownership-visibility.svelte";
  import { releaseRecordingIdentities } from "./lib/local-ownership";
  import { albumOwnershipCounts } from "./lib/album-ownership.svelte";
  import ListGridToggle from "./ListGridToggle.svelte";
  import { readDiscographyLayout, saveDiscographyLayout, type DiscographyLayout } from "./lib/discography-layout";
  import CompactAlbumCard from "./CompactAlbumCard.svelte";
  import { biographyLinkAction, biographySegments, type BiographyArtistLink, type BiographyEntities, type BiographySegment } from "./lib/artist-biography";
  import { biographyArticleUrl, biographyResolutionId, hasUnresolvedDiscogsRefs, mergeBiographyEntities, resolveBiographyEntities } from "./lib/artist-biography-entities";
  import { groupRelationships, overviewRelationships, providerStatusChips, relationshipProviderName } from "./lib/artist-relationships";
  import { call } from "./lib/api";
  import { albumRefId, albumSaved, unsaveAlbum } from "./lib/saved-albums";
  import LibrarySourcePicker from "./LibrarySourcePicker.svelte";
  import ListHeader from "./ListHeader.svelte";
  import { heroRow } from "./lib/hero-row";
  import { matchesListFilter } from "./lib/list-filter";
  import { defaultState, durationRange, type ListFilterSpec, type ListFilterState } from "./lib/list-filters";
  import { releaseArguments } from "./lib/release-window";
  import { fromLegacy, toLegacy, trackListSpec, trackSortChoices, type LegacyFilterVars } from "./lib/list-filter-bridge";
  import { libraryOriginLabel, normalizeLibraryTrackProviderFilter } from "./lib/library";
  import NoteCard from "./NoteCard.svelte";
  import { openNoteEditor } from "./lib/note-editor";
  import AlbumNoteBadge from "./AlbumNoteBadge.svelte";
  import { NOTES_CHANGED_EVENT, noteFor, notedTrackIds } from "./lib/notes";
  import SaveArtistButton from "./SaveArtistButton.svelte";
  import { pageOptionsAvailable, requestPageOptions } from "./lib/page-options";
  const hasPageOptions = pageOptionsAvailable();
  import type { NameFallbackResult } from "./lib/artist-name-fallback";
  import { completeLibraryAlbumTrackCount } from "./lib/library";
  import { IncompleteAlbumTracklistError } from "./lib/catalog-tracklist";
  import { artistPlaceLinks } from "./lib/place-links";
  import type { ArtistPlacesEntry } from "./lib/artist-places";
  import { verifiedLiveArtist } from "./lib/live-concerts";
  import { territoryLabel } from "./lib/territory-label";
  let topDownloadAvailability = $state<"all"|"downloaded"|"not-downloaded">("all");
  let releaseDownloadAvailability = $state<"all"|"downloaded"|"not-downloaded">("all");
  import { allTrackSortFieldsAvailable, trackSortAvailability, trackSortAvailabilityForSources, trackSortOptionLabel, trackSortOptionLabelForSources } from "./lib/track-sort-availability";
  import type { Track } from "./lib/types";
  import TrackList from "./TrackList.svelte";
  import ArtistHistory from "./ArtistHistory.svelte";
  import ArtworkImage from "./ArtworkImage.svelte";
  import ArtistBanner from "./ArtistBanner.svelte";
  import MusicBrainzWorks from "./MusicBrainzWorks.svelte";
  import { loadClassicalLibrary } from "./lib/classical-library";
  import { canonicalMusicBrainzId } from "./lib/composed-works";
  import { safeArtworkUrls } from "./lib/artwork-url";
  import { editionDiscoveryControl } from "./lib/edition-discovery";
  import { currentAlbumIndex, albumPlaybackProviderRank, attachEditionFallbacks, fillAlbumTrackDurations, hasAlbumTrackDuration, matchingAlbumTrackIndex } from "./lib/album-playback-edition";
  import { linkedAlbumEditionProofs, sharedAlbumArtwork, splitAlbumEdition } from "./lib/shared-discography";
  import { artistDisplayName, DISPLAY_LINKED_ARTIST_CREDIT } from "./lib/artist-display-name";
  import ProviderLogo from "./ProviderLogo.svelte";
  import { closeOnChoice, dismissDetails } from "./lib/dismiss";

  import { musicBrainzCover, trackArtworkSources } from "./lib/catalog-artwork";
  import { artistCatalogKey, artistCatalogUrl, linkedCatalogArtist, visibleArtistCrosswalk } from "./lib/artist-catalog";
  import { groupCatalogItems, releaseCatalogIdentity } from "./lib/catalog-identity";
  import { compareArtistNames } from "./lib/matching-text";
  import { filterConflictingReleaseEditionPairs, possibleReleaseEdition, releaseEditionBucket, releaseEditionCandidatePairs, releaseEditionProof } from "./lib/release-edition-proof";
  import { isTrackDownloaded, filterTracks, sortTracks, type SortDirection, type TrackSortField } from "./lib/track-sort";
  import type {
    ArtistPageProps, ArtistProvider, ArtistRef, ArtistSearchResult, ArtistSearchPage, ArtistProfile, ArtistReleaseRef,
    ArtistReleasePage, ArtistTrackPage, ArtistCollaborationPage, ArtistSourceCoverage, MetadataReview,
    ArtistLocalAssetsPageRequest, ArtistLocalAssetsPage, MetadataFieldKey,
  } from "./lib/artist-types";
  import ArtistIdentityChip from "./ArtistIdentityChip.svelte";
  import { artistCorroborationSeed, corroborationMatchesRoute, evidenceTooltip, identityProviders, type ArtistCorroboration, type ArtistOverrideDecision, type ArtistOverrides } from "./lib/artist-corroboration";
  import { applyArtistSources, artistSourceLabel, artistSourceName, readArtistSourceChoice, saveArtistSourceChoice, selectBiography, selectImage, wikipediaUrl } from "./lib/artist-sources";
  import { onMount, onDestroy, setContext, tick, untrack, type Snippet } from "svelte";
  import { providerNavigationSnapshots } from "./lib/provider-navigation-snapshots";

  let {
    activeTrack,
    artistName = null,
    mobilePrelude, mobileBack, findNameOnlyArtist, onUpgradeArtist,
    initialArtistRef = null,
    bandcampTrackOrigin = null,
    onRetrySpotifyArtist,
    corroborateArtist,
    artistLinkingRevision,
    loadArtistOverrides,
    setArtistOverride,
    linkedArtistRefs = [], guestCatalogProviders, guestDiscogsInApp = false,
    artistProviderOnly = false,
    initialSection = "overview",
    scrollRestore,
    restoringNavigationSnapshot = false,
    onSectionChange,
    onArtistSelected,
    showSearchResultsButton = true,
    onScroll,
    localTracks,
    libraryServers = { jellyfin: false, subsonic: false },
    onLoadLocalAssetsPage, onPlayLocalView, hostFeatures = true,
    searchArtists,
    getArtistProfile, prepareArtistProfileTopTracks,
    onCancelBandcampReads,
    bandcampPlaybackEnabled = true,
    getArtistTopTracks,
    onOpenArtistProvider, onOpenDiscogsRelease, canOpenAlbumPage, onOpenAlbumPage,
    onShowMergedArtist,
    onOpenConcerts, onExploreArtistPlace,
    getArtistReleases,
    enrichReleaseIdentity,
    groupUnspecifiedReleaseTypes = true,
    artistBiographySourceOrder = undefined, artistImageSourceOrder = undefined,
    getReleaseEditions,
    getReleaseTracks,
    getArtistTracks,
    onSearchCatalogByName,
    getArtistCollaborations,
    resolveRecordingMetadata,
    onApplyMetadata,
    onPlayTrack,
    onTrackContext,
    onQueueTracks,
    onDownloadTrack,
    onFavoriteTrack,
    onDownloadAlbum,
    onSearchAlbumSoulseek,
    onSearchAlbumYouTube,
    soulseekSearchAvailable = false,
    onSaveAlbumToLibrary,
    onAddAlbumToPlaylist,
    onBrowseArtistProvider,
    artistSearchProviders = [{id:"spotify",name:"Spotify"},{id:"musicbrainz",name:"MusicBrainz"}],
    onAddTrackToPlaylist,
    onAddSelectedToPlaylist,
    onArtistNavigate,
    onTrackAlbum,
    playingTrack = null,
    bufferingTrack = null,
    playingTrackId = "",
    bufferingTrackId = "",
    paused = false, showProviderCounts = true, albumPlaybackSourceOrder = [],
  }: ArtistPageProps & { mobilePrelude?: Snippet; mobileBack?: Snippet; hostFeatures?: boolean; findNameOnlyArtist?: (name: string, songTitle: string | null | undefined, signal: AbortSignal) => Promise<NameFallbackResult>; onUpgradeArtist?: (result: Extract<NameFallbackResult, { status: "resolved" }>) => void; artistBiographySourceOrder?: readonly string[]; artistImageSourceOrder?: readonly string[]; showSearchResultsButton?: boolean; albumPlaybackSourceOrder?: readonly string[]; onDownloadAlbum?: (tracks: Track[], release: ArtistReleaseRef) => unknown | Promise<unknown>; onSearchAlbumYouTube?: (release: ArtistReleaseRef) => void; onSearchAlbumSoulseek?: (release: ArtistReleaseRef) => unknown | Promise<unknown>; soulseekSearchAvailable?: boolean; onAddAlbumToPlaylist?: (tracks: Track[], title: string) => void | Promise<void>; onSaveAlbumToLibrary?: (tracks: Track[], release: ArtistReleaseRef) => Promise<void>; onBrowseArtistProvider?: (name: string, provider: string) => void | Promise<void>; artistSearchProviders?: readonly { id: string; name: string; enabled?: boolean }[]; onTrackAlbum?: (track: Track) => void | Promise<void> } = $props();

  let query = $state("");
  let results = $state<ArtistSearchResult[]>([]);
  let searchWarnings = $state<string[]>([]);
  let searchTerm = $state("");
  let searchMoreQuery = $state("");
  let searchPage = $state(0);
  let searchHasMore = $state(false);
  let selectedArtist = $state<ArtistSearchResult | null>(null);
  let requestedArtistRef = $state<ArtistRef | null>(null);
  const requestedArtistKey = $derived(requestedArtistRef ? artistCatalogKey(requestedArtistRef) : null);
  let profile = $state<ArtistProfile | null>(null);
  // Per-artist source choices (remembered by canonical artist key) override the global order.
  let sourceChoiceVersion = $state(0);
  const sourceKey = $derived(selectedArtist ? artistCatalogKey(selectedArtist.artist) : "");
  const biographyChoice = $derived.by(() => { sourceChoiceVersion; return sourceKey ? readArtistSourceChoice(sourceKey, "biography") : null; });
  const imageChoice = $derived.by(() => { sourceChoiceVersion; return sourceKey ? readArtistSourceChoice(sourceKey, "image") : null; });
  const shownProfile = $derived(applyArtistSources(profile, { biographyOrder: artistBiographySourceOrder, imageOrder: artistImageSourceOrder, biographyChoice, imageChoice }));
  const phone = $derived(isPhone());
  const bioText = $derived(shownProfile?.biography);
  let bioElement = $state<HTMLParagraphElement>();
  let bioExpanded = $state(false);
  let bioClipped = $state(false);

  $effect(() => {
    sourceKey;
    bioText;
    phone;
    bioExpanded = false;
  });

  $effect(() => {
    const element = bioElement;
    if (!element || bioExpanded) return;
    // Recheck even when a new source fills the same four lines.
    bioText;
    const measure = () => { bioClipped = element.scrollHeight > element.clientHeight; };
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  });

  const biographyChoices = $derived(selectBiography(profile, artistBiographySourceOrder, biographyChoice));
  const imageChoices = $derived(selectImage(profile, artistImageSourceOrder, imageChoice));
  const wikipediaPage = $derived(wikipediaUrl(profile));
  function chooseSource(kind: "biography" | "image", source: string) {
    if (sourceKey) { saveArtistSourceChoice(sourceKey, kind, source); sourceChoiceVersion++; }
  }
  // Names for Discogs biography references resolved in the background after the profile renders.
  const biographyResolution = $derived(biographyResolutionId(shownProfile));
  let resolvedBiography = $state<{id: string; names: BiographyEntities} | null>(null);
  $effect(() => {
    if (!hostFeatures) return;
    const id = biographyResolution;
    if (!id) return;
    let current = true;
    let retry: ReturnType<typeof setTimeout> | undefined;
    const attempt = (again: boolean) => void resolveBiographyEntities(id, discogsArtistId => call<BiographyEntities>("resolve_artist_biography_entities", {discogsArtistId}), () => current)
      .then(names => {
        if (names && current) resolvedBiography = {id, names};
        // One quiet second try when names are still missing (a transient provider miss).
        const text = untrack(() => shownProfile?.biography ?? "");
        if (again && current && hasUnresolvedDiscogsRefs(text, mergeBiographyEntities(untrack(() => shownProfile?.biographyEntities), names))) retry = setTimeout(() => attempt(false), 5000);
      });
    attempt(true);
    return () => {current = false; if (retry) clearTimeout(retry);};
  });
  // Artists a Wikipedia biography names, linked after the text is shown.
  const biographyArticle = $derived(biographyArticleUrl(shownProfile));
  let articleLinks = $state<{url: string; links: BiographyArtistLink[]} | null>(null);
  $effect(() => {
    if (!hostFeatures) return;
    const url = biographyArticle;
    if (!url) return;
    const text = untrack(() => shownProfile!.biography!);
    let current = true;
    void call<BiographyArtistLink[]>("resolve_artist_biography_links", {wikipediaUrl: url, text})
      .then(links => {if (current && Array.isArray(links)) articleLinks = {url, links};}).catch(() => {});
    return () => {current = false;};
  });
  let primaryReleaseUnavailable = $state(false);
  let profileTrackMatchFailed = $state(false);
  let lastfmRetryGeneration = $state<number>();
  function displayLinkedCredit(name: string, artist?: ArtistRef | null): string {
    if (!selectedArtist) return name;
    const { name: alias, original } = artistDisplayName({ ...selectedArtist, sortName: undefined }, profile?.aliases, navigator.language);
    if (name !== original) return name;
    if (artist && ![selectedArtist.artist, ...supplementalArtists].some(linked =>
      linked.provider === artist.provider && linked.id === artist.id)) return name;
    return alias;
  }
  setContext(DISPLAY_LINKED_ARTIST_CREDIT, displayLinkedCredit);
  const bandcampLabel = $derived(selectedArtist?.artist.provider === "bandcamp" && selectedArtist.artistType === "Label");
  type TopProvider = "youtube-music" | "spotify" | "lastfm";
  let topChoice = $state<TopProvider | null>(null);
  /** Only loaded songs are known; a filter shows how many of those match. */
  const sourceTrackCount = (shown: number, loaded: number) => shown === loaded ? `${loaded} ${loaded === 1 ? "track" : "tracks"}` : `${shown} of ${loaded} loaded tracks`;
  type TopPage = { items: Track[]; nextCursor: string | null; loading: boolean; error: string; automaticStarted: boolean };
  const topProviderOrder: TopProvider[] = ["youtube-music", "spotify", "lastfm"];
  let topPages = $state<Partial<Record<string, TopPage>>>({});
  let topGeneration = 0;

  const profileTopProvider = $derived<TopProvider>(selectedArtist?.artist.provider === "youtube-music" || selectedArtist?.artist.provider === "spotify" ? selectedArtist.artist.provider : "lastfm");
  const orderedTopProviders = $derived<TopProvider[]>(
    profileTopProvider === "spotify" || profileTopProvider === "youtube-music"
      ? [profileTopProvider, ...topProviderOrder.filter(provider => provider !== profileTopProvider)]
      : topProviderOrder,
  );
  const topRefs = $derived.by(() => {
    const refs = selectedArtist ? [selectedArtist.artist, ...supplementalArtists] : [];
    const shelves = new Map<TopProvider, ArtistRef>();
    for (const provider of orderedTopProviders) {
      if (provider === "lastfm" && profileTopProvider === "lastfm") continue;
      if (provider !== "lastfm" && !getArtistTopTracks) continue;
      const ref = refs.find(ref => ref.provider === (provider === "lastfm" ? "musicbrainz" : provider));
      if (ref) shelves.set(provider, ref);
    }
    return shelves;
  });
  const topOptions = $derived(orderedTopProviders.filter(provider => topRefs.has(provider) || provider === profileTopProvider));
  function savedTopPage(provider: TopProvider) {
    const ref = topRefs.get(provider);
    return ref ? topPages[artistCatalogKey(ref)] : undefined;
  }
  function profileTopTracks(provider: TopProvider) {
    return provider === profileTopProvider ? profile?.topTracks ?? [] : [];
  }
  const topProvider = $derived(topChoice && topOptions.includes(topChoice) ? topChoice : topOptions.find(provider => {
    const page = savedTopPage(provider);
    return Boolean(page?.items.length || (page?.nextCursor && !page.error) || profileTopTracks(provider).length
      || (topRefs.has(provider) && (!page || page.loading)));
  }) ?? topOptions[0] ?? "lastfm");
  const defaultTopProvider = $derived(topOptions[0]);
  const activeTopRef = $derived(topRefs.get(topProvider));
  const activeTopPage = $derived(savedTopPage(topProvider));
  const failedDefaultTopRef = $derived(!topChoice && defaultTopProvider && topProvider !== defaultTopProvider
    && savedTopPage(defaultTopProvider)?.error ? topRefs.get(defaultTopProvider) : undefined);
  const topTracks = $derived(activeTopPage?.items.length ? activeTopPage.items : profileTopTracks(topProvider));
  const autoTopPagePending = $derived(topProvider === "youtube-music" && Boolean(activeTopPage?.nextCursor && !activeTopPage.automaticStarted));

  function resetTopTracks() {
    topGeneration++;
    topPages = {};
    topChoice = null;
  }

  async function loadTopPage(ref: ArtistRef, cursor: string | null = null, automatic = false) {
    const key = artistCatalogKey(ref), generation = topGeneration;
    const previous = topPages[key];
    if (previous?.loading) return;
    const catalogShelf = ref.provider === "youtube-music" || ref.provider === "spotify";
    if (catalogShelf && !getArtistTopTracks) return;
    const current = () => !navigationDestroyed && generation === topGeneration;
    const items = previous?.items ?? [];
    const automaticStarted = automatic || previous?.automaticStarted || false;
    topPages = { ...topPages, [key]: { items, nextCursor: cursor, loading: true, error: "", automaticStarted } };
    try {
      const page = catalogShelf
        ? await getArtistTopTracks!(ref, cursor)
        : { items: (await getArtistProfile(ref)).topTracks, nextCursor: null };
      if (!current()) return;
      const seen = new Set(items.map(track => track.providerId || track.id));
      const additions = page.items.filter(track => {
        const identity = track.providerId || track.id;
        if (seen.has(identity)) return false;
        seen.add(identity);
        return true;
      });
      topPages = { ...topPages, [key]: {
        items: [...items, ...additions], nextCursor: page.nextCursor && page.nextCursor !== cursor ? page.nextCursor : null,
        loading: false, error: "", automaticStarted,
      } };
    } catch (cause) {
      if (!current()) return;
      const error = message(cause);
      const expired = ref.provider === "youtube-music" && cursor && error.includes("YouTube Music top tracks page expired");
      topPages = { ...topPages, [key]: {
        items, nextCursor: expired ? null : cursor, loading: false,
        error: expired ? "This top tracks page expired. Retry to refresh it." : error,
        automaticStarted: expired ? false : automaticStarted,
      } };
    }
  }

  $effect(() => {
    if (section !== "overview" || !activeTopRef || (!profile && topProvider !== "youtube-music")) return;
    const ref = activeTopRef, page = activeTopPage;
    if (!page) untrack(() => void loadTopPage(ref));
    else if (autoTopPagePending && !page.loading) untrack(() => void loadTopPage(ref, page.nextCursor, true));
  });
  const providerLabels: Record<string, string> = { musicbrainz: "MusicBrainz", discogs: "Discogs", monochrome: "Monochrome", lastfm: "Last.fm", spotify: "Spotify", "youtube-music": "YouTube Music", bandcamp: "Bandcamp" };
  const providerLabel = (value: string) => providerLabels[value] ?? value;
  const sourceTags = $derived.by(() => {
    const grouped = new Map<string, {name:string;provider:string;kinds:string[]}>();
    for (const tag of profile?.sourceTags ?? []) {
      const key = `${tag.provider}:${tag.name.normalize("NFKC").trim().toLowerCase()}`;
      const existing = grouped.get(key);
      if (existing) { if (!existing.kinds.includes(tag.kind)) existing.kinds.push(tag.kind); }
      else grouped.set(key, {name:tag.name,provider:tag.provider,kinds:[tag.kind]});
    }
    return [...grouped.values()];
  });
  const coverageLabel = (value: string) => value.replaceAll("_", " ");
  let releases = $state<ArtistReleasePage | null>(null);
  let linkedReleasePages = $state<Record<string, ArtistReleasePage>>({});
  let linkedReleaseErrors = $state<Record<string, string>>({});
  let linkedReleaseLoading = $state<Record<string, boolean>>({});
  let releaseIdentityLinks = $state<Record<string, string[]>>({});
  const checkedReleaseIdentities = new Set<string>();
  let releaseIdentityRequest: AbortController | undefined;
  let releaseIdentityRevision = $state(0);
  let tracks = $state<ArtistTrackPage | null>(null);
  let catalogTrackQuery = $state("");
  let collaborations = $state<ArtistCollaborationPage | null>(null);
  let collaborationQuery = $state("");
  $effect(() => { sourceKey; collaborationQuery = ""; });
  const relationshipGroups = $derived(groupRelationships(collaborations?.items ?? []));
  const visibleRelationshipGroups = $derived.by(() => {
    if (!collaborationQuery.trim()) return relationshipGroups;
    return relationshipGroups.flatMap(group => {
      const entries = group.entries.filter(entry => matchesListFilter(
        collaborationQuery, group.label, entry.name, entry.dates, ...entry.attributes,
        ...entry.sources.map(source => relationshipProviderName(source.provider)),
      ));
      return entries.length ? [{ ...group, entries }] : [];
    });
  });
  const relationshipChips = $derived(providerStatusChips(collaborations?.sourceCoverage ?? []));
  let section = $state<"overview" | "releases" | "tracks" | "collaborations" | "local" | "history" | "concerts">("overview");
  let busy = $state(false);
  let error = $state("");
  let review = $state<MetadataReview | null>(null);
  let selectedFields = $state<MetadataFieldKey[]>([]);
  let requestGeneration = 0;
  let pagingGeneration = $state(0);
  let initialTrackRead: {
    artistKey: string;
    query: string;
    promise: Promise<ArtistTrackPage>;
  } | undefined;
  let discographyLayout = $state<DiscographyLayout>(readDiscographyLayout());
  function setDiscographyLayout(layout: DiscographyLayout) {
    discographyLayout = layout;
    saveDiscographyLayout(layout);
  }
  let releaseFilter = $state<"Albums" | "Singles & EPs" | "Live" | "Compilations" | "Appears on" | "All">("Albums");
  let releaseQuery = $state("");
  let releaseProvider = $state("All sources");
  const sharedDiscography = $derived(releaseProvider === "All sources");
  let releaseSort = $state<"newest" | "oldest" | "title">("newest");
  let loadingReleaseOrder = $state(false);
  let trackQuery = $state("");
  let trackSort = $state<TrackSortField>("sourceOrder");
  let trackSortDirection = $state<SortDirection>("asc");
  let trackMinDuration = $state("");
  let trackMaxDuration = $state("");
  let trackReleaseFrom = $state(""), trackReleaseTo = $state("");
  let releaseTrackQuery = $state("");
  let releaseTrackSort = $state<TrackSortField>("sourceOrder");
  let releaseTrackSortDirection = $state<SortDirection>("asc");
  let releaseTrackMinDuration = $state("");
  let releaseTrackMaxDuration = $state("");
  let releaseTrackReleaseFrom = $state(""), releaseTrackReleaseTo = $state("");
  let trackAvailability = $state<"all" | "on-device" | "not-on-device">("all");
  let topTrackQuery = $state("");
  let topTrackSort = $state<TrackSortField>("sourceOrder");
  let topTrackDirection = $state<SortDirection>("asc");
  let topTrackMinDuration = $state("");
  let topTrackMaxDuration = $state("");
  let localArtistTracks = $state<Track[]>([]);
  let localArtistTotal = $state(0);
  let localArtistSortAvailability = $state<Partial<Record<TrackSortField, boolean>> | null>(null);
  let localArtistQuery = $state("");
  let localArtistSort = $state<TrackSortField>("sourceOrder");
  let localArtistDirection = $state<SortDirection>("asc");
  let localArtistMinDuration = $state("");
  let localArtistMaxDuration = $state("");
  let localArtistReleaseFrom = $state(""), localArtistReleaseTo = $state("");
  let localArtistAvailability = $state<"all" | "on-device" | "not-on-device">("all");
  let localArtistSource = $state("all");
  let localArtistLoading = $state(false);
  let localArtistError = $state("");
  let localMatchNoticeDismissed = $state(false);
  let localArtistRequestGeneration = 0;
  let expandedEditionUrl = $state("");
  let editionByGroup = $state<Record<string, string>>({});
  let releaseTrackCache = $state<Record<string, Track[]>>({});
  type CachedEditionPage = ArtistReleasePage & { loadedPages: number };
  let releaseEditionPages = $state<Record<string, CachedEditionPage>>({});
  let loadingReleaseEditions = $state<Record<string, boolean>>({});
  let releaseEditionErrors = $state<Record<string, string>>({});
  let loadingRelease = $state<Record<string, boolean>>({});
  let albumSaveState = $state<Record<string, { status: "saving" | "saved" | "error"; message: string }>>({});
  // Asked when a release's menu opens: what is in the library offers removal there.
  async function readAlbumSaved(release: ArtistReleaseRef) {
    if (!onSaveAlbumToLibrary || albumSaveState[release.sourceUrl] || !webDevice.hostTool("remove_library_entity_save")) return;
    if (await albumSaved(call, albumRefId(release.release.provider, release.release.id)) && !albumSaveState[release.sourceUrl]) albumSaveState = { ...albumSaveState, [release.sourceUrl]: { status: "saved", message: "" } };
  }
  async function removeSavedAlbum(release: ArtistReleaseRef) {
    const url = release.sourceUrl;
    try {
      await unsaveAlbum(call, albumRefId(release.release.provider, release.release.id));
      const next = { ...albumSaveState }; delete next[url]; albumSaveState = next;
    } catch { albumSaveState = { ...albumSaveState, [url]: { status: "error", message: "Could not remove this album from your library." } }; }
  }
  const ownershipVisibility = createOwnershipVisibility();
  const ownership = albumOwnershipCounts(() => section === "releases"
    ? dedupeReleases([...combinedReleaseItems, ...Object.values(releaseEditionPages).flatMap(page => page.items)]).flatMap(release => {
      if (!ownershipVisibility.has(release.sourceUrl) && expandedEditionUrl !== release.sourceUrl) return [];
      const loaded = releaseTrackCache[release.sourceUrl] ?? releaseRecordingIdentities(release);
      return loaded.length ? [{ key: release.sourceUrl, tracks: loaded, total: release.trackCount }] : [];
    }) : [], 150);
  let albumActionState = $state<Record<string, { busy: boolean; message: string }>>({});
  let releaseLoadErrors = $state<Record<string, string>>({});
  type ReleaseTrackLoad = {
    promise: Promise<Track[]>;
    controller: AbortController;
    foreground: number;
    background: boolean;
    settled: boolean;
  };
  const releaseTrackLoads = new Map<string, ReleaseTrackLoad>();
  const probeTrackPublications = new Map<string, Track[]>();
  const releasePageLoads = new Map<string, Promise<ArtistReleasePage>>();
  const releaseEditionLoads = new Map<string, Promise<boolean>>();
  const releaseOrderLoads = new Map<string, Promise<void>>();
  let lastInitialSection = $state<"overview" | "releases" | "tracks" | "collaborations" | "local" | "history">("overview");
  let pageElement = $state<HTMLElement | null>(null);
  let lastScrollRestore: typeof scrollRestore;
  let scrollRestorePending = $state(true);
  let lastInitialArtistKey = $state<string | null>(null);
  let lastInitialArtistName = $state("");

  let artistCorroboration = $state<Partial<Record<ArtistProvider, ArtistCorroboration>>>({});
  let artistOverrides = $state<{ key: string; items: ArtistOverrides } | null>(null);
  let overrideBusy = $state(false);
  let overrideError = $state("");
  /** A failed save from the small phone's menu, which has closed by then. */
  let saveError = $state<{ artist: string; message: string } | null>(null);
  const guestCatalogScope = $derived(guestCatalogProviders ? guestCatalogProviders.join(",") + (guestDiscogsInApp ? ":discogs" : "") : undefined);
  const visibleGuestProvider = (provider: ArtistProvider) => guestCatalogProviders?.includes(provider) ?? true;
  const readableGuestProvider = (provider: ArtistProvider) =>
    visibleGuestProvider(provider) && (guestCatalogProviders === undefined || provider !== "discogs" || guestDiscogsInApp);
  const currentOverrides = $derived(
    hostFeatures && selectedArtist && artistOverrides?.key === artistCatalogKey(selectedArtist.artist)
      ? artistOverrides.items : null,
  );

  $effect(() => {
    const artist = selectedArtist?.artist;
    const load = untrack(() => loadArtistOverrides);
    overrideError = "";
    if (!artist || !load || !hostFeatures) return;
    const key = artistCatalogKey(artist);
    let current = true;
    void load(artist).then(items => {
      if (current) artistOverrides = { key, items: items ?? { links: [], unlinks: [] } };
    }).catch(cause => {
      if (current) overrideError = message(cause);
    });
    return () => { current = false; };
  });

  async function changeArtistOverride(target: ArtistRef, decision: ArtistOverrideDecision) {
    const artist = selectedArtist?.artist;
    if (!hostFeatures || !artist || !setArtistOverride || overrideBusy || !currentOverrides) return;
    const key = artistCatalogKey(artist);
    overrideBusy = true;
    overrideError = "";
    try {
      const items = await setArtistOverride(artist, target, decision);
      if (selectedArtist && artistCatalogKey(selectedArtist.artist) === key) {
        artistOverrides = { key, items };
      }
    } catch (cause) {
      if (selectedArtist && artistCatalogKey(selectedArtist.artist) === key) overrideError = message(cause);
    } finally {
      overrideBusy = false;
    }
  }

  const tierOneArtists = $derived.by(() => {
    if (!selectedArtist || artistProviderOnly || bandcampLabel) return [];
    const primary = selectedArtist.artist;
    if (hostFeatures && loadArtistOverrides && !currentOverrides) return [];
    if (primary.provider === "bandcamp" && !profile) return [];
    const routeRefs = initialArtistRef && artistCatalogKey(initialArtistRef) === requestedArtistKey
      ? linkedArtistRefs
      : [];
    const profileRefs = corroborateArtist || guestCatalogProviders !== undefined ? [] : profile?.links
      .map(linkedCatalogArtist).filter((ref): ref is ArtistRef => ref !== null) ?? [];
    const artists = new Map<string, ArtistRef>();
    const refs = guestCatalogProviders ? visibleArtistCrosswalk(routeRefs, guestCatalogProviders) : [...routeRefs, ...profileRefs];
    for (const ref of refs) {
      if (currentOverrides?.links.some(link => link.provider === ref.provider)
        || currentOverrides?.autoLinks?.some(link => link.artist.provider === ref.provider)
        || currentOverrides?.unlinks.some(unlink => artistCatalogKey(unlink) === artistCatalogKey(ref))) continue;
      if (!visibleGuestProvider(ref.provider) || artistCatalogKey(ref) === artistCatalogKey(primary)) continue;
      if (guestCatalogProviders === undefined && primary.provider === "musicbrainz" && ref.provider === "discogs") continue;
      artists.set(artistCatalogKey(ref), ref);
    }
    return [...artists.values()];
  });
  const missingArtistResolutions = $derived(identityProviders.flatMap(provider => {
    const result = artistCorroboration[provider];
    return result && !currentOverrides?.links.some(artist => artist.provider === provider)
      && !tierOneArtists.some(artist => artist.provider === provider) ? [{ provider, result }] : [];
  }));
  const linkedArtistSources = $derived.by(() => {
    if (artistProviderOnly || bandcampLabel) return [];
    const sources = new Map<ArtistProvider, { artist: ArtistRef; evidence: string }>();
    for (const artist of tierOneArtists) sources.set(artist.provider, { artist, evidence: "X" });
    for (const { artist, evidence } of currentOverrides?.autoLinks ?? []) {
      sources.set(artist.provider, { artist, evidence: evidence.rule });
    }
    for (const [provider, result] of Object.entries(artistCorroboration)) {
      const source = provider as ArtistProvider;
      if (result.status === "linked") sources.set(source, { artist: result.artist, evidence: result.evidence.rule });
      if (result.status === "manuallyLinked") sources.set(source, { artist: result.artist, evidence: "manual" });
      if ((result.status === "contradictionAutoUnlinked" || result.status === "autoLinkRemoved")
        && sources.get(source)?.artist.id === result.artist.id) {
        sources.delete(source);
      }
    }
    for (const artist of currentOverrides?.links ?? []) sources.set(artist.provider, { artist, evidence: "manual" });
    return [...sources.values()].filter(({ artist }) => !currentOverrides?.unlinks.some(unlink =>
      artistCatalogKey(unlink) === artistCatalogKey(artist)));
  });
  const supplementalArtists = $derived(linkedArtistSources.map(({ artist }) => artist).filter(artist => readableGuestProvider(artist.provider)));
  const worksArtistMbid = $derived(canonicalMusicBrainzId(selectedArtist?.artist.provider === "musicbrainz"
    ? selectedArtist.artist.id : supplementalArtists.find(ref => ref.provider === "musicbrainz")?.id));

  // Once any Spotify link has resolved on this page the failure note must disappear immediately.
  const spotifyLinkResolved = $derived(selectedArtist?.artist.provider === "spotify"
    || linkedArtistRefs.some(ref => ref.provider === "spotify")
    || supplementalArtists.some(artist => artist.provider === "spotify")
    || Boolean(profile?.links.some(link => link.provider === "spotify")));

  const initialCatalogLoaded = $derived(Boolean(profile?.releases.items.length || releases?.items.some(row =>
    row.release.provider === selectedArtist?.artist.provider)));

  $effect(() => {
    const current = selectedArtist?.artist;
    const currentProfile = profile;
    const lookup = untrack(() => corroborateArtist);
    const overrides = currentOverrides;
    const enabled = new Set(artistSearchProviders.filter(source => source.enabled !== false).map(source => source.id));
    artistLinkingRevision;
    artistCorroboration = {};
    if (loadArtistOverrides && !overrides) return;
    if (!hostFeatures || !lookup || !current || !currentProfile || artistProviderOnly || !corroborationMatchesRoute(currentProfile, current)) return;
    if (!initialCatalogLoaded && !currentProfile.topTracks.length && !currentProfile.links.length) return;

    const request = new AbortController();
    const timers = new Set<ReturnType<typeof setTimeout>>();
    const pending = identityProviders.filter(provider => provider !== current.provider
      && enabled.has(provider) && !overrides?.links.some(artist => artist.provider === provider));
    let active = 0;

    function launch() {
      while (active < 4 && pending.length && !request.signal.aborted) verify(pending.shift()!, true);
    }

    function verify(provider: ArtistProvider, canRetry: boolean) {
      active++;
      const seed = artistCorroborationSeed(currentProfile!);
      const trusted = new Set([current!.provider, ...supplementalArtists.map(artist => artist.provider)]);
      const knownReleases = [...(releases?.items ?? []), ...Object.values(linkedReleasePages).flatMap(page => page.items)]
        .filter(row => row.title.length <= 1024 && row.release.provider !== provider && trusted.has(row.release.provider));
      seed.catalog.releases = [...new Map([...seed.catalog.releases, ...knownReleases.map(row => ({
        title: row.title, year: row.year, trackCount: row.trackCount,
        single: row.primaryType?.toLowerCase() === "single",
      }))].map(row => [JSON.stringify([row.title, row.year]), row])).values()].slice(0, 100);
      void lookup!(seed, provider, request.signal).then(result => {
        if (request.signal.aborted || !result) return;
        const restorePosition = preserveReleasePosition();
        artistCorroboration = { ...artistCorroboration, [provider]: result };
        restorePosition();
      }).catch(() => {
        if (!canRetry || request.signal.aborted) return;
        const timer = setTimeout(() => {
          timers.delete(timer);
          retryQueue.push(provider);
          launchRetries();
        }, 60_000);
        timers.add(timer);
      }).finally(() => {
        active--;
        launch();
        launchRetries();
      });
    }

    const retryQueue: ArtistProvider[] = [];
    function launchRetries() {
      while (active < 4 && retryQueue.length && !request.signal.aborted) verify(retryQueue.shift()!, false);
    }

    const frame = requestAnimationFrame(() => {
      const start = setTimeout(() => {
        timers.delete(start);
        launch();
      }, 0);
      timers.add(start);
    });
    return () => {
      request.abort();
      cancelAnimationFrame(frame);
      for (const timer of timers) clearTimeout(timer);
    };
  });

  function discogsAppearance(item: ArtistReleaseRef, artist: ArtistRef | undefined): boolean {
    if (item.release.provider !== "discogs") return false;
    if (artist && item.credits.some(credit => /^main$/i.test(credit.role)
      && credit.artist?.provider === artist.provider && credit.artist.id === artist.id)) return false;
    return item.credits.some(credit => /^(?:appearance|trackappearance|unofficialrelease|producer)$/i.test(credit.role)
      || /^various(?: artists)?$/i.test(credit.name));
  }

  const agrees = (a: string, b: string | undefined) => {
    const agreement = compareArtistNames(a, b);
    return agreement === "canonical" || agreement === "accent-folded";
  };
  // Bandcamp storefronts credit collaborations as "A & B"; accept the release when the artist is one named party.
  function creditNamesArtist(creditName: string, artistName: string | undefined): boolean {
    if (agrees(creditName, artistName)) return true;
    return creditName.split(/\s+(?:&|\+|x|and|with|feat\.?|ft\.?|featuring)\s+|\s*[,;/]\s*/iu)
      .some(part => agrees(part, artistName));
  }

  const combinedReleaseItems = $derived(dedupeReleases([
    ...(releases?.items ?? []).filter(item => {
      const provider = item.release.provider;
      if (discogsAppearance(item, selectedArtist?.artist.provider === "discogs" ? selectedArtist.artist : supplementalArtists.find(ref => ref.provider === "discogs"))) return false;
      if (!readableGuestProvider(provider)) return false;
      if (provider === selectedArtist?.artist.provider) return true;
      const source = releases?.sourceCoverage.find(coverage => coverage.provider === provider);
      const ref = source?.sourceUrl ? linkedCatalogArtist({ url: source.sourceUrl, label: provider }) : null;
      if (ref && currentOverrides?.unlinks.some(artist => artistCatalogKey(artist) === artistCatalogKey(ref))) return false;
      if (guestCatalogProviders !== undefined) return Boolean(ref && supplementalArtists.some(artist => artistCatalogKey(ref) === artistCatalogKey(artist)));
      if (!corroborateArtist || artistProviderOnly) return true;
      return supplementalArtists.some(artist => artist.provider === provider
        && (!ref || artistCatalogKey(ref) === artistCatalogKey(artist)));
    }),
    ...supplementalArtists.flatMap(artist => {
      const items = linkedReleasePages[artistCatalogKey(artist)]?.items ?? [];
      if (artist.provider !== "bandcamp") return items.filter(item => !discogsAppearance(item, artist));
      if (items.some(item => item.label)) return [];
      return items.filter(item => item.credits.some(credit => creditNamesArtist(credit.name, selectedArtist?.name)));
    }),
  ]));

  function canOpenLinkedArtist(ref: ArtistRef): boolean {
    if (ref.provider !== "bandcamp" || artistCatalogKey(ref) === artistCatalogKey(selectedArtist!.artist)) return true;
    const items = linkedReleasePages[artistCatalogKey(ref)]?.items;
    return Boolean(items?.length && items.every(item => !item.label));
  }
  const providerMenuRows = $derived.by(() => {
    if (!selectedArtist) return [];
    const rows = [selectedArtist.artist, ...linkedArtistSources.map(({ artist }) => artist)].filter(ref => visibleGuestProvider(ref.provider)).map(ref => ({
      ref,
      inApp: !bandcampLabel && Boolean(onOpenArtistProvider) && readableGuestProvider(ref.provider) && canOpenLinkedArtist(ref),
      url: (artistCatalogKey(ref) === artistCatalogKey(selectedArtist!.artist) ? selectedArtist!.sourceUrl : "") || artistCatalogUrl(ref),
    }));
    return [...rows.filter(row => row.inApp), ...rows.filter(row => !row.inApp)];
  });
  const releaseCoverage = $derived.by(() => {
    const coverageByProvider = new Map<string, ArtistSourceCoverage>();
    for (const coverage of releases?.sourceCoverage ?? []) {
      if (guestCatalogProviders === undefined || coverage.provider === selectedArtist?.artist.provider ||
        supplementalArtists.some(artist => artist.provider === coverage.provider)) coverageByProvider.set(coverage.provider, coverage);
    }
    for (const artist of supplementalArtists) {
      const key = artistCatalogKey(artist);
      const page = linkedReleasePages[key];
      const error = linkedReleaseErrors[key];
      const source = page?.sourceCoverage.find(coverage => coverage.provider === artist.provider);
      const coverage = source ?? {
        provider: artist.provider,
        status: page ? "available" : "loading",
        detail: page ? "" : "Loading this linked artist’s releases.",
        sourceUrl: artistCatalogUrl(artist),
      };
      if (error) coverageByProvider.set(artist.provider, { ...coverage, status: page ? "partial" : "unavailable", detail: error });
      else coverageByProvider.set(artist.provider, coverage);
      for (const extra of page?.sourceCoverage ?? []) {
        if (!coverageByProvider.has(extra.provider)) coverageByProvider.set(extra.provider, extra);
      }
    }
    return [...coverageByProvider.values()];
  });
  const releaseProviders = $derived([...new Set([
    ...(selectedArtist ? [selectedArtist.artist.provider] : []),
    ...combinedReleaseItems.map(item => item.release.provider),
    ...supplementalArtists.map(artist => artist.provider),
  ])]);
  // One header line: type, country, years (or the disambiguation / top genres when the source has none).
  /** The one facts line: type · country · born in … · years · description. A place is a plain link into By place. */
  type ArtistFact = { text: string } | { before: string; name: string; entry: ArtistPlacesEntry };
  const factLine = $derived.by((): ArtistFact[] => {
    const artist = selectedArtist;
    if (!artist) return [];
    const places = onExploreArtistPlace && !bandcampLabel ? artistPlaceLinks(artist, profile) : [];
    const home = places.find(place => place.label === "Main association" || place.label === "Reported location");
    const born = places.find(place => place !== home);
    const country = artist.country ? territoryLabel(artist.country) : home?.name ?? "";
    const countryEntry = home && home.name === country ? home.entry : places.length ? artist.country ? { draft: artist.country } : home?.entry : undefined;
    const begin = artist.beginDate?.slice(0, 4);
    const years = begin ? `${begin}–${artist.endDate ? artist.endDate.slice(0, 4) : "present"}` : "";
    const plain = (text?: string | null): ArtistFact | null => text ? { text } : null;
    const type = plain(artist.artistType), bare = /^(person|group)$/i.test(artist.artistType ?? "");
    const birthplace = born && born.name !== country ? { before: `${born.label.toLowerCase()} `, name: born.name, entry: born.entry } : null;
    const parts = [type,
      countryEntry ? { before: "", name: country, entry: countryEntry } : plain(country),
      birthplace, plain(years), plain(artist.artist.provider === "discogs" ? "" : artist.disambiguation)].filter((part): part is ArtistFact => part !== null);
    if (!parts.length) return (profile?.genres ?? []).slice(0, 3).map(text => ({ text }));
    // A phone's one line starts with what tells artists apart; "Person" or "Group" alone says nothing anywhere.
    const said = phone ? parts.filter(part => part !== birthplace && !(bare && part === type)) : parts;
    return said.length === 1 && said[0] === type && bare ? [] : said;
  });

  // "Concerts" is a tab only where Relisten lists this artist by MusicBrainz id: never by a name that looks alike.
  const concertsMbid = $derived(onOpenConcerts && !bandcampLabel ? worksArtistMbid : undefined);
  /** A tab that arrives after the tabs were used goes last, so nothing under a finger moves. */
  let concertsTab = $state.raw<{ mbid: string; last: boolean; artist: LiveArtist } | null>(null);
  let concertsState: LiveConcertsState | undefined;
  const loadConcertList = () => import("./LiveConcerts.svelte");
  let tabsUsedFor: string | undefined;
  $effect(() => {
    const mbid = concertsMbid;
    if (!mbid) return;
    let current = true;
    void relistenHas(mbid).then(artist => {
      if (!current || !artist) return;
      concertsTab = { mbid, last: tabsUsedFor === mbid, artist };
      if (leftForConcert?.mbid !== mbid) return;
      concertsState = leftForConcert.state;
      leftForConcert = null;
      section = "concerts";
    }).catch(() => {});
    return () => { current = false; };
  });
  function relistenHas(mbid: string): Promise<LiveArtist | null> {
    let found = relistenArtists.get(mbid);
    if (!found) {
      found = Promise.resolve(call<{ artists?: LiveArtist[] } | undefined>("search_live_artists", { query: mbid, limit: 5 }))
        .then(result => verifiedLiveArtist(result?.artists ?? [], mbid));
      relistenArtists.set(mbid, found);
      found.catch(() => relistenArtists.delete(mbid));
    }
    return found;
  }
  const sectionTabs = $derived.by(() => {
    const tabs: [string, string][] = [["overview", "Overview"], ["releases", "Discography"], ["tracks", "Tracks"]];
    if (onLoadLocalAssetsPage && !bandcampLabel) tabs.push(["local", "In library"]);
    if (section === "history") tabs.push(["history", "History"]);
    if (concertsTab && concertsTab.mbid === concertsMbid) tabs.splice(concertsTab.last ? tabs.length : 3, 0, ["concerts", "Concerts"]);
    return tabs;
  });
  /** One entry per Wikipedia article or text, however many routes led to it. */
  const biographySources = $derived.by(() => {
    const seen = new Map<string, string>(), options: { source: string }[] = [], stand = new Map<string, string>();
    for (const option of biographyChoices.options) {
      const key = option.url?.replace(/\/+$/, "") || option.text.trim();
      const first = seen.get(key);
      if (first === undefined) { seen.set(key, option.source); options.push(option); }
      stand.set(option.source, first ?? option.source);
    }
    return { options, selected: biographyChoices.selected ? stand.get(biographyChoices.selected.source) : undefined };
  });
  $effect(() => {
    if (section !== "releases") return;
    for (const artist of supplementalArtists) {
      if (sharedDiscography || releaseProvider === artist.provider) {
        untrack(() => { void loadLinkedReleasePage(artist); });
      }
    }
  });

  onMount(() => {
    if (!initialArtistRef && !artistName?.trim()) {
      const initialName = activeTrack?.artist?.trim();
      if (initialName) { query = initialName; void runSearch(true); }
    }
  });

  let navigationRestoreGeneration = 0;
  let navigationDestroyed = false;
  onDestroy(() => { navigationDestroyed=true; navigationRestoreGeneration++; advanceRequestGeneration(); localArtistRequestGeneration++; });
  let openingAlbumPreview: { sourceUrl: string; tracks: Promise<Track[]> } | null = null;
  function nativeNavigationSnapshot() {
    return { controls:{query, section, catalogTrackQuery, releaseFilter, releaseQuery, releaseProvider, releaseSort, discographyLayout, releaseDownloadAvailability, notedOnly, trackQuery, trackSort, trackSortDirection, trackMinDuration, trackMaxDuration, trackReleaseFrom, trackReleaseTo, releaseTrackQuery, releaseTrackSort, releaseTrackSortDirection, releaseTrackMinDuration, releaseTrackMaxDuration, releaseTrackReleaseFrom, releaseTrackReleaseTo, trackAvailability, topTrackQuery, topTrackSort, topTrackDirection, topTrackMinDuration, topTrackMaxDuration, localArtistQuery, localArtistSort, localArtistDirection, localArtistMinDuration, localArtistMaxDuration, localArtistReleaseFrom, localArtistReleaseTo, localArtistAvailability, expandedEditionUrl, editionByGroup:{...editionByGroup}}, selectedArtist, requestedArtistRef, profile, releases, tracks, collaborations, results, searchTerm, searchMoreQuery, searchPage, searchHasMore, searchWarnings,
      localArtistTracks,localArtistTotal,localArtistSortAvailability,releaseTrackCache:{...releaseTrackCache},releaseEditionPages:{...releaseEditionPages},linkedReleasePages:{...linkedReleasePages},releaseIdentityLinks:{...releaseIdentityLinks},
      loadedEditionPageTargets:Object.entries(releaseEditionPages).map(([sourceUrl,page])=>({sourceUrl,loadedPages:page.loadedPages})),
      loadedReleases:releases?.items.length??0,loadedTracks:tracks?.items.length??0,loadedCollaborations:collaborations?.items.length??0,loadedLocal:localArtistTracks.length,loadedSearch:results.length,
      scroll:pageElement?getScrollTop(pageElement):0,needsRefetch:false,
      pendingPreview: openingAlbumPreview?.sourceUrl === expandedEditionUrl ? openingAlbumPreview : null };
  }
  /**
   * Apply Discography filters as if the controls were used. Rejects when a value
   * is not one of the options the page offers, so callers can report failure.
   */
  export async function applyDiscographyOptions(options: { type?: "albums" | "eps" | "singles" | "all"; source?: string; shared?: boolean; sort?: "newest" | "oldest" | "title" }) {
    const types = { albums: "Albums", eps: "Singles & EPs", singles: "Singles & EPs", all: "All" } as const;
    if (options.type !== undefined && !Object.keys(types).includes(options.type)) throw new Error("Unknown release type");
    if (options.sort !== undefined && !["newest", "oldest", "title"].includes(options.sort)) throw new Error("Unknown sort");
    // The Discography section must be open, loaded and settled for the opened artist.
    for (let attempt = 0; attempt < 200 && (section !== "releases" || !selectedArtist || busy); attempt++) {
      await new Promise(resolve => setTimeout(resolve, 50));
    }
    if (section !== "releases" || !selectedArtist) throw new Error("Discography is not open");
    if (options.source !== undefined && options.source !== "all") {
      // Providers can appear while linked sources load; give them a short bounded window.
      for (let attempt = 0; attempt < 40 && !releaseProviders.includes(options.source as (typeof releaseProviders)[number]); attempt++) {
        await new Promise(resolve => setTimeout(resolve, 50));
      }
      if (!releaseProviders.includes(options.source as (typeof releaseProviders)[number])) throw new Error("Unknown discography source");
    }
    if (options.type !== undefined) releaseFilter = types[options.type];
    if (options.sort !== undefined) releaseSort = options.sort;
    if (options.source === "all" || options.shared === true) {
      releaseProvider = "All sources";
      if (artistProviderOnly) void onShowMergedArtist?.();
    } else if (options.source !== undefined) {
      releaseProvider = options.source;
    } else if (options.shared === false && sharedDiscography) {
      releaseProvider = selectedArtist.artist.provider;
    }
    await tick();
    return { type: releaseFilter, source: releaseProvider, shared: sharedDiscography, sort: releaseSort };
  }
  export function captureNavigationSnapshot(key:string):string {
    const snapshot=nativeNavigationSnapshot();
    const editionRows=Object.values(releaseEditionPages).reduce((sum,page)=>sum+page.items.length,0);
    const linkedRows=Object.values(linkedReleasePages).reduce((sum,page)=>sum+page.items.length,0);
    const rows=results.length+(profile?.topTracks.length??0)+(releases?.items.length??0)+(tracks?.items.length??0)+(collaborations?.items.length??0)+localArtistTracks.length+Object.values(releaseTrackCache).reduce((sum,rows)=>sum+rows.length,0)+editionRows+linkedRows;
    const accountScope = guestCatalogProviders === undefined ? "public-catalog" : `public-catalog:${guestCatalogScope}`;
    const stripRows = (value: typeof snapshot) => ({
      ...value, profile: null, releases: null, tracks: null, collaborations: null, results: [],
      localArtistTracks: [], releaseTrackCache: {}, releaseEditionPages: {}, linkedReleasePages: {},
      releaseIdentityLinks: {}, needsRefetch: true, pendingPreview: null,
    });
    providerNavigationSnapshots.put({ kind: "artist-page", key, accountScope, snapshot, rows, stripRows });
    const pending = snapshot.pendingPreview;
    if (pending) {
      const session = webDevice.active;
      const permission = JSON.stringify(webDevice.me?.permissions);
      const settled = (tracks: Track[]) => {
        if (webDevice.active !== session || JSON.stringify(webDevice.me?.permissions) !== permission) return;
        const saved = providerNavigationSnapshots.get<typeof snapshot>("artist-page", key, accountScope);
        if (saved !== snapshot) return; // The snapshot was evicted or stripped.
        providerNavigationSnapshots.put({
          kind: "artist-page", key, accountScope, rows: rows + tracks.length, stripRows,
          snapshot: { ...snapshot, pendingPreview: null,
            releaseTrackCache: { ...snapshot.releaseTrackCache, [pending.sourceUrl]: tracks } },
        });
      };
      void pending.tracks.then(settled, () => settled([]));
    }
    return key;
  }
  export async function restoreNavigationSnapshot(key:string) {
    const saved=providerNavigationSnapshots.get<ReturnType<typeof nativeNavigationSnapshot>>("artist-page",key,guestCatalogProviders === undefined ? "public-catalog" : `public-catalog:${guestCatalogScope}`);
    if(!saved || (saved.selectedArtist && !readableGuestProvider(saved.selectedArtist.artist.provider)))return;
    const restore=++navigationRestoreGeneration;
    advanceRequestGeneration();localArtistRequestGeneration++;localArtistLoading=false;busy=false;resetLinkedReleases();resetTopTracks();
    const isCurrent=()=>!navigationDestroyed&&restore===navigationRestoreGeneration;
    const guarded = async (operation:()=>Promise<unknown>) => {
      const pending=operation();
      const controls=JSON.stringify(nativeNavigationSnapshot().controls),generation=requestGeneration;
      await pending;
      if(!isCurrent()||generation!==requestGeneration||controls!==JSON.stringify(nativeNavigationSnapshot().controls)){navigationRestoreGeneration++;return false;}
      return true;
    };
    const applyControls=()=>{ ({query, section, catalogTrackQuery, releaseFilter, releaseQuery, releaseProvider, releaseSort, discographyLayout, releaseDownloadAvailability, notedOnly, trackQuery, trackSort, trackSortDirection, trackMinDuration, trackMaxDuration, trackReleaseFrom = "", trackReleaseTo = "", releaseTrackQuery, releaseTrackSort, releaseTrackSortDirection, releaseTrackMinDuration, releaseTrackMaxDuration, releaseTrackReleaseFrom = "", releaseTrackReleaseTo = "", trackAvailability, topTrackQuery, topTrackSort, topTrackDirection, topTrackMinDuration, topTrackMaxDuration, localArtistQuery, localArtistSort, localArtistDirection, localArtistMinDuration, localArtistMaxDuration, localArtistReleaseFrom = "", localArtistReleaseTo = "", localArtistAvailability, expandedEditionUrl}=saved.controls);editionByGroup={...saved.controls.editionByGroup}; };
    selectedArtist=saved.selectedArtist;requestedArtistRef=saved.requestedArtistRef ?? saved.selectedArtist?.artist ?? null;applyControls();
    if(saved.needsRefetch){
      if(saved.selectedArtist){
        if(!await guarded(()=>openArtist({ ...saved.selectedArtist!, artist: requestedArtistRef ?? saved.selectedArtist!.artist }, saved.controls.catalogTrackQuery ?? "")))return;applyControls();
        if(saved.controls.section!=="concerts"&&!await guarded(()=>loadSection(saved.controls.section as Exclude<typeof section,"concerts">)))return;
        const deadline=Date.now()+15_000;
        while(isCurrent()&&Date.now()<deadline&&releases?.nextCursor&&(releases.items.length<saved.loadedReleases)){const before=releases.items.length;if(!await guarded(moreReleases))return;if(!isCurrent()||releases.items.length<=before)break;}
        while(isCurrent()&&Date.now()<deadline&&tracks?.nextCursor&&(tracks.items.length<saved.loadedTracks)){const before=tracks.items.length;if(!await guarded(moreTracks))return;if(!isCurrent()||tracks.items.length<=before)break;}
        while(isCurrent()&&Date.now()<deadline&&collaborations?.nextCursor&&(collaborations.items.length<saved.loadedCollaborations)){const before=collaborations.items.length;if(!await guarded(moreCollaborations))return;if(collaborations.items.length<=before)break;}
        if(saved.controls.section==="local"&&onLoadLocalAssetsPage){if(!await guarded(()=>loadLocalArtistPage(false)))return;while(isCurrent()&&Date.now()<deadline&&localArtistTracks.length<Math.min(saved.loadedLocal,localArtistTotal)){const before=localArtistTracks.length;if(!await guarded(()=>loadLocalArtistPage(true)))return;if(localArtistTracks.length<=before)break;}}
        for(const target of saved.loadedEditionPageTargets??[]){
          const groupRef=combinedReleaseItems.find(item=>item.sourceUrl===target.sourceUrl);
          if(!groupRef||!getReleaseEditions)continue;
          let cursor:string|null=null;
          for(let page=0;page<target.loadedPages&&Date.now()<deadline&&isCurrent();page++){
            const before=releaseEditionPages[groupRef.sourceUrl]?.loadedPages??0;
            if(!await guarded(()=>loadReleaseEditions(groupRef,cursor)))return;
            const loaded=releaseEditionPages[groupRef.sourceUrl];
            if(!loaded||loaded.loadedPages<=before)break;
            cursor=loaded.nextCursor??null;
            if(!cursor)break;
          }
        }
        if(!isCurrent())return;applyControls();
        const group=releaseGroups.find(group=>group.key===expandedRelease);
        if(group){if(!await guarded(()=>loadReleaseTracks(selectedEdition(group))))return;}
      } else {if(!await guarded(runSearch))return;const deadline=Date.now()+15_000;while(isCurrent()&&Date.now()<deadline&&searchHasMore&&results.length<saved.loadedSearch){const before=results.length;if(!await guarded(moreSearchResults))return;if(results.length<=before)break;}}
    } else {
      profile=saved.profile;releases=saved.releases;tracks=saved.tracks;collaborations=saved.collaborations;results=saved.results;searchTerm=saved.searchTerm;searchMoreQuery=saved.searchMoreQuery??"";searchPage=saved.searchPage;searchHasMore=saved.searchHasMore;searchWarnings=saved.searchWarnings;
      localArtistTracks=saved.localArtistTracks;localArtistTotal=saved.localArtistTotal;localArtistSortAvailability=saved.localArtistSortAvailability;releaseTrackCache={...saved.releaseTrackCache};releaseEditionPages={...saved.releaseEditionPages};linkedReleasePages={...saved.linkedReleasePages};releaseIdentityLinks={...saved.releaseIdentityLinks};
      for (const key of Object.keys(releaseIdentityLinks)) checkedReleaseIdentities.add(key);
      const pending = saved.pendingPreview;
      if (pending) {
        loadingRelease = { ...loadingRelease, [pending.sourceUrl]: true };
        const settled = (tracks: Track[]) => {
          if (!isCurrent()) return;
          releaseTrackCache = { ...releaseTrackCache, [pending.sourceUrl]: tracks };
          const next = { ...loadingRelease }; delete next[pending.sourceUrl]; loadingRelease = next;
        };
        void pending.tracks.then(settled, () => settled([]));
      }
    }
    if(!isCurrent())return;scrollRestorePending=false;await tick();if(isCurrent()&&pageElement)setScrollTop(pageElement,saved.scroll);
  }

  let previousGuestCatalogScope: string | undefined;
  $effect(() => {
    const scope = guestCatalogProviders === undefined ? undefined : guestCatalogScope;
    const changed = previousGuestCatalogScope !== undefined && previousGuestCatalogScope !== scope;
    previousGuestCatalogScope = scope;
    if (!changed) return;
    untrack(() => {
      navigationRestoreGeneration++;
      resetLinkedReleases();
      results = results.filter(row => visibleGuestProvider(row.artist.provider));
      if (selectedArtist && readableGuestProvider(selectedArtist.artist.provider)) {
        void openArtist(selectedArtist, catalogTrackQuery, false);
      } else {
        advanceRequestGeneration();
        resetTopTracks();
        selectedArtist = null; requestedArtistRef = null; profile = null; releases = null; tracks = null; collaborations = null;
        busy = false;
      }
    });
  });

  $effect(() => {
    if (restoringNavigationSnapshot) return;
    const initialSectionChanged = lastInitialSection !== initialSection;
    if (initialSectionChanged) {
      lastInitialSection = initialSection;
      section = initialSection;
    }
    const incomingArtistName = artistName?.trim() ?? "";
    const artistKey = initialArtistRef ? `${initialArtistRef.provider}:${initialArtistRef.id}` : null;
    const artistChanged = artistKey !== lastInitialArtistKey;
    if (artistChanged) {
      const previousArtistKey = lastInitialArtistKey;
      lastInitialArtistKey = artistKey;
      if (!artistKey && previousArtistKey) {
        advanceRequestGeneration();
        resetTopTracks();
        selectedArtist = null; requestedArtistRef = null; profile = null; releases = null; tracks = null; collaborations = null; resetLinkedReleases();
        const restoreQuery = artistName?.trim() || query.trim();
        if (restoreQuery) { query = restoreQuery; void runSearch(Boolean(activeTrack)); }
        return;
      }
    }
    // Only a new route may supersede navigation within this artist page.
    if (artistChanged && initialArtistRef && artistKey !== requestedArtistKey) {
      const previousName = lastInitialArtistName;
      lastInitialArtistName = incomingArtistName;
      const name = selectedArtist && (incomingArtistName === previousName || incomingArtistName === selectedArtist.name)
        ? "" : incomingArtistName || (!selectedArtist ? activeTrack?.artist ?? "" : "");
      const ref = initialArtistRef;
      untrack(() => { void openArtist({ artist: ref, name, sourceUrl: artistCatalogUrl(ref) }); });
      return;
    }
    if (initialSectionChanged && profile && (initialSection === "releases" || initialSection === "tracks")) {
      void loadSection(initialSection);
    }
    if (incomingArtistName !== lastInitialArtistName) {
      lastInitialArtistName = incomingArtistName;
      if (incomingArtistName && !initialArtistRef && incomingArtistName !== query.trim()) {
        query = incomingArtistName;
        void runSearch(Boolean(activeTrack));
      }
    }
  });

  $effect(() => {
    if (lastScrollRestore !== scrollRestore) {
      lastScrollRestore = scrollRestore;
      scrollRestorePending = true;
    }
    if (scrollRestorePending && pageElement && !busy && (!selectedArtist || profile)) {
      setScrollTop(pageElement, Math.max(0, scrollRestore?.top ?? 0));
      scrollRestorePending = false;
    }
  });

  function localArtistNames(): string[] {
    if (!selectedArtist) return [];
    return [...new Set([selectedArtist.name, ...(profile?.aliases ?? [])].map(name => name.trim()).filter(Boolean))];
  }

  const fallbackLocalMatches = $derived.by(() => {
    const normalized = localArtistNames().map(normalizeName);
    const range = durationRange(localArtistMinDuration, localArtistMaxDuration);
    const sourceOccurrences = localTracks.map((track, sourceIndex) => ({ track, sourceIndex, sortTrack: { ...track } })).filter(row => normalized.includes(normalizeName(row.track.artist)));
    const filtered = filterTracks(sourceOccurrences.map(row => row.sortTrack), {
      query: localArtistQuery,
      ...range,
      ...releaseArguments({ releaseFrom: localArtistReleaseFrom, releaseTo: localArtistReleaseTo }),
    }).filter(track => localArtistAvailability === "all" || (localArtistAvailability === "on-device" ? isTrackDownloaded(track) : !isTrackDownloaded(track)));
    const bySortTrack = new Map(sourceOccurrences.map(row => [row.sortTrack, row]));
    return sortTracks(filtered, localArtistSort, localArtistDirection).map(row => { const item = bySortTrack.get(row)!; return { track: item.track, sourceIndex: item.sourceIndex }; });
  });
  const visibleLocalArtistOccurrences = $derived(onLoadLocalAssetsPage
    ? localArtistTracks.map((track, sourceIndex) => ({ track, sourceIndex }))
    : fallbackLocalMatches);
  const currentLocalArtistIndex = $derived(currentAlbumIndex(playingTrack, onLoadLocalAssetsPage ? localArtistTracks : localTracks));
  const visibleLocalArtistTracks = $derived(visibleLocalArtistOccurrences.map(row => row.track));
  const localArtistSortOptions = $derived({
    sourceOrder: true,
    title: localArtistSortAvailability?.title ?? false,
    artist: localArtistSortAvailability?.artist ?? false,
    album: localArtistSortAvailability?.album ?? false,
    duration: localArtistSortAvailability?.duration ?? false,
    releaseDate: localArtistSortAvailability?.releaseDate ?? false,
    dateAdded: localArtistSortAvailability?.dateAdded ?? false,
    bpm: localArtistSortAvailability?.bpm ?? false,
    key: localArtistSortAvailability?.key ?? false,
    plays: localArtistSortAvailability?.plays ?? false,
    views: localArtistSortAvailability?.views ?? false,
  });
  const visibleTopTrackOccurrences = $derived.by(() => {
    const range = durationRange(topTrackMinDuration, topTrackMaxDuration);
    const source = topTracks;
    const occurrences = source.map((track, sourceIndex) => ({ track, sourceIndex, sortTrack: { ...track } }));
    const bySortTrack = new Map(occurrences.map(row => [row.sortTrack, row]));
    const filtered = filterTracks(occurrences.map(row => row.sortTrack), {
      availability: topDownloadAvailability,
      query: topTrackQuery,
      ...range,
    });
    return sortTracks(filtered, topTrackSort, topTrackDirection).map(row => bySortTrack.get(row)!);
  });
  const currentTopTrackIndex = $derived(currentAlbumIndex(playingTrack, topTracks));
  const visibleTopTracks = $derived(visibleTopTrackOccurrences.map(row => row.track));

  function localArtistPageRequest(offset: number, includeRelease = true): ArtistLocalAssetsPageRequest {
    const range = durationRange(localArtistMinDuration, localArtistMaxDuration);
    return {
      names: localArtistNames(), limit: 200, offset, query: localArtistQuery,
      sortField: localArtistSort, direction: localArtistDirection, availability: localArtistAvailability,
      provider: normalizeLibraryTrackProviderFilter(localArtistSource),
      ...range,
      ...(includeRelease ? releaseArguments({ releaseFrom: localArtistReleaseFrom, releaseTo: localArtistReleaseTo }) : {}),
    };
  }

  async function loadLocalArtistPage(append = false) {
    if (!selectedArtist || !onLoadLocalAssetsPage || localArtistLoading) return;
    const generation = ++localArtistRequestGeneration;
    const artistKey = `${selectedArtist.artist.provider}:${selectedArtist.artist.id}`;
    const offset = append ? localArtistTracks.length : 0;
    const request = localArtistPageRequest(offset);
    localArtistLoading = true; localArtistError = "";
    try {
      const page: ArtistLocalAssetsPage = await onLoadLocalAssetsPage(request);
      if (generation !== localArtistRequestGeneration || section !== "local" || !selectedArtist || artistKey !== `${selectedArtist.artist.provider}:${selectedArtist.artist.id}`) return;
      localArtistTracks = append ? [...localArtistTracks, ...page.items] : page.items;
      localArtistTotal = page.total;
      localArtistSortAvailability = page.sortAvailability ?? null;
    } catch (cause) {
      if (generation === localArtistRequestGeneration) localArtistError = message(cause);
    } finally {
      if (generation === localArtistRequestGeneration) localArtistLoading = false;
    }
  }

  function resetLocalArtistQuery() {
    localArtistRequestGeneration++;
    localArtistLoading = false;
    localArtistError = "";
    localArtistTracks = [];
    localArtistTotal = 0;
    localArtistSortAvailability = null;
    void loadLocalArtistPage(false);
  }

  function normalizeName(value: string): string {
    return value.normalize("NFKC").trim().replace(/\s+/g, " ").toLocaleLowerCase();
  }

  function navigateTrackArtist(track: Track) {
    const provenance = track.provenance && typeof track.provenance === "object" ? track.provenance as { catalog?: { artists?: { provider?: string; id?: string; name?: string }[] } } : {};
    const matches = (provenance.catalog?.artists ?? []).filter((artist) => artist.name && normalizeName(artist.name) === normalizeName(track.artist) && (artist.provider === "musicbrainz" || artist.provider === "discogs" || artist.provider === "youtube-music" || artist.provider === "spotify" || artist.provider === "monochrome") && artist.id);
    if (matches.length === 1 && onArtistNavigate) {
      void onArtistNavigate({ provider: matches[0].provider as ArtistRef["provider"], id: matches[0].id! }, track.artist);
      return;
    }
    query = track.artist;
    selectedArtist = null; requestedArtistRef = null;
    profile = null;
    void runSearch();
  }

  function dedupeReleases(items: ArtistReleaseRef[]): ArtistReleaseRef[] {
    const result = new Map<string, ArtistReleaseRef>();
    for (const item of items) {
      const scope = isReleaseGroup(item) ? "group" : item.release.provider === "discogs" && /\/master\//.test(item.sourceUrl) ? "master" : "release";
      const key = `${item.release.provider}:${scope}:${item.release.id}`;
      const prior = result.get(key);
      if (!prior) { result.set(key, item); continue; }
      const credits = new Map([...prior.credits, ...item.credits].map((credit) => [`${credit.name}\u0000${credit.role}\u0000${credit.creditedAs ?? ""}`, credit]));
      result.set(key, { ...prior, credits: [...credits.values()] });
    }
    return [...result.values()];
  }

  function resetLinkedReleases() {
    linkedReleasePages = {};
    linkedReleaseErrors = {};
    linkedReleaseLoading = {};
    releaseIdentityLinks = {};
    checkedReleaseIdentities.clear();
    releaseIdentityRequest?.abort();
    releaseIdentityRequest = undefined;
  }

  function preserveReleasePosition() {
    const scroller = pageElement;
    if (!scroller || section !== "releases") return () => {};
    const { top, bottom } = scroller.getBoundingClientRect();
    const marker = [...scroller.querySelectorAll<HTMLElement>("[data-release-editions]")].find(node => {
      const row = (node.closest(".release-card") ?? node).getBoundingClientRect();
      return row.bottom > top && row.top < bottom;
    });
    const anchor = marker?.dataset.releaseEditions;
    const offset = (marker?.closest(".release-card") ?? marker)?.getBoundingClientRect().top;
    const focused = document.activeElement;
    const activeMarker = focused?.closest(".release-card")?.querySelector<HTMLElement>("[data-release-editions]");
    const activeEditions = activeMarker?.dataset.releaseEditions;
    const focusLabel = focused?.getAttribute("aria-label");
    const generation = requestGeneration;
    const findCard = (editions: string) => {
      const urls = new Set<string>(JSON.parse(editions));
      return [...scroller.querySelectorAll<HTMLElement>("[data-release-editions]")].find(node =>
        (JSON.parse(node.dataset.releaseEditions!) as string[]).some(url => urls.has(url)))?.closest(".release-card");
    };
    return () => void tick().then(() => {
      if (generation !== requestGeneration || !scroller.isConnected) return;
      const replacement = anchor && findCard(anchor);
      if (replacement && offset !== undefined) setScrollTop(scroller, getScrollTop(scroller) + replacement.getBoundingClientRect().top - offset);
      if (activeEditions && focused && !focused.isConnected && document.activeElement === document.body) {
        const card = findCard(activeEditions);
        const controls = [...(card?.querySelectorAll<HTMLElement>("button, select, a") ?? [])];
        (controls.find(control => focusLabel && control.getAttribute("aria-label") === focusLabel) ?? controls[0])?.focus({ preventScroll: true });
      }
    });
  }

  function musicBrainzReleaseUnavailable(page: ArtistReleasePage): boolean {
    return page.sourceCoverage.some(source => source.provider === "musicbrainz" && source.status === "unavailable");
  }

  async function readArtistReleasePage(artist: ArtistRef, cursor: string | null | undefined, generation: number, previouslyFailed = false) {
    if (artist.provider !== "musicbrainz") return getArtistReleases(artist, cursor);
    const read = async () => {
      const page = await getArtistReleases(artist, cursor);
      if (musicBrainzReleaseUnavailable(page)) throw new Error("MusicBrainz releases unavailable.");
      return page;
    };
    const retry = async () => {
      await new Promise<void>(resolve => setTimeout(resolve, 2000));
      if (generation !== requestGeneration) throw new Error("Artist route changed.");
      return read();
    };
    if (previouslyFailed) return retry();
    return read().catch(retry);
  }

  async function loadPrimaryMusicBrainzReleases(artist: ArtistRef, generation: number, previouslyFailed = false) {
    primaryReleaseUnavailable = false;
    try {
      await fetchReleasePage(artist, releases?.nextCursor ?? null, generation, previouslyFailed);
    } catch {
      if (generation === requestGeneration) primaryReleaseUnavailable = true;
    }
  }

  const primaryReleaseRetry = $derived(primaryReleaseUnavailable || Boolean(releases?.nextCursor && releases.warnings.length));
  const linkedReleaseRetries = $derived(supplementalArtists.filter(artist => linkedReleaseErrors[artistCatalogKey(artist)]));
  let retryingReleases = $state(false);

  async function retryFailedReleases() {
    if (busy || retryingReleases) return;
    retryingReleases = true;
    try {
      const retries = linkedReleaseRetries.map(artist => loadLinkedReleasePage(artist, linkedReleasePages[artistCatalogKey(artist)]?.nextCursor));
      if (primaryReleaseRetry) retries.push(retryPrimaryReleases());
      await Promise.all(retries);
    } finally {
      retryingReleases = false;
    }
  }

  async function retryPrimaryReleases() {
    if (!selectedArtist || busy) return;
    const generation = requestGeneration;
    busy = true;
    try {
      await loadPrimaryMusicBrainzReleases(selectedArtist.artist, generation);
      if (generation === requestGeneration && !supplementalArtists.length) await completeReleaseOrder(generation);
    } finally {
      if (generation === requestGeneration) busy = false;
    }
  }

  async function loadLinkedReleasePage(artist: ArtistRef, cursor: string | null = null) {
    if (!readableGuestProvider(artist.provider)) return;
    const generation = requestGeneration;
    const key = artistCatalogKey(artist);
    const previous = linkedReleasePages[key];
    if (!cursor && !previous && releases?.items.some(item => item.release.provider === artist.provider)) {
      const coverage = releases.sourceCoverage.find(source => source.provider === artist.provider);
      const source = coverage?.sourceUrl ? linkedCatalogArtist({ url: coverage.sourceUrl, label: artist.provider }) : null;
      if (coverage?.status === "available" && source && artistCatalogKey(source) === key) return;
    }
    if (linkedReleaseLoading[key] || (!cursor && previous) || (cursor && cursor !== previous?.nextCursor)) return;
    linkedReleaseLoading[key] = true;
    linkedReleaseErrors[key] = "";
    try {
      const page = await readArtistReleasePage(artist, cursor, generation);
      if (generation !== requestGeneration || !readableGuestProvider(artist.provider)) return;
      if (guestCatalogProviders && artistCatalogKey(page.artist) !== key) return;
      const restorePosition = preserveReleasePosition();
      linkedReleasePages[key] = {
        ...page,
        items: dedupeReleases([...(previous?.items ?? []), ...page.items]),
        nextCursor: page.nextCursor === cursor && !page.warnings.length ? null : page.nextCursor,
      };
      restorePosition();
    } catch (cause) {
      if (generation === requestGeneration) linkedReleaseErrors[key] = message(cause);
    } finally {
      if (generation === requestGeneration) linkedReleaseLoading[key] = false;
    }
  }

  async function fetchReleasePage(artist: ArtistRef, cursor: string | null | undefined, generation: number, previouslyFailed = false): Promise<ArtistReleasePage> {
    const key = `${generation}:${artist.provider}:${artist.id}:${cursor ?? "first"}`;
    const existing = releasePageLoads.get(key);
    if (existing) return existing;
    let task!: Promise<ArtistReleasePage>;
    task = (async () => {
      try {
        const page = await readArtistReleasePage(artist, cursor, generation, previouslyFailed);
        if (generation === requestGeneration) {
          if (cursor == null && releases) {
            // A profile may return its compact index while this independent
            // request is in flight. Merge rows without rewinding pagination.
            const preserveNextCursor = releases.items.length > 0 && Boolean(releases.nextCursor);
            releases = {
              ...releases,
              ...page,
              items: dedupeReleases([...releases.items, ...page.items]),
              nextCursor: preserveNextCursor ? releases.nextCursor : page.nextCursor,
              warnings: page.warnings,
              sourceCoverage: page.sourceCoverage,
            };
          } else {
            releases = {
              ...page,
              items: dedupeReleases([...(releases?.items ?? []), ...page.items]),
              warnings: page.warnings,
              sourceCoverage: page.sourceCoverage,
            };
          }
        }
        return page;
      } finally {
        if (releasePageLoads.get(key) === task) releasePageLoads.delete(key);
      }
    })();
    releasePageLoads.set(key, task);
    return task;
  }

  /** A release the artist is not credited on (a compilation or someone else's record they appear on). */
  function appearsOn(release: ArtistReleaseRef): boolean {
    const self = selectedArtist;
    // Only when every credit names a known artist and none is this one; unresolved credits never hide a release.
    if (!self || !release.credits.length || !release.credits.every(credit => credit.artist)) return false;
    const names = new Set([self.name, ...(profile?.aliases ?? []), ...(self.nameAliases ?? []).map(alias => alias.name)].map(normalizeName));
    return !release.credits.some(credit => (credit.artist && [self.artist, ...supplementalArtists].some(linked => linked.provider === credit.artist!.provider && linked.id === credit.artist!.id)) || names.has(normalizeName(credit.name)));
  }
  function matchesReleaseFilter(release: ArtistReleaseRef): boolean {
    if (releaseFilter === "All") return true;
    if (releaseFilter === "Appears on") return appearsOn(release);
    if (appearsOn(release)) return false;
    const type = release.primaryType?.toLocaleLowerCase();
    const format = release.format?.toLocaleLowerCase() ?? "";
    const secondary = (release.secondaryTypes ?? []).map(value => value.toLocaleLowerCase());
    if (releaseFilter === "Live") return secondary.includes("live");
    if (releaseFilter === "Compilations") return secondary.includes("compilation");
    if (releaseFilter === "Singles & EPs") return ["single", "ep"].includes(type ?? "") || (!type && (format === "single" || format === "ep" || format.includes("single")));
    return !secondary.includes("live") && !secondary.includes("compilation") && (type ? type === "album" : !(format === "single" || format === "ep" || format.includes("single")));
  }
  const RELEASE_KINDS = [["Albums", "Albums"], ["Singles & EPs", "Singles & EPs"], ["Live", "Live"], ["Compilations", "Compilations"], ["Appears on", "Appears on"], ["All", "All"]] as const;
  // The shared Sort & filter panel for the discography: release type, sort and list/grid view.
  const releaseSpec: ListFilterSpec = { id: "artist-releases", sorts: [{ id: "release", label: "Release date" }, { id: "title", label: "Title" }], defaultSort: "release", defaultDir: "desc", views: ["list", "grid"], defaultView: "list",
    extras: [{ id: "kind", label: "Release type", section: "type", none: "Albums", choices: RELEASE_KINDS.map(([id, label]) => ({ id, label })) }] };
  const releaseFilterView: ListFilterState = $derived({ ...defaultState(releaseSpec), sort: releaseSort === "title" ? "title" : "release", dir: releaseSort === "newest" ? "desc" : "asc", view: discographyLayout, extras: { kind: releaseFilter } });
  function setReleaseFilterView(next: ListFilterState) {
    releaseSort = next.sort === "title" ? "title" : next.dir === "asc" ? "oldest" : "newest";
    releaseFilter = (next.extras.kind || "Albums") as typeof releaseFilter;
    if (next.view !== discographyLayout) setDiscographyLayout(next.view as DiscographyLayout);
  }

  // Track lists use the shared Sort & filter controls; these adapt the page's own variables ("on this device" = Downloaded).
  // The page keeps these lists' sort and filters itself, per artist: nothing is saved across artists.
  const trackLists = (id: string, firstLabel: string, availability: Partial<Record<TrackSortField, boolean>>, notes: boolean): ListFilterSpec => ({ unsaved: true, ...trackListSpec({
    id, defaultSort: "sourceOrder", downloads: true, length: true, release: true, notes,
    sorts: trackSortChoices({ id: "sourceOrder", label: firstLabel }, availability, (field, label) => trackSortOptionLabel(availability as never, field as TrackSortField, label)),
  }) });
  type OnDevice = "all" | "on-device" | "not-on-device";
  const asDownloaded = (value: OnDevice) => value === "on-device" ? "downloaded" : value === "not-on-device" ? "not-downloaded" : "all";
  const asOnDevice = (value: LegacyFilterVars["availability"]): OnDevice => value === "downloaded" ? "on-device" : value === "not-downloaded" ? "not-on-device" : "all";

  const hiddenSingleCount = $derived(releaseFilter !== "Albums" ? 0 : new Set(combinedReleaseItems
    .filter(item => (releaseProvider === "All sources" || item.release.provider === releaseProvider)
      && (item.primaryType?.toLocaleLowerCase() === "single" || (!item.primaryType && item.format?.toLocaleLowerCase() === "single")))
    .map(item => normalizeName(item.title))).size);

  const releaseGroups = $derived.by(() => {
    const query = normalizeName(releaseQuery);
    const result = verifiedReleaseGroups.groups.flatMap(({ key, items }) => {
      const editions = dedupeReleases(items.flatMap(item => [item, ...(releaseEditionPages[item.sourceUrl]?.items ?? [])]))
        .filter(edition => releaseProvider === "All sources" || edition.release.provider === releaseProvider)
        .sort((a, b) => (b.releaseDate ?? String(b.year ?? 0)).localeCompare(a.releaseDate ?? String(a.year ?? 0)));
      if (!editions.some(matchesReleaseFilter)) return [];
      if (query && !editions.some(edition => normalizeName(`${edition.title} ${edition.year ?? ""} ${edition.format ?? ""} ${edition.tracks.map(track => track.title).join(" ")} ${(releaseTrackCache[edition.sourceUrl] ?? []).map(track => track.title).join(" ")}`).includes(query))) return [];
      let partialCreditTrackCount = 0;
      if (verifiedReleaseGroups.partialCredits.size) {
        for (const [index, edition] of editions.entries()) {
          for (const other of editions.slice(index + 1)) {
            partialCreditTrackCount = Math.max(partialCreditTrackCount,
              verifiedReleaseGroups.partialCredits.get(editionPairKey(edition, other)) ?? 0);
          }
        }
      }
      return [{ key, editions, partialCreditTrackCount }];
    });
    const chronology = (group: typeof result[number]) => {
      const dates = group.editions.map(edition => {
        if (edition.releaseDate && /^\d{4}(?:-\d{2})?(?:-\d{2})?$/.test(edition.releaseDate)) return `${edition.releaseDate}-00-00`.slice(0,10);
        return edition.year && edition.year > 0 ? `${String(edition.year).padStart(4,"0")}-00-00` : "";
      }).filter(Boolean).sort();
      return dates[0] ?? "";
    };
    return result.sort((a,b) => {
      if (releaseSort === "title") return compareTrackText(a.editions[0].title, b.editions[0].title);
      const aYear = chronology(a), bYear = chronology(b);
      if (!aYear) return !bYear ? compareTrackText(a.editions[0].title, b.editions[0].title) : 1;
      if (!bYear) return -1;
      return (releaseSort === "oldest" ? aYear.localeCompare(bYear) : bYear.localeCompare(aYear)) || compareTrackText(a.editions[0].title, b.editions[0].title);
    });
  });

  const expandedRelease = $derived(expandedEditionUrl
    ? releaseGroups.find(group => group.editions.some(edition => edition.sourceUrl === expandedEditionUrl))?.key ?? ""
    : "");

  const REL_GROUP_LIMIT = 6;
  const latestRelease = $derived.by(() => {
    let best: { date: string; key: string; items: ArtistReleaseRef[] } | null = null;
    for (const group of verifiedReleaseGroups.groups) {
      const date = group.items.map(item => item.releaseDate ?? (item.year ? String(item.year) : "")).filter(Boolean).sort().reverse()[0] ?? "";
      if (date && (!best || date > best.date)) best = { date, key: group.key, items: group.items };
    }
    return best ? { key: best.key, editions: best.items } : null;
  });
  const overviewAlbums = $derived(releaseGroups.slice(0, 12));
  // Overview "Relationships": the same data as the former Collaborations tab, loaded quietly and folded to Members / Part of / Projects & duos.
  const overviewRelations = $derived(overviewRelationships(collaborations?.items ?? [], selectedArtist?.name ?? ""));
  let relationsExpanded = $state<Set<string>>(new Set());
  let collaborationsRequested = "";
  $effect(() => {
    if (section !== "overview" || !selectedArtist || !profile || collaborations || !getArtistCollaborations) return;
    const artist = selectedArtist.artist, key = artistCatalogKey(artist), generation = requestGeneration;
    if (collaborationsRequested === key) return;
    collaborationsRequested = key;
    untrack(() => { void getArtistCollaborations(artist).then(result => { if (generation === requestGeneration && !collaborations) collaborations = result; }).catch(() => {}); });
  });
  async function moreCollaborationsIfNeeded() { if (collaborations?.nextCursor) await moreCollaborations(); }
  let overviewLibraryTotal = $state(0);
  let libraryChecked = "";
  $effect(() => {
    if (section !== "overview" || !selectedArtist || !profile || !onLoadLocalAssetsPage) return;
    const key = artistCatalogKey(selectedArtist.artist);
    if (libraryChecked === key) return;
    libraryChecked = key; overviewLibraryTotal = 0;
    untrack(() => { void onLoadLocalAssetsPage({ ...localArtistPageRequest(0, false), limit: 1, query: "", availability: "all" }).then(page => { if (libraryChecked === key) overviewLibraryTotal = page.total; }).catch(() => {}); });
  });
  const releaseIdentityKey = ({release}: ArtistReleaseRef) => `${release.provider}:${release.id}`;
  const editionPairKey = (a: ArtistReleaseRef, b: ArtistReleaseRef) => [a.sourceUrl, b.sourceUrl].sort().join("\0");
  const editionOptions = $derived({ allowUnspecifiedReleaseType: groupUnspecifiedReleaseTypes });
  const linkedEditionProofs = $derived(linkedAlbumEditionProofs(combinedReleaseItems,
    selectedArtist && sharedDiscography ? [selectedArtist.artist, ...supplementalArtists] : [],
    selectedArtist ? [selectedArtist.name, ...(profile?.aliases ?? []), ...(selectedArtist.nameAliases ?? []).map(alias => alias.name)] : []));

  function releaseIdentity(item: ArtistReleaseRef, additionalProofs: string[] = []) {
    const titleYear = linkedEditionProofs.get(item.sourceUrl);
    return releaseCatalogIdentity({
      ...item,
      identityLinks: [...(item.identityLinks ?? []), ...(releaseIdentityLinks[releaseIdentityKey(item)] ?? [])],
      editionProofKeys: titleYear ? [...additionalProofs, titleYear] : additionalProofs,
    });
  }
  const identityReleaseGroups = $derived(groupCatalogItems(combinedReleaseItems, item => releaseIdentity(item)));
  const identityReleaseGroupByUrl = $derived(new Map(identityReleaseGroups.flatMap(({ key, items }) =>
    items.map(item => [item.sourceUrl, key] as const))));
  function shareReleaseIdentity(left: ArtistReleaseRef, right: ArtistReleaseRef) {
    const key = identityReleaseGroupByUrl.get(left.sourceUrl);
    return key !== undefined && key === identityReleaseGroupByUrl.get(right.sourceUrl);
  }
  const musicBrainzIdentityGroups = $derived(new Set(identityReleaseGroups
    .filter(group => group.items.some(item => item.release.provider === "musicbrainz"))
    .map(group => group.key)));
  function canProbeReleasePair(left: ArtistReleaseRef, right: ArtistReleaseRef) {
    if (shareReleaseIdentity(left, right)) return false;
    const leftGroup = identityReleaseGroupByUrl.get(left.sourceUrl);
    const rightGroup = identityReleaseGroupByUrl.get(right.sourceUrl);
    return !(leftGroup && rightGroup && musicBrainzIdentityGroups.has(leftGroup) && musicBrainzIdentityGroups.has(rightGroup));
  }
  const verifiedReleaseGroups = $derived.by(() => {
    const proofs = new Map<string, string[]>();
    const creditCounts = new Map<string, number>();
    const partialCredits = new Map<string, number>();
    const loaded = combinedReleaseItems.filter(item => releaseTrackCache[item.sourceUrl]?.length);
    const proven: [ArtistReleaseRef, ArtistReleaseRef][] = [];
    const musicBrainzMatches = new Map<string, number>();
    for (const [a, b] of releaseEditionCandidatePairs(loaded, editionOptions)) {
      const proof = canProbeReleasePair(a, b)
        ? releaseEditionProof(a, releaseTrackCache[a.sourceUrl]!, b, releaseTrackCache[b.sourceUrl]!, editionOptions) : null;
      if (proof) {
        proven.push([a, b]);
        if (proof.partialCreditTrackCount) creditCounts.set(editionPairKey(a, b), proof.partialCreditTrackCount);
        if (a.release.provider === "musicbrainz" || b.release.provider === "musicbrainz") {
          const other = a.release.provider === "musicbrainz" ? b : a;
          musicBrainzMatches.set(other.sourceUrl, (musicBrainzMatches.get(other.sourceUrl) ?? 0) + 1);
        }
      }
    }
    const unambiguous = proven.filter(([a, b]) =>
      !(a.release.provider === "musicbrainz" && (musicBrainzMatches.get(b.sourceUrl) ?? 0) > 1)
      && !(b.release.provider === "musicbrainz" && (musicBrainzMatches.get(a.sourceUrl) ?? 0) > 1));
    for (const [a, b] of filterConflictingReleaseEditionPairs(unambiguous, editionOptions, identityReleaseGroups.map(group => group.items))) {
      const proof = editionPairKey(a, b);
      proofs.set(a.sourceUrl, [...(proofs.get(a.sourceUrl) ?? []), proof]);
      proofs.set(b.sourceUrl, [...(proofs.get(b.sourceUrl) ?? []), proof]);
      const count = creditCounts.get(proof);
      if (count) partialCredits.set(proof, count);
    }
    const groups = proofs.size
      ? groupCatalogItems(combinedReleaseItems, item => releaseIdentity(item, proofs.get(item.sourceUrl))) : identityReleaseGroups;
    return { groups, partialCredits };
  });

  $effect(() => {
    const enrich = enrichReleaseIdentity;
    if (!enrich || section !== "releases" || releaseProvider !== "All sources") return;
    releaseIdentityRevision;
    const items = combinedReleaseItems.filter(matchesReleaseFilter);
    const indexUrls = new Set(items.map(item => item.sourceUrl));
    const byTitle = new Map<string, ArtistReleaseRef[]>();
    for (const item of items) {
      if (item.release.provider === "musicbrainz") continue;
      const title = normalizeName(item.title);
      byTitle.set(title, [...(byTitle.get(title) ?? []), item]);
    }
    const candidates = releaseGroups.flatMap(group => group.editions).filter(item => {
      if (item.release.provider !== "musicbrainz" || !indexUrls.has(item.sourceUrl)) return false;
      const title = normalizeName(item.title);
      return title && byTitle.get(title)?.some(other =>
        !shareReleaseIdentity(item, other)
        && (!item.trackCount || !other.trackCount || item.trackCount === other.trackCount));
    });
    const generation = requestGeneration;
    const timer = setTimeout(async () => {
      if (generation !== requestGeneration || navigationDestroyed || releaseIdentityRequest) return;
      const batch = candidates.filter(item => !checkedReleaseIdentities.has(releaseIdentityKey(item))).slice(0, 4);
      if (!batch.length) return;
      const request = new AbortController();
      releaseIdentityRequest = request;
      for (const item of batch) checkedReleaseIdentities.add(releaseIdentityKey(item));
      try {
        await Promise.allSettled(batch.map(async item => {
          const result = await enrich([item], request.signal);
          if (generation === requestGeneration && !request.signal.aborted) {
            releaseIdentityLinks = { ...releaseIdentityLinks, ...result };
          }
        }));
      } finally {
        if (releaseIdentityRequest === request) {
          releaseIdentityRequest = undefined;
          releaseIdentityRevision++;
        }
      }
    }, 500);
    return () => clearTimeout(timer);
  });

  // Compare a small number of unambiguous visible pairs after the catalog has
  // loaded. Track lists are cached and expansion keeps its normal fast path.
  const editionReleaseAttempts = new Map<string, number>();
  const EDITION_BATCH_LIMIT = 4;
  const EDITION_SOFT_TIMEOUT_MS = 8_000;
  const EDITION_HARD_TIMEOUT_MS = 45_000;
  let editionProbeBusy = false;
  let editionProbeRevision = $state(0);

  function publishProbeTracks(url: string, tracks: Track[], generation: number) {
    if (generation !== requestGeneration || !tracks.length) return;
    const schedule = probeTrackPublications.size === 0;
    probeTrackPublications.set(url, tracks);
    if (!schedule) return;
    queueMicrotask(() => {
      if (generation !== requestGeneration) return;
      releaseTrackCache = { ...releaseTrackCache, ...Object.fromEntries(probeTrackPublications) };
      probeTrackPublications.clear();
    });
  }

  async function waitForProbeBatch(tasks: ReleaseTrackLoad[]) {
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      await Promise.race([
        Promise.allSettled(tasks.map(task => task.promise)),
        new Promise<void>(resolve => { timer = setTimeout(resolve, EDITION_SOFT_TIMEOUT_MS); }),
      ]);
    } finally {
      if (timer !== undefined) clearTimeout(timer);
    }
  }

  $effect(() => {
    editionProbeRevision;
    if (section !== "releases" || releaseProvider !== "All sources" || !selectedArtist || !getReleaseTracks || expandedRelease || editionProbeBusy) return;
    const primary = selectedArtist.artist;
    const indexUrls = new Set(combinedReleaseItems.map(item => item.sourceUrl));
    const items = releaseGroups.flatMap(group => group.editions)
      .filter(item => indexUrls.has(item.sourceUrl) && matchesReleaseFilter(item));
    const generation = requestGeneration;
    const pending = [...releaseTrackLoads.values()].filter(task => task.background && !task.settled).length;
    const slots = EDITION_BATCH_LIMIT - pending;
    if (slots <= 0) return;
    const batch = new Map<string, ArtistReleaseRef>();
    for (const [left, right] of releaseEditionCandidatePairs(items, editionOptions)) {
      if (!canProbeReleasePair(left, right) || !possibleReleaseEdition(left, right, editionOptions) ||
          [left, right].some(item => (editionReleaseAttempts.get(item.sourceUrl) ?? 0) >= 3)) continue;
      for (const item of [left, right]) {
        if (batch.size >= slots) break;
        const key = releaseTrackLoadKey(item, releaseArtist(item, primary), generation);
        if (releaseTrackCache[item.sourceUrl]?.length || releaseTrackLoads.has(key)) continue;
        batch.set(item.sourceUrl, item);
      }
      if (batch.size >= slots) break;
    }
    if (!batch.size) return;
    const timer = setTimeout(async () => {
      if (generation !== requestGeneration || expandedRelease) return;
      editionProbeBusy = true;
      const tasks = [...batch.values()].flatMap(item => {
        const task = requestReleaseTracks(item, releaseArtist(item, primary), generation, true);
        return task ? [task] : [];
      });
      try {
        await waitForProbeBatch(tasks);
      } finally {
        if (generation === requestGeneration) {
          editionProbeBusy = false;
          editionProbeRevision++;
        }
      }
    }, 750);
    return () => clearTimeout(timer);
  });

  function selectedEdition(group: { key: string; editions: ArtistReleaseRef[] }): ArtistReleaseRef {
    return group.editions.find(edition => expandedEditionUrl && edition.sourceUrl === expandedEditionUrl)
      ?? group.editions.find(edition => edition.sourceUrl === editionByGroup[group.key])
      ?? group.editions.find(item => item.release.provider === "musicbrainz" && !isReleaseGroup(item) && item.trackCount !== 0)
      ?? (sharedDiscography ? preferredDisplayEdition(group.editions) : undefined)
      ?? group.editions.find(edition => edition.release.provider === selectedArtist?.artist.provider && isReleaseGroup(edition))
      ?? group.editions.find(edition => edition.release.provider === selectedArtist?.artist.provider)
      ?? group.editions.find(isReleaseGroup)
      ?? group.editions[0];
  }

  function preferredDisplayEdition(editions: ArtistReleaseRef[]) {
    return editions.find(isReleaseGroup) ?? editions.find(edition => edition.release.provider === "musicbrainz");
  }

  function albumPlaybackEditions(group: { editions: ArtistReleaseRef[] }, selected: ArtistReleaseRef) {
    const editions = sharedDiscography ? group.editions : [selected];
    return editions.filter(canUseReleasePlayback).sort((a, b) =>
      albumPlaybackProviderRank(a.release.provider, albumPlaybackSourceOrder)
      - albumPlaybackProviderRank(b.release.provider, albumPlaybackSourceOrder));
  }

  async function loadAlbumPlayback(editions: ArtistReleaseRef[], generation: number) {
    const target = await loadAlbumPlaybackBase(editions, generation);
    if (!target || generation !== requestGeneration) return target;
    const siblings: { provider: string; tracks: Track[] }[] = [];
    for (const release of editions) {
      if (release.sourceUrl === target.release.sourceUrl || release.release.provider !== "bandcamp") continue;
      const tracks = releaseTrackCache[release.sourceUrl] ?? await loadReleaseTracks(release);
      if (generation !== requestGeneration) return;
      if (tracks.length) siblings.push({ provider: release.release.provider, tracks });
    }
    return siblings.length ? { release: target.release, tracks: attachEditionFallbacks(target.tracks, siblings) } : target;
  }

  async function loadAlbumPlaybackBase(editions: ArtistReleaseRef[], generation: number) {
    const loaded: { release: ArtistReleaseRef; tracks: Track[] }[] = [];
    for (const release of editions) {
      const tracks = releaseTrackCache[release.sourceUrl] ?? await loadReleaseTracks(release);
      if (generation !== requestGeneration) return;
      if (!tracks.length) continue;
      if (tracks.every(hasAlbumTrackDuration) && (release.trackCount == null || tracks.length >= release.trackCount)) {
        return { release, tracks };
      }
      loaded.push({ release, tracks });
    }
    const preferred = loaded[0];
    if (!preferred || loaded.length === 1) return preferred;
    return { release: preferred.release, tracks: fillAlbumTrackDurations(preferred.tracks, loaded.slice(1).map(item => item.tracks)) };
  }

  function isReleaseGroup(release: ArtistReleaseRef): boolean {
    return release.release.provider === "musicbrainz" && /\/release-group\//.test(release.sourceUrl);
  }

  function releaseArtist(release: ArtistReleaseRef, primary: ArtistRef): ArtistRef {
    if (primary.provider === release.release.provider) return primary;
    const linked = supplementalArtists.filter(artist => artist.provider === release.release.provider);
    return linked.find(artist =>
      linkedReleasePages[artistCatalogKey(artist)]?.items.some(item => item.sourceUrl === release.sourceUrl))
      ?? (linked.length === 1 ? linked[0] : primary);
  }

  async function loadReleaseEditions(groupRef: ArtistReleaseRef, cursor: string | null = null): Promise<boolean> {
    if (!selectedArtist || !getReleaseEditions || !isReleaseGroup(groupRef)) return false;
    const generation = requestGeneration, artist = releaseArtist(groupRef, selectedArtist.artist);
    const key = `${generation}:${artist.provider}:${artist.id}:${groupRef.sourceUrl}:${cursor ?? "first"}`;
    const existing = releaseEditionLoads.get(key);
    if (existing) return existing;
    const current = releaseEditionPages[groupRef.sourceUrl];
    if (!cursor && current) return true;
    if (cursor && current && current.nextCursor !== cursor) return true;
    loadingReleaseEditions = { ...loadingReleaseEditions, [groupRef.sourceUrl]: true };
    releaseEditionErrors = { ...releaseEditionErrors, [groupRef.sourceUrl]: "" };
    let task!: Promise<boolean>;
    task = (async () => {
      try {
        const page = await getReleaseEditions(groupRef, artist, cursor);
        if (generation !== requestGeneration) return false;
        const previous = releaseEditionPages[groupRef.sourceUrl];
        releaseEditionPages = { ...releaseEditionPages, [groupRef.sourceUrl]: {
          ...page,
          items: dedupeReleases([...(previous?.items ?? []), ...page.items]),
          warnings: [...new Set([...(previous?.warnings ?? []), ...page.warnings])],
          loadedPages: (previous?.loadedPages ?? 0) + 1,
        }};
        // A representative group is not another edition. Keep its tracks
        // accessible when the lookup resolves to a single concrete release.
        const first = releaseEditionPages[groupRef.sourceUrl].items.find(item =>
          !isReleaseGroup(item) && item.trackCount !== 0 && canUseReleasePlayback(item));
        if (first && expandedEditionUrl === groupRef.sourceUrl) {
          expandedEditionUrl = first.sourceUrl;
          void loadReleaseTracks(first);
        }
        return true;
      } catch (cause) {
        if (generation === requestGeneration) releaseEditionErrors = { ...releaseEditionErrors, [groupRef.sourceUrl]: message(cause) };
        return false;
      } finally {
        if (releaseEditionLoads.get(key) === task) releaseEditionLoads.delete(key);
        if (generation === requestGeneration) loadingReleaseEditions = { ...loadingReleaseEditions, [groupRef.sourceUrl]: false };
      }
    })();
    releaseEditionLoads.set(key, task);
    return task;
  }

  function advanceRequestGeneration() {
    pagingGeneration = ++requestGeneration;
    initialTrackRead = undefined;
    releaseIdentityRequest?.abort();
    releaseIdentityRequest = undefined;
    onCancelBandcampReads?.();
    for (const task of releaseTrackLoads.values()) if (!task.settled) task.controller.abort();
    releaseTrackLoads.clear();
    probeTrackPublications.clear();
    editionReleaseAttempts.clear();
    editionProbeBusy = false;
    return requestGeneration;
  }

  function releaseTrackLoadKey(release: ArtistReleaseRef, artist: ArtistRef, generation: number) {
    return `${generation}:${artist.provider}:${artist.id}:${release.sourceUrl}`;
  }

  function requestReleaseTracks(
    release: ArtistReleaseRef, artist: ArtistRef, generation: number, background = false,
  ): ReleaseTrackLoad | undefined {
    const load = getReleaseTracks;
    if (!load || generation !== requestGeneration) return;
    const key = releaseTrackLoadKey(release, artist, generation);
    const existing = releaseTrackLoads.get(key);
    if (existing) return existing;
    const controller = new AbortController();
    const { signal } = controller;
    let onAbort: () => void;
    const aborted = new Promise<never>((_, reject) => {
      onAbort = () => reject(signal.reason);
      signal.addEventListener("abort", onAbort, { once: true });
    });
    // Abort the IPC as well as the wait. A mocked or third-party loader
    // may ignore the signal, so its response must still be fenced here.
    const invocation = Promise.resolve().then(() => {
      signal.throwIfAborted();
      return load(release, artist, signal);
    });
    const fail = () => {
      if (generation !== requestGeneration || releaseTrackLoads.get(key) !== task) return;
      releaseTrackLoads.delete(key);
      if (background) editionReleaseAttempts.set(release.sourceUrl, (editionReleaseAttempts.get(release.sourceUrl) ?? 0) + 1);
    };
    const promise = Promise.race([invocation, aborted]).then(tracks => {
      if (tracks.length) {
        if (background) publishProbeTracks(release.sourceUrl, tracks, generation);
      } else fail();
      return tracks;
    }, cause => {
      fail();
      throw cause;
    }).finally(() => {
      task.settled = true;
      signal.removeEventListener("abort", onAbort);
      if (timer !== undefined) clearTimeout(timer);
      if (background && generation === requestGeneration) editionProbeRevision++;
    });
    const task: ReleaseTrackLoad = { promise, controller, foreground: 0, background, settled: false };
    const timer = background ? setTimeout(() => {
      if (!task.foreground) controller.abort();
    }, EDITION_HARD_TIMEOUT_MS) : undefined;
    releaseTrackLoads.set(key, task);
    return task;
  }

  async function loadReleaseTracks(release: ArtistReleaseRef) {
    if (!selectedArtist || !getReleaseTracks) return releaseTrackCache[release.sourceUrl] ?? [];
    if (releaseTrackCache[release.sourceUrl]) return releaseTrackCache[release.sourceUrl];
    const generation = requestGeneration;
    const artist = releaseArtist(release, selectedArtist.artist);
    loadingRelease = { ...loadingRelease, [release.sourceUrl]: true }; releaseLoadErrors = { ...releaseLoadErrors, [release.sourceUrl]: "" };
    const task = requestReleaseTracks(release, artist, generation);
    if (task) task.foreground++;
    try {
      const result = await task?.promise ?? [];
      if (generation !== requestGeneration) return [];
      releaseTrackCache = { ...releaseTrackCache, [release.sourceUrl]: result };
      return result;
    } catch (cause) { if (generation === requestGeneration) releaseLoadErrors = { ...releaseLoadErrors, [release.sourceUrl]: message(cause) }; return []; }
    finally {
      if (task) task.foreground--;
      if (generation === requestGeneration) { const next = { ...loadingRelease }; delete next[release.sourceUrl]; loadingRelease = next; }
    }
  }

  let openingAlbumPage = false;
  function albumPageAction(release: ArtistReleaseRef) {
    const { provider, id } = release.release;
    if (!onOpenAlbumPage || !selectedArtist || !id.trim() || !identityProviders.includes(provider)
      || canOpenAlbumPage?.(provider) === false) return;
    const artist = releaseArtist(release, selectedArtist.artist);
    return async () => {
      if (openingAlbumPage || canOpenAlbumPage?.(provider) === false) return;
      openingAlbumPage = true;
      try {
        const cached = releaseTrackCache[release.sourceUrl];
        const key = releaseTrackLoadKey(release, artist, requestGeneration);
        const pending = releaseTrackLoads.get(key);
        if (cached?.length) {
          await onOpenAlbumPage?.(release, artist, Promise.resolve(cached));
        } else if (pending) {
          // The album page takes ownership of this read. Changing routes
          // cancels the artist's remaining reads, including other editions.
          pending.foreground++;
          releaseTrackLoads.delete(key);
          openingAlbumPreview = { sourceUrl: release.sourceUrl, tracks: pending.promise };
          await onOpenAlbumPage?.(release, artist, pending.promise);
        } else {
          await onOpenAlbumPage?.(release, artist);
        }
      } finally {
        openingAlbumPreview = null;
        openingAlbumPage = false;
      }
    };
  }

  async function toggleRelease(group: { key: string; editions: ArtistReleaseRef[] }) {
    if (expandedRelease === group.key) { expandedEditionUrl = ""; return; }
    const generation = requestGeneration;
    const edition = selectedEdition(group);
    expandedEditionUrl = edition.sourceUrl;
    if (!releaseTrackCache[edition.sourceUrl]) await loadReleaseTracks(edition);
    if (generation !== requestGeneration || expandedEditionUrl !== edition.sourceUrl) return;
    // Probe at most two candidates from the already linked artist catalogs.
    const knownEditions = new Set(group.editions.map(item => item.sourceUrl));
    const editionTitle = releaseEditionBucket(edition, editionOptions)?.title;
    const candidates = combinedReleaseItems.filter(item => !knownEditions.has(item.sourceUrl)
      && editionTitle && releaseEditionBucket(item, editionOptions)?.title === editionTitle
      && canProbeReleasePair(edition, item)
      && possibleReleaseEdition(edition, item, editionOptions)).slice(0, 2);
    for (const candidate of candidates) {
      if (generation !== requestGeneration || expandedEditionUrl !== edition.sourceUrl) break;
      if (!releaseTrackCache[candidate.sourceUrl]) await loadReleaseTracks(candidate);
    }
  }

  async function playRelease(editions: ArtistReleaseRef[]) {
    const generation = requestGeneration;
    const target = await loadAlbumPlayback(editions, generation);
    if (target && generation === requestGeneration) await onPlayTrack?.(target.tracks[0], target.tracks, 0);
  }

  // "Has note" filter for the Tracks and Discography track lists.
  let notedOnly = $state(false);
  let notedIds = $state(new Set<string>());
  let notedRevision = $state(0);
  $effect(() => {
    const refresh = () => notedRevision++;
    window.addEventListener(NOTES_CHANGED_EVENT, refresh);
    return () => window.removeEventListener(NOTES_CHANGED_EVENT, refresh);
  });
  $effect(() => {
    void notedRevision;
    if (!notedOnly) return;
    const all = [...(tracks?.items ?? []), ...Object.values(releaseTrackCache).flat()];
    let current = true;
    void notedTrackIds(all, { includeAlbum: true }).then(ids => { if (current) notedIds = ids; }).catch(() => {});
    return () => { current = false; };
  });
  const hasNoteVisible = (track: Track) => !notedOnly || notedIds.has(track.id);
  function filteredReleaseOccurrences(source: Track[]): { track: Track; sourceIndex: number }[] {
    const range = durationRange(releaseTrackMinDuration, releaseTrackMaxDuration);
    const occurrences = source.map((track, sourceIndex) => ({ track, sourceIndex, sortTrack: { ...track } }));
    const bySortTrack = new Map<Track, (typeof occurrences)[number]>();
    for (const occurrence of occurrences) bySortTrack.set(occurrence.sortTrack, occurrence);
    const filtered = filterTracks(occurrences.map(occurrence => occurrence.sortTrack), {
      availability: releaseDownloadAvailability,
      query: releaseTrackQuery,
      ...range,
      ...releaseArguments({ releaseFrom: releaseTrackReleaseFrom, releaseTo: releaseTrackReleaseTo }),
    });
    return sortTracks(filtered, releaseTrackSort, releaseTrackSortDirection).map(sortTrack => {
      const occurrence = bySortTrack.get(sortTrack)!;
      return { track: occurrence.track, sourceIndex: occurrence.sourceIndex };
    }).filter(row => hasNoteVisible(row.track));
  }

  function playingEditionViews(editions: ArtistReleaseRef[], release: ArtistReleaseRef) {
    return [release, ...editions.filter(edition => edition.sourceUrl !== release.sourceUrl)].map(edition => ({
      ids: [edition.release.id, edition.sourceUrl],
      tracks: releaseTrackCache[edition.sourceUrl] ?? [],
    }));
  }

  async function playReleaseOccurrence(release: ArtistReleaseRef, sourceIndex: number, editions: ArtistReleaseRef[]) {
    const source = releaseTrackCache[release.sourceUrl] ?? [];
    const track = source[sourceIndex];
    if (!track || !onPlayTrack || !editions.length) return;
    const generation = requestGeneration;
    const target = await loadAlbumPlayback(editions, generation);
    if (generation !== requestGeneration || !target) return;
    const index = target.release.sourceUrl === release.sourceUrl ? sourceIndex
      : matchingAlbumTrackIndex(source, sourceIndex, target.tracks);
    if (index >= 0) await onPlayTrack(target.tracks[index], target.tracks, index);
    else if (canUseReleasePlayback(release)) await onPlayTrack(track, source, sourceIndex);
  }

  async function queueRelease(release: ArtistReleaseRef, editions: ArtistReleaseRef[], mode: "append" | "next") {
    const generation = requestGeneration;
    const target = await loadAlbumPlayback(editions, generation);
    if (generation !== requestGeneration) return;
    if (target) {
      await onQueueTracks?.(target.tracks, mode);
    } else if (!editions.some(edition => releaseLoadErrors[edition.sourceUrl])) {
      albumActionState = { ...albumActionState, [release.sourceUrl]: { busy: false, message: "This edition has no tracks to queue." } };
    }
  }

  async function downloadRelease(release: ArtistReleaseRef, editions: ArtistReleaseRef[]) {
    if (!onDownloadAlbum || !editions.length) return;
    const generation = requestGeneration;
    albumActionState = { ...albumActionState, [release.sourceUrl]: { busy: true, message: "Loading album tracks…" } };
    try {
      const target = await loadAlbumPlayback(editions, generation);
      if (generation !== requestGeneration) return;
      if (!target) throw new Error("No album tracks were returned for this release.");
      albumActionState = { ...albumActionState, [release.sourceUrl]: { busy: true, message: "Starting album download…" } };
      const receipt = await onDownloadAlbum(target.tracks, target.release);
      if (generation !== requestGeneration) return;
      const result = receipt && typeof receipt === "object" ? receipt as { status?: string; queuedJobs?: unknown[]; skipped?: unknown[]; failed?: Array<{reason?:string}> } : null;
      if (result?.status === "failed" || result?.status === "busy" || result?.status === "empty") {
        throw new Error(result.failed?.[0]?.reason || (result.status === "busy" ? "Another album batch is already running." : "No album tracks could be prepared."));
      }
      albumActionState = { ...albumActionState, [release.sourceUrl]: { busy: false, message: result?.status === "cancelled" ? "" : result ? `Album request finished: ${result.queuedJobs?.length ?? 0} queued${result.skipped?.length ? `, ${result.skipped.length} need review` : ""}.` : "Album download request sent." } };
    } catch (failure) {
      if (generation === requestGeneration) {
        const message = failure instanceof IncompleteAlbumTracklistError
          ? failure.message
          : "Could not download this album.";
        albumActionState = { ...albumActionState, [release.sourceUrl]: { busy: false, message } };
      }
    }
  }

  function canUseReleasePlayback(release: ArtistReleaseRef): boolean {
    return release.release.provider !== "bandcamp" || bandcampPlaybackEnabled;
  }

  async function searchReleaseSoulseek(release: ArtistReleaseRef) {
    if (!onSearchAlbumSoulseek || !soulseekSearchAvailable) return;
    albumActionState = { ...albumActionState, [release.sourceUrl]: { busy: true, message: "Opening Soulseek search…" } };
    try {
      await onSearchAlbumSoulseek(release);
      albumActionState = { ...albumActionState, [release.sourceUrl]: { busy: false, message: "Opened Soulseek album search." } };
    } catch {
      albumActionState = { ...albumActionState, [release.sourceUrl]: { busy: false, message: "Could not open Soulseek search." } };
    }
  }
  async function saveAlbumToLibrary(release: ArtistReleaseRef, groupKey: string, playlist = false) {
    if ((!onSaveAlbumToLibrary && !onAddAlbumToPlaylist) || albumSaveState[release.sourceUrl]?.status === "saving") return;
    const generation = requestGeneration;
    const artistIdentity = selectedArtist ? `${selectedArtist.artist.provider}:${selectedArtist.artist.id}` : "";
    const sourceUrl = release.sourceUrl;
    const isCurrent = () => !navigationDestroyed && generation === requestGeneration
      && `${selectedArtist?.artist.provider ?? ""}:${selectedArtist?.artist.id ?? ""}` === artistIdentity
      && releaseGroups.some(group => group.key === groupKey && selectedEdition(group).sourceUrl === sourceUrl);
    albumSaveState = { ...albumSaveState, [sourceUrl]: { status: "saving", message: playlist ? "Loading album tracks…" : "Saving album to library…" } };
    try {
      const sourceTracks = releaseTrackCache[sourceUrl] ?? await loadReleaseTracks(release);
      if (!isCurrent()) return;
      if (!sourceTracks.length) {
        albumSaveState = { ...albumSaveState, [sourceUrl]: { status: "error", message: "No album tracks are available to save." } };
        return;
      }
      if (playlist && onAddAlbumToPlaylist) {
        await onAddAlbumToPlaylist(sourceTracks, release.title);
        if (isCurrent()) { const next = {...albumSaveState}; delete next[sourceUrl]; albumSaveState = next; }
        return;
      }
      {
        if (completeLibraryAlbumTrackCount(sourceTracks, release.trackCount) === null) {
          albumSaveState = { ...albumSaveState, [sourceUrl]: { status: "error",
            message: "The complete album tracklist is still loading. It will be retried automatically." } };
          return;
        }
        await onSaveAlbumToLibrary!(sourceTracks, release);
      }
      if (!isCurrent()) return;
      const messageText = "Album saved to library.";
      albumSaveState = { ...albumSaveState, [sourceUrl]: { status: "saved", message: messageText } };
    } catch {
      if (isCurrent()) albumSaveState = { ...albumSaveState, [sourceUrl]: { status: "error", message: "Could not save this album." } };
    }
  }

  const visibleSourceOccurrences = $derived.by(() => {
    const source = tracks?.items ?? [];
    const items = source.map((track, sourceIndex) => ({ track, sourceIndex, sortTrack: { ...track } })).filter((row) => !trackQuery.trim() || normalizeName(`${row.track.title} ${row.track.artist} ${row.track.album ?? ""} ${row.track.version ?? ""} ${row.track.releaseDate ?? ""}`).includes(normalizeName(trackQuery)))
      .filter(({track}) => trackAvailability === "all" || (trackAvailability === "on-device" ? isTrackDownloaded(track) : !isTrackDownloaded(track)));
    const range = durationRange(trackMinDuration, trackMaxDuration);
    const filtered = filterTracks(items.map(row => row.sortTrack), {
      ...range,
      ...releaseArguments({ releaseFrom: trackReleaseFrom, releaseTo: trackReleaseTo }),
    });
    const bySortTrack = new Map(items.map(row => [row.sortTrack, row]));
    return sortTracks(filtered, trackSort, trackSortDirection).map(row => { const item = bySortTrack.get(row)!; return { track: item.track, sourceIndex: item.sourceIndex }; }).filter(row => hasNoteVisible(row.track));
  });
  const currentSourceIndex = $derived(currentAlbumIndex(playingTrack, tracks?.items ?? []));
  const visibleSourceTracks = $derived(visibleSourceOccurrences.map(row => row.track));
  const artistPlayback = $derived(section === "local" ? visibleLocalArtistTracks : section === "tracks" ? visibleSourceTracks
    : visibleTopTracks.length ? visibleTopTracks : visibleSourceTracks);
  let loadingArtistPlayback = $state(false);
  async function playArtist(shuffle: boolean) {
    if (!selectedArtist || loadingArtistPlayback) return;
    if (section === "local" && visibleLocalArtistTracks[0]
      && onPlayLocalView?.(visibleLocalArtistTracks[0], localArtistPageRequest(0), shuffle)) return;
    const generation = requestGeneration;
    const queue = [...artistPlayback];
    // An artist opened directly on Discography may not have any top tracks.
    if (!queue.length && !tracks && section !== "local") {
      loadingArtistPlayback = true;
      try {
        const page = await getArtistTracks(selectedArtist.artist);
        if (generation !== requestGeneration) return;
        if (!tracks) tracks = page;
        queue.push(...visibleSourceTracks);
        if (!queue.length) error = "No artist tracks available to play.";
      } catch (cause) {
        if (generation === requestGeneration) error = message(cause);
        return;
      } finally { loadingArtistPlayback = false; }
    }
    if (shuffle) {
      for (let i = queue.length - 1; i > 0; i--) {
        const j = Math.floor(Math.random() * (i + 1));
        [queue[i], queue[j]] = [queue[j]!, queue[i]!];
      }
    }
    if (queue[0]) void onPlayTrack?.(queue[0], queue, 0);
  }

  async function runSearch(openExactArtist = false, fromBiography = false) {
    const term = query.trim();
    if (!term) return;
    const generation = advanceRequestGeneration();
    busy = true; error = ""; selectedArtist = null; requestedArtistRef = null; profile = null; results = []; searchTerm = ""; searchMoreQuery = ""; searchPage = 0; searchHasMore = false; searchWarnings = [];
    resetLinkedReleases();
    scrollRestorePending = true;
    try {
      let biographyCandidates: ArtistSearchResult[] = [];
      let narrowedPage: ArtistSearchPage | null = null;
      let narrowedQuery = "";
      if (openExactArtist) {
        const quoted = term.replace(/["\\]/g, "\\$&");
        const artistQuery = `artist:"${quoted}"`;
        narrowedQuery = fromBiography ? `${artistQuery} OR alias:"${quoted}"` : artistQuery;
        const narrowed = await searchArtists(narrowedQuery, 1).catch(() => null);
        if (generation !== requestGeneration || query.trim() !== term) return;
        const nameKey = (name: string) => name.normalize("NFKC").trim().replace(/\s+/g, " ").toLocaleLowerCase();
        // Match the backend's explicit MusicBrainz alias policy: NFC and Unicode
        // casing only, without compatibility folding, punctuation/whitespace edits,
        // transliteration, or locale-dependent lowercasing.
        const aliasKey = (name: string) => name.trim().toLowerCase().normalize("NFC");
        const exact = dedupeArtistResults(narrowed?.results ?? []).filter(result => nameKey(result.name) === nameKey(term)
          || (fromBiography && result.artist.provider === "musicbrainz" && result.nameAliases?.some(alias => aliasKey(alias.name) === aliasKey(term))));
        if (narrowed && !narrowed.hasMore && narrowed.warnings.length === 0 && exact.length === 1) {
          await openArtist(exact[0]!, "", fromBiography);
          return;
        }
        if (narrowed) {
          narrowedPage = narrowed;
          if (fromBiography) biographyCandidates = narrowed.results;
        }
      }
      if (fromBiography && narrowedPage?.hasMore) {
        // Biography-link searches keep paging the narrowed query instead of
        // mixing it with a second unquoted page 1 stream, which would
        // duplicate or lose candidates. Generic exact-name lookups still fall
        // back to the established general search and pagination.
        searchTerm = term;
        searchMoreQuery = narrowedQuery;
        results = dedupeArtistResults(narrowedPage.results);
        searchPage = narrowedPage.page;
        searchHasMore = true;
        searchWarnings = narrowedPage.warnings;
        if (!results.length) searchWarnings = [...searchWarnings, "No artists found."];
        return;
      }
      const page = await searchArtists(term, 1).catch(cause => {
        if (!biographyCandidates.length) throw cause;
        return { page: 1, hasMore: false, results: [], warnings: [] };
      });
      if (generation !== requestGeneration) return;
      searchTerm = term;
      results = dedupeArtistResults([...biographyCandidates, ...page.results]);
      searchPage = page.page;
      searchHasMore = page.hasMore;
      searchWarnings = [...new Set([...(narrowedPage?.warnings ?? []), ...page.warnings])];
      if (!results.length) searchWarnings = [...searchWarnings, "No artists found."];
    } catch (cause) { if (generation === requestGeneration) error = message(cause); }
    finally { if (generation === requestGeneration) busy = false; }
  }
  const sortAvailability = $derived(tracks?.nextCursor
    ? allTrackSortFieldsAvailable()
    : trackSortAvailability(tracks?.items ?? []));

  function publishArtistProfile(result: ArtistProfile, generation: number) {
    profile = result;
    profileTrackMatchFailed = false;
    const published = profile;
    if (!prepareArtistProfileTopTracks || !result.topTracks.length) return;
    void prepareArtistProfileTopTracks(result).then(topTracks => {
      if (generation === requestGeneration && profile === published && !navigationDestroyed) {
        profile = { ...result, topTracks };
      }
    }).catch(() => {
      if (generation === requestGeneration && profile === published && !navigationDestroyed) {
        profileTrackMatchFailed = true;
      }
    });
  }

  function openBiographyLink(segment: BiographySegment) {
    const action = biographyLinkAction(segment, { artist: true, artistName: true, release: Boolean(onOpenDiscogsRelease) });
    if (action?.kind === "artist" && !readableGuestProvider(action.artist.provider)) {
      if (visibleGuestProvider(action.artist.provider)) void call("open_external_url", { url: artistCatalogUrl(action.artist) });
      return;
    }
    if (action?.kind === "release" && onOpenDiscogsRelease) onOpenDiscogsRelease(action.release, segment.unnamed ? "" : segment.text);
    else if (action?.kind === "release") void call("open_external_url", { url: segment.url ?? `https://www.discogs.com/${action.release.kind}/${action.release.id}` });
    else if (action?.kind === "artist") void openArtist({ artist: action.artist, name: segment.unnamed ? "" : segment.name ?? segment.text, sourceUrl: artistCatalogUrl(action.artist) });
    else if (action?.kind === "artistName") { query = action.name; void runSearch(true, true); }
    else if (action?.kind === "url") void call("open_external_url", { url: action.url });
  }

  async function openArtist(artist: ArtistSearchResult, trackSearch = "", recordRoute = true) {
    if (!readableGuestProvider(artist.artist.provider)) return;
    requestedArtistRef = artist.artist;
    onArtistSelected?.(artist.artist, artist.name, recordRoute);
    const generation = advanceRequestGeneration();
    busy = true; error = ""; review = null;
    primaryReleaseUnavailable = false;
    resetLinkedReleases();
    loadingReleaseOrder = false;
    releaseTrackCache = {}; releaseEditionPages = {}; loadingReleaseEditions = {}; releaseEditionErrors = {}; loadingRelease = {}; releaseLoadErrors = {}; expandedEditionUrl = ""; editionByGroup = {};
    localArtistRequestGeneration++; localArtistTracks = []; localArtistTotal = 0; localArtistSortAvailability = null; localArtistLoading = false;
    resetTopTracks();
    selectedArtist = artist; profile = null; section = initialSection;
    releaseProvider = artistProviderOnly ? artist.artist.provider : "All sources";
    catalogTrackQuery = trackSearch;
    scrollRestorePending = true;
    releases = null; tracks = null; collaborations = null;
    try {
      const profileRead = getArtistProfile(artist.artist);
      if (section === "tracks" && artist.artist.provider === "musicbrainz") {
        // MusicBrainz already has the exact recording lookup key. Other
        // providers may need the verified crosswalk from the profile first.
        const promise = getArtistTracks(artist.artist, undefined, trackSearch || undefined);
        void promise.catch(() => {}); // The profile may settle after this read.
        initialTrackRead = { artistKey: artistCatalogKey(artist.artist), query: trackSearch, promise };
      }
      const result = await profileRead;
      if (generation !== requestGeneration || !readableGuestProvider(artist.artist.provider)) return;
      if (guestCatalogProviders && artistCatalogKey(result.artist.artist) !== artistCatalogKey(artist.artist)) {
        throw new Error("Artist profile did not match the requested catalog identity.");
      }
      selectedArtist = result.artist;
      publishArtistProfile(result, generation);
      if (!artist.name.trim() && result.artist.name.trim()) {
        onArtistSelected?.(artist.artist, result.artist.name, false);
      }
      if (!releases) releases = result.releases;
      if (bandcampLabel || (result.artist.artist.provider === "bandcamp" && section === "overview")) section = "releases";
      if (section === "releases" || section === "tracks" || section === "collaborations") await loadSection(section);
      if (section === "local" && onLoadLocalAssetsPage) resetLocalArtistQuery();
    } catch (cause) {
      if (generation === requestGeneration) {
        if (artist.artist.provider === "musicbrainz" && section === "releases") {
          await loadPrimaryMusicBrainzReleases(artist.artist, generation);
        } else {
          error = friendlyProfileError(cause, artist);
        }
      }
    }
    finally {
      if (generation === requestGeneration) {
        initialTrackRead = undefined;
        busy = false;
      }
    }
  }

  async function moreSearchResults() {
    if (!searchHasMore || busy) return;
    const generation = requestGeneration;
    busy = true;
    try {
      const page = await searchArtists(searchMoreQuery || searchTerm, searchPage + 1);
      if (generation !== requestGeneration) return;
      results = dedupeArtistResults([...results, ...page.results]);
      searchPage = page.page;
      searchHasMore = page.hasMore;
      searchWarnings = page.warnings;
    } catch (cause) { if (generation === requestGeneration) error = message(cause); }
    finally { if (generation === requestGeneration) busy = false; }
  }

  function dedupeArtistResults(items: ArtistSearchResult[]): ArtistSearchResult[] {
    const seen = new Set<string>();
    return items.filter((item) => {
      const key = `${item.artist.provider}:${item.artist.id}`;
      if (seen.has(key)) return false;
      seen.add(key);
      return true;
    });
  }

  // Name-only page (opened from a song that never resolved to a catalog id): when it stays empty, look the artist up by
  // verified exact name. One verified candidate upgrades the page in place; otherwise a quiet "Find this artist" remains.
  let nameOnly = $state<"idle" | "checking" | "unresolved">("idle");
  /** Nothing to list, nothing to do and nothing failed: the Top tracks section is left out. */
  const topNothing = $derived(!topTracks.length && topOptions.length <= 1 && !failedDefaultTopRef && !autoTopPagePending
    && (!activeTopRef || Boolean(activeTopPage && !activeTopPage.loading && !activeTopPage.error && !activeTopPage.nextCursor))
    && !(nameOnly === "unresolved" && !combinedReleaseItems.length)
    && !(topProvider === "lastfm" && profile?.sourceCoverage?.some(coverage => coverage.provider === "lastfm"
      && (coverage.status === "unavailable" || coverage.status === "not configured" && hostFeatures))));
  const nameOnlyAttempts = new Set<string>();
  $effect(() => {
    const name = artistName?.trim() ?? "";
    const find = findNameOnlyArtist;
    if (initialArtistRef || !name || !find) { nameOnly = "idle"; return; }
    const searchEmpty = !selectedArtist && !busy && searchTerm === name && results.length === 0;
    const thin = Boolean(selectedArtist && profile && !busy && !topTracks.length && !combinedReleaseItems.length
      && !primaryReleaseUnavailable && !Object.values(linkedReleaseLoading).some(Boolean));
    if (!searchEmpty && !thin) return;
    const current = selectedArtist ? artistCatalogKey(selectedArtist.artist) : "";
    const key = `${name}|${current}`;
    if (nameOnlyAttempts.has(key)) return;
    const controller = new AbortController();
    const timer = setTimeout(() => {
      nameOnly = "checking";
      void find(name, activeTrack?.title, controller.signal).then(result => {
        if (controller.signal.aborted) return;
        nameOnlyAttempts.add(key);
        if (result.status === "resolved" && artistCatalogKey(result.artist) !== current && onUpgradeArtist) { nameOnly = "idle"; onUpgradeArtist(result); }
        else nameOnly = "unresolved";
      }).catch(() => { if (!controller.signal.aborted) nameOnly = "unresolved"; });
    }, 1500);
    return () => { clearTimeout(timer); controller.abort(); if (nameOnly === "checking") nameOnly = "idle"; };
  });

  function backToResults() {
    onArtistSelected?.(null, query);
    advanceRequestGeneration();
    localArtistRequestGeneration++;
    localArtistLoading = false;
    busy = false;
    resetTopTracks();
    selectedArtist = null; requestedArtistRef = null;
    profile = null;
    releases = null;
    resetLinkedReleases();
    tracks = null;
    collaborations = null;
    releaseEditionPages = {}; loadingReleaseEditions = {}; releaseEditionErrors = {};
  }

  async function loadSection(requested: Exclude<typeof section, "concerts">) {
    // The old Collaborations tab is the Overview "Relationships" section now.
    const next = requested === "collaborations" ? "overview" : requested;
    onSectionChange?.(next);
    section = next;
    if (next !== "local") localArtistRequestGeneration++;
    if (!selectedArtist) return;
    if (next === "local" && onLoadLocalAssetsPage) {
      localArtistLoading = false;
      void loadLocalArtistPage(false);
      return;
    }
    const generation = requestGeneration;
    busy = true; error = "";
    try {
      if (next === "releases" && (!releases || musicBrainzReleaseUnavailable(releases))) {
        if (selectedArtist.artist.provider === "musicbrainz") await loadPrimaryMusicBrainzReleases(selectedArtist.artist, generation, Boolean(releases));
        else await fetchReleasePage(selectedArtist.artist, null, generation);
      }
      if ((next === "tracks" || next === "overview") && (!tracks || (!tracks.items.length && tracks.warnings.length))) {
        const artist = selectedArtist.artist;
        const query = catalogTrackQuery;
        const initial = initialTrackRead;
        const result = await (initial?.artistKey === artistCatalogKey(artist) && initial.query === query
          ? initial.promise
          : getArtistTracks(artist, undefined, query || undefined));
        if (generation === requestGeneration) tracks = result;
      }
      if (generation !== requestGeneration) return;
      if (next === "releases" && !supplementalArtists.length) await completeReleaseOrder(generation);
    } catch (cause) { if (generation === requestGeneration) error = message(cause); }
    finally { if (generation === requestGeneration) busy = false; }
  }

  async function completeReleaseOrder(generation: number) {
    if (!selectedArtist || !releases?.nextCursor || releases.warnings.length) return;
    const artist = selectedArtist.artist;
    const taskKey = `${generation}:${artist.provider}:${artist.id}`;
    const existing = releaseOrderLoads.get(taskKey);
    if (existing) return existing;
    let task!: Promise<void>;
    task = (async () => {
      const seen = new Set<string>();
      loadingReleaseOrder = true;
      try {
        for (let page = 0; page < 20 && generation === requestGeneration && section === "releases" && releases?.nextCursor; page++) {
          const cursor = releases.nextCursor;
          if (seen.has(cursor)) break;
          seen.add(cursor);
          const next = await fetchReleasePage(artist, cursor, generation);
          if (generation !== requestGeneration) return;
          if (next.warnings.length) break;
        }
      } finally {
        if (releaseOrderLoads.get(taskKey) === task) releaseOrderLoads.delete(taskKey);
        if (generation === requestGeneration) loadingReleaseOrder = false;
      }
    })();
    releaseOrderLoads.set(taskKey, task);
    return task;
  }

  const releasePages = roundRobinPages();
  const automaticReleasePage = $derived.by(() => {
    const sources: PageSource[] = [];
    if (releases?.nextCursor && !primaryReleaseUnavailable && !releases.warnings.length
      && (sharedDiscography || releaseProvider === releases.artist.provider
        || releases.sourceCoverage.some(item => item.provider === releaseProvider))) {
      sources.push({ id: "primary", progress: String(releases.items.length), load: moreReleases });
    }
    for (const artist of supplementalArtists) {
      const id = artistCatalogKey(artist);
      const page = linkedReleasePages[id];
      const cursor = page?.nextCursor;
      if (cursor && !linkedReleaseErrors[id] && (sharedDiscography || releaseProvider === artist.provider)) {
        sources.push({ id, progress: String(page.items.length), load: () => loadLinkedReleasePage(artist, cursor) });
      }
    }
    return releasePages(pagingGeneration, sources, !busy && !restoringNavigationSnapshot && !loadingReleaseOrder
      && !Object.values(linkedReleaseLoading).some(Boolean));
  });

  async function moreReleases() {
    if (!selectedArtist || !releases?.nextCursor || busy) return;
    const generation = requestGeneration;
    const artist = selectedArtist.artist;
    busy = true;
    try {
      await fetchReleasePage(artist, releases.nextCursor, generation);
      if (generation !== requestGeneration) return;
      if (!supplementalArtists.length) await completeReleaseOrder(generation);
    } catch {
      if (generation === requestGeneration) primaryReleaseUnavailable = true;
    }
    finally { if (generation === requestGeneration) busy = false; }
  }

  function searchTypedTitle() {
    const title = trackQuery.trim().slice(0, 120);
    if (!title || busy || !selectedArtist) return;
    trackQuery = "";
    void searchCatalogTracks(title);
  }
  // The field lives in the shared list bar (on wide layouts, in the app header): Enter is read where it is typed.
  function catalogSearchKey(event: KeyboardEvent) {
    if (section === "tracks" && event.key === "Enter" && !event.isComposing && (event.target as Element | null)?.getAttribute?.("aria-label") === "Filter loaded tracks") searchTypedTitle();
  }

  async function searchCatalogTracks(title: string) {
    if (!selectedArtist || busy) return;
    const artist = selectedArtist;
    const generation = requestGeneration;
    busy = true; error = "";
    try {
      if (title && tracks?.catalogSearchAvailable === false && onSearchCatalogByName) {
        await onSearchCatalogByName(artist.name, title);
        return;
      }
      const page = await getArtistTracks(artist.artist, undefined, title || undefined);
      if (generation !== requestGeneration) return;
      if (title && page.catalogSearchAvailable === false && onSearchCatalogByName) {
        await onSearchCatalogByName(artist.name, title);
        return;
      }
      catalogTrackQuery = title;
      trackQuery = "";
      tracks = page;
    } catch (cause) { if (generation === requestGeneration) error = message(cause); }
    finally { if (generation === requestGeneration) busy = false; }
  }

  async function moreTracks() {
    if (!selectedArtist || !tracks?.nextCursor || busy) return;
    const generation = requestGeneration;
    const artist = selectedArtist.artist;
    busy = true;
    try {
      const next = await getArtistTracks(artist, tracks.nextCursor, catalogTrackQuery || undefined);
      if (generation !== requestGeneration) return;
      tracks = { ...next, items: [...tracks.items, ...next.items] };
    } catch (cause) { if (generation === requestGeneration) error = message(cause); }
    finally { if (generation === requestGeneration) busy = false; }
  }

  async function moreCollaborations() {
    if (!selectedArtist || !collaborations?.nextCursor || busy) return;
    const generation = requestGeneration;
    const artist = selectedArtist.artist;
    busy = true;
    try {
      const next = await getArtistCollaborations(artist, collaborations.nextCursor);
      if (generation !== requestGeneration) return;
      collaborations = { ...next, items: [...collaborations.items, ...next.items] };
    } catch (cause) { if (generation === requestGeneration) error = message(cause); }
    finally { if (generation === requestGeneration) busy = false; }
  }

  async function inspectRelease(release: ArtistReleaseRef) {
    if (!activeTrack) { error = "Select a library track first to review metadata suggestions."; return; }
    busy = true; error = ""; selectedFields = [];
    try { review = await resolveRecordingMetadata(activeTrack, release, null); }
    catch (cause) { error = message(cause); }
    finally { busy = false; }
  }

  function toggleField(key: MetadataFieldKey, checked: boolean) {
    selectedFields = checked ? [...new Set([...selectedFields, key])] : selectedFields.filter((item) => item !== key);
  }

  async function applyReview() {
    if (!activeTrack || !review || !selectedFields.length) return;
    busy = true;
    try { await onApplyMetadata(activeTrack, review, selectedFields); review = null; }
    catch (cause) { error = message(cause); }
    finally { busy = false; }
  }

  function message(cause: unknown): string { return cause instanceof Error ? cause.message : String(cause); }
  async function retryLastfmProfile() {
    const artist = selectedArtist?.artist;
    const generation = requestGeneration;
    if (!artist || lastfmRetryGeneration === generation) return;
    lastfmRetryGeneration = generation;
    try {
      const refreshed = await getArtistProfile(artist);
      if (generation === requestGeneration && !navigationDestroyed) publishArtistProfile(refreshed, generation);
    } catch {
      // The existing unavailable state remains available for another retry.
    } finally {
      if (lastfmRetryGeneration === generation) lastfmRetryGeneration = undefined;
    }
  }

  const bandcampUnavailable = "Couldn't read this Bandcamp page. Open it in the browser or retry.";
  function friendlyProfileError(cause: unknown, artist: ArtistSearchResult | null): string {
    if (typeof cause === "object" && cause !== null) {
      if ("code" in cause && cause.code === "bandcamp_unreadable" && artist?.artist.provider === "bandcamp") {
        return bandcampUnavailable;
      }
      if ("message" in cause && typeof cause.message === "string") return cause.message;
    }
    return message(cause);
  }
  // The artist note lives in the ⋯ menu (Add or Edit); the page only shows the note itself once one exists.
  const artistNoteArgs = $derived(selectedArtist?.name ? { artist: selectedArtist.name, ...(selectedArtist.artist.provider === "musicbrainz" ? { musicbrainzId: selectedArtist.artist.id } : {}) } : null);
  let artistHasNote = $state(false);
  let artistNoteRevision = $state(0);
  $effect(() => {
    const refresh = () => artistNoteRevision++;
    window.addEventListener(NOTES_CHANGED_EVENT, refresh);
    return () => window.removeEventListener(NOTES_CHANGED_EVENT, refresh);
  });
  $effect(() => {
    void artistNoteRevision;
    const args = artistNoteArgs;
    if (!hostFeatures || !args) { artistHasNote = false; return; }
    let current = true;
    void noteFor({ ...args, kind: "artist" }).then(result => { if (current) artistHasNote = Boolean(result?.note); }).catch(() => { if (current) artistHasNote = false; });
    return () => { current = false; };
  });
  function editArtistNote() {
    if (selectedArtist?.name && artistNoteArgs) openNoteEditor({ target: { kind: "artist", label: selectedArtist.name, args: artistNoteArgs } });
  }
</script>

<svelte:window onkeydown={catalogSearchKey} />

<section bind:this={pageElement} class="artist-page" aria-label="Artist discovery" use:onPageScroll={(top) => onScroll?.(top)} onscroll={(event) => onScroll?.(event.currentTarget.scrollTop)}>
  <!-- One Back and one ⋯ per page: once the hero is showing, a phone has Back inside it (and ⋯ in its action row). -->
  {#if !selectedArtist}{@render mobilePrelude?.()}{:else if mobileBack && initialArtistRef && artistCatalogKey(initialArtistRef) !== lastInitialArtistKey}<div class="mobile-list-prelude">{@render mobileBack()}</div>{:else if !mobileBack}{@render mobilePrelude?.()}{/if}
  {#if !selectedArtist}
  <header>
    <div><p class="eyebrow">MUSICBRAINZ · DISCOGS</p><h2>Artist discovery</h2>
      <p class="muted">Find an artist identity, explore source credits, and review metadata suggestions.</p></div>
  </header>
  <form class="search" onsubmit={(event) => { event.preventDefault(); void runSearch(); }}>
    <input bind:value={query} placeholder="Search artist name" aria-label="Search artist name" />
    <button class="primary" type="submit" disabled={busy || !query.trim()}>{busy ? "Loading…" : "Search"}</button>
  </form>
  {/if}
  {#if error}
    <div class="notice error" role="alert">
      <p>{error === bandcampUnavailable ? error : "Artist catalog unavailable."}</p>
      {#if selectedArtist && !profile}
        <div class="error-actions">
          <button class="secondary" type="button" onclick={() => void openArtist(selectedArtist!, catalogTrackQuery, false)}>Retry</button>
          {#if selectedArtist.sourceUrl || artistCatalogUrl(selectedArtist.artist)}
            <a class="secondary" href={selectedArtist.sourceUrl || artistCatalogUrl(selectedArtist.artist)} target="_blank" rel="noreferrer">Open in browser ↗︎</a>
          {/if}
        </div>
      {/if}
    </div>
  {/if}
  {#if profile && profileTrackMatchFailed && section === "overview"}
    {#if !localMatchNoticeDismissed}<Notice>Local playback matches are unavailable.{#snippet action()}<button class="quiet" type="button" aria-label="Dismiss notice" onclick={() => { localMatchNoticeDismissed = true; }}>Dismiss</button>{/snippet}</Notice>{/if}
  {/if}
  {#if saveError && selectedArtist && saveError.artist === artistCatalogKey(selectedArtist.artist)}<Notice kind="error">{saveError.message}</Notice>{/if}
  {#if overrideError && hostFeatures}<p role="status">Artist source changes are unavailable.</p>{/if}
  {#if bandcampTrackOrigin?.label}
    <a class="secondary" href={bandcampTrackOrigin.url} target="_blank" rel="noreferrer">
      Label · {bandcampTrackOrigin.name} ↗︎
    </a>
  {/if}
  {#if onRetrySpotifyArtist && !spotifyLinkResolved}
    <button class="secondary spotify-link-note" type="button" onclick={onRetrySpotifyArtist}>Spotify link unavailable · Retry</button>
  {/if}
  {#if searchWarnings.length}<Notice role="none">Some catalog results are unavailable.</Notice>{/if}

  {#if initialArtistRef && selectedArtist && artistCatalogKey(initialArtistRef) !== lastInitialArtistKey}
    <p class="muted" role="status">Loading artist…</p>
  {:else if !selectedArtist}
    <div class="results" aria-live="polite">
      {#each results as result (result.artist.provider + result.artist.id)}
        {@const display = artistDisplayName(result, [], navigator.language)}
        <button class="artist-result" onclick={() => void openArtist(result)}>
          <span><strong>{display.name}</strong>{#if result.disambiguation}<small>{result.disambiguation}</small>{/if}</span>
          <span class="source">{result.artist.provider} · {territoryLabel(result.country) || "country unknown"}</span>
        </button>
      {/each}
    </div>
    {#if searchHasMore}<button class="secondary" use:autoPage={{key:`${pagingGeneration}:${results.length}`,enabled:!busy && query.trim() === searchTerm && !restoringNavigationSnapshot,onMore:moreSearchResults}} onclick={() => void moreSearchResults()} disabled={busy}>Load more artists</button>{/if}
  {:else}
    {#if showSearchResultsButton}<button class="back" onclick={backToResults}>← Search results</button>{/if}
    {@const display = artistDisplayName(selectedArtist, profile?.aliases, navigator.language)}
    <!-- A small phone has room for one row: what does not fit there opens with ⋯. -->
    {@const oneRow = Boolean(mobileBack) && isSmallPhone()}
    {#snippet photoSource()}
        {#if !bandcampLabel && imageChoices.options.length > 1 && imageChoices.selected}
          <label class="photo-source">⋯ <span class="sr-only">Photo source</span><select class="quiet-source-select" aria-label="Photo source" value={imageChoices.selected.source} onchange={(event) => chooseSource("image", event.currentTarget.value)}>{#each imageChoices.options as option (option.source)}<option value={option.source}>{artistSourceLabel(option.source)}</option>{/each}</select></label>
        {/if}
    {/snippet}
    {#snippet artistFacts()}
        {#if factLine.length}<p class="artist-summary">{#each factLine as fact, index (index)}{index ? " · " : ""}{#if "entry" in fact}{fact.before}<button type="button" class="fact-link" aria-label={`Explore artists in ${fact.name}`} onclick={() => onExploreArtistPlace?.(fact.entry)}>{fact.name}</button>{:else}{fact.text}{/if}{/each}</p>{/if}
        {#if profile?.aliases.length && !shownProfile?.biography}<p class="artist-aka">Also known as {profile.aliases.slice(0, 4).join(" · ")}</p>{/if}
        {#if providerMenuRows.length}
          <div class="linked-provider-icons" role="group" aria-label="Linked providers" data-testid="linked-provider-icons">
            {#each providerMenuRows as { ref, inApp, url } (artistCatalogKey(ref))}
              {@const name = providerLabel(ref.provider)}
              {#if inApp}
                <button type="button" title={name} aria-label={`Open ${name}`} onclick={() => void onOpenArtistProvider?.(ref, selectedArtist!.name)}><ProviderLogo provider={ref.provider === "youtube-music" ? "youtube" : ref.provider} size={16} /></button>
              {:else}
                <a href={url} title={name} aria-label={`Open ${name} website`} target="_blank" rel="noreferrer"><ProviderLogo provider={ref.provider === "youtube-music" ? "youtube" : ref.provider} size={16} /></a>
              {/if}
            {/each}
          </div>
        {/if}
    {/snippet}
    {#snippet saveArtist()}
      {#if hostFeatures && webDevice.hostTool("save_library_artist") && !bandcampLabel && selectedArtist && (selectedArtist.artist.provider !== "bandcamp" || profile)}
        {@const artist = artistCatalogKey(selectedArtist.artist)}
        <SaveArtistButton name={selectedArtist.name} provider={selectedArtist.artist.provider} providerId={selectedArtist.artist.id} sourceUrl={selectedArtist.sourceUrl} artworkUrl={shownProfile?.imageUrl}
          onError={message => { saveError = message ? { artist, message } : null; }} />
      {/if}
    {/snippet}
    <ArtistBanner class={`artist-heading ${oneRow ? "one-row" : ""}`} back={mobileBack} originalName={display.original} name={display.name || (busy ? "Loading artist…" : "Artist")} label={bandcampLabel ? "Bandcamp label" : undefined} artworkUrl={shownProfile?.imageUrl} portraitTools={oneRow ? undefined : photoSource} details={oneRow ? undefined : artistFacts}>
      {#snippet actions()}
        {#if !bandcampLabel && onPlayTrack}
          {@const disabled = busy || loadingArtistPlayback || (!artistPlayback.length && (section === "local" || Boolean(tracks)))}
          <CollectionActions name={display.name || "artist"} {disabled} onPlay={() => void playArtist(false)} onShuffle={oneRow ? undefined : () => void playArtist(true)} />
        {/if}
        {#if selectedArtist?.name}
          {#if !oneRow}{@render saveArtist()}{/if}
          <details class="artist-provider-menu" use:dismissDetails><summary aria-label={`More actions for ${selectedArtist.name}`}><MenuIcon name="more" /></summary><div class="release-menu-content" use:closeOnChoice>
            {#if oneRow}
              <p class="provider-menu-heading artist-menu-name">{display.name}{#if display.original}<small> {display.original}</small>{/if}{#if bandcampLabel}<small> Bandcamp label</small>{/if}</p>
              {@render artistFacts()}
            {/if}
            {#if oneRow}
              {#if !webDevice.party && !bandcampLabel && onPlayTrack}<button type="button" disabled={busy || loadingArtistPlayback || (!artistPlayback.length && (section === "local" || Boolean(tracks)))} onclick={() => void playArtist(true)}>Shuffle</button>{/if}
              {@render saveArtist()}
              {@render photoSource()}
              <hr class="provider-menu-divider" />
            {/if}
            {#if bandcampTrackOrigin && !bandcampTrackOrigin.label}
              <p class="provider-menu-heading">Track source</p>
              <a class="provider-menu-main" href={bandcampTrackOrigin.url} target="_blank" rel="noreferrer">Bandcamp · {bandcampTrackOrigin.name} ↗︎</a>
            {/if}
            {#if mobileBack && hasPageOptions()}<button type="button" data-testid="artist-page-options" onclick={requestPageOptions}>Page options…</button>{/if}
            {#if !bandcampLabel && hostFeatures}<button type="button" data-testid="artist-note-action" onclick={editArtistNote}>{artistHasNote ? "Edit artist note" : "Add artist note"}</button>{/if}
            {#if !bandcampLabel && hostFeatures}<button type="button" data-testid="artist-history-action" onclick={() => void loadSection("history")}>Listening history</button>{/if}
            {#if !bandcampLabel && artistProviderOnly && onShowMergedArtist}<button onclick={() => { releaseProvider = "All sources"; void onShowMergedArtist?.(); }}>Show merged artist</button>{/if}
            {#if !bandcampLabel && artistProviderOnly}
              {#if providerMenuRows.length}<hr class="provider-menu-divider" />{/if}
              {@render findOn()}
            {/if}
            {#if !bandcampLabel && !artistProviderOnly}
              {#if providerMenuRows.length}<hr class="provider-menu-divider" />{/if}
              {#if !hostFeatures}{@render findOn()}{:else}<details class="artist-source-options"><summary>Manage linked sources…</summary>
                {#each linkedArtistSources as { artist, evidence } (artistCatalogKey(artist))}
                  <ArtistIdentityChip label={evidenceTooltip(providerLabel(artist.provider), evidence)}
                    disabled={overrideBusy} action={setArtistOverride ? "Unlink" : undefined}
                    onAction={() => void changeArtistOverride(artist, "unlink")} />
                {/each}
                {#each currentOverrides?.unlinks ?? [] as artist (artistCatalogKey(artist))}
                  <ArtistIdentityChip label={`${providerLabel(artist.provider)} · Not this artist`}
                    disabled={overrideBusy} onClear={setArtistOverride ? () => void changeArtistOverride(artist, "clear") : undefined} />
                {/each}
                {#each missingArtistResolutions as { provider, result } (provider)}
                  {#if result.status === "possible" || result.status === "autoLinkRemoved"}
                    {#each result.status === "possible" ? result.artists : result.candidates as artist (artistCatalogKey(artist))}
                      <ArtistIdentityChip label={`${providerLabel(provider)} · Possible match`} href={artistCatalogUrl(artist)}
                        disabled={overrideBusy} action={setArtistOverride ? "Link this artist" : undefined}
                        onAction={() => void changeArtistOverride(artist, "link")} />
                      {#if setArtistOverride}<button disabled={overrideBusy} onclick={() => void changeArtistOverride(artist, "unlink")}>Not this artist</button>{/if}
                    {/each}
                  {/if}
                {/each}
                {@render findOn()}
              </details>{/if}
            {/if}
          </div></details>
        {/if}
      {/snippet}
    </ArtistBanner>
    {#snippet findThisArtist()}<button type="button" class="find-artist-action entity-link" onclick={() => { query = artistName?.trim() || query; backToResults(); }}>Find this artist</button>{/snippet}
    <nav class="tabs section-switcher" aria-label="Artist sections">
      {#each sectionTabs as item (item[0])}
        {#if !bandcampLabel || item[0] === "releases"}
          <button data-testid={`artist-tab-${item[0]}`} class:active={section === item[0]} aria-pressed={section === item[0]} onclick={() => { tabsUsedFor = concertsMbid ?? undefined; if (item[0] === "concerts") section = "concerts"; else void loadSection(item[0] as Exclude<typeof section, "concerts">); }}>{item[1]}</button>
        {/if}
      {/each}
    </nav>
    {#if section === "overview"}
      {@const lastfmCoverage = profile?.sourceCoverage?.find(coverage => coverage.provider === "lastfm")}
      {@const topSortSources = topProvider === "lastfm" ? ["lastfm-top-tracks"] : [topProvider === "youtube-music" ? "youtube" : "spotify"]}
      {#snippet overviewAlbum(group: { key: string; editions: ArtistReleaseRef[] }, wide: boolean)}
        {@const edition = selectedEdition(group)}
        {@const cover = safeArtworkUrls([...(edition.artworkUrls ?? []), musicBrainzCover(edition.sourceUrl)])[0]}
        <button type="button" class="overview-album" class:wide onclick={() => {
          const open = phone && albumPageAction(edition);
          if (open) { void open(); return; }
          if (!releaseGroups.some(item => item.key === group.key)) releaseFilter = "All";
          void loadSection("releases").then(() => toggleRelease(group));
        }}>
          <span class="overview-cover">{#if cover}<img src={cover} alt="" loading="lazy" onerror={event => event.currentTarget.remove()} />{:else}<span aria-hidden="true">♫</span>{/if}</span>
          <span class="overview-album-title">{splitAlbumEdition(edition.title).title}</span>
          <small>{[releaseYear(edition.releaseDate) || edition.year, edition.primaryType].filter(Boolean).join(" · ")}</small>
        </button>
      {/snippet}
      {#snippet bioSection()}
        {#if shownProfile?.biography}<section class="artist-biography" aria-label="Artist biography"><h3 class="bio-heading">Biography {#if biographySources.options.length > 1 && biographySources.selected}<select class="quiet-source-select" aria-label="Biography source" value={biographySources.selected} onchange={(event) => chooseSource("biography", event.currentTarget.value)}>{#each biographySources.options as option (option.source)}<option value={option.source}>{artistSourceName(option.source)}</option>{/each}</select>{:else if shownProfile.biographySource}<small>{shownProfile.biographySource}</small>{/if}</h3>{#if profile?.aliases.length}<p class="alias-line">Also known as {profile.aliases.join(" · ")}</p>{/if}
          <p class="bio" bind:this={bioElement} class:preview={!bioExpanded}
            style:overflow={bioExpanded ? "visible" : "clip"}
            style:max-height="none">{#each biographySegments(shownProfile.biography, shownProfile.biographySource, mergeBiographyEntities(shownProfile.biographyEntities, resolvedBiography && resolvedBiography.id === biographyResolution ? resolvedBiography.names : null), articleLinks && articleLinks.url === biographyArticle ? articleLinks.links : null) as segment}{#if segment.url}<a href={segment.url} class:unresolved={segment.unnamed}
              target={segment.artist || segment.artistName || (segment.release && onOpenDiscogsRelease) ? undefined : "_blank"} rel="noopener noreferrer"
              onclick={(event) => { if (event.button !== 0 || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return; event.preventDefault(); openBiographyLink(segment); }}
              onauxclick={(event) => { if (event.button === 1 && segment.url) { event.preventDefault(); void call("open_external_url", { url: segment.url }); } }}>{segment.text}</a>{:else}{segment.text}{/if}{/each}</p>
          {#if bioExpanded || bioClipped}
            <button type="button" aria-expanded={bioExpanded} onclick={() => bioExpanded = !bioExpanded}>
              {bioExpanded ? "Less" : "More"}
            </button>
          {/if}
          {#if wikipediaPage}<a class="wikipedia-link" href={wikipediaPage} target="_blank" rel="noopener noreferrer">Read more on Wikipedia ↗︎</a>{/if}
        </section>{/if}
      {/snippet}
      {#if profile}{@render bioSection()}{/if}
      {#if (profile || topProvider === "youtube-music") && !topNothing}
        <section class="top-tracks" aria-label="Artist top tracks" data-provider={topProvider}>
        <h2 class="overview-heading">Top tracks{#if topOptions.length > 1}<span class="quiet-source">{" · "}<select class="quiet-source-select" aria-label="Top tracks source" value={topChoice ?? "auto"} onchange={(event) => { const value = event.currentTarget.value; topChoice = value === "auto" ? null : value as TopProvider; }}><option value="auto">Automatic{topChoice ? "" : ` (${providerLabel(topProvider)})`}</option>{#each topOptions as provider (provider)}<option value={provider}>{providerLabel(provider)}</option>{/each}</select></span>{/if}</h2>
        <div class="top-tracks-meta">
        {#if failedDefaultTopRef && defaultTopProvider}
          <button type="button" onclick={() => {
            const retryRef = failedDefaultTopRef;
            if (!retryRef || !defaultTopProvider) return;
            topChoice = defaultTopProvider;
            void loadTopPage(retryRef);
          }}>Retry {providerLabel(defaultTopProvider)}</button>
        {/if}
        </div>
        {#if topTracks.length}
          {#if visibleTopTracks.length}<TrackList showPlayCounts {showProviderCounts} showLibraryStatus presentation="playlist" scrollContainer={pageElement} tracks={visibleTopTracks} isCurrentRow={playingTrack ? (_, index) => visibleTopTrackOccurrences[index]?.sourceIndex === currentTopTrackIndex : undefined} selectionContext={`artist-top:${selectedArtist?.artist.provider}:${selectedArtist?.artist.id}:${activeTopRef?.id ?? topProvider}`} selectionKeys={visibleTopTrackOccurrences.map(row => String(row.sourceIndex))} selectionTracks={topTracks} selectionTrackKeys={topTracks.map((_, index) => String(index))} listLabel="Artist top tracks" onPlay={(track, _list, index) => onPlayTrack?.(track, visibleTopTracks, index)} onDownload={onDownloadTrack} onFavorite={onFavoriteTrack} onNext={track => onQueueTracks?.([track], "next")} onQueue={track => onQueueTracks?.([track], "append")} onPlaylist={onAddTrackToPlaylist} {onAddSelectedToPlaylist} onQueueSelected={onQueueTracks ? items => onQueueTracks(items, "append") : undefined} onArtist={navigateTrackArtist} onAlbum={onTrackAlbum} onContext={onTrackContext} {playingTrack} {bufferingTrack} {playingTrackId} {bufferingTrackId} {paused} />{#if activeTopRef && activeTopPage?.nextCursor && !activeTopPage.automaticStarted}<button type="button" class="secondary" data-testid="top-tracks-load-more" disabled={activeTopPage.loading} onclick={() => void loadTopPage(activeTopRef, activeTopPage?.nextCursor ?? null)}>Load more top tracks</button>{/if}{:else}<p class="muted">No loaded top tracks match these filters.</p>{/if}
        {:else if !activeTopPage?.loading && !activeTopPage?.error && !autoTopPagePending && (!activeTopRef || activeTopPage)}
          {#if nameOnly === "unresolved" && !combinedReleaseItems.length}
            <p class="muted">We could not match this artist to a catalog by name.</p>{@render findThisArtist()}
          {:else if topProvider === "lastfm" && lastfmCoverage?.status === "not configured" && hostFeatures}
            <p class="muted">Connect Last.fm in Settings to load top tracks.</p>
          {:else if topProvider === "lastfm" && lastfmCoverage?.status === "unavailable"}
            <p class="muted">Unavailable right now ·
              <button type="button" disabled={lastfmRetryGeneration !== undefined}
                onclick={() => void retryLastfmProfile()}>Retry</button>
            </p>
          {:else if topOptions.length > 1}
            <p class="muted">None from {providerLabel(topProvider)}.</p>
          {/if}
        {/if}
        {#if activeTopRef && (!activeTopPage || activeTopPage.loading)}<p role="status">{topTracks.length ? "Loading more" : "Loading"} {providerLabel(topProvider)} top tracks…</p>{/if}
        {#if activeTopRef && activeTopPage && !activeTopPage.loading && !autoTopPagePending && (activeTopPage.error || activeTopPage.nextCursor)}
          {@const ref = activeTopRef}
          {@const cursor = activeTopPage.nextCursor}
          {#if activeTopPage.error}
            <p class="muted">{activeTopPage.error === "Unavailable right now" || !activeTopPage.error ? "Unavailable right now" : `Unavailable right now: ${activeTopPage.error}`} · <button onclick={() => void loadTopPage(ref, cursor)}>Retry</button></p>
          {/if}
        {/if}
        </section>
      {/if}
      {#if profile && latestRelease}
        <section class="overview-latest" aria-label="Latest release">
          <h2 class="overview-heading">Latest release</h2>
          {@render overviewAlbum(latestRelease, true)}
        </section>
      {/if}
      {#if profile && overviewAlbums.length}
        <section class="overview-albums" aria-label="Albums">
          <div class="overview-heading-row"><h2 class="overview-heading">Albums</h2><button type="button" class="show-all" onclick={() => void loadSection("releases")}>Show all</button></div>
          <div class="album-strip">{#each overviewAlbums as group (group.key)}{@render overviewAlbum(group, false)}{/each}</div>
        </section>
      {/if}
      {#if profile && overviewRelations.length}
        <section class="overview-relationships" aria-label="Relationships">
          <h2 class="overview-heading">Relationships</h2>
          {#each overviewRelations as group (group.key)}
            {@const expanded = relationsExpanded.has(group.key)}
            <div class="rel-overview-group" data-relationship-group={group.key}>
              <h3>{group.label}</h3>
              <ul class="rel-chips">{#each (expanded ? group.entries : group.entries.slice(0, REL_GROUP_LIMIT)) as entry (entry.name + entry.sources.map(source => source.provider).join())}
                <li class:former={entry.former}>
                  {#if entry.artist && entry.artist.id !== selectedArtist?.artist.id && onArtistNavigate}<button type="button" class="rel-chip" onclick={() => void onArtistNavigate?.(entry.artist!, entry.name)}><span class="rel-avatar" aria-hidden="true">{entry.name.slice(0, 1).toUpperCase()}</span><span class="rel-name">{entry.name}</span></button>
                  {:else}<span class="rel-chip"><span class="rel-avatar" aria-hidden="true">{entry.name.slice(0, 1).toUpperCase()}</span><span class="rel-name">{entry.name}</span></span>{/if}
                  <small class="rel-hint">{[entry.dates, entry.former && !entry.dates ? "former" : null, entry.sources.map(source => relationshipProviderName(source.provider)).join(" · ")].filter(Boolean).join(" · ")}</small>
                </li>{/each}</ul>
              {#if group.entries.length > REL_GROUP_LIMIT && !expanded}<button type="button" class="show-all" onclick={() => { relationsExpanded = new Set([...relationsExpanded, group.key]); void moreCollaborationsIfNeeded(); }}>Show all {group.entries.length}</button>{/if}
            </div>
          {/each}
        </section>
      {/if}
      {#if worksArtistMbid && selectedArtist && !webDevice.party && (!webDevice.active?.guest || webDevice.allowed.search)}
        {@const artistMbid = worksArtistMbid}
        {#key artistMbid}
          <MusicBrainzWorks {call} {artistMbid} composerName={selectedArtist.name} showComposerScores={false}
            loadLocalWorks={onPlayTrack && hostFeatures ? async () => (await loadClassicalLibrary(call)).index.composers
              .find(composer => composer.musicbrainzId === artistMbid)?.works ?? [] : undefined}
            onPlayLocalRecording={onPlayTrack ? recording => {
              const first = recording.tracks[0];
              if (first) return onPlayTrack?.(first, recording.tracks, 0);
            } : undefined}
            onOpenArtist={onOpenArtistProvider ? credit => onOpenArtistProvider?.({ provider: "musicbrainz", id: credit.mbid }, credit.name) : undefined} />
        {/key}
      {/if}
      {#if profile && overviewLibraryTotal > 0 && onLoadLocalAssetsPage}
        <section class="overview-library" aria-label="In your library">
          <h2 class="overview-heading">In your library</h2>
          <button type="button" class="show-all" onclick={() => void loadSection("local")}>{overviewLibraryTotal} {overviewLibraryTotal === 1 ? "track" : "tracks"} · Open</button>
        </section>
      {/if}
      {#if selectedArtist?.name && hostFeatures}<NoteCard kind="artist" label={selectedArtist.name} args={{ artist: selectedArtist.name, ...(selectedArtist.artist.provider === "musicbrainz" ? { musicbrainzId: selectedArtist.artist.id } : {}) }} heading="Artist note" addLabel="Add artist note" showWhenEmpty={false} showEdit={false} />{/if}
      {#if profile}

        {@const externalLinks = profile.links.filter(link => !linkedCatalogArtist(link))}
        <details class="artist-details"><summary>Artist details</summary>
        <div class="overview-grid">
          {#if sourceTags.length}<article><h3>Genres and tags by source</h3><ul class="source-tags">{#each sourceTags as tag (tag.provider + tag.name)}<li><span>{tag.name}</span><small>{tag.kinds.join(", ")} · {providerLabel(tag.provider)}</small></li>{/each}</ul></article>{/if}
          {#if profile.aliases.length}<article><h3>Aliases</h3><p>{profile.aliases.join(" · ")}</p></article>{/if}
          <article><h3>Provider coverage</h3><ul class="source-coverage">{#each profile.sourceCoverage ?? [] as coverage (coverage.provider)}<li><strong>{providerLabel(coverage.provider)}</strong><span>{coverageLabel(coverage.status)}</span>{#if coverage.status !== "unavailable" && coverage.status !== "partial"}<small>{coverage.detail}</small>{/if}{#if coverage.sourceUrl}<a href={coverage.sourceUrl} target="_blank" rel="noreferrer">Source ↗︎</a>{/if}</li>{/each}</ul></article>
        </div>
        {#if externalLinks.length}<div class="links">{#each externalLinks as link}<a href={link.url} target="_blank" rel="noreferrer">{link.label} ↗︎</a>{/each}</div>{/if}
        </details>
      {:else}<p class="muted">Loading artist profile…</p>{/if}
    {:else if section === "concerts"}
      {#if concertsTab && concertsTab.mbid === concertsMbid}
        {@const shown = concertsTab}
        {#await loadConcertList() then list}
          {#key shown.mbid}
            <list.default embedded={shown.artist} allowed initialState={concertsState}
              onStateChange={(state: LiveConcertsState) => concertsState = state}
              onOpenShow={(artist: LiveArtist, show: LiveShow) => { leftForConcert = { mbid: shown.mbid, state: concertsState }; onOpenConcerts?.({ artist, show }); }} />
          {/key}
        {/await}
      {/if}
    {:else if section === "releases"}
      {#snippet releaseSourceStatus()}
        {#if releaseCoverage.length || primaryReleaseRetry || linkedReleaseRetries.length || retryingReleases}
        <details class="catalog-provider-details">
          <summary aria-label="Catalog source status">Catalog source status</summary>
          {#if primaryReleaseRetry || linkedReleaseRetries.length || retryingReleases}
            <button type="button" disabled={busy || retryingReleases} onclick={() => void retryFailedReleases()}>{retryingReleases ? "Retrying…" : "Retry"}</button>
          {/if}
          <ul class="source-coverage">
            {#each releaseCoverage as coverage (coverage.provider)}
              <li><strong>{providerLabel(coverage.provider)}</strong><span>{coverageLabel(coverage.status)}</span>{#if coverage.status !== "unavailable" && coverage.status !== "partial"}<small>{coverage.detail}</small>{/if}</li>
            {/each}
          </ul>
        </details>
        {/if}
      {/snippet}
      <div class="catalog-controls artist-list-controls sticky-toolbar" aria-label="Discography filters" use:heroRow={Boolean(mobileBack)}><ListHeader trailing={mobileBack} dock bind:value={releaseQuery} ariaLabel="Search discography" listName="releases and loaded tracks" spec={releaseSpec} bind:filter={() => releaseFilterView, setReleaseFilterView} sourceControls={releaseCoverage.length || primaryReleaseRetry || linkedReleaseRetries.length || retryingReleases ? releaseSourceStatus : undefined} resultCount={releaseGroups.length} noun="release" /></div>
      {@const releaseNoun = releaseFilter === "Albums" ? "album" : "release"}
      {@const hasGroupIndex = combinedReleaseItems.some(isReleaseGroup)}
      {@const loadedEditionCount = releaseGroups.reduce((count, group) => count + group.editions.filter(edition => !isReleaseGroup(edition)).length, 0)}
      {#if !combinedReleaseItems.length && busy}<p class="muted" role="status">Loading releases…</p>
      {:else if combinedReleaseItems.length}
        <p class="muted catalog-count">{`${releaseGroups.length} ${releaseNoun}${releaseGroups.length === 1 ? "" : "s"}${hasGroupIndex || loadedEditionCount <= releaseGroups.length ? " loaded" : ""}${loadedEditionCount > releaseGroups.length ? ` · ${loadedEditionCount} editions loaded` : ""}`}</p>
      {/if}
      {#if hiddenSingleCount > 0}<p class="muted singles-hint">{hiddenSingleCount} {hiddenSingleCount === 1 ? "single" : "singles"} not shown · <button class="secondary" onclick={() => { releaseFilter = "Singles & EPs"; }}>Show singles</button></p>{/if}
      {#if loadingReleaseOrder}<p class="muted" role="status">Loading remaining releases to order albums…</p>{/if}
      <div class="release-list" data-shared={sharedDiscography} data-release-provider={releaseProvider} class:discography-grid={discographyLayout === "grid"} style:--grid-card-min={`${gridCardPrefs.minWidth}px`}>{#each releaseGroups as group (group.key)}
        {@const release = selectedEdition(group)}
        {@const concreteEditions = group.editions.filter(item => !isReleaseGroup(item) && canUseReleasePlayback(item) && item.trackCount !== 0)}
        {@const versions = concreteEditions.some(item => item.release.provider === "musicbrainz")
          ? concreteEditions : group.editions.filter(item => isReleaseGroup(item) || concreteEditions.includes(item))}
        {@const editionProviders = [...new Set(group.editions.map(edition => edition.release.provider))]}
        {@const sharedRow = sharedDiscography && editionProviders.length > 1}
        {@const displayEdition = sharedRow ? preferredDisplayEdition(group.editions) ?? release : release}
        {@const displayTitle = sharedRow ? splitAlbumEdition(displayEdition.title).title : displayEdition.title}
        {@const playbackEditions = albumPlaybackEditions(group, release)}
        {@const albumLoading = playbackEditions.some(edition => loadingRelease[edition.sourceUrl])}
        {@const loadedReleaseTracks = releaseTrackCache[release.sourceUrl] ?? []}
        {@const artworkTrack = loadedReleaseTracks.find(track => track.artworkUrl)}
        {@const releaseDate = release.release.provider === "bandcamp"
          ? release.releaseDate ?? loadedReleaseTracks.find(track => track.provider === "bandcamp" && /^\d{4}-\d{2}-\d{2}$/.test(track.releaseDate ?? ""))?.releaseDate ?? release.year
          : displayEdition.year}
        {@const artworkSources = [...(artworkTrack ? trackArtworkSources(artworkTrack) : []), ...(release.artworkUrls ?? []), musicBrainzCover(release.sourceUrl)]}
        {@const rowArtwork = sharedRow ? sharedAlbumArtwork([
          ...(displayEdition.artworkUrls ?? []), ...group.editions.flatMap(edition => edition.artworkUrls ?? []), ...artworkSources,
        ]) : artworkSources}
        <CompactAlbumCard class="release-card" onMenuOpen={() => void readAlbumSaved(release)} actions={{
            play: { run: () => void playRelease(playbackEditions), disabled: !getReleaseTracks || !onPlayTrack || !playbackEditions.length },
            next: onQueueTracks ? { ariaLabel: `Play album ${release.title} next`, run: () => void queueRelease(release, playbackEditions, "next"), disabled: !getReleaseTracks || albumLoading || !playbackEditions.length } : undefined,
            queue: onQueueTracks ? { ariaLabel: `Queue album ${release.title}`, run: () => void queueRelease(release, playbackEditions, "append"), disabled: !getReleaseTracks || albumLoading || !playbackEditions.length } : undefined,
            playlist: onAddAlbumToPlaylist ? { ariaLabel: `Add album ${release.title} to playlist`, run: () => void saveAlbumToLibrary(release, group.key, true), disabled: !getReleaseTracks || loadingRelease[release.sourceUrl] || albumSaveState[release.sourceUrl]?.status === "saving" } : undefined,
            save: albumSaveState[release.sourceUrl]?.status === "saved" && webDevice.hostTool("remove_library_entity_save") ? { ariaLabel: `Remove ${release.title} from Library`, run: () => void removeSavedAlbum(release), label: "Remove from Library", icon: "check" }
              : onSaveAlbumToLibrary ? { ariaLabel: `Save ${release.title} to Library`, run: () => void saveAlbumToLibrary(release, group.key, false), disabled: albumSaveState[release.sourceUrl]?.status === "saving" } : undefined,
            checkOwnership: hostFeatures && !ownership.label(release.sourceUrl) && !releaseTrackCache[release.sourceUrl] && getReleaseTracks ? { run: () => { ownershipVisibility.mark(release.sourceUrl); void loadReleaseTracks(release); }, disabled: loadingRelease[release.sourceUrl] } : undefined,
            details: activeTrack ? { run: () => void inspectRelease(release), disabled: busy, label: "Review metadata" } : undefined,
            source: () => { window.open(release.sourceUrl, "_blank", "noopener,noreferrer"); },
            download: onDownloadAlbum ? { ariaLabel: `Download album ${release.title}`, label: webDevice.active?.guest && webDevice.canZip ? ZIP_LABEL : undefined, run: () => void downloadRelease(release, playbackEditions), disabled: !getReleaseTracks || albumLoading || Boolean(albumActionState[release.sourceUrl]?.busy) || !playbackEditions.length } : undefined,
            soulseek: onSearchAlbumSoulseek && soulseekSearchAvailable ? { ariaLabel: `Search album ${release.title} on Soulseek`, run: () => void searchReleaseSoulseek(release), disabled: Boolean(albumActionState[release.sourceUrl]?.busy) } : undefined,
            searchYouTube: onSearchAlbumYouTube ? () => onSearchAlbumYouTube?.(release) : undefined,
          }} ownershipVisibility={{ key: release.sourceUrl, observe: ownershipVisibility.observe }} layout={discographyLayout} quietMeta={releaseYear(String(releaseDate ?? ""))} title={displayTitle}
          artist={release.credits.map((credit, index) => displayLinkedCredit(credit.name, credit.artist) + (index < release.credits.length - 1 ? credit.joinPhrase || ", " : "")).join("") || displayLinkedCredit(selectedArtist.name, selectedArtist.artist)}
          artwork={rowArtwork} expanded={expandedRelease === group.key} loading={Boolean(loadingRelease[release.sourceUrl] || albumLoading)}
          playDisabled={!getReleaseTracks || !onPlayTrack || !playbackEditions.length} onPlay={() => void playRelease(playbackEditions)}
          tracksLabel="Preview tracks" onTracks={() => void toggleRelease(group)}
          openArea={phone ? "card" : "cover"} onTitle={albumPageAction(release)}>
          {#snippet metadata()}
            {#if selectedArtist}<AlbumNoteBadge artist={selectedArtist.name} album={displayTitle} />{/if}
            {#if sharedRow}
              <span class="album-provider-icons" aria-label="Album sources">
                {#each editionProviders as provider (provider)}
                  <span title={providerLabel(provider)} role="img" aria-label={providerLabel(provider)}>
                    <ProviderLogo provider={provider === "youtube-music" ? "youtube" : provider} size={14} />
                  </span>
                {/each}
              </span>
            {/if}
            <small class="album-card-meta" data-release-editions={JSON.stringify(group.editions.map(edition => edition.sourceUrl))}>{[
              providerLabel(release.release.provider), releaseDate, release.country ? territoryLabel(release.country) : null,
              release.label, release.format ?? release.primaryType, release.catalogNumber,
              release.trackCount == null ? null : `${release.trackCount} ${release.trackCount === 1 ? "track" : "tracks"}`,
              ownership.label(release.sourceUrl),
              versions.length > 1 ? `${versions.length} versions · ${editionProviders.length} ${editionProviders.length === 1 ? "source" : "sources"}` : null,
            ].filter(Boolean).join(" · ")}</small>
          {/snippet}
          {#snippet menuExtra()}
            {#if versions.length > 1}
              {@const creditNoteId = group.partialCreditTrackCount ? `edition-credit-note-${encodeURIComponent(group.key)}` : undefined}
              <label class="edition-select">{concreteEditions.length > 1 ? "Choose edition" : "Choose a source"}
                <select value={release.sourceUrl} aria-describedby={creditNoteId} onchange={(event) => {
                  const sourceUrl = event.currentTarget.value;
                  const chosen = group.editions.find(item => item.sourceUrl === sourceUrl);
                  if (!chosen) return;
                  editionByGroup = { ...editionByGroup, [group.key]: sourceUrl };
                  if (expandedRelease === group.key) {
                    expandedEditionUrl = sourceUrl;
                    void loadReleaseTracks(chosen);
                  }
                }} aria-label={`Edition of ${release.title}`}>
                  {#each versions as edition (edition.sourceUrl)}<option value={edition.sourceUrl}>{isReleaseGroup(edition) ? "MusicBrainz release group · representative" : `${providerLabel(edition.release.provider)} · ${edition.releaseDate ?? edition.year ?? "Year unknown"}${splitAlbumEdition(edition.title).label ? ` · ${splitAlbumEdition(edition.title).label}` : ""}${edition.country ? ` · ${territoryLabel(edition.country)}` : ""}${edition.format ? ` · ${edition.format}` : ""}${edition.catalogNumber ? ` · ${edition.catalogNumber}` : ""}`}{ownership.label(edition.sourceUrl) ? ` · ${ownership.label(edition.sourceUrl)}` : ""}</option>{/each}
                </select>
              </label>
              {#if group.partialCreditTrackCount}
                <small id={creditNoteId} class="edition-credit-note">Sources list different artist credits on {group.editions.length > 2 ? "up to " : ""}{group.partialCreditTrackCount} {group.partialCreditTrackCount === 1 ? "track" : "tracks"}.</small>
              {/if}
            {/if}
          {/snippet}
          {#snippet status()}
            {#if !canUseReleasePlayback(release)}<p class="muted">Bandcamp playback is disabled.</p>{/if}
            {#if albumActionState[release.sourceUrl]?.message}<p class="album-action-status" role="status">{albumActionState[release.sourceUrl].message}</p>{/if}
            {#if loadingRelease[release.sourceUrl]}<p class="muted album-load-status" role="status">Loading tracks for {release.title}…</p>{:else if releaseLoadErrors[release.sourceUrl]}<Notice kind="error">Could not load tracks for {release.title}.</Notice>{/if}
            {#if (onAddAlbumToPlaylist || onSaveAlbumToLibrary) && albumSaveState[release.sourceUrl]?.message}<p class={`notice album-save-status ${albumSaveState[release.sourceUrl].status === "error" ? "error" : ""}`} aria-live="polite">{albumSaveState[release.sourceUrl].message}</p>{/if}
          {/snippet}
          {#snippet tracks()}
            {#if group.editions.find(isReleaseGroup) && getReleaseEditions}
              {@const groupRef = group.editions.find(isReleaseGroup)!}
              {@const editions = releaseEditionPages[groupRef.sourceUrl]}
              {@const editionControl = editionDiscoveryControl(Boolean(editions), Boolean(editions?.nextCursor), concreteEditions.length)}
              <div class="edition-discovery">
                {#if editionControl === "check"}
                  <button class="secondary" onclick={() => void loadReleaseEditions(groupRef)} disabled={loadingReleaseEditions[groupRef.sourceUrl]}>{loadingReleaseEditions[groupRef.sourceUrl] ? "Loading editions…" : "Check editions"}</button>
                {:else if editionControl === "more" && editions?.nextCursor}
                  <button class="secondary" use:scrollPage={{ key: `${pagingGeneration}:${groupRef.sourceUrl}:${editions.items.length}`,
                    enabled: !restoringNavigationSnapshot && !loadingReleaseEditions[groupRef.sourceUrl] && !releaseEditionErrors[groupRef.sourceUrl] && !editions.warnings.length,
                    onMore: () => loadReleaseEditions(groupRef, editions.nextCursor) }}
                    onclick={() => void loadReleaseEditions(groupRef, editions.nextCursor)} disabled={loadingReleaseEditions[groupRef.sourceUrl]}>More editions</button>
                {:else if editionControl === "done"}
                  <p class="muted" role="status">All available editions loaded.</p>
                {/if}
                {#if releaseEditionErrors[groupRef.sourceUrl]}<Notice kind="error">Could not load editions.</Notice>{/if}
                {#if editions?.warnings.length}<Notice role="none">Some editions are unavailable.</Notice>{/if}
              </div>
            {/if}
            {#if !loadingRelease[release.sourceUrl] && (releaseTrackCache[release.sourceUrl] ?? []).length}
              {@const sourceTracks = releaseTrackCache[release.sourceUrl] ?? []}
              {@const currentReleaseIndex = currentAlbumIndex(playingTrack, sourceTracks, playingEditionViews(playbackEditions, release))}
              {@const visibleReleaseOccurrences = filteredReleaseOccurrences(sourceTracks)}
              {@const visibleReleaseTracks = visibleReleaseOccurrences.map(row => row.track)}
              {@const releaseAvailability = trackSortAvailability(sourceTracks)}
              {@const releaseSpecTracks = trackLists("artist-release-tracks", "Album order", releaseAvailability, true)}
              <div class="catalog-controls artist-list-controls release-track-controls" aria-label="Loaded release tracks">
                <ListHeader bind:value={releaseTrackQuery} ariaLabel="Filter loaded release tracks" listName="this release" resultCount={visibleReleaseTracks.length} totalCount={sourceTracks.length} noun="track" spec={releaseSpecTracks}
                  bind:filter={() => fromLegacy(releaseSpecTracks, { sort: releaseTrackSort, dir: releaseTrackSortDirection, availability: releaseDownloadAvailability, minDuration: releaseTrackMinDuration, maxDuration: releaseTrackMaxDuration, releaseFrom: releaseTrackReleaseFrom, releaseTo: releaseTrackReleaseTo, noted: notedOnly }), next => {
                    const vars = toLegacy(next); releaseTrackSort = vars.sort as TrackSortField; releaseTrackSortDirection = vars.dir; releaseDownloadAvailability = vars.availability; releaseTrackMinDuration = vars.minDuration; releaseTrackMaxDuration = vars.maxDuration; releaseTrackReleaseFrom = vars.releaseFrom; releaseTrackReleaseTo = vars.releaseTo; notedOnly = vars.noted; }} />
                <ListCount class="loaded-track-count" shown={visibleReleaseTracks.length} total={sourceTracks.length} />
              </div>
              {#if visibleReleaseTracks.length}
                <TrackList {showProviderCounts} showLibraryStatus libraryMembership={ownership.ids(release.sourceUrl)} presentation="playlist" scrollContainer={pageElement} tracks={visibleReleaseTracks} selectionContext={`artist-release:${release.sourceUrl}`} selectionKeys={visibleReleaseOccurrences.map(row => String(row.sourceIndex))} selectionTracks={sourceTracks} selectionTrackKeys={sourceTracks.map((_, index) => String(index))} listLabel={`${release.title} tracks`} position={(_track, index) => (visibleReleaseOccurrences[index]?.sourceIndex ?? index) + 1} onPlay={playbackEditions.length ? (_track, _list, index) => void playReleaseOccurrence(release, visibleReleaseOccurrences[index]?.sourceIndex ?? -1, playbackEditions) : undefined} onDownload={canUseReleasePlayback(release) ? onDownloadTrack : undefined} onFavorite={onFavoriteTrack} onNext={canUseReleasePlayback(release) && onQueueTracks ? track => onQueueTracks([track], "next") : undefined} onQueue={canUseReleasePlayback(release) && onQueueTracks ? track => onQueueTracks([track], "append") : undefined} onPlaylist={onAddTrackToPlaylist} {onAddSelectedToPlaylist} onQueueSelected={canUseReleasePlayback(release) && onQueueTracks ? items => onQueueTracks(items, "append") : undefined} onArtist={navigateTrackArtist} onAlbum={onTrackAlbum} onContext={canUseReleasePlayback(release) ? onTrackContext : undefined} isCurrentRow={playingTrack ? (_, index) => visibleReleaseOccurrences[index]?.sourceIndex === currentReleaseIndex : undefined} {playingTrack} {bufferingTrack} {playingTrackId} {bufferingTrackId} {paused} />
              {:else}<p class="muted">No loaded tracks match these filters.</p>{/if}
            {:else if !getReleaseTracks && release.tracks.length}
              <ol class="release-tracklist">{#each release.tracks as sourceTrack, trackIndex (trackIndex)}<li>{sourceTrack.position ? `${sourceTrack.position}. ` : ""}{sourceTrack.title}</li>{/each}</ol>
            {:else if !loadingRelease[release.sourceUrl] && !releaseLoadErrors[release.sourceUrl]}<p class="muted">No track details available for this edition.</p>{/if}
          {/snippet}
        </CompactAlbumCard>
      {/each}</div>
      {#if combinedReleaseItems.length && !releaseGroups.length}<p class="muted">No loaded releases match these filters. {#if releaseQuery || releaseFilter !== "Albums"}<button class="secondary" onclick={() => { releaseQuery = ""; releaseFilter = "Albums"; }}>Clear filters</button>{:else}<button class="secondary" onclick={() => releaseFilter = "All"}>Show all releases</button>{/if}</p>{/if}
      <div class="release-pagination" role="group" aria-label="Discography source pages" use:autoPage={automaticReleasePage}>
        {#if !primaryReleaseRetry && releases?.nextCursor && (releaseProvider === "All sources" || releaseProvider === releases.artist.provider || releases.sourceCoverage.some(coverage => coverage.provider === releaseProvider))}
          <button class="secondary" onclick={() => void moreReleases()} disabled={busy}>Load more{supplementalArtists.length ? ` ${providerLabel(releases.artist.provider)}` : ""} releases</button>
        {/if}
        {#each supplementalArtists as artist (artistCatalogKey(artist))}
          {@const key = artistCatalogKey(artist)}
          {@const cursor = linkedReleasePages[key]?.nextCursor}
          {#if releaseProvider === "All sources" || releaseProvider === artist.provider}
            {#if linkedReleaseLoading[key] && !corroborateArtist}
              <span class="muted" role="status">Loading {providerLabel(artist.provider)} releases…</span>
            {:else if !linkedReleaseLoading[key] && !linkedReleaseErrors[key] && cursor}
              <button class="secondary" onclick={() => void loadLinkedReleasePage(artist, cursor)}>Load more {providerLabel(artist.provider)} releases</button>
            {/if}
          {/if}
        {/each}
      </div>
      {#if !combinedReleaseItems.length && !busy && !primaryReleaseUnavailable && !Object.values(linkedReleaseLoading).some(Boolean)}<p class="muted">No releases are available from the linked catalogs.</p>{#if nameOnly === "unresolved"}{@render findThisArtist()}{/if}{:else if nameOnly === "checking" && !combinedReleaseItems.length}<p class="muted" role="status">Looking for this artist…</p>{/if}
    {:else if section === "tracks"}
      {@const loadedSpec = trackLists("artist-tracks", "Source order", sortAvailability, true)}
      <div class="artist-list-controls sticky-toolbar" use:heroRow={Boolean(mobileBack)}>
        <ListHeader trailing={mobileBack} dock bind:value={trackQuery} ariaLabel="Filter loaded tracks" listName="loaded tracks" resultCount={visibleSourceTracks.length} totalCount={(tracks?.items ?? []).length} noun="track" spec={loadedSpec}
          bind:filter={() => fromLegacy(loadedSpec, { sort: trackSort, dir: trackSortDirection, availability: asDownloaded(trackAvailability), minDuration: trackMinDuration, maxDuration: trackMaxDuration, releaseFrom: trackReleaseFrom, releaseTo: trackReleaseTo, noted: notedOnly }), next => {
            const vars = toLegacy(next); trackSort = vars.sort as TrackSortField; trackSortDirection = vars.dir; trackAvailability = asOnDevice(vars.availability); trackMinDuration = vars.minDuration; trackMaxDuration = vars.maxDuration; trackReleaseFrom = vars.releaseFrom; trackReleaseTo = vars.releaseTo; notedOnly = vars.noted; }} />
      </div>
      <!-- One field: what it filters here can also be searched in the artist's whole catalog (button or Enter). -->
      {#if trackQuery.trim() || catalogTrackQuery}
        <div class="catalog-controls" role="group" aria-label="Artist catalog search">
          {#if trackQuery.trim()}<button class="secondary" type="button" disabled={busy} onclick={searchTypedTitle}>{tracks?.catalogSearchAvailable === false ? "Find songs by artist name" : "Search artist catalog"}</button>{/if}
          {#if catalogTrackQuery}<span class="muted" role="status">Catalog results for “{catalogTrackQuery}”</span><button class="secondary" type="button" disabled={busy} onclick={() => void searchCatalogTracks("")}>Clear catalog search</button>{/if}
        </div>
      {/if}
      <p class="muted">{tracks?.source ?? "Loading source recordings…"} · {sourceTrackCount(visibleSourceTracks.length, (tracks?.items ?? []).length)}{tracks?.nextCursor ? " · more load as you scroll" : ""}</p>
      <TrackList {showProviderCounts} showLibraryStatus presentation="playlist" scrollContainer={pageElement} tracks={visibleSourceTracks} isCurrentRow={playingTrack ? (_, index) => visibleSourceOccurrences[index]?.sourceIndex === currentSourceIndex : undefined} selectionContext={`artist-source:${selectedArtist?.artist.provider}:${selectedArtist?.artist.id}:${tracks?.source ?? ""}:${catalogTrackQuery}`} selectionKeys={visibleSourceOccurrences.map(row => String(row.sourceIndex))} selectionTracks={tracks?.items ?? []} selectionTrackKeys={(tracks?.items ?? []).map((_, index) => String(index))} listLabel="Artist recordings" meta={track => track.releaseDate ?? "Date unknown"} onPlay={onPlayTrack} onDownload={onDownloadTrack} onFavorite={onFavoriteTrack} onNext={track => onQueueTracks?.([track], "next")} onQueue={track => onQueueTracks?.([track], "append")} onPlaylist={onAddTrackToPlaylist} {onAddSelectedToPlaylist} onQueueSelected={onQueueTracks ? items => onQueueTracks(items, "append") : undefined} onArtist={navigateTrackArtist} onAlbum={onTrackAlbum} onContext={onTrackContext} {playingTrack} {bufferingTrack} {playingTrackId} {bufferingTrackId} {paused} />
      {#if tracks && !visibleSourceTracks.length}<p class="muted">{tracks.items.length ? "No loaded tracks match these filters." : catalogTrackQuery ? "No catalog tracks match this title." : "No tracks have been returned by this source."}</p>{/if}
      {#if tracks?.nextCursor}<button class="secondary" use:autoPage={{key:`${tracks?.nextCursor}:${tracks?.items.length}`,enabled:!busy,onMore:moreTracks}} onclick={() => void moreTracks()} disabled={busy}>Load more tracks</button>{/if}
      {#if tracks?.warnings.length}<p class="muted">Some recordings are unavailable.</p>{/if}
    {:else if section === "history"}
      <ArtistHistory mobileListActions={mobileBack} artistKey={selectedArtist ? `${selectedArtist.artist.provider}:${selectedArtist.artist.id}` : ""} refs={[...(selectedArtist ? [selectedArtist.artist] : []), ...supplementalArtists, ...linkedArtistRefs]} names={localArtistNames()} {showProviderCounts} onPlay={onPlayTrack} onDownload={onDownloadTrack} onFavorite={onFavoriteTrack} {onQueueTracks} onAddToPlaylist={onAddTrackToPlaylist} {onAddSelectedToPlaylist} onArtist={navigateTrackArtist} onAlbum={onTrackAlbum} onContext={onTrackContext} {playingTrack} {bufferingTrack} {playingTrackId} {bufferingTrackId} {paused} />
    {:else}
      {#if onLoadLocalAssetsPage}
        {@const localSpec = trackLists("artist-local", "Library order", localArtistSortOptions, false)}
        {#snippet localSources()}
          <LibrarySourcePicker inline value={localArtistSource} servers={libraryServers} onchange={value => { localArtistSource = value; resetLocalArtistQuery(); }} />
        {/snippet}
        <div class="catalog-controls artist-list-controls sticky-toolbar" aria-label="Artist tracks in your library controls" use:heroRow={Boolean(mobileBack)}>
          <ListHeader trailing={mobileBack} dock bind:value={() => localArtistQuery, value => { localArtistQuery = value; resetLocalArtistQuery(); }} ariaLabel="Filter local artist recordings" listName="local recordings" resultCount={localArtistTracks.length} totalCount={Math.max(localArtistTotal, localArtistTracks.length)} noun="track" spec={localSpec} sourceControls={localSources}
            bind:filter={() => fromLegacy(localSpec, { sort: localArtistSort, dir: localArtistDirection, availability: asDownloaded(localArtistAvailability), minDuration: localArtistMinDuration, maxDuration: localArtistMaxDuration, releaseFrom: localArtistReleaseFrom, releaseTo: localArtistReleaseTo }), next => {
              const vars = toLegacy(next); localArtistSort = vars.sort as TrackSortField; localArtistDirection = vars.dir; localArtistAvailability = asOnDevice(vars.availability); localArtistMinDuration = vars.minDuration; localArtistMaxDuration = vars.maxDuration; localArtistReleaseFrom = vars.releaseFrom; localArtistReleaseTo = vars.releaseTo; resetLocalArtistQuery(); }}
            activeCount={Number(localArtistSource !== "all")} onClear={() => { localArtistSource = "all"; resetLocalArtistQuery(); }} />
        </div>
        {#if localArtistError}<Notice kind="error">This artist's library tracks are unavailable.{#snippet action()}<button class="quiet" type="button" onclick={() => void loadLocalArtistPage(false)}>Retry</button>{/snippet}</Notice>
        {:else}<p class="muted">{localArtistTotal} {localArtistTotal === 1 ? "track" : "tracks"}</p>{/if}
        {#if localArtistLoading}<p class="muted" role="status">Loading this artist's tracks…</p>{/if}
      {/if}
      <TrackList {showProviderCounts} showLibraryStatus presentation="playlist" scrollContainer={pageElement} tracks={visibleLocalArtistTracks} isCurrentRow={playingTrack ? (_, index) => visibleLocalArtistOccurrences[index]?.sourceIndex === currentLocalArtistIndex : undefined} selectionContext={`artist-local:${selectedArtist?.artist.provider}:${selectedArtist?.artist.id}:${onLoadLocalAssetsPage ? "paged" : "fallback"}`} selectionKeys={visibleLocalArtistOccurrences.map(row => String(row.sourceIndex))} selectionTracks={onLoadLocalAssetsPage ? localArtistTracks : localTracks} selectionTrackKeys={(onLoadLocalAssetsPage ? localArtistTracks : localTracks).map((_, index) => String(index))} listLabel="Local artist recordings" meta={track => libraryOriginLabel(track.provider)} onPlay={(track, displayed, index) => {
        if (!onPlayLocalView?.(track, localArtistPageRequest(0), false)) return onPlayTrack?.(track, displayed, index);
      }} onDownload={onDownloadTrack} onFavorite={onFavoriteTrack} onNext={track => onQueueTracks?.([track], "next")} onQueue={track => onQueueTracks?.([track], "append")} onPlaylist={onAddTrackToPlaylist} {onAddSelectedToPlaylist} onQueueSelected={onQueueTracks ? items => onQueueTracks(items, "append") : undefined} onArtist={navigateTrackArtist} onAlbum={onTrackAlbum} onContext={onTrackContext} {playingTrack} {bufferingTrack} {playingTrackId} {bufferingTrackId} {paused} />
      {#if onLoadLocalAssetsPage && localArtistTracks.length < localArtistTotal}<button class="secondary" use:autoPage={{key:`${selectedArtist?.artist.id}:${localArtistTracks.length}`,enabled:!localArtistLoading,onMore:()=>loadLocalArtistPage(true)}} disabled={localArtistLoading} onclick={() => void loadLocalArtistPage(true)}>Load more tracks</button>{/if}
      {#if !visibleLocalArtistTracks.length && !localArtistLoading && !localArtistError}<p class="muted">None of this artist's tracks are in your library yet.</p>{/if}
    {/if}
  {/if}

  {#if review}
    <section class="review" aria-label="Review metadata suggestions">
      <h3>Review metadata suggestions</h3>
      <p class="muted">Every field needs your explicit selection. The selected track version is preserved; release edition year and recording first-release date are shown separately.</p>
      {#if review.recordingFirstReleaseDate}<p>Recording first release: {review.recordingFirstReleaseDate}</p>{/if}
      {#if review.releaseYear}<p>Selected edition year: {review.releaseYear}</p>{/if}
      {#if review.selectedVersionPreserved}<p>Version kept: {review.selectedVersionPreserved}</p>{/if}
      {#if review.releaseTracklist.length}<h4>Tracklist for selected edition</h4><ol class="release-tracklist">{#each review.releaseTracklist as track, trackIndex (trackIndex)}<li class:possible-match={track.title === review.matchedReleaseTrack}><span>{track.position ? `${track.position}. ` : ""}{track.title}</span>{#if track.title === review.matchedReleaseTrack}<small>Possible match for the selected library track · verify the mix</small>{/if}</li>{/each}</ol>{:else if review.releaseRef?.release.provider === "discogs"}<p class="muted">The Discogs artist release list does not include individual track titles. The selected release page has been checked for a matching track; review the result below.</p>{/if}
      {#if review.warnings.length}<Notice role="none">Some suggestions are unavailable.</Notice>{/if}
      {#if review.recordingCandidates.length}<h4>Choose a recording identity</h4>{#each review.recordingCandidates as candidate (candidate.recording.id)}
        <article class="candidate"><span>{candidate.title} — {candidate.artist} · score {Math.round(candidate.score)}</span><button disabled={!activeTrack || busy} onclick={async () => { if (!activeTrack) return; busy = true; try { review = await resolveRecordingMetadata(activeTrack, null, candidate.recording); selectedFields = []; } catch (cause) { error = message(cause); } finally { busy = false; } }}>Select recording</button>
      </article>{/each}{/if}
      {#each review.fields as field (field.key)}<label class="field"><input type="checkbox" checked={selectedFields.includes(field.key as MetadataFieldKey)} onchange={(event) => toggleField(field.key as MetadataFieldKey, event.currentTarget.checked)} /><span><strong>{field.key}</strong><span>{field.value ?? "(empty)"}</span><small><a href={field.sourceUrl} target="_blank" rel="noreferrer">{field.source} ↗︎</a>{#if field.note} · {field.note}{/if}</small></span></label>{/each}
      {#if review.credits.length}<h4>Credits (source roles retained)</h4><p>{review.credits.map((credit) => `${credit.name} — ${credit.role}`).join(" · ")}</p>{/if}
      <button class="primary" onclick={() => void applyReview()} disabled={busy || !selectedFields.length || !activeTrack}>Apply selected fields</button>
      <button class="secondary" onclick={() => { review = null; }}>Dismiss</button>
    </section>
  {/if}
</section>

{#snippet findOn()}
  {#if onBrowseArtistProvider && selectedArtist}
    {#each artistSearchProviders as provider (provider.id)}
      {#if provider.id !== selectedArtist.artist.provider}
        <button aria-label={`Find ${selectedArtist.name} on ${provider.name}`} onclick={() => void onBrowseArtistProvider?.(selectedArtist!.name, provider.id)}>Find on {provider.name}</button>
      {/if}
    {/each}
  {/if}
{/snippet}

<style>
  .top-tracks-meta { display: flex; flex-wrap: wrap; align-items: center; gap: 4px 12px; margin: 2px 0 6px; font-size: 12px; }
  .top-tracks-source { display: inline-flex; align-items: center; gap: 6px; margin: 0; }
  .top-tracks-source select { width: auto; max-width: 12rem; min-height: 28px; }
  .top-tracks-meta :global(.loaded-track-count) { color: var(--muted); margin-left: auto; }
  .album-provider-icons { display:inline-flex; align-items:center; gap:.35rem; margin-inline-end:.4rem; }
  /* Compact artist header: small round picture, one summary line, one action row. */
  :global(.artist-banner.artist-heading) { min-height: 0; align-items: center; padding: 10px 14px; gap: 12px; }
  :global(.artist-banner.artist-heading .portrait) { width: 64px; border-radius: var(--cover-round, 50%); box-shadow: none; }
  :global(.artist-banner.artist-heading .artist-name) { font-size: clamp(20px, 2.4vw, 28px); margin: 0; }
  .artist-summary, .artist-aka { margin: 0; color: var(--muted); font-size: .82rem; }
  .artist-aka { font-size: .76rem; }
  .fact-link { display: inline; min-width: 0; min-height: 0; padding: 0; border: 0; background: none; color: inherit; font: inherit; text-decoration: underline; text-underline-offset: 2px; cursor: pointer; }
  .bio-heading { display: flex; flex-wrap: wrap; align-items: baseline; justify-content: space-between; gap: .5rem; }
  .artist-summary { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  /* Phone: the header may not grow past the old one, so aliases wait for the wide layout. */
  @media (max-width: PHONE_MAX_WIDTH) { .artist-aka { display: none; } }
  .data-source-picker { display: flex; justify-content: space-between; align-items: center; gap: .5rem; padding: .3rem .6rem; font-size: .85rem; }
  .bio a.unresolved { color: var(--muted); }
  .overview-heading { margin: .9rem 0 .35rem; font-size: 1.05rem; }
  .overview-heading-row { display: flex; align-items: baseline; justify-content: space-between; gap: .5rem; }
  .show-all { background: transparent; border: 0; color: var(--accent); padding: .25rem .1rem; min-height: 0; font-size: .85rem; }
  .album-strip { display: flex; gap: .6rem; overflow-x: auto; padding: 0 0 .3rem; margin: 0; scroll-padding-inline: 0; scroll-snap-type: x proximity; }
  .overview-album { min-width: 0; box-sizing: border-box; display: flex; flex-direction: column; align-items: flex-start; gap: 2px; flex: none; width: 112px; padding: 0; background: transparent; border: 0; text-align: start; color: inherit; scroll-snap-align: start; }
  .overview-album.wide { flex-direction: row; align-items: center; width: auto; gap: .6rem; }
  .overview-cover { display: grid; place-items: center; width: 112px; aspect-ratio: 1; overflow: hidden; border-radius: var(--preset-corner, 6px); background: var(--surface); color: var(--muted); }
  .overview-album.wide .overview-cover { width: 72px; }
  .overview-cover img { width: 100%; height: 100%; object-fit: cover; }
  .overview-album-title { max-width: 100%; min-width: 0; overflow-wrap: anywhere; word-break: break-word; font-size: .85rem; line-height: 1.2; overflow: hidden; display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; }
  .overview-album small, .rel-hint { color: var(--muted); font-size: .75rem; }
  .overview-album:not(.wide) small { max-width: 100%; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .rel-overview-group h3 { margin: .5rem 0 .25rem; font-size: .8rem; color: var(--muted); font-weight: 600; }
  .rel-chips { list-style: none; margin: 0; padding: 0; display: flex; flex-wrap: wrap; gap: .4rem .8rem; }
  .rel-chips li { display: flex; flex-direction: column; min-width: 0; max-width: 100%; }
  .rel-chips li.former .rel-avatar { opacity: .6; }
  .rel-chips li.former .rel-name { font-style: italic; }
  .rel-chip { display: inline-flex; align-items: center; gap: .4rem; padding: 0; background: transparent; border: 0; color: inherit; min-height: 0; text-align: start; }
  button.rel-chip:hover .rel-name { text-decoration: underline; }
  .rel-avatar { display: grid; place-items: center; width: 24px; height: 24px; border-radius: 50%; background: var(--surface); font-size: .72rem; flex: none; }
  .alias-line { margin:0 0 .5rem; color:var(--muted); font-size:.82rem; }
  /* In the one-row header these sit in the menu, with their words. */
  .artist-menu-name { overflow-wrap:anywhere; }
  .release-menu-content > .artist-summary { white-space:normal; padding:0 8px; }
  .release-menu-content > .linked-provider-icons { padding:4px 8px; }
  .release-menu-content > :global(.save-artist) { display:block; width:100%; height:auto; padding:0 10px; border:0; font-size:13px; border-radius:var(--preset-corner, 6px); background:transparent; box-shadow:none; font-weight:inherit; text-align:start; }
  .release-menu-content > :global(.save-artist .save-icon) { display:none; }
  .release-menu-content > :global(.save-artist .save-label) { position:static; width:auto; height:auto; clip-path:none; }
  .photo-source { display:inline-flex; align-items:center; background:color-mix(in srgb,var(--base) 70%,transparent); border-radius:var(--preset-corner, 6px); padding:0 .3em; font-size:.8rem; }
  .quiet-source-select { font:inherit; font-weight:400; font-size:.8em; color:var(--muted,inherit); background:transparent; border:0; padding:0 .2em; min-height:0; cursor:pointer; }
  .linked-provider-icons { display:flex; flex-wrap:wrap; gap:.35rem; margin-top:.35rem; }
  .linked-provider-icons a, .linked-provider-icons button { display:grid; place-items:center; width:1.65rem; height:1.65rem; min-height:0; padding:0; border:0; border-radius:50%; background:var(--surface); color:inherit; text-decoration:none; cursor:pointer; }
  .linked-provider-icons a :global(.provider-logo) { pointer-events:none; }
  .artist-source-options { display:grid; }

  .tabs button { flex:none; white-space:nowrap; }
  @container artist-pane (max-width: 620px) { .artist-page :global(.artist-actions) { flex-wrap: nowrap; } .artist-page :global(.artist-actions > .collection-actions) { flex-wrap: nowrap; flex: none; } .artist-provider-menu summary { min-width: 44px; min-height: 44px; } }
  .artist-list-controls.sticky-toolbar, .artist-page :global(.artist-history-controls.sticky-toolbar) {
    display:block;
    top:calc(-1 * var(--artist-scroll-top-padding));
    margin-inline:calc(-1 * var(--artist-scroll-inline-padding));
    padding-inline:var(--artist-scroll-inline-padding);
    max-width:none;
    background:var(--panel,#17191c);
  }
  /* The toolbar around it sticks, or nothing does. Not `relative`: that would move the bar by the `top` that keeps sticky bars below the status bar. */
  .artist-list-controls > :global(.list-header) { position:static; }
  /* The banner isolates its children, so lift the banner while its menu is open. */
  .artist-page > :global(.artist-heading:has(.artist-provider-menu[open])) { z-index:6; }
  .artist-page{overflow-anchor:none;display:flex;flex:1;flex-direction:column;gap:1rem;padding:1.25rem;color:var(--text,#eee);background:var(--panel,#17191c);border-radius:var(--preset-corner, 12px);min-width:0;min-height:0;height:100%;overflow:auto;overflow-x:hidden;container-name:artist-pane;container-type:inline-size}
  .artist-page { --artist-scroll-top-padding: 1.25rem; --artist-scroll-inline-padding: 1.25rem; padding-block-start: var(--artist-scroll-top-padding); padding-inline:var(--artist-scroll-inline-padding); }
  .artist-page > * { flex-shrink: 0;min-width:0;max-width:100% }
  header,
  h2,h3,h4,p{margin:.25rem 0}h2{font-size:1.4rem}h3{font-size:1rem}.eyebrow,.source,small,.muted{color:var(--muted,#a3a8ae);font-size:.82rem}.eyebrow{letter-spacing:.09em;font-weight:700}
  .search{display:flex;gap:.5rem}.search input{flex:1;min-width:80px}.search input,input[type=checkbox]{accent-color:var(--accent,#67c3a5)}
  input:not([type=checkbox]){background:var(--input,#22262b);border:1px solid var(--border,#383d43);color:inherit;border-radius:var(--preset-corner, 7px);padding:.65rem}
  .back{background:transparent;color:var(--text);border:1px solid var(--line);align-self:start}
  .results,.release-list{overflow-anchor:none;display:flex;flex-direction:column;gap:.5rem;min-width:0}.artist-result{white-space:normal;width:100%;min-width:0;text-align:left;background:var(--input,#22262b);color:inherit;border:1px solid var(--border,#383d43);padding:.8rem;border-radius:var(--preset-corner, 8px);overflow-wrap:anywhere}.artist-result span{min-width:0;overflow-wrap:anywhere}.artist-result span:first-child{display:flex;flex-direction:column;gap:.2rem}.artist-result .source{text-align:right}
  .bio.preview { display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 3; line-clamp: 3; }
  .artist-provider-action{display:block;margin-top:.5rem}.spotify-link-note{font-size:.8em;opacity:.8;align-self:flex-start}.error{border-color:var(--danger)}.error-actions{display:flex;gap:.5rem;margin-top:.5rem;align-items:center}.artist-details{margin:1.25rem 0}.artist-details>summary{cursor:pointer;color:var(--muted);font-size:13px}.artist-details[open]>summary{margin-bottom:.75rem}.artist-details .links{margin-top:.75rem}.top-tracks h2{font-size:20px;margin:0 0 .5rem}.overview-grid{display:grid;align-items:start;grid-template-columns:repeat(auto-fit,minmax(170px,1fr));gap:.75rem}.overview-grid article,.review{padding:.8rem;border:1px solid var(--border,#383d43);border-radius:var(--preset-corner, 8px)}.bio{white-space:pre-wrap;max-height:20rem;overflow:auto;line-height:1.6;overflow-wrap:anywhere}.bio a{color:var(--accent)}.artist-biography{margin-bottom:1.25rem}.source-picker{display:inline-flex;gap:.35rem;align-items:center;margin-left:.6rem;font-size:12px;font-weight:400;color:var(--muted)}.source-picker select{font-size:12px;background:var(--input,#22262b);color:inherit;border:1px solid var(--border,#383d43);border-radius:var(--preset-corner, 4px);padding:.1rem .25rem}.bio + .wikipedia-link{margin-left:0}.wikipedia-link{margin-left:.6rem;font-size:12px;font-weight:400;color:var(--accent)}.links{display:flex;gap:.75rem;flex-wrap:wrap}.review{display:flex;flex-direction:column;gap:.6rem}.field{display:flex;gap:.65rem;align-items:flex-start;padding:.5rem;border:1px solid var(--border,#383d43);border-radius:var(--preset-corner, 6px)}.field>span{display:flex;flex-direction:column;gap:.2rem}.candidate{justify-content:space-between;padding:.5rem 0}
  .artist-provider-menu{position:relative}.artist-provider-menu summary{box-sizing:border-box;display:grid;place-items:center;min-width:34px;min-height:34px;cursor:pointer;list-style:none;background:var(--surface,#202328);border:1px solid var(--border,#383d43);border-radius:var(--preset-corner, 6px);padding:0 .4rem;font-size:1.2rem}.artist-provider-menu summary::-webkit-details-marker{display:none}.release-menu-content{position:absolute;z-index:5;right:0;top:100%;display:flex;flex-direction:column;gap:.25rem;min-width:10rem;padding:.4rem;background:var(--input,#22262b);border:1px solid var(--border,#383d43);border-radius:var(--preset-corner, 6px);box-shadow:0 4px 12px #0008}.artist-provider-menu .release-menu-content{gap:.1rem;min-width:13rem}.artist-provider-menu .release-menu-content>button,.artist-provider-menu .artist-source-options>summary,.provider-menu-main,.provider-menu-external{box-sizing:border-box;display:flex;align-items:center;gap:.5rem;padding:.43rem .58rem;font:inherit;font-size:.8rem;line-height:1.2;text-align:left;color:inherit;text-decoration:none;background:transparent;border:0;border-radius:var(--preset-corner, 6px);cursor:pointer;list-style:none}.artist-source-options>summary::-webkit-details-marker{display:none}.provider-menu-heading{margin:.1rem .58rem .2rem;font-size:.7rem;color:var(--muted,inherit);opacity:.8}.provider-menu-row{display:flex;align-items:stretch;gap:.1rem}.provider-menu-main{flex:1;min-width:0}.provider-menu-external{justify-content:center;flex:none}.artist-provider-menu .release-menu-content>button:hover,.artist-source-options>summary:hover,.provider-menu-main:hover,.provider-menu-external:hover{background:var(--raised,#30363a)}.artist-provider-menu .release-menu-content>button:focus-visible,.artist-source-options>summary:focus-visible,.provider-menu-main:focus-visible,.provider-menu-external:focus-visible{outline:2px solid var(--accent,currentColor);outline-offset:-2px}.provider-menu-divider{width:100%;margin:.25rem 0;border:0;border-top:1px solid var(--border,#383d43)}.album-load-status{margin:0}

  :global(.app-shell.phone) .artist-page :global(.artist-heading:not(.one-row) > .identity) {
    container: artist-action-row / inline-size;
  }
  :global(.app-shell.phone) .artist-page :global(.artist-actions) { flex-wrap: nowrap; gap: 6px; }
  :global(.app-shell.phone) .artist-page :global(.artist-actions > .save-artist) { flex: none; min-width: 44px; }
  .rel-status{list-style:none;padding:0;margin:.25rem 0 .75rem;display:flex;flex-wrap:wrap;gap:.4rem}.rel-status li{font-size:12px;padding:.15rem .55rem;border:1px solid var(--border,#383d43);border-radius:var(--preset-corner, 999px);color:var(--muted)}.rel-status li.warn{border-color:var(--danger,#d66);color:inherit}.rel-status a{color:inherit;text-decoration:none}
  .rel-group{margin:0 0 1rem;min-width:0}.rel-group h3{font-size:14px;margin:0 0 .45rem;color:var(--muted);font-weight:600}.rel-entries{list-style:none;padding:0;margin:0;display:flex;flex-wrap:wrap;gap:.45rem}.rel-entry{display:inline-flex;flex-wrap:wrap;align-items:center;gap:.4rem;max-width:100%;padding:.35rem .6rem;border:1px solid var(--border,#383d43);border-radius:var(--preset-corner, 8px);background:var(--input,#22262b);overflow-wrap:anywhere}.rel-name{font-weight:600;background:none;border:0;padding:0;color:inherit;text-align:left;cursor:pointer}button.rel-name:hover{color:var(--accent,#67c3a5);text-decoration:underline}.rel-attr,.rel-dates{color:var(--muted);font-size:12px}.rel-badge{font-size:10px;padding:0 .4rem;border-radius:var(--preset-corner, 999px);border:1px solid var(--border,#383d43);color:var(--muted);text-decoration:none}.rel-badge:hover{color:var(--accent,#67c3a5)}
  .release-list.discography-grid { display:grid; grid-template-columns:repeat(auto-fill,minmax(min(var(--grid-card-min,190px),100%),1fr)); align-items:start; }
  .edition-select { display:flex; flex-direction:column; align-items:stretch; gap:.2rem; }
  .edition-credit-note { color:var(--muted); font-size:.78rem; line-height:1.4; }
  .album-card-meta { color:var(--muted); display:block; max-width:100%; min-width:0; overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }
  .catalog-provider-details { position:relative; }
  .catalog-provider-details > button { margin-top: .35rem; }
  .release-pagination{display:flex;flex-wrap:wrap;align-items:center;gap:.35rem}
  .release-pagination:empty{display:none}
  .catalog-provider-details{font-size:.82rem;color:var(--muted)}.catalog-provider-details summary{cursor:pointer}.edition-select{margin:0}
  .catalog-controls{display:flex;gap:.55rem;align-items:center;flex-wrap:wrap;min-width:0}.catalog-controls>input{flex:1;min-width:min(12rem,100%)}.edition-select select{background:var(--input,#22262b);color:var(--text,#eee);border:1px solid var(--border,#383d43);border-radius:var(--preset-corner, 7px);padding:.6rem;max-width:100%;min-width:0}.catalog-count{margin-top:-.6rem}.edition-select{grid-column:1/-1;display:flex;align-items:center;gap:.5rem;font-size:.82rem;color:var(--muted,#a3a8ae);min-width:0}.edition-select select{flex:1}.source-track-details{font-size:.85rem;color:var(--muted,#a3a8ae)}
  .album-save-status{grid-column:1/-1;margin:0;font-size:.82rem}
  .release-tracklist{max-height:14rem;overflow:auto;padding-left:1.7rem}.release-tracklist li{padding:.3rem}.release-tracklist li.possible-match{font-weight:700;color:var(--accent,#67c3a5)}.release-tracklist small{display:block}.source-tags,.source-coverage{list-style:none;padding:0;margin:.5rem 0;display:flex;flex-direction:column;gap:.45rem}.source-tags li,.source-coverage li{display:flex;flex-wrap:wrap;gap:.45rem;align-items:baseline}.source-tags small,.source-coverage small{flex-basis:100%;padding-left:.2rem}.source-coverage li{padding:.35rem 0;border-bottom:1px solid var(--border,#383d43)}
  @media(max-width:650px){.search{flex-wrap:wrap}.search input{flex-basis:100%}.catalog-controls>*{flex:1;min-width:9rem}}
  @container artist-pane (max-width:700px){.artist-result{align-items:flex-start;flex-direction:column;gap:.35rem}.artist-result .source{text-align:left}.overview-grid{grid-template-columns:minmax(0,1fr)}.search{flex-wrap:wrap}.search input{flex-basis:100%}.catalog-controls>input{flex-basis:100%}.candidate{align-items:flex-start;flex-direction:column;overflow-wrap:anywhere}}

  /* Nested controls must not inherit the pane rule's vertical 9rem flex basis. */
  @media (min-width:901px) {
    .catalog-controls { gap:6px 8px; align-items:end; }
    .catalog-controls > input { box-sizing:border-box; min-height:34px; height:34px; padding:5px 8px; font-size:12px; }
    .release-track-controls { margin:0 0 6px; }
  }
  .artist-page .artist-provider-action{box-sizing:border-box;min-height:34px;height:auto;padding:.3rem .6rem;font-size:.8rem;line-height:1.2}
  .artist-page .artist-provider-action{display:inline-flex;vertical-align:middle;margin-top:0;margin-left:.5rem}
  .artist-page .edition-select select{appearance:none;-webkit-appearance:none;box-sizing:border-box;display:block;height:34px;min-height:34px;max-height:34px;padding:0 30px 0 9px;font-size:12px;line-height:18px;text-align:left;background-image:linear-gradient(45deg,transparent 50%,var(--muted,#a3a8ae) 50%),linear-gradient(135deg,var(--muted,#a3a8ae) 50%,transparent 50%);background-position:calc(100% - 14px) 50%,calc(100% - 10px) 50%;background-size:4px 4px;background-repeat:no-repeat}
  :global(.loaded-track-count) { flex:0 1 auto; min-width:0; font-size:12px; line-height:1.3; color:var(--muted,#a3a8ae); align-self:center; }
  .catalog-controls > .shared-discography-toggle{flex:0 0 auto;min-width:0;max-width:100%;white-space:normal}
</style>
