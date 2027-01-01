import { compareTrackText } from "./track-sort";
import type { Track } from "./types";
import { canonicalMusicBrainzId } from "./composed-works";
import { displayAlbum } from "./track-display";
import {
  catalogueNumbers, catalogueSortKey, classicalText, classicalWorkPlacement, composerIdentity, foldClassicalText as fold, labelFromKey,
  placementComposer, type WorkPlacement,
} from "./classical-works";

export { movementLabel } from "./classical-works";

/**
 * Composer → work → recording index of the saved library, in the shape used by
 * dedicated classical players: one composer per identity (spellings merged),
 * one work per composer and catalogue number, one recording per performance.
 */

/** Where a composer page opens the composer's artist profile inside Burrata. */
export type ComposerArtistTarget = "musicbrainz" | "spotify";

export type CallFn = <T = unknown>(command: string, args?: Record<string, unknown>) => Promise<T>;

export interface ClassicalEntry {
  track: Track;
  placement: WorkPlacement;
  /** Composer relationship verified for this saved track's exact work or recording. */
  verifiedComposerId?: string;
}

export interface ClassicalRecording {
  key: string;
  performers: string[];
  album: string;
  year: string | null;
  providers: string[];
  /** Movements in work order; "Play recording" plays exactly these. */
  tracks: Track[];
  movementCount: number;
  /** Movements in the work, when a catalog or file tag states it. */
  movementTotal: number | null;
  complete: boolean;
  local: boolean;
}

export interface ClassicalMovement { part: number | null; title: string }

export interface LibraryWork {
  key: string;
  title: string;
  composerKey: string;
  musicbrainzId: string | null;
  catalogue: string | null;
  catalogueKey: string | null;
  form: string | null;
  musicalKey: string | null;
  movements: ClassicalMovement[];
  recordings: ClassicalRecording[];
  trackCount: number;
  hasComplete: boolean;
  /** Recognised from track titles only (no catalog or file-tag work data). */
  fromTitles: boolean;
}

export interface LibraryComposer {
  key: string;
  name: string;
  /** Other spellings seen in credits. */
  aliases: string[];
  musicbrainzId: string | null;
  spotifyId: string | null;
  works: LibraryWork[];
  recordingCount: number;
  trackCount: number;
}

export interface ClassicalLibraryIndex {
  composers: LibraryComposer[];
  works: Map<string, LibraryWork>;
  grouping: ComposerGrouping;
}

function record(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : {};
}
const MBID = /^[\da-f]{8}(?:-[\da-f]{4}){3}-[\da-f]{12}$/i;
const SPOTIFY_ID = /^[A-Za-z0-9]{22}$/;

export function isLocalTrack(track: Track): boolean {
  return track.localAvailability ? track.localAvailability === "available" : Boolean(track.localPath);
}

// ---------------------------------------------------------------------------
// Work descriptors from titles
// ---------------------------------------------------------------------------

const FORMS: [RegExp, string][] = [
  [/\b(?:symphon(?:y|ie|ies)|sinfonie|sinfonia)\b/i, "Symphony"],
  [/\b(?:concerto|konzert|concert)\b/i, "Concerto"],
  [/\b(?:sonata|sonate|sonatina)\b/i, "Sonata"],
  [/\bsuite\b/i, "Suite"],
  [/\bpartita\b/i, "Partita"],
  [/\b(?:string |piano )?(?:quartet|quartett|quatuor)\b/i, "Quartet"],
  [/\b(?:quintet|quintett)\b/i, "Quintet"],
  [/\b(?:trio)\b/i, "Trio"],
  [/\b(?:prelude|prélude|praeludium|präludium)\b/i, "Prelude"],
  [/\b(?:fugue|fuga)\b/i, "Fugue"],
  [/\btoccata\b/i, "Toccata"],
  [/\b(?:fantasia|fantasy|fantaisie|fantasie)\b/i, "Fantasia"],
  [/\bnocturnes?\b/i, "Nocturne"],
  [/\b(?:etude|étude|study)s?\b/i, "Étude"],
  [/\b(?:waltz|valse|walzer)(?:es)?\b/i, "Waltz"],
  [/\bmazurka/i, "Mazurka"],
  [/\bpolonaise/i, "Polonaise"],
  [/\bballade/i, "Ballade"],
  [/\bscherzo/i, "Scherzo"],
  [/\bimpromptu/i, "Impromptu"],
  [/\brhapsod/i, "Rhapsody"],
  [/\bvariation/i, "Variations"],
  [/\b(?:overture|ouverture)\b/i, "Overture"],
  [/\b(?:serenade|serenata|ständchen)\b/i, "Serenade"],
  [/\bdivertimento\b/i, "Divertimento"],
  [/\b(?:mass|messe|missa)\b/i, "Mass"],
  [/\brequiem\b/i, "Requiem"],
  [/\b(?:cantata|kantate)\b/i, "Cantata"],
  [/\boratori/i, "Oratorio"],
  [/\bpassion\b/i, "Passion"],
  [/\bmagnificat\b/i, "Magnificat"],
  [/\bmotet/i, "Motet"],
  [/\bminuet|menuet/i, "Minuet"],
  [/\b(?:invention|sinfonias?)\b/i, "Invention"],
];

