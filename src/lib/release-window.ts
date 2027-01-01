/** Effective release dates are calendar periods, independent of time zone. */
export type ReleaseBounds = { releaseFrom?: string; releaseTo?: string };
type Period = { first: number; last: number };
type ReleaseWindow = { bounds: ReleaseBounds; from: number | null; to: number | null };

const months = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const weekdays = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

function monthLength(year: number, month: number): number {
  if (month === 2) return year % 4 === 0 && (year % 100 !== 0 || year % 400 === 0) ? 29 : 28;
  return [4, 6, 9, 11].includes(month) ? 30 : 31;
}

function calendarPeriod(year: number, month?: number, day?: number): Period | null {
  if (year < 1 || year > 9999) return null;
  const base = year * 10000;
  if (month === undefined) return { first: base + 101, last: base + 1231 };
  if (month < 1 || month > 12) return null;
  const end = monthLength(year, month);
  if (day === undefined) return { first: base + month * 100 + 1, last: base + month * 100 + end };
  if (day < 1 || day > end) return null;
  const date = base + month * 100 + day;
  return { first: date, last: date };
}

function periodFromBound(value: string): Period | null {
  const parts = /^(\d{4})(?:-(\d{2})(?:-(\d{2}))?)?$/.exec(value);
  if (!parts) return null;
  return calendarPeriod(Number(parts[1]), parts[2] === undefined ? undefined : Number(parts[2]), parts[3] === undefined ? undefined : Number(parts[3]));
}

function validTime(hour: string, minute: string, second: string): boolean {
  return Number(hour) < 24 && Number(minute) < 60 && Number(second) <= 60;
}

function validZone(zone: string): boolean {
  return /^[zZ]$/.test(zone) || (Number(zone.slice(1, 3)) < 24 && Number(zone.slice(-2)) < 60);
}

function writtenPeriod(year: string, month: string, day: string, weekday?: string): Period | null {
  const number = months.findIndex(name => name.toLowerCase() === month.toLowerCase() || name.slice(0, 3).toLowerCase() === month.toLowerCase()) + 1;
  const period = calendarPeriod(Number(year), number, Number(day));
  if (!period || !weekday) return period;
  const date = new Date(0);
  date.setUTCFullYear(Number(year), number - 1, Number(day));
  return weekdays[date.getUTCDay()].toLowerCase() === weekday.toLowerCase() ? period : null;
}

function releasePeriod(input: string | null | undefined): Period | null {
  const value = input?.trim() ?? "";
  if (value.length > 128 || (value.length > 42 && new TextEncoder().encode(value).length > 128)) return null;
  const simple = periodFromBound(value);
  if (simple) return simple;
  const discogs = /^(\d{4})-(\d{2})-00$/.exec(value);
  if (discogs) return calendarPeriod(Number(discogs[1]), Number(discogs[2]) || undefined);
  const compact = /^(\d{4})(\d{2})(\d{2})$/.exec(value);
  if (compact) return calendarPeriod(Number(compact[1]), Number(compact[2]), Number(compact[3]));

  const iso = /^(\d{4}-\d{2}-\d{2})T(\d{2}):(\d{2}):(\d{2})(?:\.\d+)?([Zz]|[+-]\d{2}:\d{2})$/.exec(value);
  if (iso) return Number(iso[4]) < 60 && validTime(iso[2], iso[3], iso[4]) && validZone(iso[5]) ? periodFromBound(iso[1]) : null;

  // Bandcamp retains written release dates. Match the written day even when an offset is present.
  const timed = /^(?:(Sun|Mon|Tue|Wed|Thu|Fri|Sat),\s*)?(\d{1,2})\s+([A-Za-z]{3})\s+(\d{4})\s+(\d{2}):(\d{2})(?::(\d{2}))?\s+([+-]\d{4}|UT|GMT|[ECMP][DS]T)$/i.exec(value);
  if (timed) {
    const zone = timed[8];
    return validTime(timed[5], timed[6], timed[7] ?? "00") && (!/^[+-]/.test(zone) || validZone(zone))
      ? writtenPeriod(timed[4], timed[3], timed[2], timed[1]) : null;
  }
  const dayFirst = /^(\d{1,2})\s+([A-Za-z]+)\s+(\d{4})$/.exec(value);
  if (dayFirst) return writtenPeriod(dayFirst[3], dayFirst[2], dayFirst[1]);
  const monthFirst = /^([A-Za-z]+)\s+(\d{1,2}),\s+(\d{4})$/.exec(value);
  return monthFirst ? writtenPeriod(monthFirst[3], monthFirst[1], monthFirst[2]) : null;
}

export function releaseWindowProblems(releaseFrom = "", releaseTo = ""): { from: boolean; to: boolean; message: string } {
  const lower = releaseFrom.trim(), upper = releaseTo.trim();
  const start = periodFromBound(lower), end = periodFromBound(upper);
  const badFrom = Boolean(lower && !start), badTo = Boolean(upper && !end);
  if (badFrom || badTo) return { from: badFrom, to: badTo, message: "Enter a valid date as YYYY, YYYY-MM or YYYY-MM-DD." };
  const reversed = Boolean(start && end && start.first > end.last);
  return { from: reversed, to: reversed, message: reversed ? "The start must be on or before the end." : "" };
}

export function parseReleaseWindow({ releaseFrom = "", releaseTo = "" }: ReleaseBounds): ReleaseWindow | null {
  const lower = releaseFrom.trim(), upper = releaseTo.trim();
  const start = periodFromBound(lower), end = periodFromBound(upper);
  if ((lower && !start) || (upper && !end) || (start && end && start.first > end.last)) return null;
  return {
    bounds: { ...(lower ? { releaseFrom: lower } : {}), ...(upper ? { releaseTo: upper } : {}) },
    from: start?.first ?? null, to: end?.last ?? null,
  };
}

/** Only validated nonempty fields go over the wire, including to older hosts when the range is clear. */
export function releaseArguments(bounds: ReleaseBounds): ReleaseBounds {
  return parseReleaseWindow(bounds)?.bounds ?? {};
}

export function releaseMatches(date: string | null | undefined, window: ReleaseWindow | null): boolean {
  if (!window) return false;
  if (window.from === null && window.to === null) return true;
  const release = releasePeriod(date);
  return Boolean(release && (window.from === null || release.last >= window.from) && (window.to === null || release.first <= window.to));
}
