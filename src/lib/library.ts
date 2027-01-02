import { completeCatalogTracklistCount } from "./catalog-tracklist";
import type { Track } from './types';
import type { SubsonicScope } from './subsonic';
import type { ArtistReleaseRef } from './artist-types';

export interface LibraryEntity {
  id: string;
  kind: 'artist' | 'album';
  name: string;
  artist: string;
  provider?: string | null;
  providerId?: string | null;
  sourceUrl?: string | null;
  artworkUrl?: string | null;
  releaseDate?: string | null;
  totalTracks?: number | null;
  explicitlySaved: boolean;
  trackCount: number;
  albumCount: number;
  aliases?: string[];
}
export interface LibraryEntityPage { items: LibraryEntity[]; total: number; /** Artists per ISO country ("" unknown). */ countries?: { code: string; count: number }[] }
export interface LibraryAlbumTarget { entity: LibraryEntity; familyListingId: string | null }
export interface LibraryEntityGroup { key: string; entries: LibraryEntity[] }
export type LibraryEntityLayout = 'grid' | 'list';
export type LibraryArtistGrouping = 'individual' | 'credited';
export interface LibraryEntityLayouts { artistLayout: LibraryEntityLayout; albumLayout: LibraryEntityLayout }
const libraryEntityLayoutsKey = 'burrata.library-browser-layouts.v1';
const libraryArtistGroupingKey = 'burrata.library-artist-grouping.v1';
function readLibraryArtistGrouping(): LibraryArtistGrouping {
  try {
    return localStorage.getItem(libraryArtistGroupingKey) === 'credited' ? 'credited' : 'individual';
  } catch { return 'individual'; }
}
export function saveLibraryArtistGrouping(grouping: LibraryArtistGrouping): void {
  try {
    localStorage.setItem(libraryArtistGroupingKey, grouping);
  } catch { /* Grouping preference is optional when browser storage is unavailable. */ }
}
export function readLibraryEntityLayouts(): LibraryEntityLayouts {
  const defaults: LibraryEntityLayouts = { artistLayout: 'grid', albumLayout: 'grid' };
  try {
    if (typeof localStorage === 'undefined') return defaults;
    const value: unknown = JSON.parse(localStorage.getItem(libraryEntityLayoutsKey) ?? 'null');
    if (!value || typeof value !== 'object') return defaults;
    const stored = value as Record<string, unknown>;
    return {
      artistLayout: stored.artistLayout === 'list' ? 'list' : 'grid',
      albumLayout: stored.albumLayout === 'list' ? 'list' : 'grid',
    };
  } catch { return defaults; }
}
export function saveLibraryEntityLayouts(layouts: LibraryEntityLayouts): void {
  try {
    if (typeof localStorage !== 'undefined') localStorage.setItem(libraryEntityLayoutsKey, JSON.stringify({
      artistLayout: layouts.artistLayout === 'list' ? 'list' : 'grid',
      albumLayout: layouts.albumLayout === 'list' ? 'list' : 'grid',
    }));
  } catch { /* Layout preference is optional when browser storage is unavailable. */ }
}
function libraryLabelKey(value: string): string { return value.trim().toLocaleLowerCase().replace(/\s+/g, ' '); }
/** Group matching album titles/artists and artist names for presentation only. Entity IDs remain independent. */
export function groupLibraryEntities(items: readonly LibraryEntity[]): LibraryEntityGroup[] {
  const groups = new Map<string, LibraryEntity[]>();
  for (const item of items) {
    const key = item.kind === 'album'
      ? `album\u0000${libraryLabelKey(item.artist)}\u0000${libraryLabelKey(item.name)}`
      : `${item.kind}\u0000${libraryLabelKey(item.name)}`;
    const group = groups.get(key) ?? [];
    group.push(item);
    groups.set(key, group);
  }
  return [...groups].map(([key, entries]) => ({ key, entries }));
}
export interface LibraryBrowserState {
  tab: 'playlists' | 'tracks' | 'artists' | 'albums' | 'works' | 'bookmarks' | 'notes' | 'subsonic';
  workKey?: string | null;
  /** Composers tab: the open composer identity (see classical-library.ts). */
  composerKey?: string | null;
  /** Composers tab sort: 'name' | 'works' | 'recordings' (list) or 'catalogue' | 'title' | 'recordings' (composer page). */
  classicalSort?: string;
  /** Composers tab source filter: a track provider, or '' for all sources. */
  classicalSource?: string;
  /** Composer page musical-form filter, or '' for all forms. */
  classicalForm?: string;
  subsonicScope?: SubsonicScope;
  entity: LibraryEntity | null;
  familyListingId: string | null;
  section: 'albums' | 'tracks';
  query: string;
  sort: string;
  descending: boolean;
  availability: string;
  minDuration: string;
  maxDuration: string;
  releaseFrom?: string;
  releaseTo?: string;
  entitySource: string;
  entityAddedFrom?: string;
  entityYear: string;
  /** Artists tab: chosen countries (ids of lib/country-filter). */
  entityCountries?: string[];
  entitySort: 'name' | 'artist' | 'year' | 'source' | 'tracks' | 'dateAdded' | 'lastPlayed' | 'myPlays';
  entityDescending: boolean;
  artistGrouping: LibraryArtistGrouping;
  artistLayout: LibraryEntityLayout;
  albumLayout: LibraryEntityLayout;
  scroll: number;
  loadedCount: number;
}
export const initialLibraryBrowserState = (): LibraryBrowserState => ({ tab: 'tracks', entity: null, familyListingId: null, section: 'albums', query: '', sort: 'sourceOrder', descending: false, availability: 'all', minDuration: '', maxDuration: '', entitySource: '', entityYear: '', entitySort: 'name', entityDescending: false, artistGrouping: readLibraryArtistGrouping(), ...readLibraryEntityLayouts(), scroll: 0, loadedCount: 200 });
export function releaseLibraryEntity(release: ArtistReleaseRef, artist = ''): LibraryEntity {
  return { id: '', kind: 'album', name: release.title, artist: release.credits.map(c => c.name).join(', ') || artist,
    provider: release.release.provider, providerId: release.release.id, sourceUrl: release.sourceUrl,
    artworkUrl: release.artworkUrls?.[0], releaseDate: release.releaseDate ?? (release.year ? String(release.year) : null), totalTracks: release.trackCount,
    explicitlySaved: false, trackCount: 0, albumCount: 0 };
}
export { completeCatalogTracklistCount as completeLibraryAlbumTrackCount } from "./catalog-tracklist";
export async function saveCompleteLibraryAlbum(
  call: <T = unknown>(command: string, args?: Record<string, unknown>) => Promise<T>,
  entry: LibraryEntity, tracks: Track[], expectedCount: number | null | undefined,
): Promise<void> {
  const total = completeCatalogTracklistCount(tracks, expectedCount);
  if (total === null) {
    throw new Error('The complete album tracklist is required. Retry loading the album or save loaded tracks instead.');
  }
  await call('save_library_album', { entry: { ...entry, totalTracks: total }, tracks, expectedCount: total });
  window.dispatchEvent(new Event('library-changed'));
}


