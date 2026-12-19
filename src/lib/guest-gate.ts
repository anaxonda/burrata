import type { GuestSwitches } from "./my-permissions";

/**
 * Mirrors the daemon's explicit library gate (guest_access.rs `explicit_library_gate`) so a guest page never
 * sends a read the host is certain to refuse. The server stays the authority; this only avoids the round trip
 * and the error.
 */
export function refusedLocally(tool: string, args: Record<string, unknown>, perms: GuestSwitches | null | undefined): boolean {
  if (!perms) return false;
  const access = perms.libraryAccess;
  const none = { mode: "none" as const, playlists: [] as string[] };
  const playlists = access ? (access.playlists ?? none) : (perms.library ?? none);
  const covers = (id: string) => playlists.mode === "all" || (playlists.mode === "selected" && Boolean(playlists.playlists?.includes(id)));
  const sharesSaved = access ? access.savedLibrary === true : perms.library?.mode === "all";
  if (tool === "list_playlists" || tool === "list_collections") return playlists.mode === "none";
  if (tool === "list_tracks_page" || tool === "ui_list_tracks_page") {
    const privateFilter = args.hasNote === true || (args.addedFrom != null) || args.sortField === "plays" || args.sortField === "views";
    if (privateFilter) return true;
    const collectionId = typeof args.collectionId === "string" ? args.collectionId : "";
    if (args.view === "library") return !(sharesSaved && args.collectionId == null);
    if (args.view === "collection" || args.view === "collections") return !(collectionId !== "" && covers(collectionId));
    return true;
  }
  return false;
}
