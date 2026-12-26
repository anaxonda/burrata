import { transport } from "./transport";
import {
  isActivePhase,
  jobPhase,
  operationPhase,
  type ImportReport,
  type ImportStatus,
  type ServerPhase,
} from "./server-download-phase";
import { hostIsThisPhone, serverClient, serverLabel } from "./server-downloads";
import type { DownloadJob } from "./types";

export interface ServerDownloadItem {
  id: string;
  kind: "track" | "album" | "playlist";
  title: string;
  detail: string;
  phase: ServerPhase;
  /** Why it failed, or the server's note on the import. */
  message: string | null;
  /** 0..1 while downloading. */
  progress: number | null;
  createdAt: string;
  /** Tracks finished of tracks requested, for albums and playlists. */
  counts: { done: number; total: number } | null;
  operationId?: string;
  jobId?: string;
  /** Where it was queued, from the record only: no recorded destination means this device. */
  where: string;
  fileMissing: boolean;
}

/** "On <server>" only for a job recorded as queued on a server; everything else is this device. */
export function whereLabel(destination: unknown, server?: string | null): string {
  return destination === "server" ? (server?.trim() && !hostIsThisPhone() ? `On ${server.trim()}` : serverLabel()) : "This device";
}

interface OperationSummary {
  operationId: string;
  kind: "album" | "playlist";
  name: string;
  createdAt: string;
  destination?: string | null;
  state: string;
  counts: { requested?: number; completed?: number; jobFailed?: number; skipped?: number; failed?: number };
}

interface OperationTrack {
  jobId?: string | null;
  job?: { state?: string; progress?: number; error?: string | null } | null;
  reason?: string | null;
  state?: string;
  /** Persisted library handoff verdict, so it survives a reload without events. */
  importStatus?: string | null;
  jellyfin?: string | null;
  importDone?: boolean | null;
}

interface OperationFull extends OperationSummary {
  tracks?: OperationTrack[];
}

type ServerJob = DownloadJob;

const IMPORT_STATUSES = new Set<ImportStatus>(["queued", "downloading", "importing", "available", "failed", "skipped"]);

/** The report persisted on an operation track, when it carries one. */
function persistedTrackReport(track: OperationTrack): ImportReport | null {
  if (track.importStatus === "available" && track.jellyfin !== "verified") {
    return { status: track.importDone === false ? "importing" : "skipped" };
  }
  if (typeof track.importStatus === "string" && IMPORT_STATUSES.has(track.importStatus as ImportStatus)) {
    return { status: track.importStatus as ImportStatus };
  }
  if (track.importDone === false) return { status: "importing" };
  return null;
}

/** Persisted status wins after a reload; a matching live event can still supply its message. */
function trackReport(track: OperationTrack, reports: Map<string, ImportReport>): ImportReport | null {
  const event = track.jobId ? reports.get(track.jobId) : undefined;
  const report = persistedTrackReport(track) ?? event ?? null;
  if (!report) return null;
  const message = event?.status === report.status ? event.message : undefined;
  return message === undefined ? report : { ...report, message };
}

/** The persisted import state carried by a `download_jobs` row. */
function persistedJobReport(job: ServerJob): ImportReport | null {
  switch (job.import?.status) {
    case "imported":
      return { status: job.import.jellyfinVerified === true ? "available" : "skipped" };
    case "failed":
      return { status: "failed", message: job.import.message ?? null };
    case "running":
    case "pending":
      return { status: "importing" };
    default:
      return null;
  }
}

function jobReport(job: ServerJob, reports: Map<string, ImportReport>): ImportReport | null {
  const event = reports.get(job.id);
  const report = persistedJobReport(job) ?? event ?? null;
  if (!report) return null;
  const message = event?.status === report.status ? event.message : undefined;
  return message === undefined ? report : { ...report, message };
}

const EVENTS = ["server-download-status", "download-progress", "download-operation"] as const;
const REFRESH_DEBOUNCE_MS = 250;
const POLL_MS = 4000;
/** Operation details asked for at once: a long history must not arrive as one burst. */
export const DETAIL_REQUEST_LIMIT = 4;

