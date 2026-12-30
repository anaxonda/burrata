/** Party mode (item 73c): shared types and helpers for the guest view, the host panel and the kiosk. */
import { call, capabilities } from "./api";
import { transport } from "./transport";
import { humanMessage } from "./user-error";

export { GUEST_SEARCH_SOURCES } from "./guest-search";

export type SkipMode = "off" | "vote" | "direct";

export interface PartyTrack {
  id: string;
  title?: string;
  artist?: string;
  album?: string;
  artworkUrl?: string;
  durationSeconds?: number;
  provider?: string;
  version?: string;
}

export interface PartyItem {
  removable?: boolean;
  started?: boolean;
  entryId: string;
  track: PartyTrack;
  addedBy: string | null;
  own?: boolean;
  /** Host view only. */
  addedById?: string | null;
  position?: number;
  duration?: number;
  paused?: boolean;
  /** Name of the guest who paused playback, while it stays paused. */
  pausedBy?: string | null;
}

export type PauseControl = "host" | "everyone";
/** Where the party's queue starts: keep what is queued now or begin empty. */
export type PartyStartWith = "currentQueue" | "empty";

export interface PartyLibraryAccess {
  savedLibrary: boolean;
  jellyfin: boolean;
  subsonic: boolean;
  playlists: { mode: "none" | "selected" | "all"; playlists: string[] };
}

/** What a party really shares, counted by the server (deleted and private playlists are not counted). */
export interface PartySharing {
  savedMusic: boolean;
  playlists: number | "all";
}

export function sharingText(sharing: PartySharing | undefined): string {
  const { savedMusic = false, playlists = 0 } = sharing ?? {};
  if (savedMusic && playlists === "all") return "Online search and your library";
  const list = playlists === "all" ? "all playlists" : playlists ? `${playlists} playlist${playlists === 1 ? "" : "s"}` : "";
  if (savedMusic) return list ? `Online search, saved music and ${list}` : "Online search and saved music";
  return list ? `Online search and ${list}` : "Online search only";
}

export interface PartySettings {
  catalogPages?: boolean;
  lyrics?: boolean;
  aiMatching?: boolean;
  beats?: boolean;
  allowPlayNext: boolean;
  skipMode: SkipMode;
  voteThreshold: number | null;
  singleGuestSkip?: boolean;
  hostControl?: PauseControl;
  speakerControl?: PauseControl;
  takeover?: "ask" | "immediate";
  hostLeaves?: "longest" | "anyone" | "end";
  queueLimit: number;
  rateLimitSeconds: number;
  explicitFilter: boolean;
  autoStart: boolean;
  /** Whether guests reach any of the host's library; off means online search only (the server enforces it). */
  shareLibrary: boolean;
  /** What of the library the host chose to share. */
  libraryAccess?: PartyLibraryAccess;
  /** Who may pause and resume playback: the host only (default) or every guest. */
  pauseControl?: PauseControl;
  /** The name the host gave the party; empty means the server shows "<machine>'s party". */
  hostName?: string;
  sharing?: PartySharing;
}

export interface PartySkip {
  mode: SkipMode;
  votes: number;
  needed: number;
}

export interface PartyYou {
  name: string;
  queued: number;
  limit: number;
  nextAddInSeconds: number;
  canAdd: boolean;
  reason: string | null;
  votedToSkip: boolean;
}

/** `get_party_state`: what a guest sees. */
export interface PartyGuestState {
  grantRevision?: number;
  capabilities?: {
    version: number;
    sources: string[];
    savedLibrary: boolean;
    playlists: number | "all";
    catalogPages: boolean;
    lyrics: boolean;
    beats: boolean;
    add: boolean;
    playNext: boolean;
    pause: boolean;
    skip: SkipMode;
    removeOwn: boolean;
    manageParty: boolean;
    speaker: boolean;
  };
  speakerAvailable?: boolean;
  roles?: RoleSummary;
  active: boolean;
  settings?: { beats?: boolean; allowPlayNext: boolean; skipMode: SkipMode; voteThreshold: number; queueLimit: number; rateLimitSeconds: number; explicitFilter: boolean; shareLibrary?: boolean; sharing?: PartySharing; pauseControl?: PauseControl; hostName?: string };
  guests?: number;
  connected?: number;
  status?: string;
  nowPlaying?: PartyItem | null;
  queue?: PartyItem[];
  queueTotal?: number;
  skip?: PartySkip;
  you?: PartyYou;
  history?: PartyHistoryTrack[];
  partyName?: string;
}

export interface PartyGuestRow {
  id: string;
  name: string;
  connected: boolean;
  pending: number;
  adds: number;
  joinedAt: number;
}

export interface PartyAdded {
  seq: number;
  name: string;
  title: string;
  at: number;
}

/** `get_party`: the host's view. */
export interface RoleSummary {
  hostName?: string | null;
  speakerName?: string | null;
  isHost: boolean;
  isSpeaker: boolean;
  pending?: boolean;
  request?: string | null;
}

export interface PartyHostState {
  defaults?: PartySettings;
  roles?: RoleSummary;
  active: boolean;
  settings: PartySettings;
  partyId?: string;
  /** The name to show: the host's own, else from the machine name. */
  partyName?: string;
  link?: { pending?: boolean; plainHttp?: boolean; plainHttpEnabled?: boolean; plainHttpReason?: string | null; browserTrusted?: boolean; code: string; display: string; url: string | null; link: string | null; qrSvg: string | null; expiresAt: number };
  guests?: PartyGuestRow[];
  connected?: number;
  blockedCount?: number;
  nowPlaying?: PartyItem | null;
  queue?: PartyItem[];
  queueTotal?: number;
  skip?: PartySkip;
  recentAdds?: PartyAdded[];
  history?: PartyHistoryTrack[];
}

