import { compareTrackText } from "./track-sort";
import type { Track } from "./types";

type Metadata = Record<string, unknown>;

export interface WorkPlacement {
  key: string;
  title: string;
  composers: string[];
  movement: string;
  part: number | null;
  partTotal: number | null;
  partId: string | null;
  performanceKey: string | null;
  performanceLabel: string;
  releaseKey: string;
  /** Performer names for grouping performances (composer credits excluded). */
  performers: string[];
  /** Normalised catalogue key ("bwv 1007") when known. */
  catalogue: string | null;
  source: "catalog" | "fileTags" | "title";
}

export interface WorkProgramme {
  key: string;
  title: string;
  composers: string[];
  performanceLabel: string;
  tracks: Track[];
  startIndex: number;
  complete: boolean;
  source: WorkPlacement["source"];
}

export interface ClassicalWork {
  key: string;
  title: string;
  composers: string[];
  tracks: Track[];
  source: WorkPlacement["source"];
  /** Groups spellings of one composer ("bach" for J.S. Bach / Johann Sebastian Bach). */
  composerKey: string;
  /** Display catalogue number, e.g. "BWV 1007". */
  catalogue: string | null;
}

export interface WorkPerformance {
  key: string;
  performers: string[];
  album: string;
  tracks: Track[];
  movementCount: number;
  movementTotal: number | null;
}

export interface ComposerWorks {
  key: string;
  name: string;
  works: ClassicalWork[];
}

export type ClassicalTrackListRow =
  | { kind: "track"; key: string; trackIndex: number }
  | { kind: "work"; key: string; programme: WorkProgramme };

function record(value: unknown): Metadata {
  return value && typeof value === "object" && !Array.isArray(value) ? value as Metadata : {};
}

function text(value: unknown): string {
  if (typeof value !== "string" || value.length > 512 || /[\u0000-\u001f\u007f]/.test(value)) return "";
  return value.trim();
}

function mbid(value: unknown): string {
  const id = text(value);
  return /^[\da-f]{8}(?:-[\da-f]{4}){3}-[\da-f]{12}$/i.test(id) ? id.toLowerCase() : "";
}

function ordinal(value: unknown): number | null {
  return typeof value === "number" && Number.isInteger(value) && value >= 1 && value <= 512 ? value : null;
}

function fold(value: string): string {
  return value.normalize("NFKD").replace(/\p{M}/gu, "").toLowerCase().replace(/[^\p{L}\p{N}]+/gu, " ").trim();
}

function uniqueNames(values: unknown[]): string[] {
  return [...new Set(values.map(text).filter(Boolean))];
}

// ---------------------------------------------------------------------------
// Catalogue numbers (BWV, K./KV, RV, HWV, D., Hob., BuxWV, MWV, TWV, SWV, Op.)
// ---------------------------------------------------------------------------

interface CatalogueComposer { id: string; name: string; surnames: string[]; given: string[] }

const CATALOGUE_COMPOSERS: Record<string, CatalogueComposer> = {
  bwv: { id: "bach", name: "Johann Sebastian Bach", surnames: ["bach"], given: ["johann", "sebastian"] },
  k: { id: "mozart", name: "Wolfgang Amadeus Mozart", surnames: ["mozart"], given: ["wolfgang", "amadeus", "amade"] },
  rv: { id: "vivaldi", name: "Antonio Vivaldi", surnames: ["vivaldi"], given: ["antonio", "lucio"] },
  hwv: { id: "handel", name: "George Frideric Handel", surnames: ["handel", "haendel", "hendel"], given: ["george", "georg", "frideric", "friedrich", "frederic", "frederick"] },
  d: { id: "schubert", name: "Franz Schubert", surnames: ["schubert"], given: ["franz", "peter"] },
  hob: { id: "haydn", name: "Joseph Haydn", surnames: ["haydn"], given: ["joseph", "franz"] },
  buxwv: { id: "buxtehude", name: "Dieterich Buxtehude", surnames: ["buxtehude"], given: ["dieterich", "dietrich"] },
  mwv: { id: "mendelssohn", name: "Felix Mendelssohn", surnames: ["mendelssohn bartholdy", "mendelssohn"], given: ["felix", "jakob", "ludwig"] },
  twv: { id: "telemann", name: "Georg Philipp Telemann", surnames: ["telemann"], given: ["georg", "philipp"] },
  swv: { id: "schutz", name: "Heinrich Schütz", surnames: ["schutz", "schuetz"], given: ["heinrich"] },
  l: { id: "debussy", name: "Claude Debussy", surnames: ["debussy"], given: ["claude", "achille"] },
};