/** Pure: the item for one operation, given its job reports. */
export function operationItem(operation: OperationFull, reports: Map<string, ImportReport>): ServerDownloadItem {
  const tracks = operation.tracks ?? [];
  const jobReports = tracks.flatMap((t) => {
    const report = trackReport(t, reports);
    return report ? [report] : [];
  });
  const phase = operationPhase(operation, jobReports);
  const failure = jobReports.find((r) => r.status === "failed")?.message
    ?? tracks.find((t) => t.job?.error)?.job?.error
    ?? tracks.find((t) => t.reason && (t.state === "failed" || t.state === "skipped"))?.reason
    ?? null;
  const progressed = tracks.map((t) => t.job?.progress).filter((p): p is number => typeof p === "number");
  const total = operation.counts.requested ?? tracks.length;
  return {
    id: `op:${operation.operationId}`,
    kind: operation.kind,
    title: operation.name,
    detail: operation.kind === "album" ? "Album" : "Playlist",
    phase,
    message: phase === "failed" || phase === "partial" ? failure : jobReports.find((r) => r.message)?.message ?? null,
    progress: phase === "downloading" && progressed.length && total ? progressed.reduce((a, b) => a + b, 0) / total : null,
    createdAt: operation.createdAt,
    counts: { done: operation.counts.completed ?? 0, total },
    operationId: operation.operationId,
    where: whereLabel(operation.destination),
    fileMissing: false,
  };
}

/** Pure: the item for one single-track job. */
export function jobItem(job: ServerJob, reports: Map<string, ImportReport>): ServerDownloadItem {
  const report = jobReport(job, reports);
  const phase = jobPhase(job.state, report);
  return {
    id: `job:${job.id}`,
    kind: "track",
    title: job.track.title || "Untitled recording",
    detail: job.track.artist,
    phase,
    message: phase === "failed" ? (report?.status === "failed" ? report.message : job.error) ?? null : report?.message ?? null,
    progress: phase === "downloading" ? job.progress : null,
    createdAt: job.createdAt,
    counts: null,
    jobId: job.id,
    where: whereLabel(job.destination ?? (job.track.provenance as Record<string, unknown>)?.downloadDestination, job.server),
    fileMissing: job.fileMissing === true,
  };
}

const MAX_REPORTS = 200;

/**
 * Follows the downloads running on the server: single tracks (download jobs)
 * and albums/playlists (operations), with the import status the server
 * reports on its event stream.
 */
export class ServerDownloadTracker {
  items = $state.raw<ServerDownloadItem[]>([]);
  error = $state("");
  private reports = new Map<string, ImportReport>();
  /** The full detail of finished operations, reused while their summary is unchanged (one request per operation per refresh otherwise). */
  private details = new Map<string, { signature: string; full: OperationFull }>();
  /** Jobs with a new import verdict since the last refresh. */
  private changedJobs = new Set<string>();
  private stops: (() => void)[] = [];
  private timer: ReturnType<typeof setTimeout> | null = null;
  private poll: ReturnType<typeof setInterval> | null = null;
  private running = false;
  private refreshing: Promise<void> | null = null;

  /** Start following (idempotent). Returns a function that stops it. */
  start(): () => void {
    if (this.running || !serverClient()) return () => {};
    this.running = true;
    for (const event of EVENTS) {
      void transport()
        .listen<Record<string, unknown>>(event, (message) => {
          if (event === "server-download-status") this.noteStatus(message.payload);
          this.scheduleRefresh();
        })
        .then((stop) => (this.running ? this.stops.push(stop) : stop()))
        .catch(() => {});
    }
    this.poll = setInterval(() => {
      if (this.items.some((item) => isActivePhase(item.phase))) void this.refresh();
    }, POLL_MS);
    void this.refresh();
    return () => this.stop();
  }

  stop(): void {
    this.running = false;
    for (const stop of this.stops.splice(0)) stop();
    if (this.timer) clearTimeout(this.timer);
    if (this.poll) clearInterval(this.poll);
    this.timer = this.poll = null;
    this.reports.clear();
    this.changedJobs.clear();
  }

  private noteStatus(payload: unknown): void {
    const { jobId, status, message } = (payload ?? {}) as { jobId?: string; status?: ImportStatus; message?: string | null };
    if (typeof jobId === "string" && typeof status === "string") {
      this.reports.delete(jobId);
      this.reports.set(jobId, { status, message });
      // Bounded: only recent jobs need a live report; older ones are in the persisted job state.
      while (this.reports.size > MAX_REPORTS) this.reports.delete(this.reports.keys().next().value as string);
      // An import verdict can change what a finished operation's tracks show.
      this.changedJobs.add(jobId);
    }
  }

