/** What a web guest can do with the playlists it keeps in this browser: files in and out, and a copy on the host. */
import { HostRefusedTracks, parseGuestExport, type GuestPlaylists, type ParsedGuestExport } from "./guest-playlists";
import { GUEST_COLLECTION_PREFIX } from "./guest-collections";
import { CannotSaveFileError, saveTextFile } from "./save-text-file";
import type { Collection } from "./types";

const localId = (id: string) => id.slice(GUEST_COLLECTION_PREFIX.length);
type Call = <T = unknown>(command: string, args?: Record<string, unknown>) => Promise<T>;

/** Returns what to tell the guest: "" when they cancelled. */
export async function exportGuestPlaylist(store: GuestPlaylists, id: string, name: string): Promise<string> {
  const text = await store.exportJson(localId(id));
  if (!text) return "Could not export that playlist.";
  try {
    return await saveTextFile(`${name}.json`, text, "application/json") === null ? "" : "Playlist exported.";
  } catch (error) {
    return error instanceof CannotSaveFileError ? error.message : "Could not export that playlist.";
  }
}

/** Makes a browser playlist from an exported file; returns what to tell the guest. */
export async function importGuestPlaylist(call: Call, file: File): Promise<string> {
  let parsed: ParsedGuestExport;
  try { parsed = parseGuestExport(await file.text(), file.name.replace(/\.json$/i, "")); }
  catch { return "That file is not a Burrata playlist."; }
  try {
    const made = await call<Collection>("create_collection", { name: parsed.name });
    // Only entries with a saved snapshot can be shown and played; their order and repeats are kept.
    const known = new Set(parsed.tracks.map(track => track.id));
    const trackIds = parsed.trackIds.filter(id => known.has(id));
    if (trackIds.length) await call("append_playlist_entries", { collectionId: made.id, trackIds, tracks: parsed.tracks });
    return parsed.unresolved
      ? `Imported ${trackIds.length} ${trackIds.length === 1 ? "track" : "tracks"}. ${parsed.unresolved} could not be restored: this file was exported by an older version without track details.`
      : "Playlist imported.";
  } catch { return "Could not import that playlist."; }
}

/** Copies a browser playlist to the host. `saved` says whether the host now holds it. */
export async function saveGuestPlaylistToHost(
  store: GuestPlaylists, tool: (name: string, args: object) => Promise<unknown>, id: string, name: string,
): Promise<{ saved: boolean; message: string }> {
  try {
    const made = await store.saveToServer(localId(id), tool);
    return made ? { saved: true, message: `Saved ${name} on the host.` } : { saved: false, message: "Could not save it on the host." };
  } catch (failure) {
    return { saved: false, message: failure instanceof HostRefusedTracks ? failure.message : "The host did not allow saving this playlist." };
  }
}