/** Credited first (Spotify's classical billing), these name the composer. Conductor-composers are omitted. */
const KNOWN_COMPOSERS = [
  "Johann Sebastian Bach", "Wolfgang Amadeus Mozart", "Ludwig van Beethoven", "Frédéric Chopin", "Fryderyk Chopin",
  "Claude Debussy", "Igor Stravinsky", "Gustav Holst", "Felix Mendelssohn", "Antonio Vivaldi", "Pyotr Ilyich Tchaikovsky",
  "Peter Tchaikovsky", "Johannes Brahms", "Franz Schubert", "Robert Schumann", "Clara Schumann", "Joseph Haydn",
  "George Frideric Handel", "Georg Friedrich Händel", "Franz Liszt", "Maurice Ravel", "Sergei Rachmaninoff", "Sergei Rachmaninov",
  "Sergei Prokofiev", "Dmitri Shostakovich", "Gustav Mahler", "Anton Bruckner", "Antonín Dvořák", "Edvard Grieg", "Jean Sibelius",
  "Edward Elgar", "Giuseppe Verdi", "Giacomo Puccini", "Gioachino Rossini", "Richard Wagner", "Richard Strauss", "Erik Satie",
  "Gabriel Fauré", "Camille Saint-Saëns", "Hector Berlioz", "Georges Bizet", "Modest Mussorgsky", "Nikolai Rimsky-Korsakov",
  "Béla Bartók", "Henry Purcell", "Claudio Monteverdi", "Georg Philipp Telemann", "Johann Pachelbel", "Tomaso Albinoni",
  "Arcangelo Corelli", "Domenico Scarlatti", "Niccolò Paganini", "Ralph Vaughan Williams", "Samuel Barber", "Aaron Copland",
  "Dieterich Buxtehude", "Jean-Philippe Rameau", "François Couperin", "Christoph Willibald Gluck", "Carl Maria von Weber",
  "Gaetano Donizetti", "Vincenzo Bellini", "César Franck", "Jules Massenet", "Leoš Janáček", "Bedřich Smetana",
  "Alexander Borodin", "Alexander Scriabin", "Arnold Schoenberg", "Alban Berg", "Anton Webern", "Olivier Messiaen",
  "Francis Poulenc", "Manuel de Falla", "Isaac Albéniz", "Enrique Granados", "Heinrich Schütz",
];

/** "Bach", "J.S. Bach", "L. van Beethoven" name the credit: the surname plus credit words or initials. */
function creditNameMatches(credit: string, segment: string): boolean {
  const words = fold(credit).split(" ").filter(Boolean), tokens = fold(segment).split(" ").filter(Boolean);
  const surname = words[words.length - 1];
  return Boolean(surname) && tokens.length > 0 && tokens.length <= 6 && words.length <= 8 && tokens.includes(surname!)
    && tokens.every(token => words.includes(token) || (token.length <= 3 && [...token].every(c => words.some(word => word.startsWith(c)))));
}

function knownComposer(credit: string): string | null {
  return KNOWN_COMPOSERS.find(known => creditNameMatches(known, credit)) ?? null;
}

/** Spellings of one composer in KNOWN_COMPOSERS, keyed by their folded name. */
const COMPOSER_ALIASES: Record<string, string> = {
  "fryderyk chopin": "frederic chopin",
  "peter tchaikovsky": "pyotr ilyich tchaikovsky",
  "sergei rachmaninov": "sergei rachmaninoff",
};

export interface ComposerIdentity {
  /** Stable grouping key: a catalogue composer id ("bach") or a folded full name. */
  key: string;
  /** Display name: the full catalogue or known spelling when recognised. */
  name: string;
}

/**
 * One identity for the spellings of a composer credit: "J.S. Bach", "Bach",
 * "Bach, Johann Sebastian" and "Johann Sebastian Bach" share the key "bach".
 */
export function composerIdentity(raw: string): ComposerIdentity | null {
  const name = text(raw);
  if (!name) return null;
  for (const composer of Object.values(CATALOGUE_COMPOSERS)) {
    if (composerCreditMatches(composer, name)) return { key: composer.id, name: composer.name };
  }
  const known = knownComposer(name);
  if (known) {
    const key = COMPOSER_ALIASES[fold(known)] ?? fold(known);
    return { key, name: KNOWN_COMPOSERS.find(entry => fold(entry) === key) ?? known };
  }
  // "Surname, Given names" is the sort-name form of "Given names Surname".
  const inverted = /^([^,]+),\s*([^,]+)$/.exec(name);
  const display = inverted ? `${inverted[2]!.trim()} ${inverted[1]!.trim()}` : name;
  const key = fold(display);
  return key ? { key, name: display } : null;
}