type CallTool = <T>(tool: string, args: Record<string, unknown>, keepalive?: boolean, signal?: AbortSignal) => Promise<T>;

/**
 * Call a party tool. In a browser the registry tool is called directly; the
 * desktop app's Tauri commands take the tool's arguments as one `arguments` value.
 */
export function partyTool<T>(tool: string, args: Record<string, unknown> = {}, signal?: AbortSignal): Promise<T> {
  const web = transport() as unknown as { callTool?: CallTool };
  if (capabilities().web && typeof web.callTool === "function") return signal ? web.callTool<T>(tool, args, false, signal) : web.callTool<T>(tool, args);
  return call<T>(tool, tool === "party_control" ? args : { arguments: args });
}

export function errorText(failure: unknown, fallback: string): string {
  return humanMessage(typeof failure === "string" ? failure : failure instanceof Error ? failure.message : fallback);
}

/** "2 of 3 queued". */
export const limitText = (you: Pick<PartyYou, "queued" | "limit">): string => `${you.queued} of ${you.limit} queued`;

/** "You can add again in 12 s", or null when adding is allowed by the rate limit. */
export const waitText = (seconds: number): string | null => (seconds > 0 ? `You can add again in ${seconds} s` : null);

/** "3 of 5 want to skip". */
export const skipText = (skip: Pick<PartySkip, "votes" | "needed">): string => `${skip.votes} of ${skip.needed} want to skip`;

/** What the add button tells a guest: the first limit that applies, else null. */
export function addBlockedReason(you: PartyYou | undefined, secondsLeft: number): string | null {
  if (!you) return null;
  if (you.queued >= you.limit) return `${limitText(you)}. Wait for one to play.`;
  return waitText(secondsLeft);
}

export const trackLine = (track: PartyTrack): string => [track.title ?? "Unknown", track.artist].filter(Boolean).join(" · ");

const NAME_KEY = "burrata.party.name";
const CLIENT_KEY = "burrata.party.client";
const JOINED_KEY = "burrata.party.joined";

const store = (): Storage | null => {
  try {
    return (typeof localStorage === "undefined" ? null : localStorage) ?? null;
  } catch {
    return null;
  }
};

export const savedPartyName = (): string => store()?.getItem(NAME_KEY) ?? "";
export const savePartyName = (name: string): void => store()?.setItem(NAME_KEY, name.trim().slice(0, 24));

/** A random id this browser keeps, so a blocked guest stays out (best effort). */
export function partyClientId(): string {
  const existing = store()?.getItem(CLIENT_KEY);
  if (existing) return existing;
  const bytes = new Uint8Array(12);
  globalThis.crypto.getRandomValues(bytes);
  const id = Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
  store()?.setItem(CLIENT_KEY, id);
  return id;
}

export const markPartyJoined = (joined: boolean): void => (joined ? store()?.setItem(JOINED_KEY, "1") : store()?.removeItem(JOINED_KEY));
export const wasInParty = (): boolean => store()?.getItem(JOINED_KEY) === "1";

/** The `#party=CODE` code in a URL hash, if any. */
export function partyCodeFromHash(hash: string): string | null {
  return new URLSearchParams(hash.replace(/^#/, "")).get("party");
}

export const isKioskHash = (hash: string): boolean => hash.replace(/^#/, "").split("&")[0] === "kiosk";

/** One remembered track of the party (`history` in the party state). */
export interface PartyHistoryTrack { id: string; title: string; artist: string; addedBy: string | null }

const LAST_KEY = "burrata.party.last";
/** Guests are signed out when the party ends, so the page keeps the party's track list while it can. */
export function rememberParty(name: string, tracks: PartyHistoryTrack[] | undefined) {
  if (!tracks?.length) return null;
  const saved = { name, date: new Date().toISOString().slice(0, 10), tracks };
  try {
    const storage = store();
    const value = JSON.stringify(saved);
    if (storage?.getItem(LAST_KEY) !== value) storage?.setItem(LAST_KEY, value);
  } catch { /* Not kept. */ }
  return saved;
}
export function lastParty(): { name: string; date: string; tracks: PartyHistoryTrack[] } | null {
  try {
    const saved = JSON.parse(store()?.getItem(LAST_KEY) ?? "null");
    return saved && Array.isArray(saved.tracks) && saved.tracks.length ? saved : null;
  } catch { return null; }
}
export const forgetLastParty = (): void => store()?.removeItem(LAST_KEY);

/** An M3U8 text list: each track with who added it. */
export function partyPlaylistText(party: { name: string; date: string; tracks: PartyHistoryTrack[] }): string {
  const line = (value: string) => value.replace(/[\r\n]+/g, " ");
  const lines = ["#EXTM3U", line(`#PLAYLIST:${party.name} ${party.date}`)];
  for (const track of party.tracks) {
    lines.push(line(`#EXTINF:-1,${[track.artist, track.title].filter(Boolean).join(" - ")}${track.addedBy ? ` (added by ${track.addedBy})` : ""}`));
  }
  return lines.join("\n") + "\n";
}

export async function savePartyPlaylist(saved: NonNullable<ReturnType<typeof lastParty>>) {
  const { saveTextFile } = await import("./save-text-file");
  await saveTextFile(`${saved.name} ${saved.date}.m3u8`.replace(/[\\/:*?"<>|]/g, "_"), partyPlaylistText(saved), "audio/x-mpegurl");
}
