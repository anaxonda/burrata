/** View-model helpers for Settings → Devices and Sharing. */

export type SyncCategory = "library" | "history" | "settings" | "connections" | "sources";

export type TrashItem = { kind: string; key: string; label: string; deletedAtMs: number };

export type SyncPeerRow = {
  peerId: string;
  /** Local pairing ID, null for outbound-only links, absent on older hosts. */
  pairedDeviceId?: string | null;
  /** Only local outgoing links with both networks advertised can change this. */
  syncNetwork?: "auto" | "localNetwork" | "tailscale" | null;
  name: string;
  state: "active" | "offline" | "stopped" | string;
  categories: SyncCategory[];
  role?: string;
  hub?: boolean;
  lastSyncAt?: string | null;
  pendingLocal?: number;
  /** What the sync running right now has moved (a long first sync); null when idle. */
  syncing?: { received: number; sent: number; rounds: number; toSend?: number; active?: boolean } | null;
  /** The last exchange ended with more to come; it goes on by itself. */
  incomplete?: boolean;
  /** Hubs that carry this device's changes when there is no direct link (state via-hub). */
  viaHubs?: string[] | null;
  conflictsResolved?: number;
  lastError?: string | null;
  stoppedBy?: "us" | "them" | "removed" | null;
  canLinkAgain?: boolean;
  /** When this link last moved changes (the last time the other device was seen). */
  lastAttemptAt?: string | null;
  /** Some records do not sync although the link works. */
  deliveryWarning?: string | null;
  /** Why the link is not moving right now, in plain words. */
  blockedReason?: string | null;
  /** The one-tap fix: "turnOnSharing" makes this computer visible on the network. */
  blockedFix?: "turnOnSharing" | string | null;
  /** A stopped link this device holds can be taken up again by naming it. */
  canResume?: boolean;
};

export type SyncCandidate = { peer: string; name: string; reachable: boolean; hub: boolean };

export type SyncIncoming = {
  peerId: string;
  name: string;
  categories: SyncCategory[];
  accepted: boolean;
  /** Shown to the owner once the request is accepted. */
  code?: string | null;
  /** This device id is linked here with other keys; accepting needs `replaceIdentity`. */
  identityChanged?: boolean;
  expiresInSeconds?: number;
};

export type DeviceSyncStatus = {
  deviceId?: string;
  name?: string;
  hub?: boolean;
  connectionsEnabled?: boolean;
  syncAiKey?: boolean;
  connectionProviders?: string[] | null;
  peers: SyncPeerRow[];
  candidates?: SyncCandidate[];
  incoming: SyncIncoming[];
  outgoing: { peerId: string; name: string; hub?: boolean; categories: SyncCategory[]; identityChanged?: boolean }[];
  syncedVia?: string[];
  /** Group devices only a hub vouched for: secrets wait for the owner here. */
  pendingApproval?: { deviceId: string; name: string; fingerprint?: string; claimsHub?: boolean }[];
  /** This device's own key fingerprint, to compare with the other device. */
  fingerprint?: string;
  unappliedRecords?: number;
  /** Received changes that could not be written here yet, without source hints. */
  unappliedChanges?: number;
  trash?: TrashItem[];
  /** Notes changed on two devices at once: both texts were kept; newest first. */
  conflictLog?: { total: number; items: { at: string; kind: string; label: string; otherDevice: string; keptBoth: boolean }[] };
  connections?: { provider: string; outcome: string }[];
};

/** The hub to suggest first: a reachable server that is not linked yet. */
export function suggestedHub(status: DeviceSyncStatus): SyncCandidate | null {
  const linked = new Set(status.peers.filter((p) => p.state !== "stopped").map((p) => p.name.toLowerCase()));
  const pending = new Set(status.outgoing.map((o) => o.name.toLowerCase()));
  return (
    (status.candidates ?? []).find(
      (c) => c.hub && c.reachable && !linked.has(c.name.toLowerCase()) && !pending.has(c.name.toLowerCase()),
    ) ?? null
  );
}