const CATALOGUE_LABELS: Record<string, string> = {
  bwv: "BWV", k: "K.", rv: "RV", hwv: "HWV", d: "D.", hob: "Hob.", buxwv: "BuxWV", mwv: "MWV", twv: "TWV", swv: "SWV", l: "L.",
  op: "Op.", woo: "WoO",
};
const CATALOGUE_ORDER = ["bwv", "buxwv", "hwv", "rv", "twv", "swv", "hob", "k", "d", "mwv", "l", "op", "woo"];

const CATALOGUE_PATTERN = new RegExp(String.raw`(^|[^\p{L}\p{N}])(?:(hob)\.? *([ivxl]+[a-z]?) *[:/.]? *(\d{1,3}[a-z]?)|(mwv) *([a-z]) *(\d{1,3})|(buxwv|bwv +anh|bwv|hwv|twv|swv|woo|rv|k\. ?v|kv|k|d|l\.|opus|op)\.? *(\d{1,4}[a-z]?)(?: *\/ *(\d{1,3}))?(?:[-–](\d{1,4}))?)(?![\p{L}\p{N}])`, "giu");

export interface CatalogueNumber {
  prefix: string;
  number: string;
  sub: string | null;
  index: number;
  end: number;
  composer: CatalogueComposer | null;
}

function canonicalPrefix(raw: string): string | null {
  const compact = raw.toLowerCase().replace(/[^a-z]/g, "");
  if (compact === "kv") return "k";
  if (compact === "opus") return "op";
  if (compact === "bwvanh") return "bwv";
  return compact in CATALOGUE_LABELS ? compact : null;
}

export function catalogueNumbers(title: string): CatalogueNumber[] {
  if (title.length > 1024 || /[\u0000-\u001f\u007f]/.test(title)) return [];
  const numbers: CatalogueNumber[] = [];
  for (const match of title.matchAll(CATALOGUE_PATTERN)) {
    // The first group is the character before the number: a lookbehind would stop the whole app loading
    // on iOS older than 16.4.
    const index = (match.index ?? 0) + match[1]!.length, end = (match.index ?? 0) + match[0].length;
    const part = match.slice(1);
    let prefix: string | null, number: string, sub: string | null = null;
    if (part[1]) {
      prefix = "hob"; number = `${part[2]!.toLowerCase()} ${part[3]!.toLowerCase()}`;
    } else if (part[4]) {
      prefix = "mwv"; number = `${part[5]!.toLowerCase()}${part[6]}`;
    } else {
      prefix = canonicalPrefix(part[7] ?? "");
      if (!prefix) continue;
      // "in D 960" names a key, not a Deutsch number.
      if (prefix === "d" && /(?:^|\s)in\s*$/i.test(title.slice(0, index))) continue;
      number = (/anh/i.test(part[7] ?? "") ? "anh " : "") + part[8]!.toLowerCase() + (part[10] ? `-${part[10]}` : "");
      sub = part[9] ?? null;
    }
    numbers.push({ prefix, number, sub, index, end, composer: CATALOGUE_COMPOSERS[prefix] ?? null });
  }
  return numbers;
}

function impliedComposer(numbers: CatalogueNumber[]): CatalogueComposer | null {
  let found: CatalogueComposer | null = null;
  for (const number of numbers) {
    if (!number.composer) continue;
    if (found && found.id !== number.composer.id) return null;
    found = number.composer;
  }
  return found;
}

function composerCreditMatches(composer: CatalogueComposer, credit: string): boolean {
  const tokens = fold(credit).split(" ").filter(Boolean);
  if (!tokens.length || tokens.length > 8) return false;
  const given = (token: string) => composer.given.includes(token)
    || (token.length <= composer.given.length && [...token].every(c => composer.given.some(name => name.startsWith(c))));
  return composer.surnames.some(surname => {
    const parts = surname.split(" ");
    let rest: string[] | null = null;
    if (tokens.slice(-parts.length).join(" ") === surname) rest = tokens.slice(0, tokens.length - parts.length);
    else if (tokens.slice(0, parts.length).join(" ") === surname) rest = tokens.slice(parts.length);
    return rest !== null && rest.every(given);
  });
}