/** The musical form named first in a work title ("Cello Suite No. 1" → "Suite"). */
export function workForm(title: string): string | null {
  let best: { index: number; form: string } | null = null;
  for (const [pattern, form] of FORMS) {
    const match = pattern.exec(title);
    if (match && (!best || match.index < best.index)) best = { index: match.index, form };
  }
  return best?.form ?? null;
}

/** "in G Major" / "in C-dur" / "in E-Flat Minor" → "G major", "C major", "E♭ minor". */
export function workMusicalKey(title: string): string | null {
  const match = /\bin\s+([A-H])(?:[- ]?(flat|sharp|♭|♯|b(?=[- ])|is|es|s(?=[- ]))?)[- ](major|minor|dur|moll)\b/iu.exec(title);
  if (!match) return null;
  const accidental = (match[2] ?? "").toLowerCase();
  const sign = ["flat", "♭", "b", "es", "s"].includes(accidental) ? "♭" : ["sharp", "♯", "is"].includes(accidental) ? "♯" : "";
  const mode = /^(?:major|dur)$/i.test(match[3]!) ? "major" : "minor";
  return `${match[1]!.toUpperCase()}${sign} ${mode}`;
}

// ---------------------------------------------------------------------------
// Index
// ---------------------------------------------------------------------------

/** Recognise classical tracks once; the index and its filters reuse these. */
export function classicalEntries(tracks: readonly Track[]): ClassicalEntry[] {
  const entries: ClassicalEntry[] = [];
  for (const track of tracks) {
    const placement = classicalWorkPlacement(track);
    if (placement) entries.push({ track, placement });
  }
  return entries;
}

function composerIds(entry: ClassicalEntry, key: string) {
  const { track, placement } = entry;
  const provenance = record(track.provenance);
  const work = record(provenance.classicalWork);
  const matches = (name: unknown) => composerIdentity(classicalText(name))?.key === key;
  const linked = new Set<string>();
  const spotify = new Set<string>();
  const addMusicBrainz = (id: unknown) => {
    if (typeof id === "string" && MBID.test(id)) linked.add(id.toLowerCase());
  };
  if (placement.source === "catalog" && Array.isArray(work.composers)) {
    for (const raw of work.composers.slice(0, 16)) {
      const composer = record(raw);
      if (matches(composer.name)) addMusicBrainz(composer.id);
    }
  }
  for (const value of [provenance.artistCredits, provenance.composerCredits]) {
    if (!Array.isArray(value)) continue;
    for (const raw of value.slice(0, 32)) {
      const credit = record(raw), artist = record(credit.artist);
      if (classicalText(credit.role).toLowerCase() !== "composer" || !matches(credit.name)) continue;
      if (artist.provider === "musicbrainz") addMusicBrainz(artist.id);
      if (artist.provider === "spotify" && typeof artist.id === "string" && SPOTIFY_ID.test(artist.id)) spotify.add(artist.id);
    }
  }
  const artists = record(provenance.catalog).artists;
  if (Array.isArray(artists)) {
    for (const raw of artists.slice(0, 32)) {
      const artist = record(raw);
      if (!matches(artist.name)) continue;
      if (artist.provider === "spotify" && typeof artist.id === "string" && SPOTIFY_ID.test(artist.id)) spotify.add(artist.id);
      if (artist.provider === "musicbrainz") addMusicBrainz(artist.id);
    }
  }
  addMusicBrainz(entry.verifiedComposerId);
  return { musicbrainz: linked, spotify };
}

