import type { SearchRow } from "../SearchPanel.svelte";
import { normalizeSortDate, sortTracks, type SortDirection, type TrackSortField } from "./track-sort";
import { trackUploadDate, compactUploadAge } from "./youtube-upload";

function fields(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" ? value as Record<string, unknown> : {};
}

function firstDate(...values: unknown[]) {
  for (const value of values) {
    if (typeof value !== "string") continue;
    const date = value.trim().replace(/^(\d{4})(\d{2})(\d{2})$/, "$1-$2-$3");
    if (normalizeSortDate(date) !== null) return date;
  }
  return null;
}

/** Use actual release data. A manual clear must not fall back to provider dates. */
export function searchReleaseDate(row: SearchRow): string | null {
  const provenance = fields(row.track?.provenance);
  const date = row.track?.releaseDate;
  if (typeof date === "string") return date;
  if (fields(provenance.manualFields).releaseDate === true) return null;
  const data = fields(row.data);
  const metadata = fields(provenance.sourceMetadata);
  return [data.releaseDate, metadata.releaseDate, provenance.releaseDate]
    .find((value): value is string => typeof value === "string") ?? null;
}

export function searchDates(row: SearchRow) {
  const data = fields(row.data);
  const provenance = fields(row.track?.provenance);
  const metadata = fields(provenance.sourceMetadata);
  const upload = row.track && trackUploadDate(row.track);
  const uploaded = firstDate(upload?.iso, provenance.uploadDateIso, provenance.uploadDate, metadata.uploadDateIso, metadata.uploadDate, data.uploadDateIso, data.uploadDate);
  const released = firstDate(row.track?.releaseDate, data.releaseDate, metadata.releaseDate, provenance.releaseDate);
  const recording = firstDate(row.track?.recordingDate);
  const date = uploaded ?? released ?? recording;
  const label = [
    released && "Released " + released.slice(0, 10),
    uploaded && uploaded !== released && "Uploaded " + (upload?.approximate ? "~" : "") + uploaded.slice(0, 10),
    upload && compactUploadAge(upload),
    !released && !uploaded && recording && "Recorded " + recording.slice(0, 10),
  ].filter(Boolean).join(" · ");
  return { date, label };
}

export function orderResults(rows: SearchRow[], field: TrackSortField, direction: SortDirection) {
  if (field === "sourceOrder") return direction === "asc" ? rows : [...rows].reverse();
  if (field === "releaseDate") {
    const sign = direction === "asc" ? 1 : -1;
    return rows.map(row => ({ row, key: normalizeSortDate(searchDates(row).date) }))
      .sort((a, b) => a.key === null ? Number(b.key !== null) : b.key === null ? -1 : sign * (a.key - b.key))
      .map(item => item.row);
  }
  const tracks = rows.flatMap(row => row.track ? [{ ...row.track, row }] : []);
  const ordered = sortTracks(tracks, field, direction);
  let index = 0;
  return rows.map(row => row.track ? ordered[index++]!.row : row);
}

/** The result types, in the order of the tabs and of the blocks under "All". */
export const RESULT_TYPES = [
  { id: "tracks", label: "Tracks" }, { id: "albums", label: "Albums" }, { id: "artists", label: "Artists" },
  { id: "playlists", label: "Playlists" }, { id: "videos", label: "Videos" }, { id: "channels", label: "Channels" },
] as const;
export type ResultType = (typeof RESULT_TYPES)[number]["id"];

export const MUSIC_DISCOVERY_TYPES = [{ id: "all", label: "All" }, ...RESULT_TYPES] as const;
const DISCOVERY_DESTINATIONS = [
  { id: "radio", label: "Radio" }, { id: "concerts", label: "Concerts" }, { id: "venues", label: "Venues" }, { id: "works", label: "Works" },
  { id: "places", label: "By place" },
] as const;
type DiscoveryDestinationItem = (typeof DISCOVERY_DESTINATIONS)[number] & { dividerBefore?: boolean };
export type DiscoveryDestination = DiscoveryDestinationItem["id"];
export type MusicDiscoveryType = (typeof MUSIC_DISCOVERY_TYPES)[number]["id"];

