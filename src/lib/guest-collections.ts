import { parseReleaseWindow, releaseMatches } from "./release-window";
import type { Collection, Track } from "./types";
import { GuestPlaylists, type GuestPlaylist } from "./guest-playlists";
import { randomUuid } from "./uuid";

/**
 * A browser guest's own playlists as ordinary collections, so the normal Playlists section, playlist page and
 * "Add to playlist" picker work on them. Ids carry a prefix; storage is the IndexedDB `GuestPlaylists` store.
 */
export const GUEST_COLLECTION_PREFIX = "guest:";
export const FIRST_CREATE_HINT = "Your playlists are kept in this browser. Use the same browser and address to find them again.";
export const isGuestCollection = (id: unknown): id is string => typeof id === "string" && id.startsWith(GUEST_COLLECTION_PREFIX);

const toCollection = (playlist: GuestPlaylist): Collection => ({
  id: GUEST_COLLECTION_PREFIX + playlist.id,
  name: playlist.name,
  trackCount: playlist.trackIds.length,
  sourceProvider: "guest-local",
});
const localId = (id: string) => id.slice(GUEST_COLLECTION_PREFIX.length);

export class GuestCollections {
  private removals = new Map<string, { before: GuestPlaylist; after: string[] }>();
  constructor(private readonly store: GuestPlaylists) {}

  async list(): Promise<Collection[]> {
    return (await this.store.list()).map(toCollection);
  }

  /** Handles a collection command on a browser playlist; `handled: false` leaves it to the host. */
  async handle(command: string, args: Record<string, unknown>): Promise<{ handled: boolean; value?: unknown }> {
    const result = await this.run(command, args);
    if (result.handled && command !== "list_tracks_page" && typeof window !== "undefined") {
      window.dispatchEvent(new Event("burrata:guest-playlists-changed"));
    }
    return result;
  }

  private async run(command: string, args: Record<string, unknown>): Promise<{ handled: boolean; value?: unknown }> {
    const id = args.collectionId ?? args.playlistId;
    switch (command) {
      case "create_collection": {
        const made = await this.store.create(String(args.name ?? ""));
        return { handled: true, value: toCollection(made) };
      }
      case "rename_collection":
        if (!isGuestCollection(id)) return { handled: false };
        await this.store.rename(localId(id), String(args.name ?? ""));
        return { handled: true, value: null };
      case "delete_collection":
        if (!isGuestCollection(id)) return { handled: false };
        await this.store.delete(localId(id));
        return { handled: true, value: null };
      case "add_to_collection":
      case "append_playlist_entries": {
        if (!isGuestCollection(id)) return { handled: false };
        if (Array.isArray(args.undoTokens)) {
          for (const token of [...args.undoTokens as string[]].reverse()) {
            const removal = this.removals.get(token);
            if (!removal) throw new Error("Undo is no longer available.");
            await this.store.restore(removal.before, removal.after);
            this.removals.delete(token);
          }
          return { handled: true, value: id };
        }
        const tracks = Array.isArray(args.tracks) ? (args.tracks as Track[]) : [];
        // Explicit ids keep an imported playlist's order and repeats; `tracks` then only supplies the snapshots.
        const ids = Array.isArray(args.trackIds) ? (args.trackIds as string[]) : tracks.map(track => track.id);
        await this.store.add(localId(id), ids, tracks);
        return { handled: true, value: id };
      }
      case "remove_from_collection": {
        if (!isGuestCollection(id)) return { handled: false };
        const gone = new Set(Array.isArray(args.trackIds) ? (args.trackIds as string[]) : []);
        await this.store.removeIds(localId(id), gone);
        return { handled: true, value: id };
      }
      case "remove_playlist_entries": {
        if (!isGuestCollection(id)) return { handled: false };
        // Highest first, so earlier removals do not shift the later positions.
        // The list names an entry as the host does: the n-th copy (from 0) of a recording in stored order.
        const before = await this.store.get(localId(id));
        const ids = before?.trackIds ?? [];
        const named = (Array.isArray(args.entries) ? (args.entries as { trackId: string; ordinal: number }[]) : []).flatMap(entry => {
          let seen = 0;
          const at = ids.findIndex(trackId => trackId === entry.trackId && seen++ === entry.ordinal);
          return at < 0 ? [] : [at];
        });
        const listed = (Array.isArray(args.positions) ? (args.positions as unknown[]) : []).map(Number).filter(Number.isInteger);
        const positions = [...new Set([...named, ...listed])].filter(at => at >= 0 && at < ids.length).sort((a, b) => b - a);
        for (const position of positions) await this.store.removeAt(localId(id), position);
        const undoToken = before && positions.length ? randomUuid() : undefined;
        if (before && undoToken) this.removals.set(undoToken, { before, after: (await this.store.get(localId(id)))?.trackIds ?? [] });
        return { handled: true, value: { playlistId: id, removed: positions, ...(undoToken ? { undoToken } : {}) } };
      }
      case "move_playlist_entry":
        if (!isGuestCollection(id)) return { handled: false };
        await this.store.move(localId(id), Number(args.from), Number(args.to));
        return { handled: true, value: id };
      case "list_tracks_page": {
        const collection = args.collectionId;
        if (!isGuestCollection(collection)) return { handled: false };
        const playlist = await this.store.get(localId(collection));
        const snapshots = new Map((playlist?.tracks ?? []).map(track => [track.id, track]));
        const everything = (playlist?.trackIds ?? []).flatMap((trackId, position) => {
          const track = snapshots.get(trackId);
          // `guestPosition` is the entry's place in the stored order, so removing or moving one copy of a repeated track is exact.
          // The list reorders by the 1-based `playlistPosition`.
          // A snapshot can come from a host playlist. Its entry id belongs only there.
          return track ? [{ ...track, playlistEntryId: undefined, guestPosition: position, provenance: { ...(track.provenance as object), playlistPosition: position + 1 } }] : [];
        });
        const folded = (text: string) => text.normalize("NFKD").replace(/\p{M}/gu, "").toLocaleLowerCase();
        const needle = folded(String(args.query ?? "").trim());
        const release = parseReleaseWindow({
          releaseFrom: typeof args.releaseFrom === "string" ? args.releaseFrom : undefined,
          releaseTo: typeof args.releaseTo === "string" ? args.releaseTo : undefined,
        });
        const all = everything.filter(track => releaseMatches(track.releaseDate, release)
          && (!needle || folded([track.title, track.artist, track.album].filter(Boolean).join(" ")).includes(needle)));
        const offset = Number(args.offset ?? 0), limit = Number(args.limit ?? all.length);
        return { handled: true, value: { tracks: all.slice(offset, offset + limit), total: all.length } };
      }
      default:
        return { handled: false };
    }
  }
}
