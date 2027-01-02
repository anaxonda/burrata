import type { ArtistArea, ArtistPlacesEntry } from "./artist-places";
import type { ArtistCorroborationLookup } from "./artist-corroboration";
import type { Track } from "./types";
import type { TrackSortField, SortDirection } from "./track-sort";

export type ArtistProvider = "musicbrainz" | "discogs" | "monochrome" | "spotify" | "youtube-music" | "bandcamp" | "archive78";

export interface ArtistRef {
  provider: ArtistProvider;
  id: string;
}

export interface ArtistSearchResult {
  artist: ArtistRef;
  name: string;
  sortName?: string | null;
  nameAliases?: { name: string; locale?: string | null; primary: boolean }[];
  disambiguation?: string | null;
  artistType?: string | null;
  country?: string | null;
  beginDate?: string | null;
  endDate?: string | null;
  score?: number | null;
  sourceUrl: string;
}

export interface ArtistSearchPage {
  query: string;
  page: number;
  pageSize: number;
  total?: number | null;
  hasMore: boolean;
  results: ArtistSearchResult[];
  warnings: string[];
}

export interface ArtistExternalLink {
  label: string;
  url: string;
  provider?: string | null;
}

export interface ArtistCredit {
  name: string;
  artist?: ArtistRef | null;
  role: string;
  creditedAs?: string | null;
  joinPhrase?: string | null;
  sourceUrl: string;
}

export interface ArtistReleaseRef {
  release: ArtistRef;
  identityLinks?: string[];
  releaseGroupId?: string | null;
  title: string;
  year?: number | null;
  releaseDate?: string | null;
  country?: string | null;
  label?: string | null;
  catalogNumber?: string | null;
  format?: string | null;
  primaryType?: string | null;
  secondaryTypes?: string[];
  trackCount?: number | null;
  tracks: ArtistReleaseTrack[];
  artworkUrls?: string[];
  sourceUrl: string;
  credits: ArtistCredit[];
}

export interface ArtistReleaseTrack {
  position?: string | null;
  title: string;
  sourceUrl: string;
}

export interface ArtistProfile {
  artist: ArtistSearchResult;
  beginArea?: ArtistArea | null;
  associatedArea?: ArtistArea | null;
  biography?: string | null;
  biographySource?: string | null;
  /** Names for ID-only Discogs references in the biography, keyed like "a104680". */
  biographyEntities?: Record<string, string> | null;
  imageUrl?: string | null;
  /** Every biography the profile load fetched; sources are ids like "wikipedia", "discogs". */
  biographies?: ArtistBiographyOption[] | null;
  /** Every photo the profile load found. */
  images?: ArtistImageOption[] | null;
  genres: string[];
  tags: string[];
  sourceTags: ArtistTag[];
  aliases: string[];
  links: ArtistExternalLink[];
  topTracks: Track[];
  releases: ArtistReleasePage;
  discogsAvailable: boolean;
  lastfmAvailable: boolean;
  sourceCoverage: ArtistSourceCoverage[];
  warnings: string[];
}

export interface ArtistBiographyOption {
  source: string;
  text: string;
  url?: string | null;
}

export interface ArtistImageOption {
  source: string;
  url: string;
}

export interface ArtistTag {
  name: string;
  provider: string;
  kind: string;
}

export interface ArtistSourceCoverage {
  provider: string;
  status: string;
  detail: string;
  sourceUrl?: string | null;
}

export interface ArtistReleasePage {
  artist: ArtistRef;
  items: ArtistReleaseRef[];
  nextCursor?: string | null;
  sourceCoverage: ArtistSourceCoverage[];
  warnings: string[];
}

export interface AlbumSearchPage {
  items: ArtistReleaseRef[];
  nextPage?: number | null;
  warnings: string[];
}

export interface ArtistTrackPage {
  artist: ArtistRef;
  items: Track[];
  nextCursor?: string | null;
  source: string;
  warnings: string[];
  catalogSearchAvailable?: boolean;
}

