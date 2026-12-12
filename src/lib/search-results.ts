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

export function searchDates(row: SearchRow) {
  const data = fields(row.data);
  const provenance = fields(row.track?.provenance);
  const metadata = fields(provenance.sourceMetadata);
  const upload = row.track && trackUploadDate(row.track);
  const uploaded = firstDate(upload?.iso, provenance.uploadDateIso, provenance.uploadDate, metadata.uploadDateIso, metadata.uploadDate, data.uploadDateIso, data.uploadDate);
  const released = firstDate(row.track?.releaseDate, data.releaseDate, metadata.releaseDate, provenance.releaseDate);
  const recording = firstDate(row.track?.recordingDate);
  const date = released ?? uploaded ?? recording;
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

export function groupPhoneResults(rows: SearchRow[], field: TrackSortField, direction: SortDirection) {
  const groups: Record<string, SearchRow[]> = { Tracks: [], Albums: [], Artists: [], Online: [] };
  for (const row of rows) {
    const name = row.kind === "track" ? "Tracks" : row.kind === "album" ? "Albums"
      : ["artist", "profile", "channel"].includes(row.kind) ? "Artists" : "Online";
    groups[name]!.push(row);
  }
  return Object.entries(groups).filter(([, items]) => items.length).map(([name, items]) =>
    ({ id: "phone-" + name, name, rows: orderResults(items, field, direction) }));
}
