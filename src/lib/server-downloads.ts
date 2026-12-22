/**
 * Downloads that run on the Burrata server (the daemon), as the web UI and the
 * desktop app in remote mode ask for them. The server picks nothing the user
 * did not allow: the client chooses a candidate (the picker) or asks for an
 * automatic pick, which the "Pick the source automatically" setting turns on.
 *
 * "Where" a download lands is a per-client preference: `device` is the
 * client's own download (the desktop app's library), `server` is the daemon's
 * library, imported into Lidarr and announced to Jellyfin when those are set up.
 */
import { capabilities } from "./api";
import type { HttpTransport } from "./http-transport";
import type { Candidate, DownloadJob, PlaylistContext, Track } from "./types";
import { webDevice } from "./web-device.svelte";
import { randomUuid } from "./uuid";

export type DownloadDestination = "device" | "server";

export interface DestinationAvailability {
  server: boolean;
  device: boolean;
}

const DESTINATION_KEY = "burrata.downloadDestination";

/** The paired server this client talks to, unless the session is a guest (guests write nothing to the server). */
export function serverClient(): HttpTransport | null {
  const active = webDevice.active;
  return active && !active.guest ? active.http : null;
}

/**
 * Whether this client can download into its own library: the desktop app can
 * (in local mode it always does, in remote mode through its own shell); a
 * browser cannot.
 */
export function deviceDownloadsAvailable(): boolean {
  if (!webDevice.active) return true;
  return typeof window !== "undefined" && Boolean(window.__TAURI__?.core);
}

export function destinationAvailability(): DestinationAvailability {
  return { server: serverClient() !== null, device: deviceDownloadsAvailable() };
}

export function storedDestination(): DownloadDestination | null {
  try {
    const value = localStorage.getItem(DESTINATION_KEY);
    return value === "device" || value === "server" ? value : null;
  } catch {
    return null;
  }
}

export function storeDestination(destination: DownloadDestination): void {
  try {
    localStorage.setItem(DESTINATION_KEY, destination);
  } catch {
    /* a browser without storage keeps the built-in default */
  }
}

/**
 * The destination a download uses when nobody picked one: the client's saved
 * choice if it is available, else the server (the point of being connected),
 * else this device. Null when neither works (a guest in a browser).
 */
export function defaultDestination(availability: DestinationAvailability = destinationAvailability()): DownloadDestination | null {
  const stored = storedDestination();
  if (stored && availability[stored]) return stored;
  if (availability.server) return "server";
  if (availability.device) return "device";
  return null;
}

/** The "this device / the server" choice is shown only when both exist. */
export function offersDestinationChoice(availability: DestinationAvailability = destinationAvailability()): boolean {
  return availability.server && availability.device;
}

let namedServer = "";

/** The host is this phone's own embedded one (the Android app standing alone), not a server somewhere else. */
export const hostIsThisPhone = (): boolean => capabilities().embedded === true;

/** The host in a sentence: "Added to the server's download queue." */
export const hostName = (): string => (hostIsThisPhone() ? "this phone" : "the server");

/** The connected host's own name ("On studio-pc"); a desktop shared on the network is a server too. */
export const serverLabel = (): string => (namedServer && !hostIsThisPhone() ? `On ${namedServer}` : `On ${hostName()}`);

export async function loadServerName(): Promise<void> {
  const http = serverClient();
  if (!http) return;
  try {
    const status = await http.callTool<{ serverName?: string }>("speakers_status", {});
    namedServer = (status.serverName ?? "").trim().slice(0, 64);
  } catch {
    namedServer = "";
  }
}

export const destinationLabel = (destination: DownloadDestination): string =>
  destination === "server" ? `Download ${serverLabel().replace(/^On/, "on")}` : "Download to this device";

function client(): HttpTransport {
  const http = serverClient();
  if (!http) throw new Error("Downloads on the server need a connection to a Burrata server.");
  return http;
}

export interface CandidateRow {
  rank: number;
  provider: string;
  score: number;
  candidate: Candidate;
  assessment?: { action?: string; relationship?: string; proofStrength?: string; accepted?: boolean } | null;
}

export interface CandidateSearch {
  trackId: string;
  providers: string[];
  autoPick: boolean;
  recommended: string | null;
  items: CandidateRow[];
  failures: string[];
}

/** The server's ranked candidates for a track, with its match verdicts. */
export async function findServerCandidates(trackId: string, providers?: string[]): Promise<CandidateSearch> {
  return client().callTool<CandidateSearch>("find_download_candidates", { trackId, ...(providers ? { providers } : {}) });
}

export interface ServerEnqueue {
  job?: DownloadJob & { destination?: string };
  watching?: boolean;
  watchId?: string;
  pickedBy?: "client" | "auto";
  destination?: string;
}

