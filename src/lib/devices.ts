/** View model for Settings → Devices and Sharing: one list of every paired, linked or synced device. */
import type { ShareClient } from "./network-share";
import type { DeviceSyncStatus, SyncPeerRow } from "./device-sync";

export interface DeviceRow {
  /** Stable key for the list. */
  key: string;
  name: string;
  /** The paired-device record on this computer (it can be renamed, switched and revoked). */
  client: ShareClient | null;
  /** The device-sync link. */
  peer: SyncPeerRow | null;
  syncing: boolean;
  /** The device may control playback here (control tier or above). */
  control: boolean;
  /** Control can be switched (read-only and control devices only). */
  controlSwitchable: boolean;
  /** Sync can be switched on from here (a paired device that may hold it). */
  syncSwitchable: boolean;
  offline: boolean;
  status: string;
  /** What the status words mean, for a tooltip. */
  statusTip?: string;
  /** Why the sync link is not moving, and the one-tap fix. */
  blocked?: { reason: string; fix: string | null; waiting: string };
  /** A linked Burrata server (not a sync device): the library to use, or the place downloads go. */
  server?: { role: "remote" | "download"; enabled: boolean; address?: string; tier?: string };
}

export interface LinkedServer {
  role: "remote" | "download";
  paired: boolean;
  enabled: boolean;
  name?: string;
  address?: string;
  tier?: string;
  /** Downloads are sent here by default. */
  defaultDestination?: boolean;
}

const roleLabel = { remote: "Remote library", download: "Download server" } as const;

/** One row per linked server: "Remote library · In use", "Download server · Default for downloads". */
export function serverRows(servers: LinkedServer[]): DeviceRow[] {
  return servers.filter((server) => server.paired).map((server) => {
    const detail = server.role === "remote" ? (server.enabled ? "In use" : "Linked") : server.defaultDestination ? "Default for downloads" : "Linked";
    return {
      key: `server:${server.role}`,
      name: server.name || server.address || roleLabel[server.role],
      client: null,
      peer: null,
      syncing: false,
      control: false,
      controlSwitchable: false,
      syncSwitchable: false,
      offline: false,
      status: `${roleLabel[server.role]} · ${detail}`,
      server: { role: server.role, enabled: server.enabled, address: server.address, tier: server.tier },
    };
  });
}

const norm = (name: string) => name.trim().toLowerCase();

/** Tiers that may control playback. */
export const controlTier = (tier: string) => tier === "control" || tier === "manage" || tier === "admin";

/** A device is "offline" when it is not connected now and its sync link, if any, reports offline. */
export function statusTip(row: Omit<DeviceRow, "status">): string {
  const tier = row.client?.tier;
  const tips: string[] = [];
  if (row.client?.access) return "Open the menu to see and change what this device may do.";
  if (tier === "manage" || tier === "admin") tips.push("This device has full access: it can play, change the queue and change settings on this computer.");
  else if (row.control) tips.push("This device can play, pause and change the queue on this computer.");
  else if (row.client) tips.push("This device can see your library and what is playing, but cannot change anything.");
  if (row.syncing) tips.push("It keeps its library and connections in step with this computer.");
  return tips.join(" ");
}

function statusLine(row: Omit<DeviceRow, "status">): string {
  const parts: string[] = [];
  if (!row.client) parts.push("Remote");
  if (row.blocked) parts.push("Paused");
  else if (row.offline) parts.push("Offline");
  else {
    // A device with switches shows what is switched on; an older answer falls back to the words below.
    if (row.client?.access) {
      parts.push(row.client.access.summary);
      return parts.join(" · ");
    }
    if (row.syncing) parts.push("Syncing");
    if (row.control) parts.push(row.client?.tier === "manage" || row.client?.tier === "admin" ? "Full access" : "Can play music here");
    if (!row.syncing && !row.control && row.client) parts.push(row.client.connected ? "Connected" : "Paired");
    if (!row.syncing && !row.control && !row.client) parts.push("Not syncing");
  }
  return parts.join(" · ");
}

/** "Waiting for Pixel to connect · last seen 02:14" (with the date when not today), local time, for a link that is paused. */
function waitingLine(name: string, lastSeen?: string | null, now: Date = new Date()): string {
  const at = lastSeen ? new Date(lastSeen) : null;
  if (!at || Number.isNaN(at.getTime())) return `Waiting for ${name} to connect`;
  const time = at.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  const today = at.toDateString() === now.toDateString();
  const when = today ? time : `${at.toLocaleDateString([], { month: "short", day: "numeric" })}, ${time}`;
  return `Waiting for ${name} to connect · last seen ${when}`;
}

function blockedOf(peer: SyncPeerRow | null): DeviceRow["blocked"] {
  if (!peer?.blockedReason || peer.state === "stopped") return undefined;
  return { reason: peer.blockedReason, fix: peer.blockedFix ?? null, waiting: waitingLine(peer.name, peer.lastAttemptAt ?? peer.lastSyncAt) };
}

/** Merge paired devices and sync links (matched by name) into one list; guests are never listed. */
export function buildDeviceRows(clients: ShareClient[], sync: DeviceSyncStatus | null): DeviceRow[] {
  const peers = new Map((sync?.peers ?? []).map((peer) => [norm(peer.name), peer]));
  const used = new Set<string>();
  const rows: DeviceRow[] = [];
  for (const client of clients.filter((c) => !c.guest)) {
    const peer = peers.get(norm(client.name)) ?? null;
    if (peer) used.add(norm(client.name));
    const syncing = Boolean(client.syncAllowed) || (peer !== null && peer.state !== "stopped");
    const base = {
      key: `client:${client.id}`,
      name: client.name,
      client,
      peer,
      syncing,
      control: client.access ? client.access.permissions.playback === "full" : controlTier(client.tier),
      controlSwitchable: client.access ? client.access.available.playback : client.tier === "read" || client.tier === "control",
      syncSwitchable: client.access ? client.access.available.syncLibrary : controlTier(client.tier),
      offline: !client.connected && peer?.state === "offline",
      blocked: blockedOf(peer),
    };
    rows.push({ ...base, status: statusLine(base), statusTip: statusTip(base) });
  }
  for (const peer of sync?.peers ?? []) {
    if (used.has(norm(peer.name))) continue;
    const base = {
      key: `peer:${peer.peerId}`,
      name: peer.name,
      client: null,
      peer,
      syncing: peer.state !== "stopped" && peer.state !== "offline" && peer.state !== "paused",
      control: false,
      controlSwitchable: false,
      syncSwitchable: false,
      offline: peer.state === "offline",
      blocked: blockedOf(peer),
    };
    rows.push({ ...base, status: statusLine(base), statusTip: statusTip(base) });
  }
  return rows;
}

/** Ids of the paired devices and sync peers, to notice a device that joined while the Add panel was open. */
export function deviceKeys(rows: DeviceRow[]): Set<string> {
  return new Set(rows.map((row) => row.key));
}
