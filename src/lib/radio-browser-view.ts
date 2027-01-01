export type StationBrowseView = "list" | "map" | "globe";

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