function catalogueLabel(number: CatalogueNumber): string {
  const label = CATALOGUE_LABELS[number.prefix] ?? number.prefix.toUpperCase();
  const value = number.prefix === "hob" ? number.number.replace(" ", ":").toUpperCase()
    : number.prefix === "mwv" ? number.number.toUpperCase() : number.number;
  return `${label} ${value}`;
}

/** Display label for a normalised catalogue key: "bwv 1007" → "BWV 1007". */
export function labelFromKey(key: string): string {
  const [prefix = "", ...rest] = key.split(" ");
  return catalogueLabel({ prefix, number: rest.join(" "), sub: null, index: 0, end: 0, composer: null });
}

export function romanValue(value: string): number | null {
  const romans = ["i", "ii", "iii", "iv", "v", "vi", "vii", "viii", "ix", "x", "xi", "xii", "xiii", "xiv", "xv", "xvi", "xvii", "xviii", "xix", "xx"];
  const index = romans.indexOf(value.toLowerCase());
  return index >= 0 ? index + 1 : null;
}

/** Sort catalogue keys by catalogue family, then numerically. */
export function catalogueSortKey(key: string | null): [number, number, string] {
  if (!key) return [CATALOGUE_ORDER.length, 0, ""];
  const [prefix = "", ...rest] = key.split(" ");
  const value = rest.join(" ");
  const order = CATALOGUE_ORDER.indexOf(prefix);
  let numeric = Number.parseInt(value.replace(/^[a-z]+\s*/i, ""), 10);
  if (prefix === "hob") numeric = (romanValue(rest[0] ?? "") ?? 0) * 1000 + (Number.parseInt(rest[1] ?? "", 10) || 0);
  return [order >= 0 ? order : CATALOGUE_ORDER.length, Number.isFinite(numeric) ? numeric : 0, value];
}

const VERSION_WORDS = /\b(?:live|remaster|version|mix|edit|arr|mono|stereo|demo|take|instrumental|excerpt|bonus|transcr|orchestrat|recorded|rehearsal|reprise|synth)/i;
const NICKNAME = /^\s*(\([^()]{1,80}\)|"[^"]{1,80}"|“[^”]{1,80}”|'.{1,80}?'(?=\s*(?:[:\-–—,(]|$))|‘.{1,80}?’)/u;

export interface TitleWork {
  composer: CatalogueComposer | null;
  /** Composer named by a "Bach: …" prefix, when present. */
  prefixComposer: string;
  catalogue: string;
  catalogueLabel: string;
  title: string;
  movement: string;
  part: number | null;
}

/** Recognise "Work, CAT n: I. Movement" style titles. Titles without a catalogue number are not recognised. */
export function parseTitleWork(raw: string, composers: string[] = []): TitleWork | null {
  const title = text(raw);
  if (!title) return null;
  let numbers = catalogueNumbers(title);
  if (!numbers.length) return null;
  const composer = impliedComposer(numbers);
  if (!composer && numbers.some(number => number.composer)) return null;
  // Strip a leading composer segment ("J.S. Bach: ", "Bach - ").
  let body = title, prefixComposer = "";
  const separator = /\s*(?::|\s[-–—|]\s)\s*/.exec(title);
  if (separator && separator.index > 0) {
    const segment = title.slice(0, separator.index).trim();
    if ((composer && composerCreditMatches(composer, segment))
        || (!composer && (composers.some(name => creditNameMatches(name, segment)) || knownComposer(segment)))) {
      prefixComposer = segment;
      body = title.slice(separator.index + separator[0].length);
      numbers = catalogueNumbers(body);
    }
  }
  const first = numbers[0];
  if (!first) return null;
  let workTitle = body.slice(0, first.end).trim();
  let rest = body.slice(first.end);
  const nickname = NICKNAME.exec(rest);
  if (nickname && !/\d/.test(nickname[1]!) && !VERSION_WORDS.test(nickname[1]!)) {
    workTitle = `${workTitle} ${nickname[1]}`;
    rest = rest.slice(nickname[0].length);
  }
  rest = rest.replace(/^\s*(?::|[-–—]|,)?\s*/, "").trim();
  let part: number | null = null;
  const numeral = /^(?:\[(\d{1,2})\]|(?:No\.?|Nr\.?|N°)\s*(\d{1,2})(?![\p{L}\p{N}])[.,:]?|(\d{1,2})\.|([ivx]{1,5})\.)\s*/iu.exec(rest);
  if (numeral) {
    const value = numeral[1] ?? numeral[2] ?? numeral[3];
    part = value ? Number(value) : romanValue(numeral[4] ?? "");
    if (part !== null && (part < 1 || part > 99)) part = null;
    if (part !== null) rest = rest.slice(numeral[0].length).trim();
  }
  let movement = rest;
  if (!movement && first.sub) {
    // "The Well-Tempered Clavier, Book 1: Prelude No. 1 in C Major, BWV 846/1"
    const head = body.slice(0, first.index).replace(/[\s,;:]+$/, "");
    const colon = head.lastIndexOf(": ");
    movement = colon >= 0 ? head.slice(colon + 2) : head;
    workTitle = `${colon >= 0 ? head.slice(0, colon) : head}, ${catalogueLabel(first)}`;
    part = Number(first.sub);
  }
  workTitle = workTitle.replace(/[\s,;:]+$/, "");
  if (!workTitle) return null;
  return {
    composer, prefixComposer,
    catalogue: `${first.prefix} ${first.number}`,
    catalogueLabel: catalogueLabel(first),
    title: workTitle,
    movement,
    part: part && Number.isInteger(part) ? part : null,
  };
}