/** The most frequent spelling; ties prefer the fuller one (more words or accents: "Prélude" over "Prelude"). */
function mostCommon(values: Map<string, number>): string {
  let best = "", count = -1;
  const weight = (value: string) => value.normalize("NFD").length;
  for (const [value, seen] of values) if (seen > count || (seen === count && weight(value) > weight(best))) { best = value; count = seen; }
  return best;
}

function trackOrder(track: Track) {
  const metadata = record(track.provenance);
  const ordinal = (value: unknown) => typeof value === "number" && Number.isInteger(value) && value >= 1 && value <= 512 ? value : null;
  return [ordinal(metadata.mediumPosition) ?? ordinal(track.discNumber) ?? 1, ordinal(metadata.trackPositionOrdinal) ?? ordinal(track.trackNumber) ?? 0];
}

function buildRecordings(entries: ClassicalEntry[], singlePiece: boolean): ClassicalRecording[] {
  const groups = new Map<string, { entries: ClassicalEntry[]; performers: string[]; album: string }>();
  for (const entry of entries) {
    const performers = entry.placement.performers.length ? entry.placement.performers : [entry.track.artist].filter(Boolean);
    const album = displayAlbum(classicalText(entry.track.album)) ?? "";
    const key = JSON.stringify([fold(album), [...new Set(performers.map(fold))].sort()]);
    const group = groups.get(key) ?? { entries: [], performers, album };
    group.entries.push(entry);
    groups.set(key, group);
  }
  const recordings = [...groups].map(([key, group]): ClassicalRecording => {
    const ordered = group.entries.map((entry, index) => ({ entry, index, order: trackOrder(entry.track) }))
      .sort((a, b) => (a.entry.placement.part ?? Number.MAX_SAFE_INTEGER) - (b.entry.placement.part ?? Number.MAX_SAFE_INTEGER)
        || a.order[0]! - b.order[0]! || a.order[1]! - b.order[1]! || a.index - b.index);
    const movements = new Set(group.entries.map(({ track, placement }) =>
      placement.part ? `part:${placement.part}` : `movement:${fold(placement.movement) || track.id}`));
    const totals = group.entries.map(entry => entry.placement.partTotal ?? 0);
    const movementTotal = Math.max(0, ...totals) || null;
    const years = group.entries.map(({ track }) => /^\d{4}/.exec(track.releaseDate ?? track.recordingDate ?? "")?.[0]).filter(Boolean) as string[];
    return {
      key, performers: group.performers, album: group.album,
      year: years.sort()[0] ?? null,
      providers: [...new Set(group.entries.map(entry => entry.track.provider))],
      tracks: ordered.map(row => row.entry.track),
      movementCount: movements.size,
      movementTotal,
      complete: movementTotal !== null ? movements.size >= movementTotal : singlePiece && movements.size === 1,
      local: group.entries.some(entry => isLocalTrack(entry.track)),
    };
  });
  // Complete recordings first, then the fullest, then by performer.
  return recordings.sort((a, b) => Number(b.complete) - Number(a.complete) || b.movementCount - a.movementCount
    || (a.performers[0] ?? "").localeCompare(b.performers[0] ?? "") || a.album.localeCompare(b.album));
}

interface ComposerGrouping {
  trackKeys: ReadonlyMap<string, string>;
  nameKeys: ReadonlyMap<string, string>;
  musicbrainzIds: ReadonlyMap<string, string>;
  spotifyIds: ReadonlyMap<string, string>;
  labels: ReadonlyMap<string, { name: string; aliases: string[] }>;
}

function addValues<T>(map: Map<string, Set<T>>, key: string, values: Iterable<T>) {
  const existing = map.get(key) ?? new Set<T>();
  for (const value of values) existing.add(value);
  map.set(key, existing);
}

function uniqueValue<T>(values: ReadonlySet<T> | undefined): T | undefined {
  return values?.size === 1 ? values.values().next().value : undefined;
}

