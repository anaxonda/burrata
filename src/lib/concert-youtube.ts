import { call } from "./api";
import { validChapterRange } from "./chapters";
import { ProviderReadCancellation } from "./provider-read-cancellation";
import { boundedDescription, validYoutubeDescriptionId } from "./youtube-description";

export type ConcertYoutubeContext = {
  artist: string; date: string; song: string;
  venue?: string; city?: string;
  /** The concert's songs in order. */
  setlist?: string[];
  /** How many concerts the artist has listed on this date. */
  sameDay?: number;
  /** For a date whose day and month could be swapped: whether the artist also has a concert on the swapped date. Unknown when absent. */
  swappedListed?: boolean;
};
export type ConcertYoutubeLink = {
  id: string;
  title: string;
  url: string;
  /** Artist, date and venue or city all match: the same concert. */
  certain: boolean;
  marks: { seconds: number; kind: "chapter" | "description" }[];
};
/** Only bounded public links and user-entered text belong in navigation history. */
export type ConcertYoutubeState = {
  song: string;
  results: ConcertYoutubeLink[];
  checked: string[];
  complete: boolean;
};
type SearchArgs = { query: string; sourceIds: ["youtube"]; kinds: ["video"]; limit: number; exactVideoUrl?: true };
export type ConcertYoutubeRead = (args: SearchArgs, signal: AbortSignal) => Promise<unknown>;
export const CONCERT_YOUTUBE_LIMIT = 6;
const MAX_CHAPTERS = 200;
const MAX_MARKS = 4;
/** Song times are trusted only when this many of the video's titles follow the setlist. */
const MIN_ORDERED = 3;
const months = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

export function concertYoutubeReader(): ConcertYoutubeRead {
  const reads = new ProviderReadCancellation(call);
  return (args, signal) => reads.read("search_source", args, signal);
}

function youtubeUrl(id: string): string {
  return `https://www.youtube.com/watch?v=${id}`;
}

export function concertYoutubeArgs(context: ConcertYoutubeContext, id?: string): SearchArgs | null {
  if (id !== undefined) {
    return validYoutubeDescriptionId(id)
      ? { query: youtubeUrl(id), sourceIds: ["youtube"], kinds: ["video"], limit: 1, exactVideoUrl: true }
      : null;
  }
  const { artist, date, song } = context;
  if (!artist.trim() || !song.trim() || !showDates(date).length) return null;
  // A fixed text prefix keeps untrusted artist and song labels out of URL lookup paths.
  const query = `full concert ${artist.trim()} ${date} ${song.trim()}`;
  if (Array.from(query).length > 500) return null;
  return { query, sourceIds: ["youtube"], kinds: ["video"], limit: CONCERT_YOUTUBE_LIMIT };
}

function showDates(value: string): string[] {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(value);
  if (!match) return [];
  const [, year, month, day] = match;
  const date = new Date(value + "T00:00:00Z");
  const name = months[Number(month) - 1];
  if (!name || !Number.isFinite(date.valueOf()) || date.toISOString().slice(0, 10) !== value) return [];
  return [value, ...[name, name.slice(0, 3)].flatMap(label => [
    `${label} ${Number(day)} ${year}`, `${Number(day)} ${label} ${year}`,
    `${label} ${day} ${year}`, `${day} ${label} ${year}`,
  ])];
}

function label(value: string): string {
  return value.normalize("NFC").trim().toLowerCase().replace(/\s+/g, " ");
}

function words(value: string): string {
  return ` ${label(value).replace(/[^\p{L}\p{N}]+/gu, " ").trim()} `;
}

/** The date with day and month the other way round, when a short numeric date could mean it. */
export function swappedDate(date: string): string | null {
  const [year, month, day] = date.split("-").map(Number);
  if (!year || !month || !day || day > 12 || day === month) return null;
  return `${year}-${String(day).padStart(2, "0")}-${String(month).padStart(2, "0")}`;
}