function splitCredits(value: string): string[] {
  return text(value).split(/\s*(?:;|,|\s\/\s|\s•\s|\s&\s)\s*/).map(name => name.trim()).filter(Boolean);
}

function explicitComposers(metadata: Metadata): string[] {
  const credits = [metadata.artistCredits, metadata.composerCredits].flatMap(value => Array.isArray(value) ? value.slice(0, 32) : []);
  return uniqueNames([
    ...(Array.isArray(metadata.composers) ? metadata.composers.slice(0, 16) : []),
    ...credits.map(record).filter(credit => text(credit.role).toLowerCase() === "composer").map(credit => credit.name),
  ]);
}

function performerCredits(track: Track, metadata: Metadata): string[] {
  const credits = Array.isArray(metadata.artistCredits) ? metadata.artistCredits.slice(0, 32).map(record) : [];
  const performers = credits.filter(credit => text(credit.role).toLowerCase() !== "composer").map(credit => text(credit.name)).filter(Boolean);
  return performers.length ? performers : splitCredits(track.artist);
}

function titlePlacement(track: Track, metadata: Metadata): WorkPlacement | null {
  const composers = explicitComposers(metadata);
  const work = parseTitleWork(track.title, composers);
  if (!work) return null;
  const credits = performerCredits(track, metadata);
  const albumArtists = splitCredits(text(track.albumArtist));
  let composer: string, composerKey: string;
  if (work.composer) {
    const implied = work.composer;
    // A credit spelling wins; a bare "Bach: " title prefix shows the catalogue's full name.
    composer = [...composers, ...credits, ...albumArtists].find(name => name && composerCreditMatches(implied, name))
      ?? implied.name;
    composerKey = implied.id;
  } else if (composers.length === 1) {
    composer = composers[0]!;
    composerKey = fold(knownComposer(composer) ?? composer);
  } else if (credits.length > 1 && knownComposer(credits[0]!)) {
    // Spotify bills the composer first: "Frédéric Chopin, Arthur Rubinstein".
    composer = credits[0]!;
    composerKey = fold(knownComposer(composer)!);
  } else if (work.prefixComposer && knownComposer(work.prefixComposer)) {
    composer = knownComposer(work.prefixComposer)!;
    composerKey = fold(composer);
  } else return null; // "Op." alone names no composer; never guess.
  const isComposer = (name: string) => work.composer ? composerCreditMatches(work.composer, name)
    : creditNameMatches(composer, name) || composers.some(other => fold(other) === fold(name));
  let performers = credits.filter(name => !isComposer(name));
  if (!performers.length) performers = albumArtists.filter(name => !isComposer(name));
  const album = text(track.album);
  return {
    key: `title:${composerKey}|${work.catalogue}`,
    title: work.title,
    composers: [composer],
    movement: work.movement,
    part: work.part,
    partTotal: null,
    partId: null,
    performanceKey: null,
    performanceLabel: performers.join(" · ") || track.artist,
    releaseKey: album ? JSON.stringify(["title", fold(album), fold(text(track.albumArtist))]) : "",
    performers,
    catalogue: work.catalogue,
    source: "title",
  };
}