export function discoveryTypeItems<T>(
  musicTypes: readonly T[],
  destinations: readonly DiscoveryDestination[],
  context: "music" | "discovery" = "discovery",
): readonly (T | DiscoveryDestinationItem)[] {
  const pages = DISCOVERY_DESTINATIONS.filter(item => destinations.includes(item.id));
  // The first few controls are the only ones visible without a swipe on a
  // phone. Keep ordinary result types together in Search. On a discovery
  // page keep the neighbouring pages and the way back to All within reach.
  if (context === "music") {
    const [first, ...rest] = pages;
    return first ? [...musicTypes, { ...first, dividerBefore: musicTypes.length > 0 }, ...rest] : musicTypes;
  }
  return [...musicTypes.slice(0, 1), ...pages, ...musicTypes.slice(1)];
}

export function isDiscoveryDestination(id: string): id is DiscoveryDestination {
  return DISCOVERY_DESTINATIONS.some(item => item.id === id);
}

/** What the sources are asked for: concerts and DJ sets are videos, a profile is a channel. */
const SOURCE_KINDS: Record<ResultType, readonly string[]> = {
  tracks: ["track"], albums: ["album"], artists: ["artist"], playlists: ["playlist"],
  videos: ["video", "set"], channels: ["channel", "profile"],
};
export function sourceKindsOf(type: ResultType | "all"): string[] {
  return type === "all" ? ["track", "artist", "album", "video", "set", "playlist", "profile", "channel"] : [...SOURCE_KINDS[type]];
}

/** The type a saved search, a preset or an automation request means; older versions also had other names. */
export function currentKind(saved: string): ResultType | "all" {
  if (saved === "profiles") return "channels";
  if (saved === "sets" || saved === "online") return "videos";
  return RESULT_TYPES.find(type => type.id === saved)?.id ?? "all";
}

/** Every row has a type; one a source names differently is listed with the videos, never dropped. */
export function resultType(row: Pick<SearchRow, "kind">): ResultType {
  return RESULT_TYPES.find(type => SOURCE_KINDS[type.id].includes(row.kind))?.id ?? "videos";
}

/** The first row of every source, then the second of every source, and so on. */
function interleave(lists: readonly SearchRow[][]): SearchRow[] {
  const rows: SearchRow[] = [];
  const longest = Math.max(0, ...lists.map(list => list.length));
  for (let rank = 0; rank < longest; rank++) for (const list of lists) if (rank < list.length) rows.push(list[rank]!);
  return rows;
}

/**
 * Sources answer at different times. Until `hold`, every answer may reorder the list; after it, rows already in
 * `places` stay where they are and new ones follow them. `places` is updated.
 */
export function keepPlaces(rows: SearchRow[], places: Map<string, number>, hold: boolean, key: (row: SearchRow) => string): SearchRow[] {
  if (!hold) {
    rows.forEach((row, index) => places.set(key(row), index));
    return rows;
  }
  const known = rows.filter(row => places.has(key(row))).sort((a, b) => places.get(key(a))! - places.get(key(b))!);
  const added = rows.filter(row => !places.has(key(row)));
  for (const row of added) places.set(key(row), places.size);
  return [...known, ...added];
}

export interface ResultGroup { id: string; name: string; rows: SearchRow[] }
export interface ResultSection extends ResultGroup { id: ResultType; groups?: ResultGroup[] }

/** One block per type that has rows. With `bySource`, each block also lists its rows source by source. */
export function resultSections(sources: readonly ResultGroup[], { field = "sourceOrder", direction = "asc", bySource = false, arrange = rows => rows, shown = () => true }: {
  field?: TrackSortField; direction?: SortDirection; bySource?: boolean; arrange?: (rows: SearchRow[]) => SearchRow[];
  /** The page's text filter; applied last, so that it never changes the order. */
  shown?: (row: SearchRow) => boolean;
} = {}): ResultSection[] {
  return RESULT_TYPES.flatMap(({ id, label }) => {
    const lists = sources.map(source => ({ ...source, rows: source.rows.filter(row => resultType(row) === id) })).filter(source => source.rows.length);
    if (!lists.length) return [];
    if (!bySource) {
      const rows = arrange(interleave(lists.map(list => list.rows))).filter(shown);
      return rows.length ? [{ id, name: label, rows: orderResults(rows, field, direction) }] : [];
    }
    const groups = lists.map(list => ({ ...list, rows: orderResults(list.rows.filter(shown), field, direction) })).filter(list => list.rows.length);
    return !groups.length ? [] : [{ id, name: label, rows: groups.flatMap(group => group.rows), groups }];
  });
}