/** Independent work evidence can carry an existing composer link across listings. */
function composerWorkScopes(placement: WorkPlacement): string[] {
  const scopes = placement.source === "catalog" ? [placement.key] : [];
  const catalogue = placement.catalogue?.split(" ")[0];
  // These catalogues identify a particular composer independently of the credit spelling.
  if (catalogue && ["bwv", "buxwv", "hwv", "mwv", "rv", "swv", "twv"].includes(catalogue)) {
    scopes.push(`catalogue:${catalogue}`);
  }
  return scopes;
}

function groupComposers(entries: readonly ClassicalEntry[]): ComposerGrouping {
  const knownByName = new Map<string, Set<string>>();
  const knownByWork = new Map<string, Set<string>>();
  const rows = entries.map(entry => {
    const composer = placementComposer(entry.placement);
    const nameKey = composer?.key ?? "";
    const ids = nameKey ? composerIds(entry, nameKey) : { musicbrainz: new Set<string>(), spotify: new Set<string>() };
    const scopes = composerWorkScopes(entry.placement).map(scope => JSON.stringify([nameKey, scope]));
    if (nameKey) {
      addValues(knownByName, nameKey, ids.musicbrainz);
      for (const scope of scopes) addValues(knownByWork, scope, ids.musicbrainz);
    }
    return { entry, composer, nameKey, scopes, ...ids };
  }).map(row => {
    const safeWorkIds = row.musicbrainz.size || knownByName.get(row.nameKey)?.size !== 1
      ? row.musicbrainz
      : new Set(row.scopes.flatMap(scope => [...knownByWork.get(scope) ?? []]));
    return { ...row, id: uniqueValue(safeWorkIds) };
  });
  const unlinkedNames = new Set(rows.filter(row => !row.id).map(row => row.nameKey));
  const keysByMbid = new Map<string, Set<string>>();
  for (const [key, ids] of knownByName) {
    const id = uniqueValue(ids);
    if (id && !unlinkedNames.has(key)) addValues(keysByMbid, id, [key]);
  }
  const trackKeys = new Map<string, string>();
  const nameKeys = new Map<string, string>();
  const musicbrainzIds = new Map<string, string>();
  const spotifyCandidates = new Map<string, Set<string>>();
  const names = new Map<string, Map<string, number>>();
  const credits = new Map<string, Set<string>>();
  const roots = new Map([...keysByMbid].map(([id, keys]) => [id, [...keys].sort()[0]!]));
  for (const row of rows) {
    const { id, nameKey, composer, entry } = row;
    const key = id ? roots.get(id) ?? `musicbrainz:${id}` : nameKey;
    trackKeys.set(entry.track.id, key);
    if (id) musicbrainzIds.set(key, id);
    if (id && knownByName.get(nameKey)?.size === 1 && !unlinkedNames.has(nameKey)) nameKeys.set(nameKey, key);
    if (row.spotify.size) addValues(spotifyCandidates, key, row.spotify);
    if (composer) {
      const spellings = names.get(key) ?? new Map<string, number>();
      spellings.set(composer.name, (spellings.get(composer.name) ?? 0) + 1);
      names.set(key, spellings);
      addValues(credits, key, entry.placement.composers);
    }
  }
  const spotifyIds = new Map<string, string>();
  for (const [key, ids] of spotifyCandidates) {
    const id = uniqueValue(ids);
    if (id) spotifyIds.set(key, id);
  }
  const labels = new Map([...names].map(([key, spellings]) => {
    const name = mostCommon(spellings);
    const aliases = [...credits.get(key) ?? []].filter(alias => alias !== name).sort();
    return [key, { name, aliases }] as const;
  }));
  return { trackKeys, nameKeys, musicbrainzIds, spotifyIds, labels };
}

export function resolveClassicalComposerKey(index: ClassicalLibraryIndex, key: string): string {
  return index.grouping.nameKeys.get(key) ?? key;
}

export function resolveClassicalWorkKey(index: ClassicalLibraryIndex, key: string): string {
  const separator = key.indexOf("|");
  return separator < 0 ? key : resolveClassicalComposerKey(index, key.slice(0, separator)) + key.slice(separator);
}