export function categoriesLabel(categories: SyncCategory[]): string {
  const labels: Record<SyncCategory, string> = { library: "Library data", history: "Play history", settings: "Settings", connections: "Connections", sources: "Source matches" };
  const names = categories.map((c) => labels[c] ?? c);
  return names.join(" and ") || "Nothing";
}

/** What a working link has not finished yet, for the device's line; empty when all is done. */
export function unfinishedLine(peer: SyncPeerRow): string {
  if (peer.state !== "active") return "";
  const { active = false, received = 0, sent = 0, toSend = 0 } = peer.syncing ?? {};
  // An ordinary exchange is over in a moment; only a long one is worth telling.
  if ((peer.incomplete || (active && toSend > 500)) && received + sent > 0)
    return `Still syncing · ${received.toLocaleString("en-US")} received, ${sent.toLocaleString("en-US")} sent`;
  return peer.incomplete ? "Not everything is synced yet · continues by itself" : "";
}

/** Received changes this device could not apply. Records of a running sync wait too, but only for a moment. */
export function unappliedLine(status: DeviceSyncStatus | null): string {
  const waiting = status?.unappliedChanges ?? 0;
  if (!waiting) return "";
  return `${waiting.toLocaleString("en-US")} received change${waiting === 1 ? "" : "s"} not applied yet · tries again at every sync`;
}

export function peerLine(peer: SyncPeerRow, now = Date.now()): string {
  if (peer.state === "via-hub") return `Syncs through ${(peer.viaHubs ?? []).join(", ") || "the hub"}. No direct link is needed.`;
  if (peer.state === "stopped") return `${peer.blockedReason ?? "Stopped."} Nothing was deleted.`;
  if (peer.state === "offline") return "Offline. Changes are kept and sent when it is back.";
  if (peer.syncing) {
    const { received, sent } = peer.syncing;
    const moved = [`${received.toLocaleString("en-US")} received`, `${sent.toLocaleString("en-US")} sent`];
    const left = peer.syncing.toSend ?? peer.pendingLocal ?? 0;
    const waiting = left > 0 ? ` · ${left.toLocaleString("en-US")} still to send` : "";
    return `Syncing: ${moved.join(", ")}${waiting}`;
  }
  const pending = peer.pendingLocal ?? 0;
  const when = peer.lastSyncAt ? ago(Date.parse(peer.lastSyncAt), now) : "not yet";
  const parts = [`Last sync ${when}`];
  if (pending > 0) parts.push(`${pending} change${pending === 1 ? "" : "s"} waiting`);
  if ((peer.conflictsResolved ?? 0) > 0) parts.push(`${peer.conflictsResolved} conflict${peer.conflictsResolved === 1 ? "" : "s"} resolved`);
  return parts.join(" · ");
}

export function syncedViaLine(status: DeviceSyncStatus): string | null {
  const hubs = status.syncedVia ?? [];
  return hubs.length ? `Synced via ${hubs.join(", ")}` : null;
}

/** Human outcome words for the connections category; no secret ever reaches the UI. */
export function outcomeLabel(provider: string, outcome: string): string {
  const name = provider === "lyrics_translation" ? "AI key" : provider === "setlistfm" ? "setlist.fm key" : provider === "youtube" ? "YouTube" : provider.charAt(0).toUpperCase() + provider.slice(1);
  switch (outcome) {
    case "created-key": return `${name}: signed in with a new key for this device`;
    case "copied": return `${name}: copied`;
    case "copied-with-note": return `${name}: copied from the other device. Sign in again here to get your own.`;
    case "kept-existing": return `${name}: already set up here, kept`;
    case "waiting-for-approval": return `${name}: waiting for you to approve the device that shares it (see Devices and Sharing)`;
    case "sign-in-needed": return `Sign in to ${name} on this device`;
    default: return `${name}: ${outcome}`;
  }
}

function ago(then: number, now: number): string {
  const seconds = Math.max(0, Math.round((now - then) / 1000));
  if (seconds < 60) return "just now";
  if (seconds < 3600) return `${Math.round(seconds / 60)} min ago`;
  if (seconds < 86400) return `${Math.round(seconds / 3600)} h ago`;
  return `${Math.round(seconds / 86400)} d ago`;
}
