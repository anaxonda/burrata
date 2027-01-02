/**
 * The page address kept in the URL hash (`#/artist/<provider>/<id>`, `#/playlist/<id>`, `#/library/albums`, ...).
 * The hash makes reload and links restore a page. Only addresses that start with `#/` belong to the page model:
 * every other hash (`#guest`, `#kiosk`, party codes, `#pair=...`) is owned by someone else and is never touched.
 */
export const LIBRARY_HASH_TABS = ["playlists", "tracks", "artists", "albums", "works", "bookmarks", "notes"] as const;
export type LibraryHashTab = (typeof LIBRARY_HASH_TABS)[number];
export const SETTINGS_HASH_CATEGORIES = ["general", "playback", "library", "downloads", "connections", "advanced"] as const;

export type HashTarget =
  | { kind: "home" }
  | { kind: "library"; tab: LibraryHashTab }
  | { kind: "libraryEntity"; entity: "artist" | "album"; id: string }
  | { kind: "artist"; provider: string; id: string }
  | { kind: "spotifyAlbum"; id: string }
  | { kind: "playlist"; id: string }
  | { kind: "favorites" } | { kind: "history" } | { kind: "downloads" } | { kind: "folders" }
  | { kind: "radio"; stationId?: string }
  | { kind: "concerts" } | { kind: "works" } | { kind: "places" }
  | { kind: "search"; query: string }
  | { kind: "settings"; category?: string };

/** What the address is built from: plain values of the current page, not a saved route. */
export type HashSource = {
  view: string;
  collectionId?: string;
  artistRef?: { provider: string; id: string } | null;
  spotifyArtistId?: string;
  spotifyAlbumId?: string;
  libraryTab?: string;
  entity?: { kind: string; id: string } | null;
  settingsCategory?: string;
  settingsHome?: boolean;
  radioStationId?: string;
  query?: string;
};

const enc = encodeURIComponent;
const safeDecode = (value: string): string | null => { try { return decodeURIComponent(value); } catch { return null; } };

/** True for addresses this model owns: empty (the home page) or starting `#/`. */
export const ownsHash = (hash: string): boolean => hash === "" || hash === "#" || hash.startsWith("#/");

/** The address of the current page, `#/` when the page has none (the home page). */
export function encodeRouteHash(source: HashSource): string {
  const id = (value: string | undefined | null) => (value ? enc(value) : null);
  switch (source.view) {
    case "library": {
      const entity = source.entity;
      if (entity && (entity.kind === "artist" || entity.kind === "album") && entity.id) return `#/library/${entity.kind}/${enc(entity.id)}`;
      return (LIBRARY_HASH_TABS as readonly string[]).includes(source.libraryTab ?? "") ? `#/library/${source.libraryTab}` : "#/";
    }
    case "artist": {
      if (source.spotifyAlbumId) return `#/album/spotify/${enc(source.spotifyAlbumId)}`;
      if (source.spotifyArtistId) return `#/artist/spotify/${enc(source.spotifyArtistId)}`;
      const ref = source.artistRef;
      return ref?.provider && ref.id ? `#/artist/${enc(ref.provider)}/${enc(ref.id)}` : "#/";
    }
    case "collections": case "charts": { const value = id(source.collectionId); return value ? `#/playlist/${value}` : "#/"; }
    case "favorites": return "#/favorites";
    case "history": return "#/history";
    case "downloads": return "#/downloads";
    case "concerts": case "works": case "places": return `#/${source.view}`;
    case "directory-browser": return "#/folders";
    case "radio": { const value = id(source.radioStationId); return value ? `#/radio/${value}` : "#/radio"; }
    case "search": { const query = source.query?.trim(); return query ? `#/search/${enc(query)}` : "#/search"; }
    case "settings": return source.settingsHome === false && source.settingsCategory ? `#/settings/${enc(source.settingsCategory)}` : "#/settings";
    default: return "#/";
  }
}

/** The page an address names. Anything unknown or malformed is the home page; callers check `ownsHash` first. */
export function parseRouteHash(hash: string): HashTarget {
  const home: HashTarget = { kind: "home" };
  if (!hash.startsWith("#/")) return home;
  const parts = hash.slice(2).split("?")[0]!.split("/").filter(part => part !== "");
  const decoded = parts.map(safeDecode);
  if (decoded.some(part => part === null)) return home;
  const [head, a, b] = decoded as string[];
  switch (head) {
    case "library":
      if ((a === "artist" || a === "album") && b) return { kind: "libraryEntity", entity: a, id: b };
      return a && (LIBRARY_HASH_TABS as readonly string[]).includes(a) ? { kind: "library", tab: a as LibraryHashTab } : home;
    case "artist": return a && b ? { kind: "artist", provider: a, id: b } : home;
    case "album": return a === "spotify" && b ? { kind: "spotifyAlbum", id: b } : home;
    case "playlist": return a ? { kind: "playlist", id: a } : home;
    case "favorites": case "history": case "downloads": case "folders": return { kind: head };
    case "concerts": case "works": case "places": return a ? home : { kind: head };
    // Venues used to be its own page; its old address opens Concerts.
    case "venues": return a ? home : { kind: "concerts" };
    case "radio": return a ? { kind: "radio", stationId: a } : { kind: "radio" };
    case "search": return { kind: "search", query: a ?? "" };
    case "settings":
      return a === "integrations" ? { kind: "settings", category: "connections" } : a && (SETTINGS_HASH_CATEGORIES as readonly string[]).includes(a) ? { kind: "settings", category: a } : { kind: "settings" };
    default: return home;
  }
}
