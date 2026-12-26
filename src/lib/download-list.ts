import { hostIsThisPhone, hostName } from "./server-downloads";
import type { DownloadJob } from "./types";
import { downloadSourceLabel, downloadTitle } from "./download-display";

export type StatusFilter = "all" | "queued" | "downloading" | "completed" | "failed" | "cancelled" | "interrupted" | "missing";
export const STATUS_FILTERS: readonly { id: StatusFilter; label: string }[] = [
  { id: "all", label: "All" },
  { id: "queued", label: "Queued" },
  { id: "downloading", label: "Downloading" },
  { id: "completed", label: "Done" },
  { id: "failed", label: "Failed" },
  { id: "cancelled", label: "Cancelled" },
  { id: "interrupted", label: "Interrupted" },
  { id: "missing", label: "File missing" },
];

const QUEUED = new Set(["queued", "waiting_for_peer", "waiting_for_source", "waiting_for_playback"]);
const WORKING = new Set(["downloading", "identifying", "validating", "tagging", "publishing", "finalizing", "stalled"]);

/** The status a row shows, from the job alone. */
export function rowStatus(job: DownloadJob): { kind: "queued" | "downloading" | "done" | "failed" | "cancelled" | "missing"; label: string } {
  if (job.fileMissing) return { kind: "missing", label: "File missing" };
  if (job.state === "completed") {
    if (job.import?.status !== "failed") return { kind: "done", label: "Done" };
    const why = job.import.message?.trim();
    return { kind: "done", label: why ? `Done · Import failed: ${why}` : "Done · Import failed" };
  }
  if (job.state === "failed" || job.state === "interrupted") {
    const reason = job.error?.trim();
    return { kind: "failed", label: reason ? `Failed: ${reason}` : job.state === "interrupted" ? "Interrupted" : "Failed" };
  }
  if (job.state === "cancelled") return { kind: "cancelled", label: "Cancelled" };
  if (WORKING.has(job.state)) return { kind: "downloading", label: `Downloading ${Math.round(job.progress)}%` };
  if (QUEUED.has(job.state)) return { kind: "queued", label: "Queued" };
  return { kind: "queued", label: job.state };
}

/** "On <server name>" for a job recorded as queued on a server; nothing otherwise. */
export function serverNote(job: DownloadJob): string {
  if (job.destination !== "server") return "";
  return job.server?.trim() && !hostIsThisPhone() ? `On ${job.server.trim()}` : `On ${hostName()}`;
}

export const jobAlbum = (job: DownloadJob) => job.track.album?.trim() ?? "";
export const jobFormat = (job: DownloadJob) => {
  const formats = job.candidate.formats ?? [];
  return (formats.find(format => format.id === job.formatId) ?? formats[0])?.extension?.toLowerCase() ?? "";
};

export type DateFilter = "any" | "day" | "week" | "month";
export interface ListFilters { query: string; source: string; artist: string; album: string; format: string; date: DateFilter }
export const NO_FILTERS: ListFilters = { query: "", source: "", artist: "", album: "", format: "", date: "any" };
export const DATE_MS: Record<Exclude<DateFilter, "any">, number> = { day: 864e5, week: 7 * 864e5, month: 30 * 864e5 };

export function filterJobs(jobs: readonly DownloadJob[], filters: ListFilters, now = Date.now()): DownloadJob[] {
  const query = filters.query.trim().toLowerCase();
  return jobs.filter(job => {
    if (filters.source && downloadSourceLabel(job) !== filters.source) return false;
    if (filters.artist && job.track.artist !== filters.artist) return false;
    if (filters.album && jobAlbum(job) !== filters.album) return false;
    if (filters.format && jobFormat(job) !== filters.format) return false;
    if (filters.date !== "any" && now - Date.parse(job.createdAt) > DATE_MS[filters.date]) return false;
    if (query && ![downloadTitle(job), job.track.artist, jobAlbum(job), downloadSourceLabel(job)].some(text => text.toLowerCase().includes(query))) return false;
    return true;
  });
}

/** Distinct non-empty values of a facet, sorted. */
export const facet = (jobs: readonly DownloadJob[], pick: (job: DownloadJob) => string): string[] =>
  [...new Set(jobs.map(pick).filter(Boolean))].sort((a, b) => a.localeCompare(b));

export const activeFilterCount = (status: StatusFilter, filters: ListFilters) =>
  (status !== "all" ? 1 : 0) + (["source", "artist", "album", "format"] as const).filter(key => filters[key]).length + (filters.date !== "any" ? 1 : 0);

export const importFailed = (job: DownloadJob) => job.state === "completed" && !job.fileMissing && job.import?.status === "failed";
export const canRetry = (job: DownloadJob) => ["failed", "cancelled", "interrupted"].includes(job.state);
export const canCancel = (job: DownloadJob) => !["completed", "failed", "cancelled", "interrupted"].includes(job.state);
/** Records that can be dropped from the list: the download is over and failed, or its file is gone. */
export const removable = (job: DownloadJob) => canRetry(job) || job.fileMissing === true;