export interface ServerTrackOptions {
  /** The client's pick. Without one the server picks (`auto`), when allowed. */
  candidate?: Candidate | null;
  auto?: boolean;
  outputProfile?: string;
  formatId?: string | null;
  chapterIds?: string[] | null;
  playlistContext?: PlaylistContext | null;
  disposition?: unknown;
}

export async function enqueueOnServer(track: Track, options: ServerTrackOptions = {}): Promise<ServerEnqueue> {
  const args: Record<string, unknown> = { trackId: track.id, destination: "server" };
  if (options.candidate) args.candidate = options.candidate;
  else args.auto = options.auto ?? true;
  if (options.outputProfile) args.outputProfile = options.outputProfile;
  if (options.formatId) args.formatId = options.formatId;
  if (options.chapterIds) args.chapterIds = options.chapterIds;
  if (options.playlistContext) args.playlistContext = options.playlistContext;
  if (options.disposition) args.disposition = options.disposition;
  return client().callTool<ServerEnqueue>("enqueue_download", args);
}

export interface ServerOperationStart {
  operationId: string;
  kind: "album" | "playlist";
  name: string;
  state: string;
  reused?: boolean;
}

/** An album: the tracks in order, each matched automatically (the server tries a whole Soulseek folder first). */
export async function downloadAlbumOnServer(
  tracks: Pick<Track, "id">[],
  options: { name?: string; outputProfile?: string; picks?: { trackId: string; candidate: Candidate }[] } = {},
): Promise<ServerOperationStart> {
  return client().callTool<ServerOperationStart>("download_album", {
    trackIds: tracks.map((track) => track.id),
    destination: "server",
    ...(options.name ? { name: options.name.slice(0, 200) } : {}),
    ...(options.outputProfile ? { outputProfile: options.outputProfile } : {}),
    ...(options.picks?.length ? { picks: options.picks } : {}),
    operationId: randomUuid(),
  });
}

export async function downloadPlaylistOnServer(playlistId: string, options: { outputProfile?: string } = {}): Promise<ServerOperationStart> {
  return client().callTool<ServerOperationStart>("download_playlist", {
    playlistId,
    destination: "server",
    ...(options.outputProfile ? { outputProfile: options.outputProfile } : {}),
    operationId: randomUuid(),
  });
}

export type LidarrStanding = "inLidarr" | "wanted" | "absent";

export interface LidarrAlbumStatus {
  inLidarr: boolean;
  monitored: boolean;
  wanted: boolean;
}

/** `wanted` is monitored and not fully on disk; `inLidarr` is in Lidarr's library. */
export function lidarrStanding(album: Partial<LidarrAlbumStatus> | null | undefined): LidarrStanding {
  if (!album?.inLidarr) return "absent";
  return album.wanted ? "wanted" : "inLidarr";
}

export const lidarrBadgeLabel = (standing: LidarrStanding): string =>
  standing === "wanted" ? "Wanted in Lidarr" : standing === "inLidarr" ? "In Lidarr" : "";

const MBID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/** The MusicBrainz release group id a track or album carries, if any. */
export function releaseGroupId(track: Pick<Track, "provenance"> | null | undefined): string | null {
  const provenance = (track?.provenance ?? {}) as Record<string, unknown>;
  const catalog = (provenance.catalog ?? {}) as Record<string, unknown>;
  for (const value of [provenance.musicbrainzReleaseGroupId, provenance.releaseGroupId, catalog.releaseGroupId]) {
    if (typeof value === "string" && MBID.test(value)) return value.toLowerCase();
  }
  return null;
}

/**
 * Where an album stands in Lidarr, or `absent` when Lidarr is not set up or
 * does not hold it. Never throws: a badge is a hint, not a requirement.
 */
export async function albumLidarrStanding(artist: string, album: string, tracks: Pick<Track, "provenance">[]): Promise<LidarrStanding> {
  const http = serverClient();
  if (!http) return "absent";
  try {
    const status = await http.callTool<{ lidarr?: { configured?: boolean; reachable?: boolean } }>("get_lidarr_status");
    if (!status.lidarr?.configured || status.lidarr.reachable === false) return "absent";
    const group = tracks.map(releaseGroupId).find((id) => id !== null) ?? null;
    if (group) {
      const found = await http.callTool<{ album?: LidarrAlbumStatus }>("lidarr_album_status", { releaseGroupId: group });
      return lidarrStanding(found.album);
    }
    const wanted = album.trim().toLowerCase();
    const found = await http.callTool<{ items?: (LidarrAlbumStatus & { title?: string | null })[] }>("lidarr_album_status", { term: `${artist} ${album}`.trim().slice(0, 300) });
    const match = (found.items ?? []).find((item) => item.inLidarr && (item.title ?? "").trim().toLowerCase() === wanted);
    return lidarrStanding(match);
  } catch {
    return "absent";
  }
}