function catalogPlacement(track: Track, metadata: Metadata): WorkPlacement | null {
  const catalog = record(metadata.catalog);
  const recordingId = mbid(metadata.recordingId) || mbid(catalog.recordingId);
  const releaseId = mbid(metadata.releaseId);
  const releaseUrl = `https://musicbrainz.org/release/${releaseId}`;
  const recordingSource = track.provider === "musicbrainz" && track.sourceUrl === `https://musicbrainz.org/recording/${recordingId}`
    && track.id === `musicbrainz:${recordingId}` && track.providerId === recordingId;
  const releaseSource = track.provider === "catalog" && metadata.sourceKind === "catalog" && metadata.catalogProvider === "musicbrainz"
    && releaseId && track.sourceUrl === releaseUrl && track.id === `catalog:${track.providerId}`
    && track.providerId.startsWith(`musicbrainz:${releaseId}:`) && track.providerId.endsWith(`:${recordingId}`);
  const work = record(metadata.classicalWork);
  const partId = mbid(work.id);
  const parentId = mbid(work.parentId);
  const title = text(work.title);
  if (!recordingId || (!recordingSource && !releaseSource) || work.classical !== true || !partId || !title) return null;
  // An old payload may show the parent's title without its ID. Exclude it
  // from the work index until the catalog supplies an unambiguous identifier.
  if (text(work.movement) && !parentId) return null;

  const roles = Array.isArray(metadata.recordingRelations) ? metadata.recordingRelations.slice(0, 64) : [];
  const performers = new Map<string, string>();
  for (const raw of roles) {
    const relation = record(raw), artist = record(relation.artist);
    const id = mbid(artist.id), name = text(artist.name);
    const role = relation.type === "performing orchestra" ? "orchestra" : text(relation.type);
    if (id && name && ["orchestra", "conductor", "performer", "instrument", "vocal"].includes(role)) {
      performers.set(`${role}:${id}`, name);
    }
  }
  const event = mbid(work.performanceEventId);
  const place = mbid(work.performancePlaceId);
  const date = text(work.performanceDate);
  const performanceIdentity = event ? `event:${event}` : place && /^\d{4}-\d{2}-\d{2}$/.test(date) ? `place:${place}:${date}` : "";
  // An event or a recorded date and place binds the programme. Matching
  // performers by name, or even matching artist IDs alone, is insufficient.
  const performanceKey = releaseSource && performanceIdentity && performers.size
    ? JSON.stringify([performanceIdentity, [...performers.keys()].sort()]) : null;
  return {
    key: `musicbrainz:${parentId || partId}`,
    title,
    composers: uniqueNames(Array.isArray(work.composers) ? work.composers.slice(0, 16).map(value => record(value).name) : []),
    movement: text(work.movement),
    part: parentId ? ordinal(work.partNumber) : null,
    partTotal: parentId ? ordinal(work.partTotal) : null,
    partId: parentId ? partId : null,
    performanceKey,
    performanceLabel: uniqueNames([...performers.values()]).join(" · ") || track.artist,
    releaseKey: releaseSource ? releaseUrl : "",
    performers: uniqueNames([...performers.values()]).length ? uniqueNames([...performers.values()]) : splitCredits(track.artist),
    catalogue: titleCatalogue(title),
    source: "catalog",
  };
}

function titleCatalogue(title: string): string | null {
  const first = catalogueNumbers(title)[0];
  return first ? `${first.prefix} ${first.number}` : null;
}

function taggedPlacement(track: Track, metadata: Metadata): WorkPlacement | null {
  if (track.provider !== "local" || !track.localPath || metadata.source !== "local file tags") return null;
  const tags = record(metadata.embeddedClassical);
  const title = text(tags.work), movement = text(tags.movement);
  if (tags.version !== 1 || !title) return null;
  const album = text(track.album);
  // MusicBrainz Work Id tags frequently identify the movement. Keep that
  // identifier descriptive and scope titles to their real album/file folder.
  const localReleaseId = mbid(record(metadata.embeddedIdentifiers).musicbrainzReleaseId);
  const folder = track.localPath.replace(/\\/g, "/").replace(/\/[^/]*$/, "");
  const releaseKey = album ? JSON.stringify([localReleaseId || folder, album, text(track.albumArtist)]) : "";
  const composers = uniqueNames(Array.isArray(tags.composers) ? tags.composers.slice(0, 16) : []);
  const part = ordinal(tags.movementNumber), partTotal = ordinal(tags.movementTotal);
  const performer = text(track.artist);
  return {
    key: JSON.stringify(["fileTags", releaseKey || track.id, fold(title), composers.map(fold)]),
    title,
    composers,
    movement,
    part,
    partTotal,
    partId: null,
    performanceKey: releaseKey && part && partTotal && performer && movement ? performer : null,
    performanceLabel: performer,
    releaseKey,
    performers: performer ? [performer] : [],
    catalogue: titleCatalogue(title),
    source: "fileTags",
  };
}

