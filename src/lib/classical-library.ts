import type { Track } from "./types";
import { displayAlbum } from "./track-display";
import {
  catalogueSortKey, classicalText, classicalWorkPlacement, composerIdentity, foldClassicalText as fold, labelFromKey,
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

export interface ClassicalEntry { track: Track; placement: WorkPlacement }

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

function composerIds(track: Track, placement: WorkPlacement, key: string) {
  const provenance = record(track.provenance);
  let musicbrainz: string | null = null, spotify: string | null = null;
  if (placement.source === "catalog") {
    const composers = Array.isArray(record(provenance.classicalWork).composers) ? record(provenance.classicalWork).composers as unknown[] : [];
    for (const raw of composers.slice(0, 16)) {
      const composer = record(raw), id = classicalText(composer.id);
      if (MBID.test(id) && composerIdentity(classicalText(composer.name))?.key === key) { musicbrainz = id.toLowerCase(); break; }
    }
  }
  const artists = record(provenance.catalog).artists;
  if (Array.isArray(artists)) {
    for (const raw of artists.slice(0, 32)) {
      const artist = record(raw), id = classicalText(artist.id);
      if (artist.provider === "spotify" && SPOTIFY_ID.test(id) && composerIdentity(classicalText(artist.name))?.key === key) { spotify = id; break; }
      if (!musicbrainz && artist.provider === "musicbrainz" && MBID.test(id) && composerIdentity(classicalText(artist.name))?.key === key) musicbrainz = id.toLowerCase();
    }
  }
  return { musicbrainz, spotify };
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

/** Union-find over composer keys, joined when one MusicBrainz composer ID is credited under two spellings. */
class ComposerUnion {
  private parent = new Map<string, string>();
  find(key: string): string {
    let root = key;
    while (this.parent.has(root) && this.parent.get(root) !== root) root = this.parent.get(root)!;
    this.parent.set(key, root);
    return root;
  }
  join(a: string, b: string) {
    const left = this.find(a), right = this.find(b);
    if (left !== right) this.parent.set(right < left ? left : right, right < left ? right : left);
  }
}

export function buildClassicalIndex(entries: readonly ClassicalEntry[]): ClassicalLibraryIndex {
  const union = new ComposerUnion();
  const byMbid = new Map<string, string>();
  const names = new Map<string, Map<string, number>>();
  const credited = new Map<string, Set<string>>();
  const ids = new Map<string, { musicbrainz: string | null; spotify: string | null }>();
  const rows: { entry: ClassicalEntry; composerKey: string }[] = [];
  for (const entry of entries) {
    const identity = placementComposer(entry.placement);
    const key = identity?.key ?? "";
    rows.push({ entry, composerKey: key });
    if (!key) continue;
    union.find(key);
    const spellings = names.get(key) ?? new Map<string, number>();
    spellings.set(identity!.name, (spellings.get(identity!.name) ?? 0) + 1);
    names.set(key, spellings);
    const credits = credited.get(key) ?? new Set<string>();
    for (const name of entry.placement.composers) credits.add(name);
    credited.set(key, credits);
    const found = composerIds(entry.track, entry.placement, key);
    const known = ids.get(key) ?? { musicbrainz: null, spotify: null };
    known.musicbrainz ??= found.musicbrainz;
    known.spotify ??= found.spotify;
    ids.set(key, known);
    if (found.musicbrainz) {
      const other = byMbid.get(found.musicbrainz);
      if (other) union.join(other, key);
      else byMbid.set(found.musicbrainz, key);
    }
  }

  // Works: one per composer and catalogue number (or exact folded title when none).
  const workEntries = new Map<string, { composerKey: string; entries: ClassicalEntry[] }>();
  for (const { entry, composerKey } of rows) {
    const root = composerKey ? union.find(composerKey) : "";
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
      .sort((a, b) => (a.part ?? Number.MAX_SAFE_INTEGER) - (b.part ?? Number.MAX_SAFE_INTEGER) || a.title.localeCompare(b.title));
    const recordings = buildRecordings(group.entries, movements.length === 0);
    works.set(key, {
      key, title, composerKey: group.composerKey,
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
      const members = [...names.keys()].filter(key => union.find(key) === work.composerKey);
      const spellings = new Map<string, number>();
      for (const member of members) for (const [name, count] of names.get(member) ?? []) spellings.set(name, (spellings.get(name) ?? 0) + count);
      const name = mostCommon(spellings);
      const aliases = [...new Set(members.flatMap(member => [...credited.get(member) ?? []]))].filter(alias => alias !== name).sort();
      const memberIds = members.map(member => ids.get(member));
      composer = {
        key: work.composerKey, name, aliases,
        musicbrainzId: memberIds.find(id => id?.musicbrainz)?.musicbrainz ?? null,
        spotifyId: memberIds.find(id => id?.spotify)?.spotify ?? null,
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
    composers: [...composers.values()].sort((a, b) => Number(!a.key) - Number(!b.key) || a.name.localeCompare(b.name)),
    works,
  };
}

export function compareWorksByCatalogue(a: LibraryWork, b: LibraryWork): number {
  const [aOrder, aNumber, aValue] = catalogueSortKey(a.catalogueKey), [bOrder, bNumber, bValue] = catalogueSortKey(b.catalogueKey);
  return aOrder - bOrder || aNumber - bNumber || aValue.localeCompare(bValue) || a.title.localeCompare(b.title) || a.key.localeCompare(b.key);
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

/** Drop the cached index; the next load reads the library again. */
export function invalidateClassicalLibrary() {
  cacheGeneration++;
  cache = null;
  pending = null;
}

if (typeof window !== "undefined") {
  window.addEventListener("library-changed", invalidateClassicalLibrary);
  window.addEventListener("library-entities-refreshed", invalidateClassicalLibrary);
}

export function cachedClassicalLibrary(call: CallFn): ClassicalLibrarySnapshot | null {
  return cache?.call === call ? cache.snapshot : null;
}

async function readClassicalLibrary(call: CallFn, isCurrent: () => boolean): Promise<ClassicalLibrarySnapshot> {
  const tracks: Track[] = [];
  const seen = new Set<string>();
  let total: number | null = null;
  for (let offset = 0; offset < CLASSICAL_MAX_TRACKS && (total === null || offset < total); offset += PAGE_SIZE) {
    const page = await call<{ tracks: Track[]; total: number }>("list_tracks_page", { view: "works", limit: PAGE_SIZE, offset });
    if (!isCurrent()) throw new Error("The library changed while loading composers. Try again.");
    if (!Array.isArray(page.tracks) || !Number.isSafeInteger(page.total) || page.total < 0
        || (total !== null && page.total !== total)
        || page.tracks.length !== Math.min(PAGE_SIZE, Math.max(0, page.total - offset))) {
      throw new Error("The library changed while loading composers. Try again.");
    }
    for (const track of page.tracks) {
      if (seen.has(track.id)) throw new Error("The library changed while loading composers. Try again.");
      seen.add(track.id);
      tracks.push(track);
    }
    total = page.total;
  }
  const entries = classicalEntries(tracks);
  return { entries, index: buildClassicalIndex(entries), truncated: (total ?? 0) > CLASSICAL_MAX_TRACKS, candidateCount: total ?? 0 };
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
