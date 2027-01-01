/**
 * A web guest's listening history and likes, answered from this browser in the shape of the host's commands, so
 * the normal History page, Liked Songs page and heart work unchanged. The host refuses guests its own history
 * and favorites, and stores none of this. It is only asked, with the ids of the remembered songs, which of
 * them this guest may still be shown.
 */
import type { GuestRadioFavorite } from "./guest-radio";
import { GuestStore } from "./guest-store";
import type { ReleaseBounds } from "./release-window";
import { filterTracks, sortTracks, type SortDirection, type TrackSortField } from "./track-sort";
import type { Track } from "./types";

const COMMANDS: ReadonlySet<string> = new Set([
  "search_playback_history", "remove_playback_history_entry", "clear_playback_history",
  "list_favorite_track_ids", "set_favorite",
]);
const text = (value: unknown) => (typeof value === "string" ? value : "");
const number = (value: unknown) => (typeof value === "number" ? value : undefined);

/** The host's answer about remembered songs: the ids this guest may still be shown, and listings for some. */
export type VisibleRecords = (ids: string[]) => Promise<{ visible: string[]; tracks: Track[] }>;

export class GuestPersonal {
  constructor(private readonly store: GuestStore, private readonly visible: VisibleRecords) {}

  isLikeKey(key: string | null): boolean {
    return this.store.isLikeKey(key);
  }

  radioFavorites(): GuestRadioFavorite[] {
    return this.store.radioFavorites();
  }

  setRadioFavorite(station: GuestRadioFavorite, saved: boolean): boolean {
    return this.store.setRadioFavorite(station, saved);
  }

  isRadioFavoriteKey(key: string | null): boolean {
    return this.store.isRadioFavoriteKey(key);
  }

  /** Every play kept, also those not shown: Clear history removes them all. */
  storedPlays(): number {
    return this.store.history().length;
  }

  handles(command: string, args: Record<string, unknown> = {}): boolean {
    // Liked Songs is also read as a track list.
    if (command === "list_tracks" || command === "list_tracks_page") return args.view === "favorites";
    return COMMANDS.has(command);
  }

  private pending = new Map<string, ReturnType<GuestPersonal["readVisibility"]>>();

  permissionsChanged(): void {
    this.pending = new Map();
  }

  /** Share only outstanding reads, and only within this grant. */
  visibility(trackIds: string[]) {
    const ids = [...new Set(trackIds)].sort();
    const key = JSON.stringify(ids);
    const pending = this.pending;
    const existing = pending.get(key);
    if (existing) return existing;
    const request = this.readVisibility(ids, () => pending === this.pending).finally(() => pending.delete(key));
    pending.set(key, request);
    return request;
  }

  private async readVisibility(ids: string[], current: () => boolean) {
    const allowed = new Set<string>(), listings = new Map<string, Track>();
    for (let from = 0; from < ids.length; from += 500) {
      const answer = await this.visible(ids.slice(from, from + 500));
      if (!current()) return null;
      answer.visible.forEach((id) => allowed.add(id));
      answer.tracks.forEach((track) => listings.set(track.id, track));
    }
    return { allowed, listings };
  }

  private async shown<T extends { trackId: string; track?: Track }>(records: T[]): Promise<(T & { track: Track })[]> {
    const result = await this.visibility(records.map(record => record.trackId));
    if (!result) return [];
    const { allowed, listings } = result;
    return records.flatMap((record) => {
      if (!allowed.has(record.trackId)) return [];
      const track = record.track ?? listings.get(record.trackId);
      if (!track) return [];
      // Sorting maps each track object back to one occurrence, even for a shared listing.
      return [{ ...record, track: { ...track } }];
    });
  }

  async run(command: string, args: Record<string, unknown>): Promise<unknown> {
    switch (command) {
      case "search_playback_history": return this.history((args.options ?? {}) as Record<string, unknown>);
      case "remove_playback_history_entry": return void this.store.removePlay(text(args.sessionId));
      case "clear_playback_history": return void this.store.clearHistory();
      case "list_favorite_track_ids": return (await this.shown(this.store.likes())).map((like) => like.trackId);
      case "set_favorite":
        if (!this.store.setLiked(args.track as Track, args.value === true)) throw new Error("This browser's storage is full or blocked, so the like was not saved.");
        return;
      case "list_tracks":
      case "list_tracks_page": {
        const release = { releaseFrom: text(args.releaseFrom), releaseTo: text(args.releaseTo) };
        const listed = await this.liked();
        if (command === "list_tracks" && !release.releaseFrom && !release.releaseTo) return listed;
        const all = this.arranged(listed, args, args.direction === "desc", release);
        if (command === "list_tracks") return all;
        const offset = Number(args.offset ?? 0);
        return { tracks: all.slice(offset, offset + Number(args.limit ?? all.length)), total: all.length };
      }
    }
  }

  private async liked(): Promise<Track[]> {
    return (await this.shown(this.store.likes())).map((like) => ({ ...like.track, favorite: true }));
  }

  /** Text and length filters and the sorts, as the host applies them. "Play order" / "Original order" keep the given one. */
  private arranged(tracks: Track[], options: Record<string, unknown>, reverse: boolean, release: ReleaseBounds = {}): Track[] {
    const found = filterTracks(tracks, {
      query: text(options.query),
      minDurationSeconds: number(options.minDurationSeconds),
      maxDurationSeconds: number(options.maxDurationSeconds),
      ...release,
    });
    const field = text(options.sortField) || "sourceOrder";
    if (field === "sourceOrder") return reverse ? found.reverse() : found;
    return sortTracks(found, field as TrackSortField, (options.direction ?? "asc") as SortDirection);
  }

  private async history(options: Record<string, unknown>) {
    const provider = text(options.provider), station = text(options.stationId);
    const from = Date.parse(text(options.from)), to = Date.parse(text(options.to));
    let records = this.store.history();
    const query = text(options.query).trim();
    if (query) {
      // Visibility can hydrate a shared listing on the host. Reject known misses
      // first, but keep older plays that need a listing to supply their text.
      const matches = new Set(filterTracks(records.flatMap(({ track }) => track ? [track] : []), { query }));
      records = records.filter(({ track }) => !track || matches.has(track));
    }
    const rows = (await this.shown(records)).flatMap((entry) => {
      const track = entry.track;
      const provenance = (track.provenance ?? {}) as Record<string, unknown>;
      const radio = track.provider === "radio" || typeof provenance.radioStationName === "string";
      if (provider === "radio" ? !radio : provider === "non-radio" ? radio : provider && track.provider !== provider) return [];
      if (station && provenance.radioStationId !== station && provenance.stationId !== station) return [];
      if (entry.playedAt < from || entry.playedAt > to) return [];
      return [{ id: entry.sessionId, sessionId: entry.sessionId, provider: track.provider, playedAt: new Date(entry.playedAt).toISOString(), track }];
    });
    // Stored newest first.
    const byTrack = new Map(rows.map((row) => [row.track, row]));
    const all = this.arranged(rows.map((row) => row.track), options, options.sort === "oldest").map((track) => byTrack.get(track)!);
    const offset = Number(options.offset ?? 0), items = all.slice(offset, offset + Number(options.limit ?? 200));
    return { items, total: all.length, hasMore: offset + items.length < all.length };
  }
}