export function classicalWorkPlacement(track: Track): WorkPlacement | null {
  if (track.playbackRange) return null;
  const metadata = record(track.provenance);
  const manual = record(metadata.manualFields);
  if (manual.title === true || manual.artist === true || manual.album === true) return null;
  return catalogPlacement(track, metadata) ?? taggedPlacement(track, metadata) ?? titlePlacement(track, metadata);
}

/** Group only consecutive album occurrences with a common work and evidenced performance. */
export function classicalAlbumProgrammes(tracks: Track[]): WorkProgramme[] {
  const programmes: WorkProgramme[] = [];
  let current: { placement: WorkPlacement; tracks: Track[]; startIndex: number; last: number; first: number; parts: Set<string> } | null = null;

  function finish() {
    if (!current) return;
    const { placement, tracks, startIndex, first, last } = current;
    const complete = first === 1 && last === placement.partTotal;
    if (tracks.length > 1 && (placement.source === "catalog" || complete)) {
      programmes.push({
        key: JSON.stringify([placement.key, placement.releaseKey, placement.performanceKey, startIndex]),
        title: placement.title, composers: placement.composers, performanceLabel: placement.performanceLabel,
        tracks, startIndex, complete, source: placement.source,
      });
    }
    current = null;
  }

  tracks.forEach((track, index) => {
    const placement = classicalWorkPlacement(track);
    const part = placement?.part;
    if (!placement?.performanceKey || !placement.releaseKey || !part || (placement.partTotal && part > placement.partTotal)) {
      finish();
      return;
    }
    if (current && (placement.key !== current.placement.key
        || placement.releaseKey !== current.placement.releaseKey
        || placement.performanceKey !== current.placement.performanceKey
        || placement.partTotal !== current.placement.partTotal
        || part !== current.last + 1
        || Boolean(placement.partId && current.parts.has(placement.partId)))) finish();
    if (!current) current = { placement, tracks: [], startIndex: index, first: part, last: part, parts: new Set() };
    current.tracks.push(track);
    current.last = part;
    if (placement.partId) current.parts.add(placement.partId);
  });
  finish();
  return programmes;
}

export function classicalTrackListRows(tracks: Track[], keys?: string[]): ClassicalTrackListRow[] | undefined {
  const programmes = classicalAlbumProgrammes(tracks);
  if (!programmes.length) return undefined;
  const groups = new Map(programmes.map(programme => [programme.startIndex, programme]));
  return tracks.flatMap((track, trackIndex): ClassicalTrackListRow[] => {
    const row = { kind: "track" as const, key: keys?.[trackIndex] ?? `${track.id}:${trackIndex}`, trackIndex };
    const programme = groups.get(trackIndex);
    return programme ? [{ kind: "work", key: `work:${programme.key}`, programme }, row] : [row];
  });
}

/** Restore provider album order even when library tracks were saved out of order. */
export function classicalWorkTracksInAlbumOrder(tracks: Track[]): Track[] {
  return tracks.map((track, index) => {
    const metadata = record(track.provenance);
    const placement = classicalWorkPlacement(track);
    return {
      track, index, releaseKey: placement?.releaseKey ?? "",
      disc: ordinal(metadata.mediumPosition) ?? ordinal(track.discNumber) ?? 1,
      position: ordinal(metadata.trackPositionOrdinal) ?? ordinal(track.trackNumber) ?? index + 1,
    };
  }).sort((a, b) => a.releaseKey.localeCompare(b.releaseKey) || a.disc - b.disc || a.position - b.position || a.index - b.index)
    .map(row => row.track);
}

export function findClassicalWorks(tracks: Track[], query = ""): ClassicalWork[] {
  const entries = new Map<string, ClassicalWork>();
  const catalogueKeys = new Map<string, string | null>();
  for (const track of tracks) {
    const placement = classicalWorkPlacement(track);
    if (!placement) continue;
    const existing = entries.get(placement.key);
    if (existing) {
      existing.tracks.push(track);
      existing.composers = uniqueNames([...existing.composers, ...placement.composers]);
    } else {
      entries.set(placement.key, {
        key: placement.key, title: placement.title, composers: placement.composers, tracks: [track], source: placement.source,
        composerKey: composerKeyFor(placement),
        catalogue: placement.catalogue ? labelFromKey(placement.catalogue) : null,
      });
      catalogueKeys.set(placement.key, placement.catalogue);
    }
  }
  const sortKey = (work: ClassicalWork) => catalogueSortKey(catalogueKeys.get(work.key) ?? null);
  return filterClassicalWorks(
    [...entries.values()].sort((a, b) => {
      const [aOrder, aNumber, aValue] = sortKey(a), [bOrder, bNumber, bValue] = sortKey(b);
      return compareTrackText(composerName(a), composerName(b)) || aOrder - bOrder || aNumber - bNumber
        || aValue.localeCompare(bValue) || compareTrackText(a.title, b.title) || a.key.localeCompare(b.key);
    }),
    query,
  );
}