  private scheduleRefresh(): void {
    if (this.timer) return;
    this.timer = setTimeout(() => {
      this.timer = null;
      void this.refresh();
    }, REFRESH_DEBOUNCE_MS);
  }

  refresh(): Promise<void> {
    this.refreshing ??= this.load().finally(() => (this.refreshing = null));
    return this.refreshing;
  }

  private async load(): Promise<void> {
    const http = serverClient();
    if (!http) return;
    try {
      const [jobs, operations] = await Promise.all([
        http.callTool<{ items: ServerJob[] }>("download_jobs", { limit: 100 }),
        http.callTool<{ items: OperationSummary[] }>("list_download_operations"),
      ]);
      this.dropChangedDetails(jobs.items);
      // The first list does not wait for the details. A finished operation's phase needs them, so
      // only running ones are in it: nothing shown early is wrong.
      if (!this.items.length) {
        this.publish(operations.items.filter((op) => !["completed", "partial", "failed", "cancelled"].includes(op.state)), jobs.items);
      }
      const full: OperationFull[] = new Array(operations.items.length);
      let next = 0;
      await Promise.all(Array.from({ length: Math.min(DETAIL_REQUEST_LIMIT, full.length) }, async () => {
        while (next < full.length) {
          const at = next++;
          full[at] = await this.operationDetail(http, operations.items[at]);
        }
      }));
      const listed = new Set(operations.items.map((op) => op.operationId));
      for (const id of this.details.keys()) if (!listed.has(id)) this.details.delete(id);
      this.publish(full, jobs.items);
      this.error = "";
    } catch (failure) {
      this.error = failure instanceof Error ? failure.message : String(failure);
    }
  }

  private publish(operations: OperationFull[], jobs: ServerJob[]): void {
    const grouped = new Set(
      operations.flatMap((op) => (op.tracks ?? []).map((t) => t.jobId).filter((id): id is string => Boolean(id))),
    );
    const singles = jobs.filter(
      (job) => !grouped.has(job.id) && !(job.track.provenance as Record<string, unknown>)?.downloadOperationId,
    );
    this.items = [
      ...operations.map((op) => operationItem(op, this.reports)),
      ...singles.map((job) => jobItem(job, this.reports)),
    ].sort((a, b) => b.createdAt.localeCompare(a.createdAt));
  }

  /** Forget the cached detail of the finished operations a changed job belongs to, and no others. */
  private dropChangedDetails(jobs: ServerJob[]): void {
    for (const jobId of this.changedJobs) {
      let found = false;
      for (const [id, { full }] of this.details) {
        if (full.tracks?.some((track) => track.jobId === jobId)) { this.details.delete(id); found = true; }
      }
      if (found) continue;
      const job = jobs.find((entry) => entry.id === jobId);
      const operationId = (job?.track.provenance as Record<string, unknown> | null | undefined)?.downloadOperationId;
      if (typeof operationId === "string") this.details.delete(operationId);
      // A job nothing here knows about could belong to any of them.
      else if (!job) this.details.clear();
    }
    this.changedJobs.clear();
  }

  private async operationDetail(http: NonNullable<ReturnType<typeof serverClient>>, op: OperationSummary): Promise<OperationFull> {
    const finished = ["completed", "failed", "cancelled"].includes(String(op.state));
    const signature = JSON.stringify([op.state, op.counts]);
    const cached = this.details.get(op.operationId);
    if (finished && cached?.signature === signature) return cached.full;
    try {
      const full = await http.callTool<OperationFull>("get_download_operation", { operationId: op.operationId });
      if (finished) this.details.set(op.operationId, { signature, full });
      else this.details.delete(op.operationId);
      return full;
    } catch {
      return op as OperationFull;
    }
  }

  async cancel(item: ServerDownloadItem): Promise<void> {
    const http = serverClient();
    if (!http) return;
    if (item.operationId) await http.callTool("cancel_download_operation", { operationId: item.operationId });
    else if (item.jobId) await http.callTool("cancel_download", { jobId: item.jobId });
    await this.refresh();
  }

  async retry(item: ServerDownloadItem): Promise<void> {
    const http = serverClient();
    if (!http) return;
    if (item.operationId) await http.callTool("retry_download_operation", { operationId: item.operationId });
    else if (item.jobId) await http.callTool("retry_download", { jobId: item.jobId });
    this.reports.delete(item.jobId ?? "");
    await this.refresh();
  }
}

export const serverDownloads = new ServerDownloadTracker();
