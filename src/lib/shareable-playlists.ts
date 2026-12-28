/** The playlists a host may offer to guests: the server never shares Liked Songs, history, downloads or browser imports. */
type Row = { id: string; name: string; kind?: string };
type Read = <T>(tool: string, args: Record<string, unknown>) => Promise<T>;

const NEVER_SHARED = ["favorites", "history", "00000000-0000-4000-8000-000000000001"];

/** Same rule as SHAREABLE_PLAYLISTS_SQL (burrata-store): what it leaves out would be chosen but silently not shared. */
export async function shareablePlaylists(read: Read, onFavorites?: (ids: string[]) => void): Promise<{ id: string; name: string }[] | null> {
  const [all, preferences, imports] = await Promise.all([
    read<Row[]>("list_collections", {}),
    read<{ favoritesPlaylistId?: string } | null>("get_playlist_preferences", {}).catch(() => null),
    read<{ collectionId?: string }[]>("list_browser_imports", {}).catch(() => []),
  ]);
  if (!Array.isArray(all)) return null;
  onFavorites?.(["favorites", "00000000-0000-4000-8000-000000000001", ...(preferences?.favoritesPlaylistId ? [preferences.favoritesPlaylistId] : [])]);
  const hidden = new Set<string | undefined>([...NEVER_SHARED, preferences?.favoritesPlaylistId, ...(Array.isArray(imports) ? imports.map((item) => item.collectionId) : [])]);
  return all.filter((row) => (!row.kind || row.kind === "playlist") && !row.id.startsWith("system:") && !hidden.has(row.id));
}