export function buildClassicalIndex(entries: readonly ClassicalEntry[], grouping = groupComposers(entries)): ClassicalLibraryIndex {
  // Works: one per composer and catalogue number (or exact folded title when none).
  const workEntries = new Map<string, { composerKey: string; entries: ClassicalEntry[] }>();
  for (const entry of entries) {
    const root = grouping.trackKeys.get(entry.track.id) ?? "";
    const { placement } = entry;
    const identity = placement.catalogue ? `c:${placement.catalogue}`
      : placement.source === "catalog" ? `w:${placement.key}` : `t:${fold(placement.title)}`;
    const key = `${root}|${identity}`;
    const group = workEntries.get(key) ?? { composerKey: root, entries: [] };
    group.entries.push(entry);
    workEntries.set(key, group);
  }
  const works = new Map<string, LibraryWork>();
  for (const [key, group] of workEntries) {
    const catalogTitles = new Map<string, number>(), titles = new Map<string, number>();
    for (const { placement } of group.entries) {
      const target = placement.source === "title" ? titles : catalogTitles;
      target.set(placement.title, (target.get(placement.title) ?? 0) + 1);
    }
    const title = mostCommon(catalogTitles.size ? catalogTitles : titles);
    const catalogueKey = group.entries.find(entry => entry.placement.catalogue)?.placement.catalogue ?? null;
    // One label per movement: catalog and file-tag spellings win, then the most common title spelling.
    const movementMap = new Map<string, { part: number | null; catalog: Map<string, number>; titles: Map<string, number> }>();
    for (const { placement } of group.entries) {
      if (!placement.movement && !placement.part) continue;
      const id = placement.part ? `part:${placement.part}` : `movement:${fold(placement.movement)}`;
      const movement = movementMap.get(id) ?? { part: placement.part, catalog: new Map(), titles: new Map() };
      if (placement.movement) {
        const spellings = placement.source === "title" ? movement.titles : movement.catalog;
        spellings.set(placement.movement, (spellings.get(placement.movement) ?? 0) + 1);
      }
      movementMap.set(id, movement);
    }
    const movements = [...movementMap.values()]
      .map(({ part, catalog, titles }) => ({ part, title: mostCommon(catalog.size ? catalog : titles) }))
      .sort((a, b) => (a.part ?? Number.MAX_SAFE_INTEGER) - (b.part ?? Number.MAX_SAFE_INTEGER) || compareTrackText(a.title, b.title));
    const recordings = buildRecordings(group.entries, movements.length === 0);
    const musicbrainzIds = new Set(group.entries.flatMap(({ placement }) => {
      const id = placement.source === "catalog" && placement.key.startsWith("musicbrainz:")
        ? canonicalMusicBrainzId(placement.key.slice("musicbrainz:".length)) : null;
      return id ? [id] : [];
    }));
    works.set(key, {
      key, title, composerKey: group.composerKey,
      musicbrainzId: musicbrainzIds.size === 1 ? (musicbrainzIds.values().next().value ?? null) : null,
      catalogue: catalogueKey ? labelFromKey(catalogueKey) : null,
      catalogueKey,
      form: workForm(title),
      musicalKey: workMusicalKey(title),
      movements,
      recordings,
      trackCount: group.entries.length,
      hasComplete: recordings.some(recording => recording.complete),
      fromTitles: group.entries.every(entry => entry.placement.source === "title"),
    });
  }

  const composers = new Map<string, LibraryComposer>();
  for (const work of works.values()) {
    let composer = composers.get(work.composerKey);
    if (!composer) {
      const { name, aliases } = grouping.labels.get(work.composerKey) ?? { name: "", aliases: [] };
      composer = {
        key: work.composerKey, name, aliases,
        musicbrainzId: grouping.musicbrainzIds.get(work.composerKey) ?? null,
        spotifyId: grouping.spotifyIds.get(work.composerKey) ?? null,
        works: [], recordingCount: 0, trackCount: 0,
      };
      composers.set(work.composerKey, composer);
    }
    composer.works.push(work);
    composer.recordingCount += work.recordings.length;
    composer.trackCount += work.trackCount;
  }
  for (const composer of composers.values()) composer.works.sort(compareWorksByCatalogue);
  return {
    composers: [...composers.values()].sort((a, b) => Number(!a.key) - Number(!b.key) || compareTrackText(a.name, b.name)),
    works, grouping,
  };
}

