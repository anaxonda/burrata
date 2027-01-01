// A song without a source of its own, played from a source of its whole album: a video of a
// YouTube playlist, or its part of a full-album video. Never verified.
import type { PlaylistOrigin } from "./playlist-origin";
import type { Candidate, NativePlaybackFailure, Track } from "./types";
import { parseYoutubePlaylistLink } from "./youtube-playlist-link";
import { parseSpotifyLink } from "./spotify-link";

type Call = <T = unknown>(command: string, args?: Record<string, unknown>) => Promise<T>;

/** One entry of `find_album_sources`. */
export interface AlbumSourceRow {
  kind: "playlist" | "video"; id: string; title: string; owner?: string | null;
  /** False: only the user can tell. */ sure: boolean;
  /** Songs of the album it has. */ matched: number;
  /** The title of the video for the song that was asked for. */ songVideo?: string | null;
}
export interface AlbumSources { title: string; artist: string; songs: number; sources: AlbumSourceRow[]; used?: string | null; /** The user's own choice. */ chosen?: string | null; linked?: AlbumLink | null }

/** Any song of the album; `failed` when it just could not be played. */
export interface AlbumSourceRequest { trackId: string; spotifyAlbumId?: string; failed?: boolean }

/** The opened Spotify edition supplies the context even when the listing ID is cached elsewhere. */
export function spotifyAlbumSourceRequest(albumId: string, tracks: readonly Track[]): AlbumSourceRequest | undefined {
  if (!/^[A-Za-z0-9]{22}$/.test(albumId)) return undefined;
  const track = tracks.find(row => {
    if (row.provider !== "spotify" || row.id !== `spotify:${row.providerId}` || row.playbackRange) return false;
    const link = typeof row.sourceUrl === "string" ? parseSpotifyLink(row.sourceUrl) : null;
    if (link?.kind !== "track" || link.id !== row.providerId) return false;
    const provenance = row.provenance as Record<string, unknown> | null | undefined;
    return provenance?.albumId === albumId && provenance.positionScope === "album"
      && typeof provenance.position === "number" && Number.isSafeInteger(provenance.position) && provenance.position > 0;
  });
  return track ? { trackId: track.id, spotifyAlbumId: albumId } : undefined;
}

const albumSourceArgs = (trackId: string, spotifyAlbumId?: string) =>
  spotifyAlbumId === undefined ? { trackId } : { trackId, spotifyAlbumId };

export const findAlbumSources = (call: Call, trackId: string) => call<AlbumSources>("find_album_sources", { trackId });
export const setAlbumSource = (call: Call, trackId: string, id: string, decision: "choose" | "refuse" | "clear") =>
  call("set_album_source", { trackId, id, decision });

export interface AlbumLink { id: string; eligibleCount: number; total: number }

export interface AlbumLinkReview extends AlbumLink {
  reviewId: string | null;
  title: string;
  owner: string | null;
  album: string;
  artist: string;
  songs: Array<{
    index: number;
    title: string;
    videoTitle: string | null;
    position: number | null;
    usable: boolean;
    reason: string | null;
  }>;
}

export function albumPlaylistReference(value: string): string | null {
  const id = value.trim();
  return /^[A-Za-z0-9_-]{10,80}$/.test(id) ? id : parseYoutubePlaylistLink(id);
}

export const getLinkedAlbumPlaylist = (call: Call, trackId: string, spotifyAlbumId?: string) =>
  call<{ linked?: AlbumLink | null }>("find_album_sources", { ...albumSourceArgs(trackId, spotifyAlbumId), linkedOnly: true });
export const reviewAlbumPlaylist = (call: Call, trackId: string, playlistUrl: string, spotifyAlbumId?: string) =>
  call<{ review: AlbumLinkReview; linked: AlbumLink | null }>("find_album_sources", { ...albumSourceArgs(trackId, spotifyAlbumId), playlistUrl });
export const linkAlbumPlaylist = (call: Call, trackId: string, id: string, reviewId: string, spotifyAlbumId?: string) =>
  call<{ ok: true; linked: AlbumLink }>("set_album_source", { ...albumSourceArgs(trackId, spotifyAlbumId), id, decision: "link", reviewId });
export const unlinkAlbumPlaylist = (call: Call, trackId: string, id: string, spotifyAlbumId?: string) =>
  call<{ ok: true; linked: null }>("set_album_source", { ...albumSourceArgs(trackId, spotifyAlbumId), id, decision: "unlink" });

/** What the playing candidate says about the playlist or video it came from. */
export interface PlayingAlbumSource { kind: "playlist" | "video"; id: string; title: string; owner?: string | null; section?: [number, number] | null }

export function albumSource(candidate: Pick<Candidate, "sourceMetadata"> | null | undefined): PlayingAlbumSource | null {
  const source = candidate?.sourceMetadata?.albumSongSource as PlayingAlbumSource | undefined;
  return source && typeof source.id === "string" && typeof source.title === "string" && (source.kind === "playlist" || source.kind === "video") ? source : null;
}

/** Older hosts only acknowledged the rejection. A newer host explicitly
 * distinguishes an album refusal from a rejected single recording. */
export function refusedAlbumSourceId(result: unknown, source: PlayingAlbumSource | null): string | null {
  if (result && typeof result === "object" && "albumSourceId" in result) {
    const id = result.albumSourceId;
    return typeof id === "string" && /^[A-Za-z0-9_-]{1,80}$/.test(id) ? id : null;
  }
  return source?.id ?? null;
}

function clock(seconds: number): string {
  const whole = Math.max(0, Math.floor(seconds)), pad = (value: number) => String(value).padStart(2, "0");
  const hours = Math.floor(whole / 3600), minutes = Math.floor(whole / 60) % 60;
  return hours ? `${hours}:${pad(minutes)}:${pad(whole % 60)}` : `${minutes}:${pad(whole % 60)}`;
}

/** The text of the "Audio source" row. */
export function albumSourceText(source: PlayingAlbumSource): string {
  if (source.kind === "playlist") return `YouTube playlist: ${source.title}`;
  return `Full album video: ${source.title}${source.section ? `, from ${clock(source.section[0])}` : ""}`;
}

/** The "From:" line of a song that plays from its album's playlist or video. */
export function albumSourceOrigin(source: PlayingAlbumSource | null): PlaylistOrigin | null {
  if (!source) return null;
  if (source.kind === "playlist") return { name: source.title, service: "YouTube", target: { kind: "remote", provider: "youtube", url: `https://www.youtube.com/playlist?list=${source.id}` } };
  const track = {
    id: `youtube:${source.id}`, provider: "youtube", providerId: source.id, title: source.title, artist: source.owner ?? "",
    sourceUrl: `https://www.youtube.com/watch?v=${source.id}`, favorite: false, provenance: {},
  } as unknown as Track;
  return { name: source.section ? `${source.title}, ${clock(source.section[0])}` : source.title, service: "YouTube", target: { kind: "video", track } };
}

/** Whether to ask for a source after this failure: once per album, and only when there is something to choose. */
export function asksForSource(failure: NativePlaybackFailure, album: string, asked: Set<string>): boolean {
  if (!failure.albumSources || asked.has(album)) return false;
  asked.add(album);
  return true;
}
