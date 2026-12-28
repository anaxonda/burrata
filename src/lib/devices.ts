/** View model for Settings → Devices and Sharing: one list of every paired, linked or synced device. */
import type { ShareClient } from "./network-share";
import { unappliedLine, unfinishedLine, type DeviceSyncStatus, type SyncPeerRow } from "./device-sync";

export interface DeviceRow {
  /** Stable key for the list. */
  key: string;
  name: string;
  /** The paired-device record on this computer (it can be renamed, switched and revoked). */
  client: ShareClient | null;
  /** The device-sync link. */
  peer: SyncPeerRow | null;
  /** Whether syncing is enabled, independent of connectivity or progress. */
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
  /** The link works, but something is not synced or not applied yet. */
  unfinished?: string;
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

/** A scoped permission response supersedes the old all-or-nothing grant. */
export function clientSyncEnabled(client: ShareClient): boolean {
  const p = client.access?.permissions;
  return p ? Boolean(p.syncLibrary || p.syncConnections) : Boolean(client.syncAllowed);
}

function statusLine(row: Omit<DeviceRow, "status">): string {
  if (row.client?.access) return row.client.access.summary;
  const parts: string[] = [];
  if (!row.client) parts.push("Remote");
  if (row.syncing || row.peer || row.syncSwitchable) parts.push(row.syncing ? "Sync on" : "Sync off");
  if (row.control) parts.push(row.client?.tier === "manage" || row.client?.tier === "admin" ? "Full access" : "Can play music here");
  if (!parts.length) parts.push(row.client?.connected ? "Connected" : "Paired");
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

function blockedOf(peer: SyncPeerRow | null, name: string): DeviceRow["blocked"] {
  if (!peer?.blockedReason || peer.state === "stopped") return undefined;
  return { reason: peer.blockedReason, fix: peer.blockedFix ?? null, waiting: waitingLine(name, peer.lastAttemptAt ?? peer.lastSyncAt) };
}

/** The app's own WebView session on its embedded daemon (`embedded-app:<id>`): this app itself, not a paired device. */
export const isOwnAppSession = (client: Pick<ShareClient, "name">): boolean => client.name.startsWith("embedded-app:");

/** Which device's line tells about received changes that could not be applied: what a hub passes on is the most. */
function noteUnfinished(rows: DeviceRow[], sync: DeviceSyncStatus | null): DeviceRow[] {
  for (const row of rows) if (row.peer) row.unfinished = unfinishedLine(row.peer) || undefined;
  const line = unappliedLine(sync), linked = rows.filter((row) => row.peer?.state === "active" || row.peer?.state === "offline");
  const shown = linked.find((row) => row.peer!.hub) ?? linked[0];
  if (line && shown) shown.unfinished = [shown.unfinished, line].filter(Boolean).join(" · ");
  return rows;
}

/** Merge paired devices and sync links by local pairing ID; guests and the app's own session are never listed. */
export function buildDeviceRows(clients: ShareClient[], sync: DeviceSyncStatus | null): DeviceRow[] {
  const peers = sync?.peers ?? [];
  const paired = clients.filter((c) => !c.guest && !isOwnAppSession(c));
  // Only older hosts omit the ID. A name must be unique on both sides to be useful.
  function legacyMatch(client: ShareClient) {
    const name = norm(client.name);
    if (!name || paired.some((c) => c.id !== client.id && norm(c.name) === name)) return null;
    const matches = peers.filter((p) => p.pairedDeviceId === undefined && norm(p.name) === name);
    return matches.length === 1 ? matches[0] : null;
  }
  const used = new Set<string>();
  const rows: DeviceRow[] = [];
  for (const client of paired) {
    const peer = peers.find((p) => p.pairedDeviceId === client.id) ?? legacyMatch(client);
    if (peer) used.add(peer.peerId);
    const syncing = clientSyncEnabled(client) || (peer !== null && peer.state !== "stopped");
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
      blocked: blockedOf(peer, client.name),
    };
    rows.push({ ...base, status: statusLine(base), statusTip: statusTip(base) });
  }
  for (const peer of peers) {
    if (used.has(peer.peerId)) continue;
    const base = {
      key: `peer:${peer.peerId}`,
      name: peer.name,
      client: null,
      peer,
      syncing: peer.state !== "stopped",
      control: false,
      controlSwitchable: false,
      syncSwitchable: false,
      offline: peer.state === "offline",
      blocked: blockedOf(peer, peer.name),
    };
    rows.push({ ...base, status: statusLine(base), statusTip: statusTip(base) });
  }
  return noteUnfinished(rows, sync);
}

/** Ids of the paired devices and sync peers, to notice a device that joined while the Add panel was open. */
export function deviceKeys(rows: DeviceRow[]): Set<string> {
  return new Set(rows.map((row) => row.key));
}
