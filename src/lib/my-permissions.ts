/**
 * What the signed-in browser guest may do (`get_my_permissions`). The server
 * enforces every switch; this only lets the page hide what would be refused.
 */
export type Reach = "none" | "selected" | "all";
export type Playback = "none" | "queue" | "full";

export interface GuestLibraryAccess {
  savedLibrary?: boolean;
  jellyfin?: boolean;
  subsonic?: boolean;
  playlists?: { mode: Reach; playlists?: string[] };
}

export interface MyPermissions {
  kind: "owner" | "device" | "party" | "guest";
  name?: string;
  expiresAt?: number | null;
  /** The host can run a party (missing on an older server). */
  partyAvailable?: boolean;
  permissions: GuestSwitches | null;
}

export interface GuestSwitches {
  library: { mode: Reach; playlists?: string[] };
  libraryAccess?: GuestLibraryAccess;
  searchOnline: boolean;
  playback: Playback;
  browserPlaylists: boolean;
  savePlaylistsOnServer: boolean;
  exportPlaylists: boolean;
  editPlaylists: { mode: Reach; playlists?: string[] };
  saveToDevice: boolean;
  downloadOnServer: boolean;
  canStartParty?: boolean;
  spotify?: "off" | "matching" | "search" | "playlists";
  youtube?: "off" | "playlists";
}

/** The switches a page gates on. Owners and paired devices are not restricted here. */
export interface Allowed {
  library: Reach;
  search: boolean;
  queue: boolean;
  fullControl: boolean;
  browserPlaylists: boolean;
  savePlaylistsOnServer: boolean;
  exportPlaylists: boolean;
  editPlaylists: Reach;
  saveToDevice: boolean;
  downloadOnServer: boolean;
  spotify: "off" | "matching" | "search" | "playlists";
  youtube: "off" | "playlists";
}

const everything: Allowed = {
  library: "all",
  search: true,
  queue: true,
  fullControl: true,
  browserPlaylists: true,
  savePlaylistsOnServer: true,
  exportPlaylists: true,
  editPlaylists: "all",
  saveToDevice: true,
  downloadOnServer: true,
  spotify: "playlists",
  youtube: "playlists",
};

const NOTHING: GuestSwitches = {
  library: { mode: "none" }, searchOnline: false, playback: "none", browserPlaylists: false, savePlaylistsOnServer: false,
  exportPlaylists: false, editPlaylists: { mode: "none" }, saveToDevice: false, downloadOnServer: false,
};

export function allowedFrom(me: MyPermissions | null | undefined): Allowed {
  if (!me || me.kind !== "guest") return everything;
  // A guest whose permissions are unknown gets nothing until they load: fail closed.
  const p = me.permissions ?? NOTHING;
  return {
    library: p.library?.mode ?? "none",
    search: Boolean(p.searchOnline),
    queue: p.playback === "queue" || p.playback === "full",
    fullControl: p.playback === "full",
    browserPlaylists: Boolean(p.browserPlaylists),
    savePlaylistsOnServer: Boolean(p.savePlaylistsOnServer),
    exportPlaylists: Boolean(p.exportPlaylists),
    editPlaylists: p.editPlaylists?.mode ?? "none",
    saveToDevice: Boolean(p.saveToDevice),
    downloadOnServer: Boolean(p.downloadOnServer),
    spotify: p.spotify ?? "off",
    youtube: p.youtube ?? "off",
  };
}

export async function loadMyPermissions(
  call: (tool: string, args: object) => Promise<unknown>,
): Promise<MyPermissions | null> {
  try {
    return (await call("get_my_permissions", {})) as MyPermissions;
  } catch {
    return null;
  }
}