function composerKeyFor(placement: WorkPlacement): string {
  return placementComposer(placement)?.key ?? "";
}

/** The composer a placement belongs to, merging spellings (see composerIdentity). */
export function placementComposer(placement: WorkPlacement): ComposerIdentity | null {
  const composer = placement.composers[0] ?? "";
  const implied = placement.catalogue ? CATALOGUE_COMPOSERS[placement.catalogue.split(" ")[0] ?? ""] : undefined;
  if (implied && (!composer || placement.composers.some(name => composerCreditMatches(implied, name)))) {
    return { key: implied.id, name: implied.name };
  }
  return composerIdentity(composer);
}

function composerName(work: ClassicalWork): string {
  return work.composers[0] ?? "";
}

/** Composer headings for the Works view; works keep their catalogue order. */
export function classicalWorksByComposer(works: ClassicalWork[]): ComposerWorks[] {
  const groups = new Map<string, ComposerWorks>();
  for (const work of works) {
    const key = work.composerKey || "";
    const group = groups.get(key);
    if (group) {
      group.works.push(work);
      // Prefer the fullest spelling for the heading ("Johann Sebastian Bach" over "Bach").
      const name = composerName(work);
      if (name.length > group.name.length) group.name = name;
    } else groups.set(key, { key, name: composerName(work), works: [work] });
  }
  return [...groups.values()].sort((a, b) => Number(!a.key) - Number(!b.key) || compareTrackText(a.name, b.name));
}

/** Group a work's recordings by performance: the same album and the same performer set. */
export function classicalWorkPerformances(work: ClassicalWork): WorkPerformance[] {
  const groups = new Map<string, { performance: WorkPerformance; rows: { track: Track; part: number | null; index: number }[]; movements: Set<string> }>();
  classicalWorkTracksInAlbumOrder(work.tracks).forEach((track, index) => {
    const placement = classicalWorkPlacement(track);
    const performers = placement?.performers.length ? placement.performers : splitCredits(track.artist);
    const album = text(track.album);
    const key = JSON.stringify([fold(album), [...new Set(performers.map(fold))].sort()]);
    let group = groups.get(key);
    if (!group) {
      group = { performance: { key, performers, album, tracks: [], movementCount: 0, movementTotal: null }, rows: [], movements: new Set() };
      groups.set(key, group);
    }
    group.rows.push({ track, part: placement?.part ?? null, index });
    group.movements.add(placement?.part ? `part:${placement.part}` : `movement:${fold(placement?.movement ?? "") || track.id}`);
    if (placement?.partTotal) group.performance.movementTotal = Math.max(group.performance.movementTotal ?? 0, placement.partTotal);
  });
  return [...groups.values()].map(({ performance, rows, movements }) => ({
    ...performance,
    // Movement order: numbered parts first by number, then album order.
    tracks: rows.sort((a, b) => (a.part ?? Number.MAX_SAFE_INTEGER) - (b.part ?? Number.MAX_SAFE_INTEGER) || a.index - b.index).map(row => row.track),
    movementCount: movements.size,
  }));
}

export function filterClassicalWorks(works: ClassicalWork[], query: string): ClassicalWork[] {
  const words = fold(query).split(" ").filter(Boolean);
  return works.filter(work => {
    const searchable = fold([work.title, ...work.composers, work.catalogue ?? ""].join(" "));
    const terms = searchable.split(" ");
    return words.every(word => /^\d+$/.test(word) ? terms.includes(word) : searchable.includes(word));
  });
}
const ROMAN = ["I", "II", "III", "IV", "V", "VI", "VII", "VIII", "IX", "X", "XI", "XII", "XIII", "XIV", "XV", "XVI", "XVII", "XVIII", "XIX", "XX"];

/** Movement label with its number ("I. Prélude") unless the title already carries one. */
export function movementLabel(part: number | null, movement: string): string {
  if (!movement) return part ? `${ROMAN[part - 1] ?? part}.` : "";
  if (!part || /^(?:[ivxlc]+|\d+)[.:)]\s/i.test(movement)) return movement;
  return `${ROMAN[part - 1] ?? part}. ${movement}`;
}

export { fold as foldClassicalText, text as classicalText };
