import type { ArtistProfile, ArtistProvider, ArtistRef, ArtistSearchPage } from "./artist-types";
import type { Track } from "./types";
import { artistIsOnlyChannel } from "./channel-artist";
import type { RecordingInformationResult } from "./recording-information";
import { createRecordingInformationLoader, isrcFromTrack, normalizeRecordingIsrc, type RecordingSearchPage, type RecordingSearchRequest } from "./recording-information";

export interface TrackArtistCredit {
  name: string;
  role: string;
  artist: ArtistRef | null;
}

export interface TrackArtistInformation {
  /** Credit names as supplied by canonical provenance, in credit order. */
  artistCredits: TrackArtistCredit[];
  primaryArtist: { name: string; artist: ArtistRef };
  profile: ArtistProfile;
}

export interface TrackArtistInformationLoaderOptions {
  searchArtists: (name: string) => Promise<ArtistSearchPage>;
  /** A faster search that may answer from a partial copy of the catalog. */
  quickSearchArtists?: (name: string) => Promise<ArtistSearchPage>;
  getArtistProfile: (artist: ArtistRef) => Promise<ArtistProfile>;
  /** Optional read-only recording lookup for tracks without a direct artist ref. */
  lookupSpotifyArtist?: (id: string) => Promise<ArtistRef | null>;
  /** `sameName`: the catalog artists that have exactly this name. */
  lookupRecordingArtist?: (track: Track, artistName: string, sameName: ArtistRef[]) => Promise<ArtistRef | null>;
  /** Choose among same-name catalog artists by the song's album/release; null when none or several agree. */
  corroborateArtist?: (track: Track, candidates: ArtistRef[]) => Promise<ArtistRef | null>;
  positiveCacheMs?: number;
  negativeCacheMs?: number;
  maxCacheEntries?: number;
  now?: () => number;
}

export interface TrackArtistInformationLoader {
  load(track: Track): Promise<TrackArtistInformation | null>;
  clear(): void;
}

type RawCredit = { name?: unknown; role?: unknown; artist?: unknown };
type RawCatalogArtist = { name?: unknown; provider?: unknown; id?: unknown };
type ResolvedArtist = { artist: ArtistRef; profile: ArtistProfile };
type CacheValue = { expiresAt: number; value: Promise<ResolvedArtist | null> };

const DEFAULT_POSITIVE_CACHE_MS = 10 * 60_000;
const DEFAULT_NEGATIVE_CACHE_MS = 15_000;
const DEFAULT_MAX_CACHE_ENTRIES = 128;

function record(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : {};
}

function artistLookupTrack(track: Track): Track | null {
  if (!["radio", "radioparadise", "internet-radio"].includes(track.provider)) return track;
  const metadata = record(record(track.provenance).radioMetadata);
  if (typeof metadata.artist !== "string" || typeof metadata.title !== "string"
    || !metadata.artist.trim() || !metadata.title.trim()
    || normalizedName(metadata.artist) !== normalizedName(track.artist)
    || normalizedName(metadata.title) !== normalizedName(track.title)) return null;
  const identifiers = record(metadata.identifiers);
  // A station's catalog refs, duration and stream URL do not identify its song.
  return {...track, isrc: normalizeRecordingIsrc(identifiers.isrc), sourceUrl: "", provenance: {recognitionIdentifiers: identifiers}};
}