export function compareWorksByCatalogue(a: LibraryWork, b: LibraryWork): number {
  const [aOrder, aNumber, aValue] = catalogueSortKey(a.catalogueKey), [bOrder, bNumber, bValue] = catalogueSortKey(b.catalogueKey);
  return aOrder - bOrder || aNumber - bNumber || aValue.localeCompare(bValue) || compareTrackText(a.title, b.title) || a.key.localeCompare(b.key);
}

/** Every word of the query appears in the text; bare numbers match whole numbers ("2" ≠ "21"). */
export function classicalTextMatches(query: string, ...values: (string | null | undefined)[]): boolean {
  const words = fold(query).split(" ").filter(Boolean);
  if (!words.length) return true;
  const searchable = fold(values.filter(Boolean).join(" "));
  const terms = searchable.split(" ");
  return words.every(word => /^\d+$/.test(word) ? terms.includes(word) : searchable.includes(word));
}

// ---------------------------------------------------------------------------
// Loading and caching between Library tab switches
// ---------------------------------------------------------------------------

export interface ClassicalLibrarySnapshot {
  entries: ClassicalEntry[];
  index: ClassicalLibraryIndex;
  truncated: boolean;
  candidateCount: number;
}

const PAGE_SIZE = 500;
export const CLASSICAL_MAX_TRACKS = 10_000;
let cache: { call: CallFn; snapshot: ClassicalLibrarySnapshot } | null = null;
let pending: { call: CallFn; generation: number; promise: Promise<ClassicalLibrarySnapshot> } | null = null;
let cacheGeneration = 0;
let savedMembership: { call: CallFn; ids: ReadonlySet<string> } | null = null;

/** Drop the cached index; the next load reads the library again. */
export function invalidateClassicalLibrary() {
  cacheGeneration++;
  cache = null;
  pending = null;
  savedMembership = null;
}

if (typeof window !== "undefined") {
  window.addEventListener("library-changed", invalidateClassicalLibrary);
  window.addEventListener("library-entities-refreshed", invalidateClassicalLibrary);
}

export function cachedClassicalLibrary(call: CallFn): ClassicalLibrarySnapshot | null {
  return cache?.call === call ? cache.snapshot : null;
}

const PAGE_CONCURRENCY = 6;

/**
 * Read the works view. The first page tells the total; the remaining pages are then requested
 * a few at a time (each sequential page costs a full round trip on a slow link), and stitched in order.
 */
async function readClassicalTracks(call: CallFn, isCurrent: () => boolean, savedOnly = false) {
  const changed = () => new Error("The library changed while loading composers. Try again.");
  const readPage = async (offset: number, total: number | null) => {
    if (!isCurrent()) throw changed();
    const page = await call<{ tracks: Track[]; total: number }>("list_tracks_page", {
      view: "works", limit: PAGE_SIZE, offset, ...(savedOnly ? { provider: "saved" } : {}),
    });
    if (!isCurrent()) throw changed();
    if (!Array.isArray(page.tracks) || !Number.isSafeInteger(page.total) || page.total < 0
        || (total !== null && page.total !== total)
        || page.tracks.length !== Math.min(PAGE_SIZE, Math.max(0, page.total - offset))) {
      throw changed();
    }
    return page;
  };
  const first = await readPage(0, null);
  const total = first.total;
  const pages: Track[][] = [first.tracks];
  const offsets: number[] = [];
  for (let offset = PAGE_SIZE; offset < CLASSICAL_MAX_TRACKS && offset < total; offset += PAGE_SIZE) offsets.push(offset);
  let next = 0;
  const worker = async () => {
    while (next < offsets.length) {
      const index = next++;
      pages[index + 1] = (await readPage(offsets[index]!, total)).tracks;
    }
  };
  await Promise.all(Array.from({ length: Math.min(PAGE_CONCURRENCY, offsets.length) }, worker));
  const tracks: Track[] = [];
  const seen = new Set<string>();
  for (const page of pages) {
    for (const track of page) {
      if (seen.has(track.id)) throw changed();
      seen.add(track.id);
      tracks.push(track);
    }
  }
  return { tracks, total };
}