/**
 * Whether the text names this date. A numeric date counts only when it can mean nothing else: year first, or only one
 * order possible, or both orders the same. When both orders are real dates it needs the venue or city as well, and
 * the other date must be known to be no concert of this artist.
 */
function showsDate(value: string, context: ConcertYoutubeContext, atPlace: boolean): boolean {
  const forms = showDates(context.date);
  if (!forms.length) return false;
  if (forms.slice(1).some(form => words(value).includes(words(form)))) return true;
  const [year, month, day] = context.date.split("-").map(Number) as [number, number, number];
  for (const match of value.matchAll(/(?:^|\D)(\d{4})([-./ ])(\d{1,2})\2(\d{1,2})(?!\d)/g)) {
    if (Number(match[1]) === year && Number(match[3]) === month && Number(match[4]) === day) return true;
  }
  for (const match of value.matchAll(/(?:^|[^\d./-])(\d{1,2})([-./])(\d{1,2})\2(\d{4}|\d{2})(?![\d./-]*\d)/g)) {
    const [a, b, written] = [Number(match[1]), Number(match[3]), Number(match[4])];
    if (written !== (match[4]!.length === 4 ? year : year % 100)) continue;
    if (!(a === month && b === day) && !(a === day && b === month)) continue;
    if (a === b || a > 12 || b > 12 || (atPlace && context.swappedListed === false)) return true;
  }
  return false;
}

/** Same date and place can still be another concert: an early and a late show, or a festival's days. */
function twoPossible(context: ConcertYoutubeContext, title: string): boolean {
  return (context.sameDay ?? 1) > 1 ||
    /\b(early|late|matinee|evening|afternoon) (show|set|performance)\b|\bfest(ival)?\b/i.test(`${title} ${context.venue ?? ""}`);
}

function namesPlace(context: ConcertYoutubeContext, text: string): boolean {
  const said = words(text);
  return [context.venue, context.city?.split(",")[0]].map(place => words(place ?? ""))
    .some(place => place.trim().length >= 3 && said.includes(place));
}

function sameConcert(context: ConcertYoutubeContext, title: string, description: string): boolean {
  const text = `${title}\n${description}`;
  const atPlace = namesPlace(context, text);
  return atPlace && showsDate(text, context, atPlace) && !twoPossible(context, title);
}

/** The longest run of the video's titles that appear in the setlist in the setlist's order. */
function followsSetlist(timeline: NamedMark[], context: ConcertYoutubeContext): boolean {
  const artist = label(context.artist);
  const order = (context.setlist ?? []).map(label);
  const best: number[] = [];
  for (const entry of timeline) {
    let title = label(entry.title);
    if (title.startsWith(`${artist} - `)) title = title.slice(artist.length + 3);
    else if (title.endsWith(` - ${artist}`)) title = title.slice(0, -artist.length - 3);
    const at = order.indexOf(title);
    if (at < 0) continue;
    const slot = best.findIndex(last => last >= at);
    if (slot < 0) best.push(at); else best[slot] = at;
  }
  return best.length >= MIN_ORDERED;
}

type Mark = ConcertYoutubeLink["marks"][number];
type NamedMark = { title: string; start: number };

function markedSong(context: ConcertYoutubeContext, value: string): boolean {
  const title = label(value);
  const song = label(context.song);
  const artist = label(context.artist);
  return title === song || title === `${artist} - ${song}` || title === `${song} - ${artist}`;
}

function fields(value: unknown): Record<string, unknown> | undefined {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? value as Record<string, unknown> : undefined;
}

