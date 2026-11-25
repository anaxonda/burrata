/** Older identifications are no longer shown on a station page. */
export const MAX_LAST_IDENTIFIED_AGE_MS = 6 * 60 * 60 * 1000;

export function identificationAgeMs(observedAt: string | null | undefined, now: number): number | null {
  const time = Date.parse(observedAt ?? "");
  return Number.isFinite(time) ? Math.max(0, now - time) : null;
}

/**
 * Whether a past identification may be shown. While the station plays, a
 * session identification without a timestamp is still shown; otherwise the
 * age must be known and recent.
 */
export function showLastIdentification(observedAt: string | null | undefined, now: number, stationPlaying: boolean): boolean {
  const age = identificationAgeMs(observedAt, now);
  return age === null ? stationPlaying : age <= MAX_LAST_IDENTIFIED_AGE_MS;
}

/** "Identified just now", "Identified 12 min ago", "Identified 3 h ago". */
export function identifiedAgoLabel(observedAt: string | null | undefined, now: number): string {
  const age = identificationAgeMs(observedAt, now);
  if (age === null) return "";
  const minutes = Math.floor(age / 60_000);
  if (minutes < 1) return "Identified just now";
  if (minutes < 60) return `Identified ${minutes} min ago`;
  return `Identified ${Math.floor(minutes / 60)} h ago`;
}
