/** "Share on network": the desktop app's embedded Burrata server (item 73), as the UI sees it. */
export interface ShareClient {
  id: string;
  name: string;
  tier: string;
  guest: boolean;
  lastUsedAt: number | null;
  connected: boolean;
}

export interface ShareStatus {
  running: boolean;
  enabled?: boolean;
  offSavePending?: boolean;
  guestOpen?: boolean;
  guestOpenUntil?: number | null;
  port?: number;
  configuredPort?: number;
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