function descriptionMarks(description: string, duration: number): NamedMark[] {
  const marks: NamedMark[] = [];
  for (const line of description.split(/\r?\n/)) {
    const match = /^\s*(\d{1,3}:[0-5]\d(?::[0-5]\d)?)\s+(?:[-–—]\s+)?(\S.*)$/.exec(line);
    if (!match) continue;
    const start = match[1].split(":").reduce((sum, part) => sum * 60 + Number(part), 0);
    if (start >= duration || (marks.length ? start <= marks[marks.length - 1].start : start !== 0) ||
        marks.length >= MAX_CHAPTERS) return [];
    marks.push({ title: match[2], start });
  }
  return marks.length >= 3 ? marks : [];
}

function chapterMarks(value: unknown, duration: number): NamedMark[] {
  if (!Array.isArray(value) || value.length > MAX_CHAPTERS) return [];
  return value.flatMap(item => {
    const chapter = fields(item);
    return typeof chapter?.title === "string" && typeof chapter.startTime === "number" &&
      typeof chapter.endTime === "number" && validChapterRange({ startTime: chapter.startTime, endTime: chapter.endTime }, duration)
      ? [{ title: chapter.title, start: chapter.startTime }] : [];
  });
}

export function concertYoutubeLinks(response: unknown, context: ConcertYoutubeContext, expectedId?: string): ConcertYoutubeLink[] {
  const page = fields(response);
  if (page?.sourceId !== "youtube" || !Array.isArray(page.results)) return [];
  const links = new Map<string, ConcertYoutubeLink>();
  for (const item of page.results.slice(0, CONCERT_YOUTUBE_LIMIT)) {
    const row = fields(item);
    const data = fields(row?.data);
    const id = data?.providerId;
    if (row?.kind !== "video" || row.sourceId !== "youtube" || typeof id !== "string" ||
        !validYoutubeDescriptionId(id) || (expectedId && id !== expectedId) || links.has(id) ||
        row.id !== `youtube:${id}` || row.url !== youtubeUrl(id)) continue;

    // Use the provider result's metadata, never the merged local Track cache.
    const provenance = fields(data?.provenance);
    const candidate = fields(provenance?.audioCandidate);
    if (candidate?.provider !== "youtube" || candidate.id !== row.id || candidate.url !== row.url ||
        provenance?.youtubeUpcoming === true || typeof candidate.title !== "string" ||
        candidate.title.length > 500) continue;
    const { title, durationSeconds } = candidate;
    const titleWords = words(title);
    const artistWords = words(context.artist);
    const exactDate = showsDate(title, context, namesPlace(context, `${title}\n${boundedDescription(provenance?.youtubeDescription) ?? ""}`));
    if (!artistWords.trim() || !titleWords.includes(artistWords) ||
        (!exactDate && !/\b(live|concert|show|set)\b/i.test(title)) ||
        /\b(tribute|karaoke|reaction|remix)\b/i.test(title)) continue;

    const marks: Mark[] = [];
    const description = boundedDescription(provenance?.youtubeDescription);
    const certain = sameConcert(context, title, description ?? "");
    if (certain && typeof durationSeconds === "number" && Number.isFinite(durationSeconds) && durationSeconds > 0) {
      const chapters = chapterMarks(candidate.chapters, durationSeconds);
      const kind = chapters.length ? "chapter" : "description";
      const timeline = chapters.length ? chapters : description ? descriptionMarks(description, durationSeconds) : [];
      if (followsSetlist(timeline, context)) {
        for (const entry of timeline) {
          const seconds = Math.floor(entry.start);
          if (!Number.isSafeInteger(seconds) || !markedSong(context, entry.title) ||
              marks.some(mark => mark.seconds === seconds) ||
              timeline.some(other => Math.floor(other.start) === seconds && !markedSong(context, other.title))) continue;
          marks.push({ seconds, kind });
          if (marks.length === MAX_MARKS) break;
        }
      }
      marks.sort((a, b) => a.seconds - b.seconds);
    }
    links.set(id, { id, title, url: youtubeUrl(id), certain, marks });
  }
  return [...links.values()].sort((a, b) => Number(!!b.marks.length) - Number(!!a.marks.length) || Number(b.certain) - Number(a.certain));
}
