/** "Jan 1, 10:58 PM"; a play older than twelve months says its date and year instead of the hour. */
export function shortPlayTime(playedAt: string, now = new Date()): string {
  const date = new Date(playedAt);
  const yearAgo = new Date(now);
  yearAgo.setFullYear(yearAgo.getFullYear() - 1);
  return date.toLocaleString(undefined, date < yearAgo ? { month: "short", day: "numeric", year: "numeric" } : { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" });
}
