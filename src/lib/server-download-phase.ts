/**
 * How a download on the server is shown: queued, downloading, importing (into
 * Lidarr), available (in Jellyfin) or failed. The server reports a download
 * job's state and, when Lidarr or Jellyfin are set up, import status events
 * (`server-download-status`); without them a finished download is simply
 * "downloaded".
 */
export type ServerPhase =
  | "matching"
  | "queued"
  | "downloading"
  | "downloaded"
  | "importing"
  | "available"
  | "failed"
  | "partial"
  | "cancelled";

/** What `server-download-status` carries. `skipped` means nothing is set up to import or announce. */
export type ImportStatus = "queued" | "downloading" | "importing" | "available" | "failed" | "skipped";

export interface ImportReport {
  status: ImportStatus;
  message?: string | null;
}

export const PHASE_LABELS: Record<ServerPhase, string> = {
  matching: "Finding sources",
  queued: "Queued",
  downloading: "Downloading",
  downloaded: "Downloaded",
  importing: "Importing",
  available: "Available in Jellyfin",
  failed: "Failed",
  partial: "Partly downloaded",
  cancelled: "Cancelled",
};

const WAITING = new Set(["queued", "waiting_for_peer", "waiting_for_source", "waiting_for_playback"]);

/** The phase of one download job, given the import status the server reported for it, if any. */
export function jobPhase(jobState: string, report?: ImportReport | null): ServerPhase {
  if (jobState === "completed") {
    switch (report?.status) {
      case "importing":
      case "available":
      case "failed":
        return report.status;
      default:
        return "downloaded";
    }
  }
  if (jobState === "failed" || jobState === "interrupted") return "failed";
  if (jobState === "cancelled") return "cancelled";
  return WAITING.has(jobState) ? "queued" : "downloading";
}

export interface OperationSummary {
  state: string;
  counts?: { completed?: number; requested?: number } | null;
}

/** The phase of an album or playlist operation; `reports` are the import reports of its jobs. */
export function operationPhase(operation: OperationSummary, reports: ImportReport[]): ServerPhase {
  switch (operation.state) {
    case "matching":
      return "matching";
    case "downloading":
      return "downloading";
    case "cancelled":
      return "cancelled";
    case "failed":
      return "failed";
    case "completed":
    case "partial": {
      const finished = operation.state === "completed" ? jobsDone(reports) : "partial";
      return finished;
    }
    default:
      return "queued";
  }
}

function jobsDone(reports: ImportReport[]): ServerPhase {
  if (reports.some((r) => r.status === "failed")) return "failed";
  if (reports.some((r) => r.status === "importing")) return "importing";
  if (reports.some((r) => r.status === "available")) return "available";
  return "downloaded";
}

export const isActivePhase = (phase: ServerPhase): boolean =>
  phase === "matching" || phase === "queued" || phase === "downloading" || phase === "importing";
