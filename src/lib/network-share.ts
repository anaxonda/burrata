/** "Share on network": the desktop app's embedded Burrata server (item 73), as the UI sees it. */
/** What a paired device may do: its kind (set when it paired), its switches and which switches exist for that kind. */
export interface DeviceAccess {
  deviceType: "app" | "browser" | "server";
  summary: string;
  permissions: {
    library?: { mode: string };
    editPlaylists?: { mode: string };
    exportPlaylists?: boolean;
    playback?: string;
    saveToDevice?: boolean;
    downloadOnServer?: boolean;
    syncLibrary?: boolean;
    syncConnections?: boolean;
    settings?: boolean;
    connections?: boolean;
    delete?: boolean;
  };
  available: Record<"library" | "playback" | "downloads" | "syncLibrary" | "syncConnections" | "settings" | "connections" | "delete", boolean>;
}

export interface ShareClient {
  /** What this device may do (never shown as a level). */
  access?: DeviceAccess;
  id: string;
  name: string;
  tier: string;
  guest: boolean;
  lastUsedAt: number | null;
  connected: boolean;
  /** The owner allowed this one device to sync the library and connections. */
  syncAllowed?: boolean;
  /** The device asked for sync access and waits for Accept or Decline. */
  syncRequested?: boolean;
}

export interface ShareStatus {
  running: boolean;
  enabled?: boolean;
  offSavePending?: boolean;
  guestOpen?: boolean;
  guestOpenUntil?: number | null;
  port?: number;
  configuredPort?: number;
  /** The user picked the port under Advanced (else it is chosen automatically). */
  portChosen?: boolean;
  /** Party guest links over plain HTTP on the local network are switched on. */
  plainHttpEnabled?: boolean;
  plainHttp?: {
    /** Guests are given a plain-HTTP link (running, with an address phones can open). */
    enabled?: boolean;
    running?: boolean;
    url?: string | null;
    port?: number | null;
    /** The guest listener could not start (for example every port was busy). */
    error?: string | null;
    /** Why it runs without a guest link (no local network address). */
    reason?: string | null;
  };
  url?: string | null;
  urls?: string[];
  fingerprint?: string;
  acknowledged?: boolean;
  connected?: number;
  clients?: ShareClient[];
  /** Party mode is on (reserved; the indicator has its own colour for it). */
  party?: boolean;
  error?: string;
  tls?: { state?: string; kind?: string | null; message?: string; caUrl?: string | null };
}

export interface ShareInvite {
  role: "owner" | "guest";
  code: string;
  display: string;
  expiresInSeconds: number;
  /** Unix seconds when the link stops working. */
  expiresAt: number;
  singleUse: boolean;
  networkWide?: boolean;
  guestOpenUntil?: number | null;
  url: string | null;
  link: string | null;
  appLink: string | null;
  fingerprint: string;
  qrSvg: string | null;
  appQrSvg: string | null;
}

/** The ports offered under Advanced; anything else is "Custom…". */
export const PORT_CHOICES = [8787, 8443, 9443, 8080] as const;

/**
 * The one line the default Share view may show, or null when nothing needs
 * doing. It follows the server's own certificate state, never a stale one.
 */
export function shareStatusLine(status: ShareStatus): string | null {
  if (!status.running) return null;
  const tls = status.tls;
  switch (tls?.state) {
    case "needsTrust":
      return "One more step: approve the connection once on each device you pair.";
    case "unavailable":
      return "Browsers cannot connect yet. Burrata apps can still pair.";
    default:
      return null;
  }
}

/**
 * A plain-HTTP guest link that was asked for but cannot be given, and why;
 * null when it works or was not asked for. Party links then use HTTPS.
 */
export function plainHttpLine(status: ShareStatus): string | null {
  if (!status.running || status.plainHttpEnabled === false) return null;
  const plain = status.plainHttp;
  if (plain?.error) return `${plain.error}. Guest links use HTTPS.`;
  if (plain?.enabled === false && plain.reason) return `${plain.reason.charAt(0).toUpperCase()}${plain.reason.slice(1)}.`;
  return null;
}

/** The first bytes of a certificate fingerprint ("SHA256:AB:CD:..."), for comparing by eye. */
export function shortFingerprint(fingerprint: string | undefined | null): string {
  const hex = (fingerprint ?? "").replace(/^SHA256:/i, "");
  const parts = hex.split(":").filter(Boolean);
  return parts.length > 6 ? `${parts.slice(0, 6).join(":")}…` : parts.join(":");
}

export type ShareIndicatorState = "off" | "sharing" | "party";

export const indicatorState = (status: ShareStatus | null): ShareIndicatorState =>
  !status?.running ? "off" : status.party ? "party" : "sharing";

export function indicatorLabel(status: ShareStatus | null): string {
  const connected = status?.connected ?? 0;
  const count = `${connected} connected`;
  switch (indicatorState(status)) {
    case "party":
      return `Party mode on · ${count}`;
    case "sharing":
      return `Sharing on network · ${count}`;
    default:
      return "Not sharing";
  }
}

/** Mm:ss left until `expiresAt` (unix seconds); null once it has passed. */
export function remaining(expiresAt: number, nowMs: number): string | null {
  const left = Math.floor(expiresAt - nowMs / 1000);
  if (left <= 0) return null;
  const hours = Math.floor(left / 3600);
  const minutes = Math.floor((left % 3600) / 60);
  const seconds = left % 60;
  const two = (n: number) => String(n).padStart(2, "0");
  return hours ? `${hours}:${two(minutes)}:${two(seconds)}` : `${minutes}:${two(seconds)}`;
}
