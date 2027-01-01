/** Describe saved routes for the Back / Forward history list, and compute the stack change of a multi-step jump. */
import { NAV_SECTIONS } from "./nav-sections";

export type RouteKind = "artist" | "album" | "playlist" | "search" | "library" | "radio" | "history" | "downloads" | "folders" | "settings" | "other";
export type RouteLike = {
  view: string; collectionId?: string; query?: string; artistName?: string; spotifyArtistId?: string; spotifyAlbumId?: string;
  radioStationId?: string; libraryBrowser?: { tab?: string; entity?: { kind?: string; name?: string } | null } | null;
  searchReleaseSnapshotKey?: string | null;
};
export type HistoryEntry = { n: number; kind: RouteKind; title: string; current: boolean };
export const HISTORY_LIST_LIMIT = 15;

const sectionLabel = (id: string) => NAV_SECTIONS.find(section => section.id === id)?.label;

export function describeRoute(route: RouteLike, collectionName: (id: string) => string | undefined = () => undefined): { kind: RouteKind; title: string } {
  switch (route.view) {
    case "artist":
      if (route.spotifyAlbumId) return { kind: "album", title: "Album" };
      return { kind: "artist", title: route.artistName || "Artist" };
    case "library": {
      const entity = route.libraryBrowser?.entity;
      if (entity?.kind === "album") return { kind: "album", title: entity.name || "Album" };
      if (entity?.kind === "artist") return { kind: "artist", title: entity.name || "Artist" };
      const tab = route.libraryBrowser?.tab ?? "tracks";
      return { kind: "library", title: sectionLabel(tab) ?? "Library" };
    }
    case "search":
      if (route.searchReleaseSnapshotKey) return { kind: "album", title: "Album" };
      return { kind: "search", title: route.query?.trim() ? `Search "${route.query.trim()}"` : "Search" };
    case "collections": case "favorites": case "charts": case "source-browser":
      return { kind: "playlist", title: (route.collectionId && collectionName(route.collectionId)) || (route.view === "favorites" ? "Liked Songs" : "Playlist") };
    case "radio": return { kind: "radio", title: sectionLabel("radio")! };
    case "concerts": return { kind: "search", title: "Concerts" };
    case "venues": return { kind: "search", title: "Venues" };
    case "works": return { kind: "search", title: "Works" };
    case "places": return { kind: "search", title: "Artists by place" };
    case "history": return { kind: "history", title: sectionLabel("history")! };
    case "downloads": return { kind: "downloads", title: sectionLabel("downloaded")! };
    case "directory-browser": return { kind: "folders", title: sectionLabel("folders")! };
    case "settings": return { kind: "settings", title: "Settings" };
    default: return { kind: "other", title: route.view };
  }
}

/**
 * Entries for the list opened from Back (`stack` = backRoutes, newest last) or Forward (`stack` = forwardRoutes, next
 * page last): newest/nearest first, at most `limit`. `n` is how many steps choosing the entry travels. When `current`
 * is given it is listed first, marked.
 */
export function historyEntries<T extends RouteLike>(stack: readonly T[], current: T | null, describe: (route: T) => { kind: RouteKind; title: string }, limit = HISTORY_LIST_LIMIT): HistoryEntry[] {
  const entries: HistoryEntry[] = [];
  if (current) entries.push({ n: 0, current: true, ...describe(current) });
  for (let n = 1; n <= stack.length && entries.length < limit; n++) entries.push({ n, current: false, ...describe(stack[stack.length - n]!) });
  return entries;
}

/** Stack change of jumping `n` steps: the target, and the two new stacks. Equivalent to `n` single steps. */
export function jumpStacks<T>(direction: "back" | "forward", back: readonly T[], forward: readonly T[], current: T, n: number): { target: T; back: T[]; forward: T[] } | null {
  const from = direction === "back" ? back : forward;
  if (n < 1 || n > from.length) return null;
  const target = from[from.length - n]!;
  const passed = [current, ...from.slice(from.length - n + 1).reverse()];
  const rest = from.slice(0, from.length - n);
  const other = direction === "back" ? forward : back;
  return direction === "back"
    ? { target, back: rest, forward: [...other, ...passed] }
    : { target, forward: rest, back: [...other, ...passed] };
}

/**
 * A parked tab stack is only restorable when its page is the tab's first page or has the first page behind it. A
 * sub-page (album, artist) with an empty back list would trap the user there, so it is dropped (null).
 */
export function usableTabStack<S extends { route: R; back: readonly unknown[] }, R>(saved: S | undefined, isSubPage: (route: R) => boolean): S | null {
  if (!saved) return null;
  return saved.back.length === 0 && isSubPage(saved.route) ? null : saved;
}