const LIBRARY_COPY_LOCATIONS = new Set(["saved", "jellyfin", "subsonic"]);

/**
 * Normalize a Library "Sources" value into copy-location IDs (`null` for all
 * locations, `[]` for `"none"`, or recognized location IDs). Unrecognized legacy
 * origin values (`"musicbrainz"`, `"discogs"`, etc.) map to `null` (all locations).
 */
export function libraryCopySourceSelection(selection: string): string[] | null {
  const trimmed = selection.trim();
  if (!trimmed || trimmed === "all" || trimmed === "personal") return null;
  if (trimmed === "none") return [];
  if (trimmed === "__saved__") return ["saved"];
  const parts = trimmed.split(",");
  if (!parts.every(part => LIBRARY_COPY_LOCATIONS.has(part))) return null;
  return [...new Set(parts)];
}

export function normalizeLibraryTrackProviderFilter(selection: string): string {
  const trimmed = selection.trim();
  if (trimmed === "local") return "local";
  const selected = libraryCopySourceSelection(trimmed);
  if (selected === null) return "all";
  if (selected.length === 0) return "none";
  return selected.join(",");
}

export function matchesLibraryCopySource(provider: string | undefined, selection: string): boolean {
  const allowed = libraryCopySourceSelection(selection);
  if (allowed === null) return true;
  const source = provider === "jellyfin" || provider === "subsonic" ? provider : "saved";
  return allowed.includes(source);
}

export const LIBRARY_ORIGIN_OPTIONS: ReadonlyArray<{ id: string; label: string }> = [
  { id: "__metadata__", label: "Metadata only (source unknown)" },
  { id: "spotify", label: "Spotify" },
  { id: "musicbrainz", label: "MusicBrainz" },
  { id: "discogs", label: "Discogs" },
  { id: "local", label: "Local files" },
  { id: "import", label: "Browser import" },
  { id: "lastfm", label: "Last.fm" },
  { id: "youtube", label: "YouTube" },
  { id: "bandcamp", label: "Bandcamp" },
  { id: "beatport", label: "Beatport" },
  { id: "traxsource", label: "Traxsource" },
  { id: "soundcloud", label: "SoundCloud" },
  { id: "deezer", label: "Deezer" },
  { id: "monochrome", label: "Monochrome" },
  { id: "radio_song", label: "Matched by name" },
];

export const LIBRARY_ORIGIN_LABELS: Readonly<Record<string, string>> = {
  ...Object.fromEntries(LIBRARY_ORIGIN_OPTIONS.map(option => [option.id, option.label])),
  local_files: "Local files",
  catalog: "MusicBrainz",
  jellyfin: "Jellyfin",
  subsonic: "Subsonic",
  youtube_music: "YouTube Music",
  radio: "Radio metadata",
};

export function libraryOriginLabel(provider: string | null | undefined, emptyLabel = "Local library"): string {
  const key = (provider ?? "").trim();
  if (!key) return emptyLabel;
  return LIBRARY_ORIGIN_LABELS[key] ?? LIBRARY_ORIGIN_LABELS[key.toLowerCase()]
    ?? key.replace(/[_-]+/g, " ").replace(/\b\w/g, char => char.toUpperCase());
}
