import type { PlaylistSection } from "./playlist-sections";

/** The grouping the Library sidebar and the phone Playlists page share: personal playlists, then one group per import source. */
export type GroupableCollection = { id: string; name?: string; sortName?: string; sourceProvider?: string | null };
export type GroupableImport = { id: string; provider: string; collectionId: string; title?: string };

type SourcePlaylist<C, I> = { id: string; collection?: C; imported?: I };
const playlistNameOrder = new Intl.Collator("en", { numeric: true, sensitivity: "base" });

export type PlaylistOrganization = {
  folders: { id: string; name: string; parentId?: string | null; position: number }[];
  playlists: { collectionId: string; folderId?: string | null; position: number }[];
  orderedRootIds?: string[];
};

export function organizePlaylists<C extends GroupableCollection>(
  collections: C[], organization: PlaylistOrganization, sections: PlaylistSection[],
  assignments: Record<string, string>, downloadsId: string, favoritesId?: string,
  /** A sort chosen on the page (playlist ids, first first); it replaces the manual order within each group. */
  sortedIds?: readonly string[] | null,
) {
  const folders = new Map(organization.folders.map(folder => [folder.id, folder]));
  const placements = new Map(organization.playlists.map(placement => [placement.collectionId, placement]));
  const roots = new Set(organization.orderedRootIds);
  const sectionIds = new Set(sections.map(section => section.id));
  const position = (id: string) => {
    const placement = placements.get(id);
    return placement && (placement.folderId || roots.has(id)) ? placement.position : Infinity;
  };
  const rank = sortedIds && new Map(sortedIds.map((id, index) => [id, index]));
  const compareIds = rank
    ? (a: string, b: string) => (rank.get(a) ?? rank.size) - (rank.get(b) ?? rank.size)
    : (a: string, b: string) => position(a) - position(b);
  const ordered = [...collections].sort((a, b) => compareIds(a.id, b.id));
  const folderEntries = new Map<string, C[]>();
  const moved = new Set<string>();
  for (const collection of ordered) {
    if (isTopPlaylistId(collection.id, downloadsId, favoritesId) || sectionIds.has(assignments[collection.id] ?? "")) continue;
    const folderId = placements.get(collection.id)?.folderId;
    if (!folderId || !folders.has(folderId)) continue;
    const entries = folderEntries.get(folderId) ?? [];
    entries.push(collection);
    folderEntries.set(folderId, entries);
    moved.add(collection.id);
  }
  return { ordered, moved, folderEntries, compareIds,
    folders: [...folders.values()].sort((a, b) => a.position - b.position || a.id.localeCompare(b.id)),
  };
}

export const KNOWN_PLAYLIST_SOURCES = [
  { id: "beatport", label: "Beatport", mark: "B" },
  { id: "traxsource", label: "Traxsource", mark: "T" },
  { id: "spotify", label: "Spotify", mark: "S" },
  { id: "youtube", label: "YouTube", mark: "▶︎" },
  { id: "shazam", label: "Shazam", mark: "Z" },
  { id: "lastfm", label: "Last.fm", mark: "L" },
  { id: "bandcamp", label: "Bandcamp", mark: "b" },
];

/** Keep unconfigured online sources reachable under More sources. */
export function partitionPlaylistSourceGroups<G extends { id: string; count: number }>(
  groups: readonly G[],
  signedInSources: readonly string[],
  showAccountPlaylists?: { spotify?: boolean; youtube?: boolean },
) {
  const visible: G[] = [];
  const more: G[] = [];
  for (const group of groups) {
    const { id, count } = group;
    const showAccount = (id === "spotify" || id === "youtube") && showAccountPlaylists?.[id];
    (id === "local" || count > 0 || signedInSources.includes(id) || showAccount ? visible : more).push(group);
  }
  return { visible, more };
}

export function normalizePlaylistProvider(provider: string): string {
  return provider.trim().toLowerCase().replace(/[^a-z0-9_-]/g, "-");
}

export function playlistSourceLabel(id: string): string {
  if (id === "lastfm") return "Last.fm";
  return id.split(/[-_]/).filter(Boolean).map((part) => part[0]!.toUpperCase() + part.slice(1)).join(" ") || "Other";
}

export function isTopPlaylistId(id: string, downloadsId: string, favoritesPlaylistId?: string | null): boolean {
  return id === downloadsId || id === "history" || id === "favorites" || Boolean(favoritesPlaylistId && id === favoritesPlaylistId);
}

export function groupPlaylistsBySource<C extends GroupableCollection, I extends GroupableImport>(input: {
  collections: C[];
  browserImports: I[];
  localPlaylistIds: string[];
  sections: PlaylistSection[];
  assignments: Record<string, string>;
  downloadsId: string;
  favoritesPlaylistId?: string | null;
  compareIds?: (a: string, b: string) => number;
}) {
  const { collections, browserImports, localPlaylistIds, sections, assignments, downloadsId, favoritesPlaylistId, compareIds } = input;
  const hasSection = (id: string) => sections.some((section) => section.id === assignments[id]);
  const isTop = (id: string) => isTopPlaylistId(id, downloadsId, favoritesPlaylistId);
  const knownIds = new Set([...KNOWN_PLAYLIST_SOURCES.map((source) => source.id), "local"]);
  const localIds = new Set(localPlaylistIds);
  const importsById = new Map<string, I>();
  for (const imported of browserImports) {
    if (!importsById.has(imported.collectionId)) importsById.set(imported.collectionId, imported);
  }
  const collectionsById = new Map(collections.map(collection => [collection.id, collection]));
  const ids = new Set([...collectionsById.keys(), ...importsById.keys()]);
  const bySource = new Map<string, SourcePlaylist<C, I>[]>();
  const personal: C[] = [];
  for (const id of ids) {
    if (hasSection(id) || isTop(id)) continue;
    const collection = collectionsById.get(id);
    const imported = importsById.get(id);
    const receiptSource = normalizePlaylistProvider(imported?.provider ?? "");
    const source = normalizePlaylistProvider(collection?.sourceProvider ?? "") || (localIds.has(id) ? "local" : receiptSource);
    if (!source) {
      if (collection) personal.push(collection);
      continue;
    }
    const rows = bySource.get(source) ?? [];
    rows.push({ id, collection, imported: receiptSource === source ? imported : undefined });
    bySource.set(source, rows);
  }
  const additional = [...bySource.keys()].filter(id => !knownIds.has(id)).sort()
    .map(id => ({ id, label: playlistSourceLabel(id), mark: playlistSourceLabel(id).slice(0, 1).toUpperCase() }));
  const sources = [...KNOWN_PLAYLIST_SOURCES, ...additional, { id: "local", label: "Local", mark: "▧" }];
  const name = (row: SourcePlaylist<C, I>) => row.collection?.sortName ?? row.collection?.name ?? row.imported?.title ?? row.id;
  const groups = sources.map(source => {
    const rows = bySource.get(source.id) ?? [];
    rows.sort((a, b) => compareIds?.(a.id, b.id) || playlistNameOrder.compare(name(a), name(b)) || (a.id === b.id ? 0 : a.id < b.id ? -1 : 1));
    return { ...source, rows, count: rows.length };
  });
  return { groups, personal };
}