export interface ArtistCollaboration {
  credits: ArtistCredit[];
  description?: string | null;
  title?: string | null;
  date?: string | null;
  attributes?: string[];
  sourceUrl: string;
}

export interface ArtistCollaborationPage {
  artist: ArtistRef;
  items: ArtistCollaboration[];
  nextCursor?: string | null;
  sourceCoverage: ArtistSourceCoverage[];
  warnings: string[];
}

export interface ArtistRecordingMatch {
  recording: ArtistRef;
  title: string;
  artist: string;
  score: number;
  firstReleaseDate?: string | null;
  isrcs: string[];
  sourceUrl: string;
}

export type MetadataFieldKey =
  | "artist"
  | "title"
  | "version"
  | "genre"
  | "isrc"
  | "label"
  | "catalogNumber"
  | "artworkUrl"
  | "releaseDate";

export interface MetadataReviewField {
  key: MetadataFieldKey;
  value: string | null;
  source: string;
  sourceUrl: string;
  reviewRequired: boolean;
  note?: string | null;
}

export interface MetadataReview {
  sourceTrackId: string;
  recording?: ArtistRecordingMatch | null;
  recordingCandidates: ArtistRecordingMatch[];
  releaseRef?: ArtistReleaseRef | null;
  releaseTracklist: ArtistReleaseTrack[];
  matchedReleaseTrack?: string | null;
  fields: MetadataReviewField[];
  credits: ArtistCredit[];
  recordingFirstReleaseDate?: string | null;
  releaseDate?: string | null;
  releaseYear?: number | null;
  selectedVersionPreserved?: string | null;
  warnings: string[];
}

export interface ArtistLocalAssetsPageRequest {
  names: string[];
  limit: number;
  offset: number;
  query: string;
  sortField: TrackSortField;
  direction: SortDirection;
  minDurationSeconds?: number;
  maxDurationSeconds?: number;
  releaseFrom?: string;
  releaseTo?: string;
  availability: "all" | "on-device" | "not-on-device";
  /** Library source filter, the same values as Library -> Tracks ("all", "local", "saved", "jellyfin", ...). */
  provider?: string;
}

export interface ArtistLocalAssetsPage {
  items: Track[];
  total: number;
  limit: number;
  offset: number;
  sortAvailability?: Partial<Record<TrackSortField, boolean>> | null;
}