async function readClassicalLibrary(call: CallFn, isCurrent: () => boolean): Promise<ClassicalLibrarySnapshot> {
  const { tracks, total } = await readClassicalTracks(call, isCurrent);
  const entries = classicalEntries(tracks);
  return { entries, index: buildClassicalIndex(entries), truncated: total > CLASSICAL_MAX_TRACKS,
    candidateCount: total };
}

export async function loadClassicalSavedTrackIds(call: CallFn, signal: AbortSignal): Promise<ReadonlySet<string>> {
  signal.throwIfAborted();
  if (savedMembership?.call === call) return savedMembership.ids;
  const generation = cacheGeneration;
  const current = () => !signal.aborted && generation === cacheGeneration;
  // The saved-only works view has the same row order and cap as the full view.
  const { tracks } = await readClassicalTracks(call, current, true);
  if (!current()) throw new Error("The library changed while loading composers. Try again.");
  const ids = new Set(tracks.map(track => track.id));
  savedMembership = { call, ids };
  return ids;
}

/** The cached index, or one shared read of the library's classical candidates. */
export function loadClassicalLibrary(call: CallFn): Promise<ClassicalLibrarySnapshot> {
  const cached = cachedClassicalLibrary(call);
  if (cached) return Promise.resolve(cached);
  if (pending?.call === call && pending.generation === cacheGeneration) return pending.promise;
  const generation = cacheGeneration;
  const promise = readClassicalLibrary(call, () => generation === cacheGeneration).then(snapshot => {
    if (generation === cacheGeneration) cache = { call, snapshot };
    return snapshot;
  }).finally(() => { if (pending?.promise === promise) pending = null; });
  pending = { call, generation, promise };
  return promise;
}


/** Only the exact MusicBrainz listing identity starts a recording lookup. */
function exactComposerRecording(track: Track): string | null {
  const provenance = record(track.provenance);
  if (track.provider === "musicbrainz" && MBID.test(track.providerId)
    && track.id === `musicbrainz:${track.providerId}`
    && track.sourceUrl === `https://musicbrainz.org/recording/${track.providerId}`) {
    return track.providerId.toLowerCase();
  }
  const release = classicalText(provenance.releaseId);
  const recording = classicalText(provenance.recordingId);
  if (track.provider === "catalog" && provenance.sourceKind === "catalog" && provenance.catalogProvider === "musicbrainz"
    && MBID.test(release) && MBID.test(recording)
    && track.sourceUrl === `https://musicbrainz.org/release/${release}`
    && track.id === `catalog:${track.providerId}`
    && track.providerId.startsWith(`musicbrainz:${release}:`)
    && track.providerId.endsWith(`:${recording}`)) {
    return recording.toLowerCase();
  }
  return null;
}

export function composerIdFromExactRecording(placement: WorkPlacement, response: unknown): string | null {
  const work = record(record(response).classicalWork);
  const workId = classicalText(work.id);
  const parentId = classicalText(work.parentId);
  const title = classicalText(work.title);
  if (work.classical !== true || !MBID.test(workId) || !title || !Array.isArray(work.composers)) return null;
  if (placement.source === "catalog") {
    if (placement.key !== `musicbrainz:${parentId || workId}`) return null;
  } else if (placement.catalogue) {
    if (!catalogueNumbers(title).some(number => placement.catalogue === `${number.prefix} ${number.number}`)) return null;
  } else if (fold(placement.title) !== fold(title)) return null;

  const key = placementComposer(placement)?.key;
  const ids = new Set<string>();
  if (!key) return null;
  for (const value of work.composers.slice(0, 16)) {
    const composer = record(value);
    const id = classicalText(composer.id);
    if (MBID.test(id) && composerIdentity(classicalText(composer.name))?.key === key) ids.add(id.toLowerCase());
  }
  return uniqueValue(ids) ?? null;
}

function waitForComposerLookup(signal: AbortSignal): Promise<boolean> {
  return new Promise(resolve => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    const finish = (ready: boolean) => {
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", schedule);
      signal.removeEventListener("abort", abort);
      resolve(ready);
    };
    const abort = () => finish(false);
    const schedule = () => {
      clearTimeout(timer);
      if (!document.hidden) timer = setTimeout(() => finish(true), 1100);
    };
    if (signal.aborted) return abort();
    signal.addEventListener("abort", abort, { once: true });
    document.addEventListener("visibilitychange", schedule);
    schedule();
  });
}

