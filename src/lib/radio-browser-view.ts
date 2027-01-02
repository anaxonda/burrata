import { isPublicRadioStation } from "./guest-radio";
import { globePosition, stationPoint, worldView, type StationLocation } from "./radio-map";

export type StationBrowseView = "list" | "map" | "globe";

export const worldwideStationLimit = 150;
export const worldwideStationMaxAge = 120_000;

export function freshWorldwideStations(loadedAt: number, now = Date.now()): boolean {
  const age = now - loadedAt;
  return age >= 0 && age < worldwideStationMaxAge;
}

export function locatedWorldwideStations<T extends { id: string; name: string; location?: StationLocation | null }>(rows: T[]): T[] {
  const stations = new Map<string, T>();
  for (const station of rows) {
    if (!station || typeof station.id !== "string" || !isPublicRadioStation(station.id) || stations.has(station.id) ||
        typeof station.name !== "string" || !station.name.trim() || !stationPoint(station.location)) continue;
    stations.set(station.id, station);
    if (stations.size === worldwideStationLimit) break;
  }
  return [...stations.values()];
}

/** Start with a full hemisphere and prefer locations comfortably away from its edge. */
export function worldwideGlobeView(rows: readonly { location?: StationLocation | null }[]) {
  const points = rows.flatMap(row => {
    const point = stationPoint(row.location);
    return point ? [point] : [];
  });
  let best = worldView;
  let bestScore = 0;
  for (const y of [0.38, 0.62]) {
    for (const x of [0.5, 0.67, 0.83, 0, 0.17, 0.33]) {
      const view = { x, y, zoom: 1 };
      let score = 0;
      for (const point of points) {
        const pin = globePosition(point, view, 1);
        if (pin) score += 1.25 - Math.hypot(pin.x - 0.5, pin.y - 0.5);
      }
      if (score > bestScore) { best = view; bestScore = score; }
    }
  }
  return best;
}

const viewKey = "burrata.radio.directory-view.v1";

export function preferredStationBrowseView(): StationBrowseView {
  try {
    const saved = localStorage.getItem(viewKey);
    if (saved === "list" || saved === "globe") return saved;
  } catch { /* Local preferences can be unavailable. */ }
  return "map";
}

export function rememberStationBrowseView(view: StationBrowseView): void {
  try { localStorage.setItem(viewKey, view); } catch { /* Keep the current view in memory. */ }
}

const suggestedGenres = [
  "Ambient", "Blues", "Classical", "Country", "Dance", "Electronic", "Folk", "Hip hop", "House", "Jazz",
  "Latin", "Metal", "News", "Pop", "R&B", "Reggae", "Rock", "Soul", "Talk", "World",
];

export function stationGenreSuggestions(draft: string, tags: readonly (string | null | undefined)[]): string[] {
  const query = draft.trim().toLowerCase();
  const names = new Map<string, string>();
  for (const value of [...suggestedGenres, ...tags.flatMap(tag => tag?.split(/[,;]/) ?? [])]) {
    const name = value.trim(), key = name.toLowerCase();
    if (name && name.length <= 80 && !names.has(key)) names.set(key, name);
  }
  return [...names.values()].filter(name => name.toLowerCase().includes(query))
    .sort((left, right) => left.localeCompare(right)).slice(0, 24);
}

export type StationBrowseSort = "match" | "popular" | "name";

export function stationVotes(value: unknown): number | undefined {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value : undefined;
}

export function sortStationResults<T extends { name: string; votes?: number }>(stations: T[], order: StationBrowseSort): T[] {
  if (order === "match") return stations;
  if (order === "name") return [...stations].sort((a, b) => a.name.localeCompare(b.name, undefined, { sensitivity: "base" }));
  return [...stations].sort((a, b) => (stationVotes(b.votes) ?? -1) - (stationVotes(a.votes) ?? -1));
}
