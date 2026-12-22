import { randomUuid } from "./uuid";
/** Shape of the backend `youtube_support_status` / `youtube-support-state` payload (fields used by the UI). */
export interface YoutubeSupportStatus {
  activeVersion: string | null;
  managedVersion?: string | null;
  activeSource?: "bundled" | "managed";
  /** From the cached stable check; null until a check has succeeded. */
  updateAvailable?: boolean | null;
  latestVersion?: string | null;
  lastCheckedAtMs?: number | null;
  lastCheckMessage?: string | null;
  autoUpdate?: boolean;
  autoUpdateMessage?: string | null;
  /** Repeated extraction failures suggest the installed yt-dlp is outdated. */
  suspectOutdated?: boolean;
}

export type YoutubeUpdateProgress =
  | { stage: "checking" | "verifying" }
  | { stage: "downloading"; receivedBytes: number; totalBytes: number | null };

/** Settings navigation badge: an update is available or the extractor looks outdated. */
export function youtubeSupportNeedsAttention(status: YoutubeSupportStatus | null | undefined): boolean {
  return Boolean(status && (status.updateAvailable === true || status.suspectOutdated === true));
}

export function youtubeProgressLabel(progress: YoutubeUpdateProgress | null): string {
  if (!progress) return "Updating YouTube support…";
  if (progress.stage === "checking") return "Checking for a YouTube support update…";
  if (progress.stage !== "downloading") return "Verifying the update…";
  const { receivedBytes, totalBytes } = progress;
  if (totalBytes && totalBytes > 0) return `Downloading YouTube support… ${Math.round(Math.min(receivedBytes / totalBytes, 1) * 100)}%`;
  return `Downloading YouTube support… ${(receivedBytes / 1024 / 1024).toFixed(1)} MiB`;
}

function ago(ms: number): string {
  const minutes = Math.max(0, Math.round(ms / 60_000));
  if (minutes < 1) return "just now";
  if (minutes < 60) return `${minutes} minute${minutes === 1 ? "" : "s"} ago`;
  const hours = Math.round(minutes / 60);
  if (hours < 48) return `${hours} hour${hours === 1 ? "" : "s"} ago`;
  const days = Math.round(hours / 24);
  return `${days} days ago`;
}

/** "Last checked 3 hours ago: yt-dlp is up to date." or an explanation when never checked. */
export function lastCheckSummary(status: YoutubeSupportStatus | null | undefined, now = Date.now()): string {
  if (!status?.lastCheckedAtMs) return "Not checked yet. Burrata checks automatically shortly after it starts and once a day.";
  const when = `Last checked ${ago(now - status.lastCheckedAtMs)}`;
  const result = status.updateAvailable === true && status.latestVersion
    ? `yt-dlp ${status.latestVersion} is available.`
    : status.lastCheckMessage?.trim() || (status.updateAvailable === false ? "yt-dlp is up to date." : "");
  return result ? `${when}: ${result}` : `${when}.`;
}

export type YoutubeUpdateOutcome =
  | { kind: "updated"; version: string | null }
  | { kind: "current"; version: string | null }
  | { kind: "external" }
  | { kind: "failed"; message: string };

export interface YoutubeUpdateDeps {
  call: <T>(command: string, args?: Record<string, unknown>) => Promise<T>;
  listen: <T>(event: string, handler: (event: { payload: T }) => void) => Promise<() => void>;
  onProgress?: (progress: YoutubeUpdateProgress) => void;
  newOperationId?: () => string;
}

const EXTERNAL_YTDLP = /externally managed/i;

/**
 * Check the stable channel, then install a newer release with live progress.
 * The backend verifies checksums, probes the new build and rolls back on failure.
 */
export async function updateYoutubeSupport(deps: YoutubeUpdateDeps): Promise<YoutubeUpdateOutcome> {
  const operationId = (deps.newOperationId ?? randomUuid)();
  let unlisten: (() => void) | undefined;
  try {
    unlisten = await deps.listen<{ operationId: string; progress: YoutubeUpdateProgress }>("youtube-support-update-progress", ({ payload }) => {
      if (payload.operationId === operationId) deps.onProgress?.(payload.progress);
    });
    deps.onProgress?.({ stage: "checking" });
    const check = await deps.call<{ available: boolean; version: string | null }>("youtube_support_check", { channel: "stable" });
    if (!check.available) {
      const status = await deps.call<YoutubeSupportStatus>("youtube_support_status");
      return { kind: "current", version: status.activeVersion };
    }
    const status = await deps.call<YoutubeSupportStatus>("youtube_support_update", { channel: "stable", operationId });
    return { kind: "updated", version: status.activeVersion };
  } catch (cause) {
    const message = cause instanceof Error ? cause.message : String(cause);
    return EXTERNAL_YTDLP.test(message) ? { kind: "external" } : { kind: "failed", message };
  } finally {
    unlisten?.();
  }
}

/** One-line result for a toast. */
export function youtubeOutcomeMessage(outcome: YoutubeUpdateOutcome): string {
  switch (outcome.kind) {
    case "updated": return outcome.version ? `YouTube support updated to yt-dlp ${outcome.version}.` : "YouTube support updated.";
    case "current": return "YouTube support is already up to date. This failure is probably not caused by an outdated yt-dlp.";
    case "external": return "Burrata uses a yt-dlp you manage yourself. Update it outside Burrata.";
    case "failed": return `Could not update YouTube support: ${outcome.message}`;
  }
}