interface ComposerLookup {
  key: string;
  command: "get_musicbrainz_recording_credits" | "resolve_classical_work_composer";
  args: Record<string, unknown>;
  entries: ClassicalEntry[];
}

function composerLookups(snapshot: ClassicalLibrarySnapshot) {
  const byComposer = new Map<string, Map<string, ComposerLookup>>();
  for (const entry of snapshot.entries) {
    const key = snapshot.index.grouping.trackKeys.get(entry.track.id);
    const composer = placementComposer(entry.placement);
    if (!key || !composer || snapshot.index.grouping.musicbrainzIds.has(key)) continue;
    const lookups = byComposer.get(key) ?? new Map<string, ComposerLookup>();
    const add = (lookup: Omit<ComposerLookup, "entries">) => {
      const existing = lookups.get(lookup.key);
      if (existing) {
        existing.entries.push(entry);
      } else if ([...lookups.values()].filter(value => value.command === lookup.command).length < 2) {
        lookups.set(lookup.key, { ...lookup, entries: [entry] });
      }
    };
    const recordingId = exactComposerRecording(entry.track);
    if (recordingId) add({
      key: `recording:${recordingId}`,
      command: "get_musicbrainz_recording_credits",
      args: { recordingId },
    });
    const { title, catalogue } = entry.placement;
    if (title && entry.placement.source !== "catalog") add({
      key: `work:${JSON.stringify([composer.name, title, catalogue])}`,
      command: "resolve_classical_work_composer",
      args: { composer: composer.name, title, catalogue },
    });
    byComposer.set(key, lookups);
  }
  return byComposer;
}

const composerLookupCache = new WeakMap<CallFn, Map<string, { response: unknown; expiresAt: number }>>();

/** Resolve one request at a time while the Composers view is mounted and visible. */
export async function enrichClassicalComposerLinks(
  call: CallFn,
  snapshot: ClassicalLibrarySnapshot,
  signal: AbortSignal,
  update: (snapshot: ClassicalLibrarySnapshot) => void,
) {
  let results = composerLookupCache.get(call);
  if (!results) {
    results = new Map();
    composerLookupCache.set(call, results);
  }
  const resolved = new Set(snapshot.entries.filter(entry => entry.verifiedComposerId).map(entry => entry.track.id));
  let current = snapshot;
  for (const grouped of composerLookups(snapshot).values()) {
    if (signal.aborted || cache?.snapshot !== current) return;
    const lookups = [...grouped.values()].sort((a, b) => a.command.localeCompare(b.command));
    for (const { key, command, args, entries } of lookups) {
      const unresolved = entries.filter(entry => !resolved.has(entry.track.id));
      if (!unresolved.length) continue;
      let result = results.get(key);
      if (!result || result.expiresAt <= Date.now()) {
        if (!await waitForComposerLookup(signal)) return;
        // The work resolver backs off both misses and failures natively. A
        // null work result may be a timeout, so do not extend that backoff here.
        const response = await call(command, args).catch(() => null);
        const ttl = response == null ? 30_000 : 3_600_000;
        result = { response, expiresAt: Date.now() + ttl };
        results.set(key, result);
        if (results.size > 512) results.delete(results.keys().next().value!);
        if (signal.aborted || cache?.snapshot !== current) return;
      }
      const verified = new Map<string, string>();
      const response = result.response;
      for (const { track, placement } of unresolved) {
        const id = command === "get_musicbrainz_recording_credits" ? composerIdFromExactRecording(placement, response)
          : typeof response === "string" && MBID.test(response) ? response.toLowerCase() : null;
        if (id) verified.set(track.id, id);
      }
      if (!verified.size) continue;
      for (const id of verified.keys()) resolved.add(id);
      const nextEntries = current.entries.map(entry => verified.has(entry.track.id)
        ? { ...entry, verifiedComposerId: verified.get(entry.track.id) } : entry);
      current = { ...current, entries: nextEntries, index: buildClassicalIndex(nextEntries) };
      cache = { call, snapshot: current };
      update(current);
    }
  }
}
