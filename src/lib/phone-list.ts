/** Helpers for the phone list views: letter section headers and the A-Z scrubber. */

export const SCRUBBER_MIN_ITEMS = 30;

/** Section letter for a name: its first letter without accents, "#" for digits and symbols. */
export function sectionLetter(name: string): string {
  const first = name.trim().replace(/^(the|a|an)\s+/i, "").normalize("NFD").replace(/[̀-ͯ]/g, "").charAt(0).toUpperCase();
  return /[A-Z]/.test(first) ? first : "#";
}

export interface LetterSection<T> { letter: string; items: T[] }

/** Groups already name-sorted items into consecutive letter sections (a letter that reappears starts a new section only when order is not alphabetical). */
export function groupByLetter<T>(items: readonly T[], nameOf: (item: T) => string): LetterSection<T>[] {
  const sections: LetterSection<T>[] = [];
  for (const item of items) {
    const letter = sectionLetter(nameOf(item));
    const last = sections[sections.length - 1];
    if (last?.letter === letter) last.items.push(item);
    else sections.push({ letter, items: [item] });
  }
  return sections;
}

/** Letter headers and the scrubber only appear for long lists sorted by name. */
export function showLetterIndex(count: number, sort: string, layout: "list" | "grid", phone: boolean): boolean {
  return phone && layout === "list" && sort === "name" && count >= SCRUBBER_MIN_ITEMS;
}

/** Maps a pointer position along the scrubber (0 = top, 1 = bottom) to one of the available letters. */
export function scrubberLetterAt(letters: readonly string[], fraction: number): string | undefined {
  if (!letters.length) return undefined;
  const clamped = Math.min(1, Math.max(0, Number.isFinite(fraction) ? fraction : 0));
  return letters[Math.min(letters.length - 1, Math.floor(clamped * letters.length))];
}

/** "2 h 10 min" / "45 min" for a duration in seconds; empty when unknown. */
export function longDuration(seconds: number | null | undefined): string {
  if (!seconds || seconds < 60) return "";
  const minutes = Math.round(seconds / 60);
  const h = Math.floor(minutes / 60), m = minutes % 60;
  return h ? (m ? `${h} h ${m} min` : `${h} h`) : `${m} min`;
}

/** Playlist secondary line: "34 tracks · 2 h 10 min". */
export function playlistSecondary(trackCount: number, durationSeconds?: number | null): string {
  return [`${trackCount} ${trackCount === 1 ? "track" : "tracks"}`, longDuration(durationSeconds)].filter(Boolean).join(" · ");
}

/** Radio secondary line: "genre · country" (first tag only). */
export function radioSecondary(station: { tags?: string | null; country?: string | null }): string {
  const genre = (station.tags ?? "").split(/[,;|]/).map(tag => tag.trim()).find(Boolean);
  return [genre, station.country].filter(Boolean).join(" · ");
}
