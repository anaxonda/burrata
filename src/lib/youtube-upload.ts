import type { Track } from "./types";

export type UploadedFilter = "any" | "hour" | "today" | "week" | "month" | "year";
export const UPLOADED_FILTERS: readonly { id: UploadedFilter; label: string }[] = [
  { id: "any", label: "Any" },
  { id: "hour", label: "Last hour" },
  { id: "today", label: "Today" },
  { id: "week", label: "This week" },
  { id: "month", label: "This month" },
  { id: "year", label: "This year" },
];

/** The `uploaded` request value for the backend; "any" sends nothing. */
export function uploadedRequestValue(filter: UploadedFilter): string | undefined {
  return filter === "any" ? undefined : filter;
}

/** Upload date captured from a YouTube search row (ISO date), with whether it is approximate. */
export function trackUploadDate(track: Track): { iso: string; approximate: boolean } | null {
  const provenance = track.provenance && typeof track.provenance === "object" ? track.provenance as Record<string, unknown> : {};
  const iso = provenance.uploadDateIso;
  if (typeof iso !== "string" || !/^\d{4}-\d{2}-\d{2}$/.test(iso)) return null;
  return { iso, approximate: provenance.uploadDateApproximate === true };
}

/** Compact age such as "3 yr ago", prefixed with "~" when the date is approximate. */
export function compactUploadAge(upload: { iso: string; approximate: boolean }, now = new Date()): string | null {
  const then = Date.parse(`${upload.iso}T00:00:00Z`);
  if (!Number.isFinite(then)) return null;
  const days = Math.max(0, Math.floor((Date.UTC(now.getUTCFullYear(), now.getUTCMonth(), now.getUTCDate()) - then) / 86_400_000));
  const text = days < 1 ? "today"
    : days < 7 ? `${days} d ago`
    : days < 30 ? `${Math.floor(days / 7)} wk ago`
    : days < 365 ? `${Math.floor(days / 30)} mo ago`
    : `${Math.floor(days / 365)} yr ago`;
  return upload.approximate && days >= 1 ? `~${text}` : text;
}