function isArtistRef(value: unknown): value is ArtistRef {
  const raw = record(value);
  if (raw.provider === "musicbrainz") return typeof raw.id === "string" && /^[0-9a-f]{8}-[0-9a-f]{4}-[1-5][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i.test(raw.id);
  if (raw.provider === "discogs") return typeof raw.id === "string" && /^[1-9][0-9]*$/.test(raw.id);
  if (raw.provider === "monochrome") return typeof raw.id === "string" && /^[A-Za-z0-9_-]{1,80}$/.test(raw.id);
  return false;
}

function normalizedName(value: string): string {
  return value.normalize("NFKC").trim().replace(/\s+/g, " ").toLocaleLowerCase();
}

/** Quoted MusicBrainz fields keep artist words out of the default title field. */
export function artistRecordingSearchQuery(track: Track, name: string): string {
  const phrase = (value: string, limit: number) => `"${value.trim().slice(0, limit).replace(/[\\"]/g, "\\$&")}"`;
  return `recording:${phrase(track.title, 128)} AND artist:${phrase(name, 100)}`;
}

/** Resolve an artist biography from song context without selecting a recording.
 * Several recordings (edits, live versions, releases) may credit the same artist.
 * Name-only homonyms remain unresolved unless matching song candidates agree.
 */
export function artistFromRecordingInformation(track: Track, name: string, result: RecordingInformationResult, sameName: ArtistRef[] = []): ArtistRef | null {
  const wantedName = normalizedName(name);
  if (!wantedName) return null;
  // A recording may print another form of the name ("Annelise Voorbeeld"); its artist is then
  // known by being one of the catalog artists called exactly as requested.
  const isWanted = (credit: { name: string; artist: ArtistRef }) => normalizedName(credit.name) === wantedName
    || sameName.some(ref => ref.provider === credit.artist.provider && ref.id === credit.artist.id);
  if (result.recording?.recordingArtist) {
    const credit = result.recording.recordingArtist;
    return isWanted(credit) && isArtistRef(credit.artist) ? credit.artist : null;
  }
  const wantedTitle = normalizedName(track.title);
  if (!wantedTitle) return null;
  const matches = result.candidates.map(candidate => candidate.recording).filter(recording =>
    normalizedName(recording.title) === wantedTitle && (normalizedName(recording.artist ?? "") === wantedName
      || recording.recordingArtist !== null && normalizedName(recording.artist ?? "") === normalizedName(recording.recordingArtist.name) && isWanted(recording.recordingArtist)),
  );
  if (!matches.length) return null;
  const artists = new Map<string, ArtistRef>();
  for (const recording of matches) {
    const credit = recording.recordingArtist;
    if (!credit || !isWanted(credit) || !isArtistRef(credit.artist)) return null;
    artists.set(`${credit.artist.provider}:${credit.artist.id}`, credit.artist);
  }
  return artists.size === 1 ? [...artists.values()][0]! : null;
}

/** The artist of the song's own recording: by its ISRC, and when the catalog does not know that
 * code, by the exact title and artist. */
export async function artistFromSong(track: Track, name: string, sameName: ArtistRef[],
  searchSource: (request: RecordingSearchRequest) => Promise<RecordingSearchPage>): Promise<ArtistRef | null> {
  const query = artistRecordingSearchQuery(track, name);
  const find = async (item: Track) => {
    const lookup = createRecordingInformationLoader({searchSource: request => searchSource({...request, query})});
    return artistFromRecordingInformation(item, name, await lookup.load(item), sameName);
  };
  const found = await find(track);
  if (found || !isrcFromTrack(track)) return found;
  const {recognitionIdentifiers: _, recordingContext: __, remoteCatalog: ___, catalog: ____, ...provenance} = record(track.provenance);
  return find({...track, isrc: null, provenance});
}

function provenanceCredits(track: Track): TrackArtistCredit[] {
  const provenance = record(track.provenance);
  const rawCredits = Array.isArray(provenance.artistCredits) ? provenance.artistCredits as RawCredit[] : [];
  const credits: TrackArtistCredit[] = rawCredits.flatMap(raw => {
    const name = typeof raw?.name === "string" ? raw.name.trim() : "";
    if (!name) return [];
    return [{ name, role: typeof raw.role === "string" && raw.role.trim() ? raw.role.trim() : "artist", artist: isArtistRef(raw.artist) ? { ...raw.artist } : null }];
  });

  const catalog = record(provenance.catalog);
  const rawCatalog = Array.isArray(catalog.artists) ? catalog.artists as RawCatalogArtist[] : [];
  for (const raw of rawCatalog) {
    const name = typeof raw?.name === "string" ? raw.name.trim() : "";
    if (!name) continue;
    const ref = isArtistRef({ provider: raw.provider, id: raw.id }) ? { provider: raw.provider as ArtistProvider, id: raw.id as string } : null;
    const existing = credits.find(credit => normalizedName(credit.name) === normalizedName(name));
    if (existing) {
      if (!existing.artist && ref) existing.artist = ref;
      continue;
    }
    credits.push({ name, role: "artist", artist: ref });
  }

  // Legacy tracks often have only one raw artist string. Keep it intact; commas,
  // ampersands and other join phrases are not reliable credit boundaries.
  if (!credits.length && typeof track.artist === "string" && track.artist.trim()) {
    credits.push({ name: track.artist.trim(), role: "artist", artist: null });
  }
  return credits;
}

function primaryCredit(credits: TrackArtistCredit[]): TrackArtistCredit | null {
  return credits.find(credit => /artist/i.test(credit.role)) ?? credits[0] ?? null;
}

/** Every distinct catalog artist whose name is exactly the requested name. */
export function exactArtistCandidates(page: ArtistSearchPage, name: string): ArtistRef[] {
  const wanted = normalizedName(name);
  const found = new Map<string, ArtistRef>();
  for (const result of page.results ?? []) {
    if (!result || typeof result.name !== "string" || normalizedName(result.name) !== wanted || !isArtistRef(result.artist)) continue;
    found.set(`${result.artist.provider}:${result.artist.id}`, result.artist);
  }
  return [...found.values()];
}

/** The one candidate whose release titles include the song's album; null when none or several do. */
export function artistCorroboratedByAlbum(album: string | undefined | null, releasesByArtist: Array<{ artist: ArtistRef; titles: string[] }>): ArtistRef | null {
  const wanted = normalizedName(album ?? "");
  if (!wanted) return null;
  const hits = releasesByArtist.filter(entry => entry.titles.some(title => normalizedName(title) === wanted));
  return hits.length === 1 ? hits[0]!.artist : null;
}

function chooseExactArtist(page: ArtistSearchPage, name: string): ArtistRef | null {
  const wanted = normalizedName(name);
  const byProvider = new Map<ArtistProvider, Map<string, ArtistRef>>();
  for (const result of page.results ?? []) {
    if (!result || typeof result.name !== "string" || normalizedName(result.name) !== wanted || !isArtistRef(result.artist)) continue;
    const ref = result.artist;
    let entries = byProvider.get(ref.provider);
    if (!entries) { entries = new Map(); byProvider.set(ref.provider, entries); }
    entries.set(ref.id, ref);
  }
  // Discogs numbers artists who share a name; while MusicBrainz cannot say which one
  // is meant, the unnumbered one could be a stranger.
  const numbered = (page.results ?? []).some(result => result?.artist?.provider === "discogs"
    && typeof result.name === "string" && normalizedName(result.name.replace(/ \(\d+\)$/, "")) === wanted
    && normalizedName(result.name) !== wanted);
  if (numbered && unansweredSearch(page)) byProvider.delete("discogs");
  for (const provider of ["musicbrainz", "discogs", "monochrome"] as const) {
    const matches = byProvider.get(provider);
    if (matches && matches.size > 1) return null;
    if (matches?.size === 1) return [...matches.values()][0]!;
  }
  return null;
}

/** The only Discogs artist of exactly this name, beside a MusicBrainz choice. Any
 * numbered namesake makes it ambiguous. */
function exactDiscogsArtist(page: ArtistSearchPage, name: string, chosen: ArtistRef | null): ArtistRef | null {
  if (chosen?.provider !== "musicbrainz") return null;
  const wanted = normalizedName(name);
  const named = (page.results ?? []).filter(result => result?.artist?.provider === "discogs" && typeof result.name === "string"
    && normalizedName(result.name.replace(/ \(\d+\)$/, "")) === wanted);
  return named.length === 1 && normalizedName(named[0]!.name) === wanted && isArtistRef(named[0]!.artist) ? named[0]!.artist : null;
}

/** A catalog of this search did not answer, so its silence means nothing. */
function unansweredSearch(page: ArtistSearchPage): boolean {
  return (page.warnings ?? []).some(warning => /artist search failed/i.test(warning));
}

/** Creates a shared read-only artist profile loader for track detail surfaces. */
export function createTrackArtistInformationLoader(options: TrackArtistInformationLoaderOptions): TrackArtistInformationLoader {
  const cache = new Map<string, CacheValue>();
  const now = options.now ?? Date.now;
  const positiveTtl = Math.max(0, options.positiveCacheMs ?? DEFAULT_POSITIVE_CACHE_MS);
  const negativeTtl = Math.max(0, options.negativeCacheMs ?? DEFAULT_NEGATIVE_CACHE_MS);
  const maxEntries = Math.max(1, Math.floor(options.maxCacheEntries ?? DEFAULT_MAX_CACHE_ENTRIES));

  async function resolve(track: Track, primary: TrackArtistCredit): Promise<ResolvedArtist | null> {
    let artist = primary.artist;
    let fallback: ArtistRef | null = null;
    if (!artist && options.lookupSpotifyArtist) {
      const catalog = record(record(track.provenance).catalog);
      const entries = Array.isArray(catalog.artists) ? catalog.artists : [];
      const matching = entries.filter((entry: unknown) => {
        const item = record(entry);
        return item.provider === "spotify" && typeof item.id === "string" && /^[A-Za-z0-9]{22}$/.test(item.id) && typeof item.name === "string" && normalizedName(item.name) === normalizedName(primary.name);
      });
      if (catalog.verified === true && catalog.provider === "spotify" && matching.length === 1) artist = await options.lookupSpotifyArtist(record(matching[0]).id as string);
    }
    if (!artist) {
      let page = await options.quickSearchArtists?.(primary.name).catch(() => null) ?? null;
      // The partial copy may lack the artist; then the full search decides.
      if (!page || !exactArtistCandidates(page, primary.name).length) {
        // One quick retry: a busy catalog must not turn into a permanent name-only page.
        page = await options.searchArtists(primary.name).catch(() => options.searchArtists(primary.name));
      }
      artist = chooseExactArtist(page, primary.name);
      fallback = exactDiscogsArtist(page, primary.name, artist);
      let unanswered: unknown = unansweredSearch(page) ? new Error("A catalog did not answer") : null;
      const unlessBusy = (failure: unknown) => { unanswered = failure ?? new Error("Catalog lookup failed"); return null; };
      if (!artist && options.lookupRecordingArtist) artist = await options.lookupRecordingArtist(track, primary.name, exactArtistCandidates(page, primary.name)).catch(unlessBusy);
      if (!artist && options.corroborateArtist) {
        const candidates = exactArtistCandidates(page, primary.name).filter(ref => ref.provider === "musicbrainz").slice(0, 4);
        if (candidates.length > 1) artist = await options.corroborateArtist(track, candidates).catch(unlessBusy);
      }
      // A busy catalog is not the same as an unknown artist.
      if (!artist && unanswered) throw unanswered;
    }
    if (!artist || !isArtistRef(artist)) return null;
    try {
      return { artist, profile: await options.getArtistProfile(artist) };
    } catch (error) {
      // Another catalog may have a text about the artist of exactly this name.
      const other = fallback && await options.getArtistProfile(fallback).catch(() => null);
      if (!other?.biography) throw error;
      return { artist: fallback!, profile: other };
    }
  }

  return {
    async load(track) {
      // An uploader is not an artist: a same-named one would be a stranger.
      if (artistIsOnlyChannel(track)) return null;
      const lookupTrack = artistLookupTrack(track);
      if (!lookupTrack) return null;
      track = lookupTrack;
      const credits = provenanceCredits(track);
      const primary = primaryCredit(credits);
      if (!primary) return null;
      const key = primary.artist ? `${primary.artist.provider}:${primary.artist.id}` : `name:${normalizedName(primary.name)}:track:${track.id}:${track.isrc ?? ""}:${normalizedName(track.title ?? "")}`;
      const existing = cache.get(key);
      if (existing && existing.expiresAt > now()) {
        cache.delete(key); cache.set(key, existing);
        const result = await existing.value;
        return result ? { artistCredits: credits, primaryArtist: { name: primary.name, artist: result.artist }, profile: result.profile } : null;
      }
      if (existing) cache.delete(key);
      const value = resolve(track, primary).catch(error => {
        cache.delete(key);
        throw error;
      });
      cache.set(key, { expiresAt: now() + (positiveTtl || negativeTtl), value });
      while (cache.size > maxEntries) cache.delete(cache.keys().next().value!);
      try {
        const result = await value;
        const entry = cache.get(key);
        if (entry?.value === value) entry.expiresAt = now() + (result ? positiveTtl : negativeTtl);
        return result ? { artistCredits: credits, primaryArtist: { name: primary.name, artist: result.artist }, profile: result.profile } : null;
      } catch (error) {
        cache.delete(key);
        throw error;
      }
    },
    clear() { cache.clear(); },
  };
}