export interface ArtistPageProps {
  showProviderCounts?: boolean;
  activeTrack: Track | null;
  artistName?: string | null;
  initialArtistRef?: ArtistRef | null;
  loadArtistOverrides?: (artist: ArtistRef) => Promise<import("./artist-corroboration").ArtistOverrides>;
  setArtistOverride?: (artist: ArtistRef, target: ArtistRef, decision: import("./artist-corroboration").ArtistOverrideDecision) => Promise<import("./artist-corroboration").ArtistOverrides>;
  bandcampTrackOrigin?: { name: string; url: string; label: boolean } | null;
  onRetrySpotifyArtist?: () => void;
  corroborateArtist?: ArtistCorroborationLookup;
  artistLinkingRevision?: number;
  /** Artist identities verified by the catalog result that opened this page. */
  linkedArtistRefs?: readonly ArtistRef[];
  /** Listening guest scope. Omitted for owners and party pages. */
  guestCatalogProviders?: readonly ArtistProvider[];
  guestDiscogsInApp?: boolean;
  artistProviderOnly?: boolean;
  initialSection?: "overview" | "releases" | "tracks" | "collaborations" | "local" | "history";
  scrollRestore?: { top: number };
  restoringNavigationSnapshot?: boolean;
  onSectionChange?: (section: "overview" | "releases" | "tracks" | "collaborations" | "local" | "history") => void;
  onArtistSelected?: (artist: ArtistRef | null, name?: string, recordRoute?: boolean) => void;
  onScroll?: (position: number) => void;
  /** Which media servers are connected (for the source filter). */
  libraryServers?: { jellyfin: boolean; subsonic: boolean };
  localTracks: Track[];
  onLoadLocalAssetsPage?: (request: ArtistLocalAssetsPageRequest) => Promise<ArtistLocalAssetsPage>;
  onPlayLocalView?: (track: Track, request: ArtistLocalAssetsPageRequest, shuffle: boolean) => boolean;
  searchArtists: (query: string, page: number) => Promise<ArtistSearchPage>;
  getArtistProfile: (artist: ArtistRef) => Promise<ArtistProfile>;
  prepareArtistProfileTopTracks?: (profile: ArtistProfile) => Promise<Track[]>;
  onCancelBandcampReads?: () => void;
  bandcampPlaybackEnabled?: boolean;
  getArtistTopTracks?: (artist: ArtistRef, cursor?: string | null) => Promise<{ items: Track[]; nextCursor?: string | null }>;
  onOpenArtistProvider?: (artist: ArtistRef, name: string) => void | Promise<void>;
  onShowMergedArtist?: () => void | Promise<void>;
  onOpenConcerts?: (open?: { artist: import("./live-concerts").LiveArtist; show: import("./live-concerts").LiveShow }) => void;
  onExploreArtistPlace?: (entry: ArtistPlacesEntry) => void;
  getArtistReleases: (artist: ArtistRef, cursor?: string | null) => Promise<ArtistReleasePage>;
  groupUnspecifiedReleaseTypes?: boolean;
  enrichReleaseIdentity?: (releases: readonly ArtistReleaseRef[], signal?: AbortSignal) => Promise<Record<string, string[]>>;
  getReleaseEditions?: (releaseGroup: ArtistReleaseRef, artist: ArtistRef, cursor?: string | null) => Promise<ArtistReleasePage>;
  getReleaseTracks?: (release: ArtistReleaseRef, artist: ArtistRef, signal?: AbortSignal) => Promise<Track[]>;
  getArtistTracks: (artist: ArtistRef, cursor?: string | null, query?: string) => Promise<ArtistTrackPage>;
  onSearchCatalogByName?: (artistName: string, title: string) => void | Promise<void>;
  getArtistCollaborations: (artist: ArtistRef, cursor?: string | null) => Promise<ArtistCollaborationPage>;
  resolveRecordingMetadata: (track: Track, release?: ArtistReleaseRef | null, recording?: ArtistRef | null) => Promise<MetadataReview>;
  onApplyMetadata: (track: Track, review: MetadataReview, acceptedFieldKeys: MetadataFieldKey[]) => void | Promise<void>;
  onPlayTrack?: (track: Track, displayedTracks: Track[], index: number) => void | Promise<void>;
  onQueueTracks?: (tracks: Track[], mode: "append" | "next") => void | Promise<void>;
  onTrackContext?: (track: Track, event: MouseEvent) => void;
  onDownloadTrack?: (track: Track) => void | Promise<void>;
  onFavoriteTrack?: (track: Track) => void | Promise<void>;
  onAddTrackToPlaylist?: (track: Track) => void | Promise<void>;
  onAddSelectedToPlaylist?: (tracks: Track[]) => void | Promise<void>;
  onArtistNavigate?: (artist: ArtistRef, name?: string) => void | Promise<void>;
  /** Opens a release on its own album page instead of expanding it in place. */
  canOpenAlbumPage?: (provider: ArtistProvider) => boolean;
  /** The optional read belongs to this exact edition and has already started. */
  onOpenAlbumPage?: (release: ArtistReleaseRef, artist: ArtistRef, preview?: Promise<Track[]>) => void | Promise<void>;
  /** Opens a Discogs release or master named in a biography on the in-app release page. */
  onOpenDiscogsRelease?: (release: { kind: "release" | "master"; id: string }, title: string) => void | Promise<void>;
  playingTrack?: Track | null;
  bufferingTrack?: Track | null;
  playingTrackId?: string;
  bufferingTrackId?: string;
  paused?: boolean;
}
