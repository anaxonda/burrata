// Shared helpers for SortMenu: which group a sort field belongs to and the field-appropriate direction wording.
export interface SortMenuOption { id: string; label: string; group?: string; disabled?: boolean; defaultDir?: "asc" | "desc"; /** One order only: no direction to pick. */ fixed?: boolean }
export const SORT_GROUPS = ["Basic", "Dates", "Music", "Popularity", "Other", "Order"];
const GROUPS: Record<string, string> = {
  original: "Basic", order: "Basic", sourceOrder: "Basic", position: "Basic", filename: "Basic", title: "Basic", artist: "Basic", album: "Basic", duration: "Basic", name: "Basic",
  release: "Dates", releaseDate: "Dates", recent: "Dates", dateAdded: "Dates", added: "Dates", lastPlayed: "Dates",
  bpm: "Music", key: "Music", plays: "Popularity", views: "Popularity", myPlays: "Popularity",
};
export function sortGroupOf(id: string): string { return GROUPS[id] ?? "Other"; }
type Kind = { asc: string; desc: string; defaultDir: "asc" | "desc" };
const TEXT: Kind = { asc: "A → Z", desc: "Z → A", defaultDir: "asc" };
const DATE: Kind = { asc: "Oldest first", desc: "Newest first", defaultDir: "desc" };
const LENGTH: Kind = { asc: "Shortest first", desc: "Longest first", defaultDir: "asc" };
const NUMBER: Kind = { asc: "Low → high", desc: "High → low", defaultDir: "desc" };
const BY_ID: Record<string, Kind> = { release: DATE, releaseDate: DATE, recent: DATE, dateAdded: DATE, added: DATE, duration: LENGTH, lastPlayed: DATE, myPlays: NUMBER, bpm: { ...NUMBER, defaultDir: "asc" }, plays: NUMBER, views: NUMBER };
export function sortDirectionLabels(id: string): Kind {
  return BY_ID[id] ?? (id === "original" || id === "order" ? { asc: "Ascending", desc: "Descending", defaultDir: "asc" } : TEXT);
}
