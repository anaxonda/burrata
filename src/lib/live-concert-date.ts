/** The date of a list row: the month short, so that it reads first thing. */
export function shortConcertDate(value: string): string {
  const time = /^\d{4}-\d{2}-\d{2}$/.test(value) ? new Date(`${value}T00:00:00Z`) : null;
  return time && !Number.isNaN(time.getTime()) ? time.toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric", timeZone: "UTC" }) : value;
}
