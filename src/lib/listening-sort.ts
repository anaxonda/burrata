import type { SortOption } from "./list-filters";

/** Sorts by the listening history. Only the server orders by them, and never for guests. */
export const LISTENING_SORTS: readonly SortOption[] = [
  { id: "lastPlayed", label: "Last played" },
  { id: "myPlays", label: "My plays" },
];

export const isListeningSort = (id: string): boolean => LISTENING_SORTS.some(sort => sort.id === id);
